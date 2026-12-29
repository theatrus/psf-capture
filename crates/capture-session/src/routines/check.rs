//! One owner for a duty, both when editing and on admission.
use super::*;
use capture_types::{AutofocusTriggers, DirectorSettings, RunCooling};
use std::collections::BTreeSet;

#[derive(Default)]
struct Duties<'a> {
    focus: Option<&'a str>,
    dither: Option<&'a str>,
    cooling: Option<&'a str>,
}

fn owner<'a>(name: &'a str, duty: &str, assigned: &mut Option<&'a str>) -> Result<(), DeviceError> {
    if let Some(earlier) = assigned.replace(name) {
        return Err(rejected(format!("{duty} already belongs to {earlier}")));
    }
    Ok(())
}

fn label(s: &str, max: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= max && !s.chars().any(char::is_control)
}

impl ExposureRuns {
    pub(super) fn validate_routines(&self, book: &RoutineBook) -> Result<(), DeviceError> {
        if book.routines.len() > 32 {
            return Err(rejected("Use up to 32 routines"));
        }
        let mut names = BTreeSet::new();
        let mut bindings = BTreeSet::new();
        let mut duties = BTreeMap::<DeviceId, Duties>::new();
        for r in &book.routines {
            self.validate_list(r)?;
            if !names.insert(r.name.to_lowercase()) {
                return Err(rejected(format!("Duplicate routine {}", r.name)));
            }
            for &h in &r.hooks {
                if !bindings.insert((&r.camera, h)) {
                    return Err(rejected(format!(
                        "{} already has a routine at {h:?}",
                        r.camera
                    )));
                }
                let d = duties.entry(r.camera.clone()).or_default();
                for s in &r.steps {
                    match s {
                        Step::Autofocus { .. } => owner(&r.name, "Autofocus", &mut d.focus)?,
                        Step::Dither { .. } => owner(&r.name, "Dither", &mut d.dither)?,
                        Step::Cool { .. } => owner(&r.name, "Cooling", &mut d.cooling)?,
                        _ => (),
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn validate_list(&self, r: &Routine) -> Result<(), DeviceError> {
        use Hook::*;
        if !label(&r.name, 64) {
            return Err(rejected("Use a short routine name"));
        }
        if !(1..=16).contains(&r.steps.len()) {
            return Err(rejected("Use 1–16 steps"));
        }
        let Some(d) = self
            .rig
            .get(&r.camera.0)
            .filter(|d| d.info().class == DeviceClass::Camera)
        else {
            return Err(rejected(format!("Unknown camera {}", r.camera)));
        };
        let mut wait = 0;
        let mut manual = Duties::default();
        for step in &r.steps {
            // Unsafe hooks never move equipment or wait for it. They only
            // inspect the state left by the supervisor.
            if r.hooks.iter().any(|h| matches!(h, Unsafe | Safe))
                && !matches!(
                    step,
                    Step::Snapshot {}
                        | Step::CheckDevice { .. }
                        | Step::Note { .. }
                        | Step::CheckTracking {}
                )
            {
                return Err(rejected("Safety hooks only check or record"));
            }
            match step {
                Step::Note { text } if !label(text, 160) => {
                    return Err(rejected("Use a short note"));
                }
                Step::CheckDevice { device } if self.rig.get(&device.0).is_none() => {
                    return Err(rejected(format!("Unknown device {device}")));
                }
                Step::CheckTracking {} if self.rig.behind(d.id(), DeviceClass::Mount).is_none() => {
                    return Err(rejected("No mount on this camera"));
                }
                Step::Wait { seconds } => {
                    if !(1..=300).contains(seconds) {
                        return Err(rejected("Wait 1–300 seconds"));
                    }
                    wait += seconds;
                    if wait > 300 {
                        return Err(rejected("Wait up to 300 seconds total"));
                    }
                }
                Step::Cool { policy } => {
                    owner(&r.name, "Cooling", &mut manual.cooling)?;
                    if r.hooks.iter().any(|h| *h != SessionStart) {
                        return Err(rejected("Cool at session start or by hand"));
                    }
                    self.check_cooling(&r.camera, Some(*policy))?;
                }
                Step::Autofocus { request } => {
                    owner(&r.name, "Autofocus", &mut manual.focus)?;
                    if request.camera != r.camera {
                        return Err(rejected("Use the routine camera for AF"));
                    }
                    if r.hooks
                        .iter()
                        .any(|h| !matches!(h, AfterNewTarget | AfterEachExposure | SessionStart))
                    {
                        return Err(rejected(
                            "Focus at start, after a new target or after each light",
                        ));
                    }
                    self.validate_focus(request)?;
                    if !r.hooks.is_empty()
                        && self
                            .focus
                            .triggers()
                            .iter()
                            .any(|t| t.request.camera == r.camera && t.any())
                    {
                        return Err(rejected("Turn off refocus triggers first"));
                    }
                }
                Step::Dither { pixels } => {
                    owner(&r.name, "Dither", &mut manual.dither)?;
                    if r.hooks.iter().any(|h| *h != AfterEachExposure) {
                        return Err(rejected("Dither after each light or by hand"));
                    }
                    Guider::check_dither(*pixels)?;
                }
                _ => (),
            }
        }
        Ok(())
    }

    /// Serialize this with book edits so concurrent requests cannot enable
    /// two autofocus owners between validation and save.
    pub fn set_routine_safe_triggers(
        &self,
        triggers: AutofocusTriggers,
    ) -> Result<Vec<AutofocusTriggers>, DeviceError> {
        let state = self.routines.lock();
        if triggers.any()
            && assigned(&state.book, &triggers.request.camera)
                .focus
                .is_some()
        {
            return Err(rejected("Remove routine autofocus first"));
        }
        self.focus.set_triggers(triggers)
    }

    pub(crate) fn local_routines(&self, request: &ExposureRequest) -> Result<(), DeviceError> {
        let book = self.routines.available(&request.camera)?;
        let lights = request
            .steps
            .iter()
            .any(|s| s.image_type == ImageType::Light);
        self.compatible(
            &book,
            &request.camera,
            Policy {
                guide: request.guide.as_ref(),
                flip: request.flip.as_ref(),
                cooling: request.cooling,
                mount_dither: request.mount_dither.is_some(),
                lights,
                managed: false,
            },
        )
    }

    pub fn check_plan_routines(
        &self,
        camera: &DeviceId,
        settings: &DirectorSettings,
    ) -> Result<(), DeviceError> {
        self.compatible(
            &self.routines.available(camera)?,
            camera,
            Policy::plan(settings),
        )
    }

    fn compatible(
        &self,
        book: &RoutineBook,
        camera: &DeviceId,
        policy: Policy<'_>,
    ) -> Result<(), DeviceError> {
        for r in book
            .routines
            .iter()
            .filter(|r| &r.camera == camera && r.hooks.iter().any(|h| policy.managed || h.local()))
        {
            self.validate_list(r)?;
            for step in &r.steps {
                match step {
                    Step::Autofocus { .. } if !policy.lights => {
                        return Err(rejected("Routine autofocus needs lights"));
                    }
                    Step::Autofocus { .. } if policy.flip.is_some_and(|f| f.refocus) => {
                        return Err(rejected("Choose routine AF or refocus after flip"));
                    }
                    Step::Cool { .. } if policy.cooling.is_some() => {
                        return Err(rejected("Choose routine or run cooling"));
                    }
                    Step::Dither { .. }
                        if policy.mount_dither
                            || policy.guide.is_some_and(|g| g.dither.is_some()) =>
                    {
                        return Err(rejected("Choose routine or run dither"));
                    }
                    Step::Dither { .. } if policy.guide.is_none() || !policy.lights => {
                        return Err(rejected("Routine dither needs guided lights"));
                    }
                    _ => (),
                }
            }
        }
        Ok(())
    }
}

struct Policy<'a> {
    guide: Option<&'a RunGuiding>,
    flip: Option<&'a MeridianFlip>,
    cooling: Option<RunCooling>,
    mount_dither: bool,
    lights: bool,
    managed: bool,
}

impl<'a> Policy<'a> {
    fn plan(s: &'a DirectorSettings) -> Self {
        Self {
            guide: s.guide.as_ref(),
            flip: s.flip.as_ref(),
            cooling: s.cooling,
            mount_dither: s.mount_dither.is_some(),
            lights: true,
            managed: true,
        }
    }
}

fn assigned<'a>(book: &'a RoutineBook, camera: &DeviceId) -> Duties<'a> {
    let mut d = Duties::default();
    for r in book
        .routines
        .iter()
        .filter(|r| &r.camera == camera && !r.hooks.is_empty())
    {
        for s in &r.steps {
            match s {
                Step::Autofocus { .. } => d.focus = Some(&r.name),
                Step::Cool { .. } => d.cooling = Some(&r.name),
                Step::Dither { .. } => d.dither = Some(&r.name),
                _ => {}
            }
        }
    }
    d
}

pub(super) fn duties(rig: &Rig, book: &RoutineBook, focus: &Autofocus) -> Vec<RoutineDuties> {
    let triggers = focus.triggers();
    rig.devices()
        .iter()
        .filter(|d| d.info().class == DeviceClass::Camera)
        .map(|d| {
            let camera = d.id();
            let assigned = assigned(book, camera);
            let label = |assigned: Option<&str>, fallback: &str| {
                assigned.map_or_else(|| fallback.to_owned(), |s| format!("Routine · {s}"))
            };
            let automatic = triggers
                .iter()
                .any(|t| &t.request.camera == camera && t.any());
            RoutineDuties {
                camera: camera.clone(),
                autofocus: label(
                    assigned.focus,
                    if automatic { "Rig triggers" } else { "Manual" },
                ),
                dither: label(assigned.dither, "Run settings"),
                cooling: label(assigned.cooling, "Run settings"),
                flip: "Run settings".into(),
                shutdown: "Plan / safety".into(),
            }
        })
        .collect()
}
