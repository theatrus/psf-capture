use super::{
    Grid, MAX_TIME, Pointing, PointingSurvey, Position, Result, State, SurveyStage, check_position,
    current, fit, grid, location, lock, now_ms, publish, record, rejected,
};
use crate::{Patience, arrived};
use capture_astro::{apparent, hour_angle};
use capture_device::{Claim, DeviceError, DeviceHandle, Ending, Rig};
use capture_types::{
    Connection, DeviceCommand, DeviceState, FrameSummary, PositionState, SurveyReference,
    SurveySample,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Survey {
    rig: Arc<Rig>,
    shared: Arc<Mutex<State>>,
    patience: Patience,
    grid: Grid,
    report: PointingSurvey,
    claim: Claim,
    moving: bool,
}

pub(super) fn start(
    pointing: &Pointing,
    claim: Claim,
    grid: Grid,
    from: Position,
    report: PointingSurvey,
) {
    let rig = pointing.rig.clone();
    let shared = pointing.survey.clone();
    let id = report.id.clone();
    let end = claim.end();
    let mut work = Survey {
        rig: rig.clone(),
        shared: shared.clone(),
        patience: pointing.patience,
        grid,
        report,
        claim,
        moving: false,
    };
    let task = tokio::spawn(async move {
        // Cancel through Claim. Dropping a command future alone can leave
        // the owner executing it beyond the survey's lease.
        let (result, expired) = {
            let run = work.measure(from);
            tokio::pin!(run);
            match tokio::time::timeout(MAX_TIME, &mut run).await {
                Ok(result) => (result, false),
                Err(_) => {
                    end.cancel();
                    (run.await, true)
                }
            }
        };
        work.finish(result, expired).await;
    });
    tokio::spawn(async move {
        if task.await.is_err() {
            let mut state = lock(&shared);
            if let Some(r) = state
                .last
                .as_mut()
                .filter(|r| r.id == id && r.stage.active())
            {
                r.stage = SurveyStage::Failed {
                    reason: "Survey interrupted. Check mount".into(),
                };
                r.ended_at_ms = Some(now_ms());
                let _ = record(&rig, r);
                publish(&rig, r);
                state.end = None;
            }
        }
    });
}

fn frame(camera: &DeviceHandle) -> Option<FrameSummary> {
    match camera.snapshot().state {
        Some(DeviceState::Camera(c)) => c.last_frame,
        _ => None,
    }
}

impl Survey {
    fn stage(&mut self, stage: SurveyStage) -> Result<()> {
        self.report.stage = stage;
        // Persist this field and the latest route before moving or exposing.
        // Recovery keeps what was measured and never repeats the command.
        record(&self.rig, &self.report)?;
        lock(&self.shared).last = Some(self.report.clone());
        publish(&self.rig, &self.report);
        Ok(())
    }

    fn mount(&self) -> &DeviceHandle {
        self.rig.get(&self.report.mount.0).expect("claimed mount")
    }

    fn position(&self, expected: Position) -> Result<Position> {
        let at = current(self.mount())?;
        if self.rig.site() != Some(self.grid.site) {
            return rejected("Site changed. Preview again");
        }
        let now = now_ms();
        self.grid.same_side(&at, now)?;
        grid::dark(
            self.grid.site,
            now,
            now + (self.report.request.seconds * 1000.).ceil() as u64,
        )?;
        let here = location(&at);
        check_position(here, expected)?;
        self.grid.path(self.mount(), here, here, now)?;
        Ok(here)
    }

    async fn measure(&mut self, mut from: Position) -> Result<()> {
        let mut missed = 0;
        for i in 0..self.report.points.len() {
            let point = &self.report.points[i];
            if point.blocked.is_some() {
                continue;
            }
            let to = grid::target(point);
            let point = (i + 1) as u8;
            let here = self.position(from)?;
            self.report.points[i].path = Some(self.grid.path(self.mount(), here, to, now_ms())?);
            self.stage(SurveyStage::Slewing { point })?;
            self.moving = true;
            self.claim
                .command(&self.report.mount, grid::slew(to))
                .await?;
            self.claim
                .wait(arrived(self.mount(), self.patience, to))
                .await??;
            self.moving = false;
            self.position(to)?;
            self.stage(SurveyStage::Solving { point })?;
            match self.solve(to).await? {
                Ok(s) => {
                    self.report.points[i].sample = Some(s);
                    missed = 0;
                }
                Err(reason) => {
                    self.report.points[i].problem = Some(reason);
                    missed += 1;
                }
            }
            self.report.stats = fit::stats(&self.report.points);
            record(&self.rig, &self.report)?;
            if missed >= 2 {
                return rejected("Two failed solves. Check camera and sky");
            }
            from = to;
        }
        if self.report.stats.is_none() {
            return rejected("No usable solves");
        }
        Ok(())
    }

    async fn solve(&self, at: Position) -> Result<std::result::Result<SurveySample, String>> {
        let request = &self.report.request;
        let camera = self.rig.get(&request.camera.0).expect("claimed camera");
        // Read position and its time from the same observation. The grid
        // target can differ from the position reported after arrival.
        let s = self.mount().snapshot();
        let (Some(DeviceState::Mount(m)), Some(observed)) = (s.state, s.read_at) else {
            return rejected("Wait for a mount reading");
        };
        let now = now_ms();
        let age = observed.elapsed();
        if s.connection != Connection::Connected
            || s.motion_blocked
            || s.running.is_some()
            || age > Duration::from_secs(15)
            || m.fault.is_some()
            || m.parked
            || !m.tracking
            || m.slewing
            || m.position_state == PositionState::Unknown
        {
            return rejected("Check mount tracking");
        }
        if self.report.equipment.as_ref()
            != Some(&super::equipment(&self.rig, request, self.mount(), &m)?)
        {
            return rejected("Equipment changed. Check mount and camera");
        }
        self.grid.same_side(&m, now)?;
        check_position(location(&m), at)?;
        let observed_ms = now.saturating_sub(age.as_millis() as u64);
        let before = frame(camera).map(|f| f.sequence);
        self.claim
            .command(&request.camera, DeviceCommand::look(request.seconds))
            .await?;
        let frame = frame(camera)
            .filter(|f| Some(f.sequence) != before)
            .ok_or_else(|| DeviceError::Failed("Missing survey frame".into()))?;
        if frame.mount_moved {
            return rejected("Mount moved during exposure");
        }
        let midpoint = frame
            .started_at_ms
            .saturating_add((frame.exposure_seconds * 500.).round() as u64);
        let wait = tokio::time::timeout(Duration::from_secs(90), camera.solved(frame.sequence));
        let solved = self
            .claim
            .wait(wait)
            .await?
            .map_err(|_| DeviceError::Failed("Solve timed out".into()))?;
        self.position(at)?;
        let solved = match solved {
            Ok(s) => s,
            Err(why) => return Ok(Err(why)),
        };
        if !(0.0..24.).contains(&solved.ra_hours)
            || !(-90.0..=90.).contains(&solved.dec_degrees)
            || solved.matched_stars < 8
            || !solved.scale_arcsec.is_finite()
            || solved.scale_arcsec <= 0.
            || !solved.rotation_degrees.is_finite()
            || !(0.0..=solved.scale_arcsec * 2.).contains(&solved.rms_arcsec)
        {
            return Ok(Err("Weak solve".into()));
        }
        let ha = hour_angle(at.0, self.grid.zero, midpoint);
        let (apparent_ra_hours, apparent_dec_degrees) =
            apparent((solved.ra_hours * 15., solved.dec_degrees), midpoint);
        let mut sample = fit::sample(at, frame.sequence, midpoint, ha, solved);
        sample.reference = Some(SurveyReference {
            started_ms: frame.started_at_ms,
            exposure_seconds: frame.exposure_seconds,
            observed_ms,
            mount_ra_hours: m.ra_hours,
            mount_dec_degrees: m.dec_degrees,
            position: m.position_state,
            pier_side: m.pier_side,
            sidereal_hours: (at.0 + ha).rem_euclid(24.) % 24.,
            apparent_ra_hours,
            apparent_dec_degrees,
        });
        if !sample.separation_arcsec.is_finite() || sample.separation_arcsec > 2. * 3600. {
            return rejected("Solve disagrees with mount. Verify pointing");
        }
        Ok(Ok(sample))
    }

    async fn finish(mut self, result: Result<()>, expired: bool) {
        let failed = if self.moving {
            self.claim.halt(&self.report.mount).await.err()
        } else {
            None
        };
        let ending = self.claim.ending();
        drop(self.claim);
        let mut state = lock(&self.shared);
        self.report.stage = if let Some(e) = failed {
            SurveyStage::Failed {
                reason: format!("Check mount motion. {e}"),
            }
        } else if expired {
            SurveyStage::Failed {
                reason: "Survey timed out. Check mount".into(),
            }
        } else {
            match result {
                Err(e @ (DeviceError::Uncertain(_) | DeviceError::Lost(_))) => {
                    SurveyStage::Failed {
                        reason: e.to_string(),
                    }
                }
                _ if ending != Ending::None => SurveyStage::Stopped {},
                Ok(()) => SurveyStage::Done {},
                Err(e) => SurveyStage::Failed {
                    reason: e.to_string(),
                },
            }
        };
        if let SurveyStage::Failed { reason } = &self.report.stage
            && let Some(point) = self
                .report
                .points
                .iter_mut()
                .find(|p| p.path.is_some() && p.sample.is_none() && p.problem.is_none())
        {
            point.problem = Some(reason.clone());
        }
        self.report.ended_at_ms = Some(now_ms());
        if matches!(self.report.stage, SurveyStage::Done {}) {
            self.report.review = Some(crate::check_model(&self.report, &[]));
        }
        if let Err(e) = record(&self.rig, &self.report) {
            self.report.stage = SurveyStage::Failed {
                reason: e.to_string(),
            };
        }
        state.end = None;
        state.last = Some(self.report.clone());
        publish(&self.rig, &self.report);
    }
}
