//! Attended three-point polar alignment. Only two RA slews, both at the
//! starting declination. There is no sync, unpark or automatic return.
mod axis;
use super::{LOST, Patience, Pointing, SOLVED_WITHIN, arrived, mount_state, rejected};
use axis::{Axis, Field};
use capture_astro::{apparent, horizontal_at_angle, hour_angle, local_sidereal, separation_arcsec};
use capture_device::{Claim, DeviceError, DeviceHandle, EndClaim, Ending, Rig, frame::now_ms};
use capture_types::{
    Connection, DeviceClass, DeviceCommand, DeviceState, EventKind, JournalRecord, MountState,
    PolarAlignment, PolarCommand, PolarRequest, PolarStage, PositionState,
};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const NAME: &str = "Polar alignment";
const MAX_TIME: Duration = Duration::from_secs(30 * 60);
type Site = (f64, f64);
type Result<T> = std::result::Result<T, DeviceError>;

#[derive(Default)]
pub(super) struct State {
    last: Option<PolarAlignment>,
    end: Option<EndClaim>,
    finish: bool,
}

impl State {
    pub(super) fn restore(rig: &Rig) -> Self {
        let mut state = Self::default();
        if let Ok(Some(entry)) = rig.journal().last_of("polar_alignment")
            && let JournalRecord::PolarAlignment { polar } = entry.record
        {
            let mut polar = *polar;
            if !polar.stage.ended() {
                polar.stage = PolarStage::Failed {
                    reason: "Daemon restarted. Check mount".into(),
                };
            }
            state.last = Some(polar);
        }
        state
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|p| p.into_inner())
}

fn record(rig: &Rig, polar: &PolarAlignment) -> Result<()> {
    rig.record(JournalRecord::PolarAlignment {
        polar: Box::new(polar.clone()),
    })
    .map(|_| ())
    .map_err(|e| DeviceError::Failed(format!("Cannot journal polar alignment. {e}")))
}

fn publish(rig: &Rig, polar: &PolarAlignment) {
    rig.bus().publish(EventKind::PolarAlignment {
        polar: Box::new(polar.clone()),
    });
}

impl Pointing {
    pub fn polar(&self) -> Option<PolarAlignment> {
        lock(&self.alignment).last.clone()
    }

    pub fn polar_command(&self, command: PolarCommand) -> Result<PolarAlignment> {
        let (id, finish) = match command {
            PolarCommand::Start { request } => return self.begin_polar(request),
            PolarCommand::Finish { started_at_ms } => (started_at_ms, true),
            PolarCommand::Stop { started_at_ms } => (started_at_ms, false),
        };
        let mut state = lock(&self.alignment);
        let Some(report) = state
            .last
            .clone()
            .filter(|r| r.started_at_ms == id && !r.stage.ended())
        else {
            return rejected("No matching alignment");
        };
        if finish && !matches!(report.stage, PolarStage::Adjusting {}) {
            return rejected("Wait for the third solve");
        }
        state.finish = finish;
        if let Some(end) = &state.end {
            end.cancel();
        }
        Ok(report)
    }

