//! Validate local sequences without taking a turn or starting operations.
use crate::{ExposureRuns, Runs, limits, lock, needs_the_sky, rejected};
use capture_device::DeviceError;
use capture_types::{
    Connection, DeviceClass, DeviceCommand, ExposureRequest, ImageType, RunCheck, RunClaim,
    RunDeadline, RunUse, SafetyVerdict,
};

#[derive(Default)]
pub(super) struct Checks {
    errors: Vec<DeviceError>,
    deadline: Option<RunDeadline>,
    safety: Option<SafetyVerdict>,
}

impl Checks {
    fn collect(&mut self, result: Result<(), DeviceError>) {
        if let Err(error) = result {
            self.errors.push(error);
        }
    }

    pub(super) fn accept(self) -> Result<Option<RunDeadline>, DeviceError> {
        match self.errors.into_iter().next() {
            Some(e) => Err(e),
            None => Ok(self.deadline),
        }
    }
}

impl ExposureRuns {
    pub(super) fn run_checks(&self, request: &ExposureRequest) -> Checks {
        let mut checks = Checks::default();
        checks.collect(self.check_available(&request.camera, request.guide.as_ref()));
        if needs_the_sky(request)
            && let Some(active) = self.guider.latest().filter(|g| !g.stage.ended())
            && self.rig.uses(&request.camera, &active.mount)
            && (active.motion.is_some() || request.guide.as_ref().is_some_and(|g| g.follow_target))
        {
            checks
                .errors
                .push(rejected("Stop guiding before changing targets"));
        }
        checks.collect(self.rig.storage_clear(&request.camera));
        checks.collect(self.check_settings(request, false));
        checks.collect(self.local_routines(request));
        if needs_the_sky(request) {
            let verdict = self.safety.verdict();
            if let SafetyVerdict::Unsafe { reason } = &verdict {
                checks
                    .errors
                    .push(rejected(format!("It is not safe. {reason}")));
            }
            checks.safety = Some(verdict);
        }
        if let Some(camera) = self.rig.get(&request.camera.0)
            && camera.info().class == DeviceClass::Camera
            && camera.snapshot().connection != Connection::Connected
        {
            checks
                .errors
                .push(DeviceError::Lost(format!("Connect {}", request.camera)));
        }
        checks
    }

    pub(super) fn start_checks(&self, request: &ExposureRequest, runs: &Runs, now: u64) -> Checks {
        let mut checks = self.run_checks(request);
        // Limit calculations expect valid coordinates, duration and site.
        if checks.errors.is_empty() {
            match limits::resolve(&self.rig, &self.pointing, request, now) {
                Ok(deadline) => checks.deadline = deadline,
                Err(error) => checks.errors.push(error),
            }
        }
        let camera = &request.camera;
        if let Some(device) = self.rig.get(&camera.0)
            && let Some(step) = request.steps.first()
        {
            checks.collect(device.panel_ready(step));
        }
        checks.collect(self.check_automation());
        checks.collect(self.not_lent(camera));
        checks.collect(self.check_camera_loops(request));
        if runs.get(camera).is_some_and(|k| !k.run.stage.ended()) {
            checks.errors.push(rejected(format!(
                "{camera} already has a run. End that one first"
            )));
        }
        checks
    }

    /// Preview a run without saving, claiming, issuing commands or changing
    /// the active run. A check never grants permission for a later start.
    pub fn preview(&self, request: ExposureRequest) -> RunCheck {
        let checked_at_ms = (self.clock)();
        let checks = self.start_checks(&request, &lock(&self.runs), checked_at_ms);
        let mut warnings = Vec::new();
        let mut blockers = Vec::new();
        for error in checks.errors {
            let reason = error.to_string();
            if !blockers.contains(&reason) {
                blockers.push(reason);
            }
        }
        let (min_seconds, max_seconds) = duration(&request);
        if let Some(limit) = &checks.deadline {
            let left = limit.at_ms.saturating_sub(checked_at_ms) as f64 / 1000.;
            if request.steps.first().is_some_and(|s| s.seconds > left) {
                warnings.push(format!("{} before first frame can finish", limit.reason));
            } else if min_seconds > left {
                warnings.push(format!("{} before all frames fit", limit.reason));
            }
        }
        if matches!(checks.safety, Some(SafetyVerdict::Unwatched {})) {
            warnings.push("Unmonitored. Stay at the rig".into());
        }
        // A dispatch guard can depend on the mount's current position. A
        // slew changes it, so check the current position only without a target.
        if request.center_on.is_none()
            && blockers.is_empty()
            && let Some(light) = request
                .steps
                .iter()
                .find(|s| s.image_type == ImageType::Light)
            && let Some(camera) = self.rig.get(&request.camera.0)
            && let Err(error) = camera.may(&DeviceCommand::look(light.seconds))
        {
            warnings.push(error.to_string());
        }
        let claims = self.claims(&request);
        for claim in &claims {
            if !claim.connected && claim.device != request.camera {
                warnings.push(format!("{} disconnected", claim.device));
            }
        }
        RunCheck {
            checked_at_ms,
            frames: request.frames(),
            request,
            min_seconds,
            max_seconds,
            claims,
            blockers,
            warnings,
            deadline: checks.deadline,
            safety: checks.safety,
        }
    }

