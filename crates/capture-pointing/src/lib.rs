//! Centring: slews to a target, takes a frame, solves it, and corrects
//! until the target is in the middle.
//!
//! A mount is seldom where it says it is, by arcminutes or by degrees. The
//! solved frame says where it really points. The next slew aims as far to
//! the other side of the target as the last one missed, so the mount's own
//! idea of its position is never changed: a sync would spoil the pointing
//! model of a mount that keeps one, and a wrong one is hard to undo.
//!
//! It holds the mount, the camera and its filter wheel, so nothing else
//! commands them meanwhile. A cancel or an abort stops the mount too, even
//! if the abort was the camera's. Nothing is slewed back.
//!
//! What it does not do: keep the mount from its limits, which are its own
//! to enforce, or unpark it.

use capture_astro::{Place, apparent, corrected, separation_arcsec};
use capture_device::{Claim, DeviceError, DeviceHandle, EndClaim, Ending, Rig, frame::now_ms};
use capture_store::StoreError;
use capture_types::{
    Centering, CenteringLook, CenteringRequest, CenteringResult, CenteringStage, Connection,
    DeviceClass, DeviceCommand, DeviceState, EventKind, JournalRecord, MountState, PlateSolution,
    PositionState,
};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio::time::Instant;

mod motion;
mod polar;
mod survey;

pub use survey::model::check_model;

/// What holds the devices, as others are told.
pub const NAME: &str = "Centring";

/// The longest exposure, in seconds.
const LONGEST: f64 = 60.0;
/// The widest tolerance, in arcseconds.
const WIDEST: f64 = 3600.0;
/// How often it slews and looks before it gives up.
const TRIES: usize = 5;
/// How far a frame may be from where the mount was sent, in arcseconds. A
/// mount further off does not know where it is, and nor do its limits.
const LOST: f64 = 10.0 * 3600.0;
/// How much larger the error may be after a correction. A mount that
/// changed sides may well be further off once.
const WORSE: f64 = 3.0;
/// How far from where it was sent a mount may stop, in arcseconds, by its
/// own account.
const SHORT: f64 = 1800.0;
/// How long to wait for a frame's solution. The solver has a deadline of
/// its own; this one is there if that fails.
const SOLVED_WITHIN: Duration = Duration::from_secs(600);

/// How long a mount may take.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    /// How long it must have stood still before a frame is taken.
    pub settle: Duration,
    /// How long it may stand still far from its target, since some are slow
    /// to say that they slew.
    pub start: Duration,
    /// How long a slew may take.
    pub slew: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            settle: Duration::from_secs(2),
            start: Duration::from_secs(10),
            slew: Duration::from_secs(600),
        }
    }
}

/// The rig's centring. One goes at a time.
pub struct Pointing {
    tables: std::sync::OnceLock<capture_astro::ephemeris::Ephemerides>,
    rig: Arc<Rig>,
    alignment: Arc<Mutex<polar::State>>,
    survey: Arc<Mutex<survey::State>>,
    latest: Arc<Mutex<Latest>>,
    patience: Patience,
}

#[derive(Default)]
struct Latest {
    centering: Option<Centering>,
    /// Ends the one under way.
    end: Option<EndClaim>,
    verify: Option<tokio::sync::oneshot::Sender<()>>,
}

fn lock(latest: &Mutex<Latest>) -> MutexGuard<'_, Latest> {
    latest.lock().unwrap_or_else(|p| p.into_inner())
}

fn rejected<T>(why: impl Into<String>) -> Result<T, DeviceError> {
    Err(DeviceError::Rejected(why.into()))
}

impl Pointing {
    /// Reads the last centring back from the journal.
    pub fn new(rig: Arc<Rig>) -> Self {
        Self::with_patience(rig, Patience::default())
    }

