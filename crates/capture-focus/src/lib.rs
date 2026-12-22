//! Autofocus: sweeps the focuser, fits the focus curve and moves to best
//! focus.
//!
//! A run holds its camera, focuser and filter wheel, so nothing else
//! commands them meanwhile. It measures the stars where the focuser is,
//! walks until both arms of the curve are there, fits it, moves to its
//! lowest point and looks whether the stars are as small there as they
//! should be. The rules of the walk and the fits are `focus-curve`'s.
//!
//! A run that fails or is cancelled puts the focuser back where it was. One
//! that is stopped, with Stop or an abort, leaves it: Stop means that
//! nothing moves.
//!
//! The next point is exposed while the last is measured, never further
//! ahead, so no frame waits in memory for long.

use capture_device::{Claim, DeviceError, EndClaim, Ending, Rig, frame::now_ms};
use capture_store::StoreError;
use capture_types::{
    AutofocusRequest, AutofocusRun, AutofocusStage, Connection, DeviceClass, DeviceCommand,
    DeviceId, DeviceState, EventKind, FocusCurve, FocusDirection, FocusPoint, FocuserState,
    FrameAnalysis, FrameHfr, ImageType, JournalEntry, JournalRecord, LeftOut,
};
use focus_curve::{Curve, GiveUp, Next, Point, Rules, Walk, WalkConfig, best_focus};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::broadcast;

/// What holds the devices, as others are told.
pub const NAME: &str = "Autofocus";

/// The fewest stars a point may come from.
const FEWEST_STARS: u32 = 2;
/// How many steps one way the walk goes without a smaller star.
const PATIENCE: usize = 8;
/// The most points a run measures. A step far too small for the telescope
/// would otherwise go on for hours.
const MOST_POINTS: usize = 60;
/// The least of the points' variation a curve must explain.
const LEAST_R_SQUARED: f64 = 0.7;
/// How much larger than at the start the stars may be at the end.
const WORSE: f64 = 1.15;
/// How long to wait for a frame's measurements. The analyst has a deadline
/// of its own; this one is there if that fails.
const MEASURED_WITHIN: Duration = Duration::from_secs(600);
/// The longest exposure, in seconds.
const LONGEST: f64 = 60.0;
/// How many points draw the curve.
const LINE: i32 = 60;

/// The rig's autofocus. One run goes at a time.
pub struct Autofocus {
    rig: Arc<Rig>,
    latest: Arc<Mutex<Latest>>,
}

#[derive(Default)]
struct Latest {
    run: Option<AutofocusRun>,
    /// Ends the run under way.
    end: Option<EndClaim>,
}

fn lock(latest: &Mutex<Latest>) -> MutexGuard<'_, Latest> {
    latest.lock().unwrap_or_else(|p| p.into_inner())
}