    fn claims(&self, request: &ExposureRequest) -> Vec<RunClaim> {
        use DeviceClass::{FilterWheel, Focuser, Mount, Rotator};
        use RunUse::*;
        let path = self.rig.light_path(&request.camera);
        let light = request
            .steps
            .iter()
            .any(|s| s.image_type == ImageType::Light);
        let flat = request.steps.iter().any(|s| s.auto_flat.is_some());
        let focus = light
            && (self
                .focus
                .triggers()
                .iter()
                .any(|t| t.request.camera == request.camera && t.any())
                || self
                    .focus
                    .offsets()
                    .iter()
                    .any(|o| o.request.camera == request.camera && o.enabled)
                || request.flip.as_ref().is_some_and(|f| f.refocus));
        let guide = request.guide.as_ref().filter(|_| light);
        let mut claims = Vec::new();
        for device in self.rig.devices() {
            let class = device.info().class;
            let mut uses = Vec::new();
            let main = device.id() == &request.camera;
            let through = path.iter().any(|d| d.id() == device.id());
            if main {
                uses.push(Expose);
            }
            if light
                && request.center_on.is_some()
                && (main || through && matches!(class, Mount | FilterWheel | Rotator))
            {
                uses.push(Center);
            }
            if light
                && request.mount_dither.is_some()
                && let Some(mount) = self.rig.behind(&request.camera, Mount)
                && (device.id() == mount.id()
                    || class == DeviceClass::Camera
                        && self
                            .rig
                            .light_path(device.id())
                            .iter()
                            .any(|m| m.id() == mount.id()))
            {
                uses.push(RunUse::Dither);
            }
            if light && request.flip.is_some() && through && class == Mount {
                uses.push(Flip);
            }
            if through && class == FilterWheel && request.steps.iter().any(|s| s.filter.is_some()) {
                uses.push(Filter);
            }
            if let Some(g) = guide {
                if device.id() == &g.settings.camera || class == Rotator {
                    uses.push(Guide);
                }
                if through && class == Mount {
                    uses.push(Pulse);
                }
            }
            if focus && (main || through && matches!(class, Focuser | FilterWheel)) {
                uses.push(Focus);
            }
            if flat && (main || through && matches!(class, Rotator | FilterWheel)) {
                uses.push(Flat);
            }
            if through && uses.is_empty() {
                uses.push(Path);
            }
            if !uses.is_empty() {
                let state = device.snapshot();
                claims.push(RunClaim {
                    device: device.id().clone(),
                    class,
                    uses,
                    connected: state.connection == Connection::Connected,
                    busy: device.busy() || state.held_by.is_some(),
                    held_by: state.held_by,
                });
            }
        }
        claims
    }
}

fn duration(request: &ExposureRequest) -> (f64, f64) {
    let mut min = 0.;
    let mut max = 0.;
    for step in &request.steps {
        let frames = f64::from(request.rounds) * f64::from(step.count);
        let (lo, hi) = step.auto_flat.map_or((step.seconds, step.seconds), |flat| {
            (flat.min_seconds, flat.max_seconds)
        });
        min += frames * lo;
        max += frames * hi;
    }
    // Keep the report serializable even for an out-of-range proposal.
    if (0.0..=max).contains(&min) && max.is_finite() {
        (min, max)
    } else {
        (0., 0.)
    }
}