    /// With other times to wait, for tests.
    pub fn with_patience(rig: Arc<Rig>, patience: Patience) -> Self {
        let centering = last(&rig).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the last centring cannot be read");
            None
        });
        Self {
            tables: std::sync::OnceLock::new(),
            alignment: Arc::new(Mutex::new(polar::State::restore(&rig))),
            survey: Arc::new(Mutex::new(survey::State::restore(&rig))),
            rig,
            latest: Arc::new(Mutex::new(Latest {
                centering,
                end: None,
                verify: None,
            })),
            patience,
        }
    }

    /// The centring under way, or the last one.
    pub fn latest(&self) -> Option<Centering> {
        lock(&self.latest).centering.clone()
    }

    /// Ends the centring under way and stops the mount. Returns whether
    /// there was one.
    pub fn cancel(&self) -> bool {
        let latest = lock(&self.latest);
        if let Some(end) = &latest.end {
            end.cancel();
        }
        latest.end.is_some()
    }

    /// Only a confirmation of this exact measurement may request a new solve.
    pub fn verify(&self, started_at_ms: u64, looks: usize) -> Result<(), DeviceError> {
        let mut latest = lock(&self.latest);
        if !latest.centering.as_ref().is_some_and(|c| {
            c.started_at_ms == started_at_ms
                && c.looks.len() == looks
                && matches!(c.stage, CenteringStage::Rotating { manual: true, .. })
        }) {
            return rejected("Review the current rotation first");
        }
        latest
            .verify
            .take()
            .ok_or_else(|| DeviceError::Rejected("Already checking the angle".into()))?
            .send(())
            .map_err(|_| DeviceError::Rejected("Rotation ended".into()))
    }

    /// Starts and returns at once; the rig's bus carries its progress. Must
    /// be called inside a Tokio runtime.
    pub fn start(&self, request: CenteringRequest) -> Result<Centering, DeviceError> {
        Ok(self.begin(request, None)?.0)
    }

    /// Centres, and returns the report once it has ended, however it did.
    /// Refuses if someone has aborted the camera since its
    /// [`DeviceHandle::stops`] was `stops`.
    pub async fn center(
        &self,
        request: CenteringRequest,
        stops: u64,
    ) -> Result<Centering, DeviceError> {
        let ended = self.begin(request, Some(stops))?.1;
        ended
            .await
            .map_err(|e| DeviceError::Failed(format!("Centring crashed: {e}")))
    }

    /// Validate the target and its equipment before a parked wait.
    pub fn check_target(
        &self,
        request: &CenteringRequest,
    ) -> Result<(&DeviceHandle, &DeviceHandle), DeviceError> {
        let (id, on) = (&request.camera, &request.on);
        self.position_at(on, now_ms())?;
        let camera = self.rig.get(&id.0);
        let Some(camera) = camera.filter(|c| c.info().class == DeviceClass::Camera) else {
            return rejected(format!("The rig has no camera {id}"));
        };
        let Some(mount) = self.rig.behind(id, DeviceClass::Mount) else {
            return rejected(format!("{id} has no mount"));
        };
        if !(0.0..24.0).contains(&on.ra_hours) {
            return rejected("Right ascension goes from 0 to 24 hours");
        }
        if !(-90.0..=90.0).contains(&on.dec_degrees) {
            return rejected("Declination goes from −90° to 90°");
        }
        if !(on.seconds > 0.0 && on.seconds <= LONGEST) {
            return rejected(format!(
                "An exposure to centre with takes up to {LONGEST} s"
            ));
        }
        if !(on.tolerance_arcsec > 0.0 && on.tolerance_arcsec <= WIDEST) {
            return rejected("The tolerance must be more than 0, and at most a degree");
        }
        if let Some(filter) = &on.filter {
            self.rig.filter_slot(id, filter)?;
        }
        if let Some(angle) = on.angle {
            angle.check().map_err(DeviceError::Rejected)?;
            if let Some(rotator) = self.rig.behind(id, DeviceClass::Rotator) {
                rotation_state(rotator)?;
            }
        }
        Ok((camera, mount))
    }

    /// Whether the mount can be sent to this target now.
    pub fn check(
        &self,
        request: &CenteringRequest,
    ) -> Result<(&DeviceHandle, &DeviceHandle), DeviceError> {
        let (camera, mount) = self.check_target(request)?;
        let on = self.position_at(&request.on, now_ms())?;
        let now = mount_state(mount)?;
        if now.parked {
            return rejected("The mount is parked. Unpark it first");
        }
        if now.position_state == PositionState::Unknown {
            return rejected("The mount does not know where it points. Find its home first");
        }
        let (ra_hours, dec_degrees) = apparent((on.ra_hours * 15., on.dec_degrees), now_ms());
        mount.may(&DeviceCommand::Slew {
            ra_hours,
            dec_degrees,
        })?;
        Ok((camera, mount))
    }

    /// Starts. The task ends with it, and returns its report.
    fn begin(
        &self,
        request: CenteringRequest,
        stops: Option<u64>,
    ) -> Result<(Centering, JoinHandle<Centering>), DeviceError> {
        let mut request = request;
        request.on = self.position_at(&request.on, now_ms())?;
        let table = self.ephemeris(&request.on)?;
        let (camera, mount) = self.check(&request)?;
        if mount_state(mount)?.slewing {
            return rejected("The mount is slewing already");
        }
        let mut latest = lock(&self.latest);
        if latest.end.is_some() {
            return rejected("The rig is centring already");
        }
        let wheel = self.rig.behind(&request.camera, DeviceClass::FilterWheel);
        let mut devices = vec![mount.id().clone(), request.camera.clone()];
        devices.extend(wheel.map(|w| w.id().clone()));
        devices.extend(
            self.rig
                .behind(&request.camera, DeviceClass::Rotator)
                .map(|r| r.id().clone()),
        );
        let claim = Claim::take(self.rig.clone(), devices, NAME)?;
        // from here on, an abort ends the claim
        if stops.is_some_and(|stops| stops != camera.stops()) {
            return Err(DeviceError::Aborted(
                "It was stopped before the mount was sent anywhere".into(),
            ));
        }
        let centering = Centering {
            mount: mount.id().clone(),
            started_at_ms: now_ms(),
            stage: CenteringStage::Slewing {},
            looks: Vec::new(),
            request,
        };
        self.rig
            .record(JournalRecord::CenteringStarted {
                request: centering.request.clone(),
                mount: centering.mount.clone(),
            })
            .map_err(|e| {
                DeviceError::Failed(format!(
                    "The journal could not record the centring, so it was not started: {e}"
                ))
            })?;
        latest.end = Some(claim.end());
        latest.centering = Some(centering.clone());
        drop(latest);
        let work = Work {
            table,
            rig: self.rig.clone(),
            latest: self.latest.clone(),
            patience: self.patience,
            centering: centering.clone(),
            claim,
            moving: false,
        };
        work.publish();
        let task = tokio::spawn(work.go());
        // one that crashed lets its devices go, and must not seem to go on
        let (rig, latest, begun) = (self.rig.clone(), self.latest.clone(), centering.clone());
        let ended = tokio::spawn(async move {
            match task.await {
                Ok(ended) => ended,
                Err(e) => {
                    tracing::error!(error = %e, "centring crashed");
                    let known = lock(&latest).centering.clone();
                    let mut centering = known.unwrap_or(begun);
                    centering.stage = CenteringStage::Failed {
                        reason: "Centring crashed, and the mount may still be moving".into(),
                    };
                    finish(&rig, &latest, &centering);
                    centering
                }
            }
        });
        Ok((centering, ended))
    }
}