impl Autofocus {
    /// Reads the last run back from the journal.
    pub fn new(rig: Arc<Rig>) -> Self {
        let run = last_run(&rig).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the last autofocus run cannot be read");
            None
        });
        Self {
            rig,
            latest: Arc::new(Mutex::new(Latest { run, end: None })),
        }
    }

    /// The run under way, or the last one.
    pub fn latest(&self) -> Option<AutofocusRun> {
        lock(&self.latest).run.clone()
    }

    /// Ends the run under way and has the focuser go back. Returns whether
    /// there was one.
    pub fn cancel(&self) -> bool {
        let latest = lock(&self.latest);
        if let Some(end) = &latest.end {
            end.cancel();
        }
        latest.end.is_some()
    }

    /// Starts a run and returns at once; the rig's bus carries its
    /// progress. Must be called inside a Tokio runtime.
    pub fn start(&self, request: AutofocusRequest) -> Result<AutofocusRun, DeviceError> {
        let rejected = |why: String| Err(DeviceError::Rejected(why));
        if !(request.seconds > 0.0 && request.seconds <= LONGEST) {
            return rejected(format!("An exposure to focus with takes up to {LONGEST} s"));
        }
        if !(3..=10).contains(&request.side) {
            return rejected("A curve needs 3 to 10 points on each side".into());
        }
        let Some(step) = i32::try_from(request.step).ok().filter(|&step| step > 0) else {
            return rejected("The step between points must be more than 0".into());
        };
        let camera = self.rig.get(&request.camera.0);
        if camera.is_none_or(|c| c.info().class != DeviceClass::Camera) {
            return rejected(format!("The rig has no camera {}", request.camera));
        }
        let path = self.rig.light_path(&request.camera);
        let of = |class| path.iter().find(|d| d.info().class == class);
        let Some(focuser) = of(DeviceClass::Focuser) else {
            return rejected(format!("{} has no focuser", request.camera));
        };
        let wheel = of(DeviceClass::FilterWheel);
        let filter = wheel.and_then(|wheel| match wheel.snapshot().state {
            Some(DeviceState::FilterWheel(w)) => w.slots.get(w.current? as usize).cloned(),
            _ => None,
        });

        // held before the state is read, so it stays true
        let mut devices = vec![request.camera.clone(), focuser.id().clone()];
        devices.extend(wheel.map(|w| w.id().clone()));
        let claim = Claim::take(self.rig.clone(), devices, NAME)?;
        let at = focuser_state(&self.rig, focuser.id())?;
        if step > at.max_position {
            return rejected(format!(
                "The step is longer than the focuser's travel, {}",
                at.max_position
            ));
        }
        let run = AutofocusRun {
            focuser: focuser.id().clone(),
            started_at_ms: now_ms(),
            stage: AutofocusStage::Starting {},
            start_position: at.position,
            start_hfr: None,
            temperature_c: at.temperature_c,
            filter,
            points: Vec::new(),
            curve: None,
            request,
        };
        self.rig
            .record(JournalRecord::AutofocusStarted {
                request: run.request.clone(),
                focuser: run.focuser.clone(),
                position: run.start_position,
            })
            .map_err(|e| {
                DeviceError::Failed(format!(
                    "The journal could not record the run, so it was not started: {e}"
                ))
            })?;
        lock(&self.latest).end = Some(claim.end());
        let sweep = Sweep {
            results: camera.expect("checked above").analyses(),
            ahead: at.approach.unwrap_or(FocusDirection::Outward).sign(),
            step,
            at,
            moved: false,
            claim,
            rig: self.rig.clone(),
            latest: self.latest.clone(),
            run: run.clone(),
        };
        sweep.publish();
        let task = tokio::spawn(sweep.go());
        // a run that crashed lets its devices go, and must not seem to go on
        let (rig, latest) = (self.rig.clone(), self.latest.clone());
        tokio::spawn(async move {
            if let Err(e) = task.await {
                tracing::error!(error = %e, "autofocus crashed");
                let crashed = lock(&latest).run.clone();
                if let Some(mut run) = crashed.filter(|run| !run.stage.ended()) {
                    run.stage = AutofocusStage::Failed {
                        reason: "The run crashed. The focuser may be out of focus".into(),
                        position: None,
                    };
                    finish(&rig, &latest, run);
                }
            }
        });
        Ok(run)
    }
}

/// The last run in the journal. One that the daemon did not live to finish
/// has failed.
fn last_run(rig: &Rig) -> Result<Option<AutofocusRun>, StoreError> {
    let started = rig.journal().last_of("autofocus_started")?;
    let finished = rig.journal().last_of("autofocus_finished")?;
    let Some(started) = started else {
        return Ok(None);
    };
    if let Some(JournalEntry {
        seq,
        record: JournalRecord::AutofocusFinished { run },
        ..
    }) = finished
        && seq > started.seq
    {
        return Ok(Some(*run));
    }
    let JournalRecord::AutofocusStarted {
        request,
        focuser,
        position,
    } = started.record
    else {
        return Ok(None);
    };
    Ok(Some(AutofocusRun {
        request,
        focuser,
        started_at_ms: started.at_ms,
        stage: AutofocusStage::Failed {
            reason: format!(
                "The daemon stopped during the run. The focuser started from {position} and may \
                 not be back there"
            ),
            position: None,
        },
        start_position: position,
        start_hfr: None,
        temperature_c: None,
        filter: None,
        points: Vec::new(),
        curve: None,
    }))
}

