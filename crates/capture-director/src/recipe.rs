//! Turn an issued recipe into one exposure request. The planner checks
//! the reported configuration. Check the live camera too, since drivers
//! can reconnect with different capabilities between report and shutter.
use crate::client::Issued;
use crate::report;
use capture_device::Rig;
use capture_types::{
    CameraState, Connection, DeviceClass, DeviceId, DeviceState, ExposureSettings,
};
use psf_guard_director_core::program::{Configuration, Recipe, Target, validate_recipe};

pub(crate) fn settings(recipe: &Recipe) -> Result<ExposureSettings, String> {
    if recipe.binning.x != recipe.binning.y || recipe.binning.x < 1 {
        return Err("Use square binning".into());
    }
    Ok(ExposureSettings {
        bin: Some(recipe.binning.x as u32),
        readout_mode: Some(recipe.readout_mode),
        gain: recipe.gain,
        offset: recipe.offset,
        region: None,
    })
}

pub(crate) fn supports(
    config: &Configuration,
    recipe: &Recipe,
    actual: Option<&CameraState>,
) -> Result<(), String> {
    let settings = settings(recipe)?;
    if let Some(state) = actual {
        state.readout(settings)?;
    }
    if !config.binning_modes.contains(&recipe.binning) {
        return Err(format!(
            "Unsupported binning {}×{}",
            recipe.binning.x, recipe.binning.y
        ));
    }
    if !config.readout_modes.contains(&recipe.readout_mode) {
        return Err(format!("Unsupported readout mode {}", recipe.readout_mode));
    }
    if !config.gain.accepts(recipe.gain) {
        return Err("Check plan gain".into());
    }
    if !config.offset.accepts(recipe.offset) {
        return Err("Check plan offset".into());
    }
    validate_recipe(recipe, config).map_err(|_| format!("Check recipe {}", recipe.id))
}

pub(crate) fn motor(rig: &Rig, camera: &DeviceId) -> bool {
    rig.behind(camera, DeviceClass::Rotator).is_some_and(|r| {
        let s = r.snapshot();
        s.connection == Connection::Connected
            && matches!(s.state,Some(DeviceState::Rotator(m)) if !m.moving && m.degrees.is_finite())
    })
}

pub(crate) fn pointing(target: &Target, mount: bool, motor: bool) -> Result<(), String> {
    if !mount {
        return Err("The camera has no mount to point it".into());
    }
    if let Some(angle) = target.position_angle_mas {
        let degrees = f64::from(angle) / 3_600_000.;
        if degrees >= 360. {
            return Err("Use a sky angle below 360°".into());
        }
        if !motor {
            return Err(format!("Connect a rotator for {degrees:.1}°"));
        }
    }
    Ok(())
}

/// Check the whole plan before the first preparation, including later
/// filters. Repeat on a replacement assignment and on Resume.
pub(crate) fn validate(rig: &Rig, camera: &DeviceId, issued: &Issued) -> Result<(), String> {
    let p = &issued.program;
    let config = &p.configuration;
    if config.camera_id != camera.0 {
        return Err(format!("Plan needs camera {}", config.camera_id));
    }
    let actual = report::camera_state(rig, camera).ok_or_else(|| format!("Connect {camera}"))?;
    let motor = motor(rig, camera);
    for target in &p.targets {
        pointing(target, config.enable_slew_center, motor)
            .map_err(|s| format!("{} · {s}", target.name))?;
    }
    for recipe in &p.recipes {
        supports(config, recipe, Some(&actual)).map_err(|s| format!("{} · {s}", recipe.id))?;
    }
    Ok(())
}