/// A connected mount's state.
/// A fresh stationary motor position, required before using a solved angle.
pub fn rotation_state(device: &DeviceHandle) -> Result<capture_types::RotatorState, DeviceError> {
    let snapshot = device.snapshot();
    match snapshot.state {
        Some(DeviceState::Rotator(r))
            if !r.moving
                && snapshot.connection == Connection::Connected
                && snapshot
                    .read_at
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(15)) =>
        {
            Ok(r)
        }
        _ => rejected("Check rotator connection and position"),
    }
}

/// Waits until the mount stands still. Fails if that is not near `at`,
/// by its own account.
async fn arrived(
    mount: &DeviceHandle,
    patience: Patience,
    at: (f64, f64),
) -> Result<(), DeviceError> {
    let Patience {
        settle,
        start,
        slew,
    } = patience;
    let sent = Instant::now();
    let mut still: Option<Instant> = None;
    loop {
        // as often as its owner may have news
        tokio::time::sleep(settle.min(Duration::from_millis(100))).await;
        let now = mount_state(mount)?;
        if now.slewing {
            still = None;
            if sent.elapsed() > slew {
                return Err(DeviceError::Failed(format!(
                    "The mount was still slewing after {:.0} minutes",
                    slew.as_secs_f64() / 60.0
                )));
            }
            continue;
        }
        let still = still.get_or_insert_with(Instant::now).elapsed();
        let place = |(ra, dec): (f64, f64)| (ra * 15.0, dec);
        let off = separation_arcsec(place((now.ra_hours, now.dec_degrees)), place(at));
        if off <= SHORT && still >= settle {
            return Ok(());
        }
        if off > SHORT && still >= start.max(settle) {
            return Err(DeviceError::Failed(format!(
                "The mount stopped {} short of the target. It may have reached a limit",
                angle(off)
            )));
        }
    }
}