/// Reports a run that has ended.
fn finish(rig: &Rig, latest: &Mutex<Latest>, run: AutofocusRun) {
    let record = JournalRecord::AutofocusFinished {
        run: Box::new(run.clone()),
    };
    if let Err(e) = rig.record(record) {
        tracing::error!(error = %e, "journal");
    }
    {
        let mut latest = lock(latest);
        latest.run = Some(run.clone());
        latest.end = None;
    }
    rig.bus()
        .publish(EventKind::Autofocus { run: Box::new(run) });
}

fn focuser_state(rig: &Rig, id: &DeviceId) -> Result<FocuserState, DeviceError> {
    let snapshot = rig.get(&id.0).map(|d| d.snapshot());
    match snapshot {
        Some(s) if s.connection == Connection::Connected => match s.state {
            Some(DeviceState::Focuser(state)) => Ok(state),
            _ => Err(DeviceError::Failed("The focuser gave no position".into())),
        },
        _ => Err(DeviceError::Lost("The focuser is not connected".into())),
    }
}

/// Why a run found no focus, in words for whoever asked for it.
struct Problem(String);

impl From<DeviceError> for Problem {
    fn from(e: DeviceError) -> Self {
        Self(e.to_string())
    }
}

/// A run under way.
struct Sweep {
    rig: Arc<Rig>,
    claim: Claim,
    latest: Arc<Mutex<Latest>>,
    run: AutofocusRun,
    results: broadcast::Receiver<FrameAnalysis>,
    step: i32,
    /// The way moves end: 1 outward, -1 inward.
    ahead: i32,
    /// The focuser, as it was after its last move.
    at: FocuserState,
    moved: bool,
}

impl Sweep {
    fn publish(&self) {
        lock(&self.latest).run = Some(self.run.clone());
        self.rig.bus().publish(EventKind::Autofocus {
            run: Box::new(self.run.clone()),
        });
    }

    fn stage(&mut self, stage: AutofocusStage) {
        self.run.stage = stage;
        self.publish();
    }

    async fn go(mut self) {
        let stage = match self.find().await {
            Ok((position, hfr)) => AutofocusStage::Focused { position, hfr },
            Err(Problem(reason)) => self.put_back(reason).await,
        };
        tracing::info!(?stage, points = self.run.points.len(), "autofocus ended");
        self.run.stage = stage;
        let Self {
            rig,
            claim,
            latest,
            run,
            ..
        } = self;
        // whoever hears that it ended may command the devices
        drop(claim);
        finish(&rig, &latest, run);
    }

    /// Ends a run that found no focus.
    async fn put_back(&mut self, reason: String) -> AutofocusStage {
        let start = self.run.start_position;
        let mut left = String::new();
        if self.claim.ending() < Ending::Stopped && self.moved {
            self.stage(AutofocusStage::Returning {
                reason: reason.clone(),
            });
            let back = DeviceCommand::MoveFocuser { position: start };
            if let Err(e) = self.claim.restore(&self.run.focuser, back).await {
                tracing::warn!(error = %e, "the focuser was not put back");
                left = format!(". The focuser could not go back to {start}: {e}");
            }
        }
        let position = focuser_state(&self.rig, &self.run.focuser)
            .ok()
            .map(|f| f.position);
        match self.claim.ending() {
            Ending::Stopped => AutofocusStage::Stopped { position },
            Ending::Cancelled if left.is_empty() => AutofocusStage::Cancelled { position },
            Ending::Cancelled => AutofocusStage::Failed {
                reason: format!("The run was cancelled{left}"),
                position,
            },
            Ending::None => AutofocusStage::Failed {
                reason: format!("{reason}{left}"),
                position,
            },
        }
    }