    fn begin_polar(&self, request: PolarRequest) -> Result<PolarAlignment> {
        if !(10.0..=40.).contains(&request.step_degrees.abs()) {
            return rejected("Use a 10–40° RA step");
        }
        if !(0.1..=30.).contains(&request.seconds) {
            return rejected("Use 0.1–30 s exposures");
        }
        let site = self
            .rig
            .site()
            .ok_or_else(|| DeviceError::Rejected("Set the site first".into()))?;
        if !site.0.is_finite() || !site.1.is_finite() || site.0.abs() > 89. {
            return rejected("Check site coordinates");
        }
        let camera = self
            .rig
            .get(&request.camera.0)
            .filter(|c| c.info().class == DeviceClass::Camera)
            .ok_or_else(|| DeviceError::Rejected("Select a camera".into()))?;
        if camera.snapshot().connection != Connection::Connected {
            return rejected("Connect the camera");
        }
        let mount = self
            .rig
            .behind(&request.camera, DeviceClass::Mount)
            .ok_or_else(|| DeviceError::Rejected("Connect a mount".into()))?;
        let mut state = lock(&self.alignment);
        if state.end.is_some() {
            return rejected("Alignment in progress");
        }
        let mut devices = vec![request.camera.clone()];
        devices.extend(
            self.rig
                .light_path(&request.camera)
                .iter()
                .map(|d| d.id().clone()),
        );
        let claim = Claim::take(self.rig.clone(), devices, NAME)?;
        let origin = tracking(mount)?;
        if origin.dec_degrees.abs() > 80. {
            return rejected("Point farther from the pole");
        }
        camera.may(&DeviceCommand::look(request.seconds))?;
        for step in [1., 2.] {
            let target = target(&origin, step * request.step_degrees);
            path(site, &origin, target)?;
            mount.may(&slew(target))?;
        }
        let report = PolarAlignment {
            request,
            mount: mount.id().clone(),
            started_at_ms: now_ms(),
            measured_at_ms: None,
            stage: PolarStage::Solving { point: 1 },
            solves: 0,
            before: None,
            current: None,
        };
        record(&self.rig, &report)?;
        *state = State {
            last: Some(report.clone()),
            end: Some(claim.end()),
            finish: false,
        };
        drop(state);
        publish(&self.rig, &report);
        let mut work = Work {
            rig: self.rig.clone(),
            shared: self.alignment.clone(),
            patience: self.patience,
            site,
            origin,
            claim,
            report: report.clone(),
            moving: false,
            began: Instant::now(),
        };
        let task = tokio::spawn(async move {
            let error = work.measure().await.unwrap_err();
            work.end(error).await;
        });
        let (rig, shared) = (self.rig.clone(), self.alignment.clone());
        let id = report.started_at_ms;
        tokio::spawn(async move {
            if task.await.is_err() {
                let mut state = lock(&shared);
                if let Some(r) = state
                    .last
                    .as_mut()
                    .filter(|r| r.started_at_ms == id && !r.stage.ended())
                {
                    r.stage = PolarStage::Failed {
                        reason: "Alignment interrupted. Check mount".into(),
                    };
                    let _ = record(&rig, r);
                    publish(&rig, r);
                    state.end = None;
                }
            }
        });
        Ok(report)
    }
}

pub(super) fn tracking(mount: &DeviceHandle) -> Result<MountState> {
    let m = mount_state(mount)?;
    if m.parked || !m.tracking || m.slewing {
        return rejected("Start tracking and wait for the mount");
    }
    if m.position_state == PositionState::Unknown
        || m.fault.is_some()
        || !(0.0..24.).contains(&m.ra_hours)
        || !(-90.0..=90.).contains(&m.dec_degrees)
    {
        return rejected("Verify the mount position");
    }
    Ok(m)
}

fn target(origin: &MountState, degrees: f64) -> (f64, f64) {
    (
        (origin.ra_hours + degrees / 15.).rem_euclid(24.),
        origin.dec_degrees,
    )
}

fn slew((ra_hours, dec_degrees): (f64, f64)) -> DeviceCommand {
    DeviceCommand::Slew {
        ra_hours,
        dec_degrees,
    }
}

/// Refuse a reversal of pier side and stay clear of the horizon. The rig's
/// own safety guard checks configured limits at admission and at dispatch.
fn path(site: Site, from: &MountState, to: (f64, f64)) -> Result<()> {
    let at = now_ms();
    let angle = |ra| match from.sidereal_zero_ms {
        Some(zero) => hour_angle(ra, zero, at),
        None => (local_sidereal(site.1, at) / 15. - ra + 12.).rem_euclid(24.) - 12.,
    };
    let (start, end) = (angle(from.ra_hours), angle(to.0));
    if start.signum() != end.signum() || start.abs().min(end.abs()) < 0.1 {
        return rejected("Stay on one side of the meridian");
    }
    for i in 0..=20 {
        let ha = start + (end - start) * f64::from(i) / 20.;
        let (_, alt) = horizontal_at_angle(site.0, ha, to.1);
        if !alt.is_finite() || alt < 10. {
            return rejected("Keep the field above 10°");
        }
    }
    Ok(())
}

struct Work {
    rig: Arc<Rig>,
    shared: Arc<Mutex<State>>,
    site: Site,
    origin: MountState,
    patience: Patience,
    report: PolarAlignment,
    moving: bool,
    claim: Claim,
    began: Instant,
}

impl Work {
    fn stage(&mut self, stage: PolarStage) {
        self.report.stage = stage;
        lock(&self.shared).last = Some(self.report.clone());
        publish(&self.rig, &self.report);
    }

    fn mount(&self) -> &DeviceHandle {
        self.rig.get(&self.report.mount.0).expect("claimed mount")
    }