fn mount_state(mount: &DeviceHandle) -> Result<MountState, DeviceError> {
    let now = mount.snapshot();
    match (now.connection, now.state) {
        (Connection::Connected, Some(DeviceState::Mount(state))) => Ok(state),
        (Connection::Faulted { reason }, _) => Err(DeviceError::Failed(format!(
            "The mount has a fault: {reason}"
        ))),
        _ => Err(DeviceError::Lost("The mount is not connected".into())),
    }
}

/// The last centring in the journal. One that the daemon did not live to
/// finish has failed.
fn last(rig: &Rig) -> Result<Option<Centering>, StoreError> {
    let started = rig.journal().last_of("centering_started")?;
    let finished = rig.journal().last_of("centering_finished")?;
    let Some(started) = started else {
        return Ok(None);
    };
    if let Some(finished) = finished.filter(|f| f.seq > started.seq)
        && let JournalRecord::CenteringFinished { centering } = finished.record
    {
        return Ok(Some(*centering));
    }
    let JournalRecord::CenteringStarted { request, mount } = started.record else {
        return Ok(None);
    };
    Ok(Some(Centering {
        request,
        mount,
        started_at_ms: started.at_ms,
        stage: CenteringStage::Failed {
            reason: "The daemon stopped before it was done".into(),
        },
        looks: Vec::new(),
    }))
}

/// Reports a centring that has ended.
fn finish(rig: &Rig, latest: &Mutex<Latest>, centering: &Centering) {
    let centering = Box::new(centering.clone());
    let record = JournalRecord::CenteringFinished {
        centering: centering.clone(),
    };
    if let Err(e) = rig.record(record) {
        tracing::error!(error = %e, "journal");
    }
    {
        let mut latest = lock(latest);
        latest.centering = Some(*centering.clone());
        latest.end = None;
        latest.verify = None;
    }
    rig.bus().publish(EventKind::Centering { centering });
}

/// A small angle, in words.
fn angle(arcsec: f64) -> String {
    match arcsec {
        a if a < 60.0 => format!("{a:.0}″"),
        a if a < 3600.0 => format!("{:.1}′", a / 60.0),
        a => format!("{:.1}°", a / 3600.0),
    }
}

/// A centring under way.
struct Work {
    table: Option<Arc<capture_astro::ephemeris::Ephemeris>>,
    rig: Arc<Rig>,
    latest: Arc<Mutex<Latest>>,
    patience: Patience,
    centering: Centering,
    claim: Claim,
    /// The mount was sent somewhere and is not known to have arrived.
    moving: bool,
}

impl Work {
    fn publish(&self) {
        lock(&self.latest).centering = Some(self.centering.clone());
        self.rig.bus().publish(EventKind::Centering {
            centering: Box::new(self.centering.clone()),
        });
    }

    fn stage(&mut self, stage: CenteringStage) {
        self.centering.stage = stage;
        self.publish();
    }

    async fn go(mut self) -> Centering {
        let began = Instant::now();
        let stage = match self.center().await {
            Ok(off_arcsec) => {
                self.rig.measured(
                    &self.centering.request.camera,
                    capture_types::TimedStep::Center,
                    began.elapsed(),
                );
                CenteringStage::Centered { off_arcsec }
            }
            Err(e) => self.give_up(e).await,
        };
        tracing::info!(?stage, looks = self.centering.looks.len(), "centring ended");
        self.centering.stage = stage;
        let Self {
            rig,
            latest,
            centering,
            claim,
            ..
        } = self;
        // whoever hears that it ended may command the devices
        drop(claim);
        finish(&rig, &latest, &centering);
        centering
    }