    /// Finds best focus and leaves the focuser there. Returns the position
    /// and the size of the stars.
    async fn find(&mut self) -> Result<(i32, f64), Problem> {
        let frame = self.expose().await?;
        self.run.start_hfr = self.measured(frame).await?.ok().map(|hfr| hfr.median);

        let mut centre = self.run.start_position;
        for again in [true, false] {
            self.walk(centre).await?;
            let curve = self.fit().ok_or_else(|| {
                Problem("No curve fits the points. A longer exposure may find more stars".into())
            })?;
            if curve.fit.r_squared < LEAST_R_SQUARED {
                return Err(Problem(format!(
                    "The points are too uneven for a curve: it explains {:.0}% of how they differ",
                    100.0 * curve.fit.r_squared.max(0.0)
                )));
            }
            let position = curve.fit.position.round() as i32;
            let (low, high) = self.measured_range();
            // a guess at focus from outside the points gets one more look,
            // unless it is wild
            let span = high - low;
            let near = (low - span..=high + span).contains(&position)
                && (0..=self.at.max_position).contains(&position);
            if !(low..=high).contains(&position) {
                if again && near {
                    centre = position;
                    continue;
                }
                return Err(Problem(format!(
                    "The curve puts best focus at {position}, outside the points measured"
                )));
            }

            self.stage(AutofocusStage::Checking { position });
            self.move_to(position).await?;
            let frame = self.expose().await?;
            let hfr = self
                .measured(frame)
                .await?
                .map_err(|why| Problem(format!("Best focus could not be checked: {why}")))?;
            match self.run.start_hfr {
                Some(start) if hfr.median > WORSE * start => {
                    if again {
                        centre = position;
                        continue;
                    }
                    return Err(Problem(format!(
                        "The stars were larger at the best focus found, {position}, than at the \
                         start: {:.2} px, not {start:.2} px",
                        hfr.median
                    )));
                }
                _ => return Ok((self.at.position, hfr.median)),
            }
        }
        unreachable!("the second look returns")
    }

    /// Measures points around `centre` until both arms are there.
    async fn walk(&mut self, centre: i32) -> Result<(), Problem> {
        let side = self.run.request.side as usize;
        let mut walk = Walk::new(WalkConfig {
            start: centre,
            step: self.step,
            side,
            ahead: self.ahead,
            travel: 0..=self.at.max_position,
            patience: PATIENCE,
        });
        loop {
            match walk.advance() {
                Next::Measure(positions) => self.measure(&mut walk, positions).await?,
                Next::Done => return Ok(()),
                Next::GiveUp(why) => {
                    return Err(Problem(
                        match why {
                            GiveUp::NoStars => {
                                "Too few stars were found. A longer exposure may show more"
                            }
                            GiveUp::NoMinimum => {
                                "The stars got no smaller either way. The step may be too small, \
                                 or focus is far from here"
                            }
                            GiveUp::EndOfTravel => {
                                "Best focus seems to be past the end of the focuser's travel"
                            }
                        }
                        .into(),
                    ));
                }
            }
            if self.run.points.len() >= MOST_POINTS {
                return Err(Problem(format!(
                    "No best focus in {MOST_POINTS} points. A larger step may find it"
                )));
            }
        }
    }

    /// Measures `positions` in order, exposing each while the one before
    /// is measured.
    async fn measure(&mut self, walk: &mut Walk, positions: Vec<i32>) -> Result<(), Problem> {
        let mut waiting: VecDeque<(i32, u64)> = VecDeque::new();
        for position in positions {
            self.stage(AutofocusStage::Measuring { position });
            self.move_to(position).await?;
            if self.at.uncompensated {
                // no room to take up the slack, so the optics may not have
                // followed
                walk.blocked(position);
                continue;
            }
            if waiting.len() > 1 {
                self.collect(walk, &mut waiting).await?;
            }
            let frame = self.expose().await?;
            waiting.push_back((self.at.position, frame));
        }
        while !waiting.is_empty() {
            self.collect(walk, &mut waiting).await?;
        }
        Ok(())
    }

    /// Adds the point that has waited longest.
    async fn collect(
        &mut self,
        walk: &mut Walk,
        waiting: &mut VecDeque<(i32, u64)>,
    ) -> Result<(), Problem> {
        let Some((position, frame)) = waiting.pop_front() else {
            return Ok(());
        };
        let (hfr, problem) = match self.measured(frame).await? {
            Ok(hfr) => (Some(hfr), None),
            Err(why) => (None, Some(why)),
        };
        walk.record(position, hfr.map(|hfr| hfr.median));
        self.run.points.push(FocusPoint {
            position,
            hfr,
            problem,
            left_out: None,
        });
        self.fit();
        self.publish();
        Ok(())
    }

