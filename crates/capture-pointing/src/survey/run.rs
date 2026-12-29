use super::{
    Grid, MAX_TIME, Pointing, PointingSurvey, Position, Result, State, SurveyStage, check_position,
    current, fit, grid, location, lock, now_ms, publish, record, rejected,
};
use crate::{Patience, arrived};
use capture_astro::hour_angle;
use capture_device::{Claim, DeviceError, DeviceHandle, Ending, Rig};
use capture_types::{DeviceCommand, DeviceState, FrameSummary, SurveySample};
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
    fn stage(&mut self, stage: SurveyStage) {
        self.report.stage = stage;
        lock(&self.shared).last = Some(self.report.clone());
        publish(&self.rig, &self.report);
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
            self.grid.path(self.mount(), here, to, now_ms())?;
            self.stage(SurveyStage::Slewing { point });
            self.moving = true;
            self.claim
                .command(&self.report.mount, grid::slew(to))
                .await?;
            self.claim
                .wait(arrived(self.mount(), self.patience, to))
                .await??;
            self.moving = false;
            self.position(to)?;
            self.stage(SurveyStage::Solving { point });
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
        let sample = fit::sample(at, frame.sequence, midpoint, ha, solved);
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
        self.report.ended_at_ms = Some(now_ms());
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