    /// Ends one that did not get there, with the mount at rest.
    async fn give_up(&mut self, why: DeviceError) -> CenteringStage {
        if self.moving
            && let Err(e) = self.claim.halt(&self.centering.mount).await
        {
            return CenteringStage::Failed {
                reason: format!("{why}. The mount may still be moving: {e}"),
            };
        }
        match self.claim.ending() {
            Ending::Stopped => CenteringStage::Stopped {},
            Ending::Cancelled => CenteringStage::Cancelled {},
            Ending::None => CenteringStage::Failed {
                reason: why.to_string(),
            },
        }
    }

    /// Returns how far off the target is, once that is little enough.
    /// Correct an angle in the *measured* sky frame. A mechanical zero
    /// need not be north. A fresh solve confirms both axes afterwards.
    async fn rotate(&mut self, measured: f64, by: f64) -> Result<(), DeviceError> {
        let camera = &self.centering.request.camera;
        let motor = self
            .rig
            .behind(camera, DeviceClass::Rotator)
            .map(|m| m.id().clone());
        let stage = CenteringStage::Rotating {
            measured,
            by,
            manual: motor.is_none(),
        };
        if let Some(id) = motor {
            let at = rotation_state(self.rig.get(&id.0).expect("configured rotator"))?;
            let degrees = at
                .travel
                .destination(at.degrees, by)
                .map_err(DeviceError::Rejected)?;
            self.stage(stage);
            self.claim
                .command(&id, DeviceCommand::Rotate { degrees })
                .await?;
        } else {
            // Before asking for a hand turn, invalidate calibration even
            // if the operator stops here instead of taking another solve.
            self.rig
                .record(JournalRecord::CameraTurned { by: Some(by) })
                .map_err(|e| DeviceError::Storage(e.to_string()))?;
            let (verify, resolved) = tokio::sync::oneshot::channel();
            lock(&self.latest).verify = Some(verify);
            self.stage(stage);
            self.claim
                .wait(tokio::time::timeout(Duration::from_secs(300), resolved))
                .await?
                .map_err(|_| DeviceError::Failed("Manual turn timed out".into()))?
                .map_err(|_| DeviceError::Aborted("Manual turn cancelled".into()))?;
        }
        Ok(())
    }

    async fn center(&mut self) -> Result<f64, DeviceError> {
        let on = self.centering.request.on.clone();
        if let Some(filter) = &on.filter {
            let (wheel, slot, there) = self
                .rig
                .filter_slot(&self.centering.request.camera, filter)?;
            if !there {
                let select = DeviceCommand::SelectFilter { slot };
                self.claim.command(wheel.id(), select).await?;
            }
        }
        let mut target = self.refresh_target()?;
        let mut aim = target;
        let mut before: Option<f64> = None;
        let mut turns = 0;
        for _ in 0..TRIES {
            aim = self.slew(aim, target).await?;
            let (seen, off) = loop {
                let plate = self.look().await?;
                target = self.refresh_target()?;
                let seen = (plate.ra_hours * 15., plate.dec_degrees);
                let off = separation_arcsec(seen, target);
                if off > on.tolerance_arcsec {
                    break (seen, off);
                }
                let Some(angle) = on.angle else {
                    return Ok(off);
                };
                let Some(by) = angle
                    .correction(plate.rotation_degrees)
                    .map_err(DeviceError::Failed)?
                else {
                    return Ok(off);
                };
                if turns >= 3 {
                    return Err(DeviceError::Failed(format!(
                        "Sky angle still off by {by:.2}°. Check rotator direction"
                    )));
                }
                self.rotate(plate.rotation_degrees, by).await?;
                turns += 1;
                before = None;
            };
            let error = separation_arcsec(seen, aim);
            if error > LOST {
                return Err(DeviceError::Failed(format!(
                    "The camera points {} from where the mount was sent, which is too far to \
                     correct. Check that the mount started from its home position, and its time \
                     and site",
                    angle(error)
                )));
            }
            if let Some(before) = before
                && off > WORSE * before
                && off > WORSE * on.tolerance_arcsec
            {
                return Err(DeviceError::Failed(format!(
                    "A correction took the target from {} off to {}. The mount does not go where \
                     it is sent",
                    angle(before),
                    angle(off)
                )));
            }
            before = Some(off);
            aim = corrected(aim, seen, target);
        }
        Err(DeviceError::Failed(format!(
            "The target was still {} off after {TRIES} tries. The mount may not follow so small \
             a correction; a wider tolerance may do",
            angle(before.unwrap_or_default())
        )))
    }