    async fn move_to(&mut self, position: i32) -> Result<(), Problem> {
        self.moved = true;
        let focuser = &self.run.focuser;
        self.claim
            .command(focuser, DeviceCommand::MoveFocuser { position })
            .await?;
        self.at = focuser_state(&self.rig, focuser)?;
        // some focusers stop at a limit of their own without a word
        if (self.at.position - position).abs() * 2 > self.step {
            return Err(Problem(format!(
                "The focuser was sent to {position} but is at {}. It may have reached its limit",
                self.at.position
            )));
        }
        Ok(())
    }

    /// Takes a frame and returns its number.
    async fn expose(&mut self) -> Result<u64, Problem> {
        let camera = &self.run.request.camera;
        let command = DeviceCommand::Expose {
            seconds: self.run.request.seconds,
            image_type: ImageType::Focus,
            save: false,
        };
        self.claim.command(camera, command).await?;
        let state = self.rig.get(&camera.0).and_then(|c| c.snapshot().state);
        match state {
            Some(DeviceState::Camera(camera)) => camera.last_frame.map(|f| f.sequence),
            _ => None,
        }
        .ok_or_else(|| Problem("The camera gave no frame".into()))
    }

    /// Waits for a frame's measurements: the size of its stars, or why
    /// there is none.
    async fn measured(&mut self, frame: u64) -> Result<Result<FrameHfr, String>, Problem> {
        let results = &mut self.results;
        let found = async {
            loop {
                match results.recv().await {
                    Ok(FrameAnalysis::Done { sequence, stats }) if sequence == frame => {
                        return Ok(match stats.hfr {
                            Some(hfr) if hfr.stars >= FEWEST_STARS => Ok(hfr),
                            Some(_) => Err("There was only one star".into()),
                            None => Err("There were no stars".into()),
                        });
                    }
                    Ok(FrameAnalysis::Failed { sequence, reason }) if sequence == frame => {
                        return Ok(Err(reason));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        return Err(Problem(format!("The measurements were lost: {e}")));
                    }
                }
            }
        };
        match self
            .claim
            .wait(tokio::time::timeout(MEASURED_WITHIN, found))
            .await?
        {
            Ok(found) => found,
            Err(_) => Err(Problem("Measuring a frame took too long".into())),
        }
    }

    fn measured_range(&self) -> (i32, i32) {
        let seen = self.run.points.iter().filter(|p| p.hfr.is_some());
        seen.fold((i32::MAX, i32::MIN), |(low, high), p| {
            (low.min(p.position), high.max(p.position))
        })
    }

    /// Fits the points so far, and notes which the curve leaves out.
    fn fit(&mut self) -> Option<Curve> {
        let points: Vec<Point> = self.run.points.iter().filter_map(as_point).collect();
        let side = self.run.request.side as usize;
        // four points always fit, so they show nothing
        let curve = (points.len() > 4)
            .then(|| best_focus(&points, side, &Rules::new(f64::from(self.step))))
            .flatten();
        for point in &mut self.run.points {
            let left = |out: &[Point]| as_point(point).is_some_and(|p| out.contains(&p));
            point.left_out = match &curve {
                Some(c) if left(&c.outliers) => Some(LeftOut::Outlier),
                Some(c) if left(&c.far) => Some(LeftOut::Far),
                _ => None,
            };
        }
        self.run.curve = curve.as_ref().map(|c| self.draw(c));
        curve
    }

    fn draw(&self, curve: &Curve) -> FocusCurve {
        let used = self.run.points.iter().filter(|p| p.left_out.is_none());
        let used = used.filter(|p| p.hfr.is_some());
        let (low, high) = used.fold((i32::MAX, i32::MIN), |(low, high), p| {
            (low.min(p.position), high.max(p.position))
        });
        let (low, high) = (f64::from(low), f64::from(high));
        let line = (0..=LINE).map(|i| {
            let position = low + (high - low) * f64::from(i) / f64::from(LINE);
            (position, curve.fit.at(position))
        });
        FocusCurve {
            position: curve.fit.position,
            hfr: curve.fit.hfr,
            position_error: curve.fit.position_error,
            r_squared: curve.fit.r_squared,
            stability: curve.stability,
            line: line.collect(),
        }
    }
}

fn as_point(point: &FocusPoint) -> Option<Point> {
    let hfr = point.hfr?;
    Some(Point {
        position: f64::from(point.position),
        hfr: hfr.median,
        spread: hfr.spread,
    })
}