    fn position(&self, at: (f64, f64)) -> Result<MountState> {
        if self.began.elapsed() > MAX_TIME {
            return rejected("Alignment timed out");
        }
        let current = tracking(self.mount())?;
        if current.pier_side != self.origin.pier_side
            || separation_arcsec(
                (current.ra_hours * 15., current.dec_degrees),
                (at.0 * 15., at.1),
            ) > super::SHORT
        {
            return rejected("Mount moved. Check pier side and position");
        }
        path(self.site, &current, at)?;
        Ok(current)
    }

    async fn measure(&mut self) -> Result<std::convert::Infallible> {
        let step = self.report.request.step_degrees;
        let at = |i| target(&self.origin, step * i);
        let points = [at(0.), at(1.), at(2.)];
        let mut fields = Vec::with_capacity(3);
        for (i, &position) in points.iter().enumerate() {
            let point = (i + 1) as u8;
            if i != 0 {
                let current = self.position(points[i - 1])?;
                path(self.site, &current, position)?;
                self.stage(PolarStage::Slewing { point });
                self.moving = true;
                self.claim
                    .command(&self.report.mount, slew(position))
                    .await?;
                self.claim
                    .wait(arrived(self.mount(), self.patience, position))
                    .await??;
                self.moving = false;
            }
            self.stage(PolarStage::Solving { point });
            fields.push(self.solve(position).await?);
        }
        let fields = [fields[0], fields[1], fields[2]];
        let axis = Axis::fit(fields, self.site.0, step).map_err(DeviceError::Failed)?;
        let before = axis.adjustment(fields[2]).map_err(DeviceError::Failed)?;
        self.report.before = Some(before.clone());
        self.report.current = Some(before);
        self.stage(PolarStage::Adjusting {});
        record(&self.rig, &self.report)?;
        loop {
            self.claim
                .wait(tokio::time::sleep(Duration::from_millis(500)))
                .await?;
            let field = self.solve(points[2]).await?;
            let adjustment = axis.adjustment(field).map_err(DeviceError::Failed)?;
            self.report.current = Some(adjustment);
            self.stage(PolarStage::Adjusting {});
        }
    }

    async fn solve(&mut self, at: (f64, f64)) -> Result<Field> {
        self.position(at)?;
        let request = &self.report.request;
        let camera = self.rig.get(&request.camera.0).expect("claimed camera");
        self.claim
            .command(&request.camera, DeviceCommand::look(request.seconds))
            .await?;
        let frame = match camera.snapshot().state {
            Some(DeviceState::Camera(camera)) => camera.last_frame,
            _ => None,
        }
        .ok_or_else(|| DeviceError::Failed("No alignment frame".into()))?;
        if frame.mount_moved {
            return rejected("Mount moved during solve");
        }
        let midpoint = frame
            .started_at_ms
            .saturating_add((frame.exposure_seconds * 500.).round() as u64);
        let wait = tokio::time::timeout(SOLVED_WITHIN, camera.solved(frame.sequence));
        let solved = self
            .claim
            .wait(wait)
            .await?
            .map_err(|_| DeviceError::Failed("Solve timed out".into()))?
            .map_err(DeviceError::Failed)?;
        self.position(at)?;
        let (ra, dec) = apparent((solved.ra_hours * 15., solved.dec_degrees), midpoint);
        if separation_arcsec((ra * 15., dec), (at.0 * 15., at.1)) > LOST {
            return rejected("Solve disagrees with mount. Check pointing");
        }
        let field = Field::from_solve(self.site, midpoint, &solved).map_err(DeviceError::Failed)?;
        self.report.measured_at_ms = Some(midpoint);
        self.report.solves += 1;
        Ok(field)
    }

    async fn end(mut self, error: DeviceError) {
        let failed = if self.moving {
            self.claim.halt(&self.report.mount).await.err()
        } else {
            None
        };
        let ending = self.claim.ending();
        drop(self.claim);
        let mut state = lock(&self.shared);
        self.report.stage = if let Some(e) = failed {
            PolarStage::Failed {
                reason: format!("Check mount motion. {e}"),
            }
        } else {
            match ending {
                Ending::Cancelled if state.finish && self.report.current.is_some() => {
                    PolarStage::Done {}
                }
                Ending::Stopped | Ending::Cancelled => PolarStage::Stopped {},
                Ending::None => PolarStage::Failed {
                    reason: error.to_string(),
                },
            }
        };
        if let Err(e) = record(&self.rig, &self.report) {
            self.report.stage = PolarStage::Failed {
                reason: e.to_string(),
            };
        }
        state.end = None;
        state.last = Some(self.report.clone());
        publish(&self.rig, &self.report);
    }
}