    fn mount(&self) -> &DeviceHandle {
        let mount = self.rig.get(&self.centering.mount.0);
        mount.expect("devices are never removed")
    }

    /// Sends the mount to a place, and waits until it stands still there
    /// and tracks.
    async fn slew(&mut self, aim: Place, previous: Place) -> Result<Place, DeviceError> {
        self.stage(CenteringStage::Slewing {});
        let id = self.centering.mount.clone();
        // ASCOM equatorial slews require tracking. Send it through the
        // claim so the current position and travel limits are checked too.
        let state = mount_state(self.mount())?;
        if !state.tracking && state.controls.is_some_and(|c| c.track_before_slew) {
            self.claim
                .command(&id, DeviceCommand::Tracking { enabled: true })
                .await?;
        }
        let aim = if self.table.is_some() {
            corrected(aim, previous, self.refresh_target()?)
        } else {
            aim
        };
        let (ra_hours, dec_degrees) = apparent(aim, now_ms());
        self.moving = true;
        let began = Instant::now();
        if let Err(failure) = self.claim.slew(&id, ra_hours, dec_degrees).await {
            self.moving = !failure.stopped;
            return Err(failure.error);
        }
        let there = arrived(self.mount(), self.patience, (ra_hours, dec_degrees));
        self.claim.wait(there).await??;
        self.moving = false;
        if !mount_state(self.mount())?.tracking {
            let track = DeviceCommand::Tracking { enabled: true };
            self.claim.command(&id, track).await?;
        }
        self.rig
            .measured(&id, capture_types::TimedStep::SlewSettle, began.elapsed());
        Ok(aim)
    }

    /// Finds where the camera points. A frame that cannot be solved is
    /// taken once more, for twice as long.
    async fn look(&mut self) -> Result<PlateSolution, DeviceError> {
        self.stage(CenteringStage::Looking {});
        let camera = self.centering.request.camera.clone();
        let first = self.centering.request.on.seconds;
        let mut why = String::new();
        for seconds in [first, 2.0 * first] {
            self.refresh_target()?;
            self.check_look(seconds)?;
            self.claim
                .command(&camera, DeviceCommand::look(seconds))
                .await?;
            let device = self.rig.get(&camera.0).expect("devices are never removed");
            let frame = match device.snapshot().state {
                Some(DeviceState::Camera(state)) => state.last_frame,
                _ => None,
            };
            let frame = frame.ok_or_else(|| DeviceError::Failed("The camera gave no frame".into()));
            let solved = tokio::time::timeout(SOLVED_WITHIN, device.solved(frame?.sequence));
            let solved = self.claim.wait(solved).await?;
            let solved = solved.unwrap_or_else(|_| Err("Solving it took too long".into()));
            let target = self.refresh_target()?;
            let result = match &solved {
                Ok(solution) => CenteringResult::Solved {
                    off_arcsec: separation_arcsec(
                        (solution.ra_hours * 15.0, solution.dec_degrees),
                        target,
                    ),
                    solution: solution.clone(),
                },
                Err(reason) => CenteringResult::Unsolved {
                    reason: reason.clone(),
                },
            };
            self.centering.looks.push(CenteringLook { seconds, result });
            self.publish();
            match solved {
                Ok(solution) => return Ok(solution),
                Err(reason) => why = reason,
            }
        }
        Err(DeviceError::Failed(format!(
            "Two frames could not be solved, so nobody knows where the camera points: {why}"
        )))
    }
}
