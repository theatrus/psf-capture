//! What PSF Guard is told of the rig's equipment, so that it plans only what
//! the rig can do.

use crate::client::{CameraDefaults, Report};
use capture_device::Rig;
use capture_types::{
    CameraSetting, CameraState, DeviceClass, DeviceId, DeviceState, DirectorSettings,
};
use psf_guard_director_core::program::{
    Binning, Configuration, Control, Filter, validate_configuration,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The longest exposure to plan, in milliseconds.
const LONGEST_MS: u64 = 3_600_000;
/// The filter in front of a camera that has no wheel.
const ONLY_FILTER: &str = "filter-only";
const NO_FILTER: &str = "None";
/// The longest filter name PSF Guard takes, in bytes.
const LONGEST_NAME: usize = 256;

/// The camera plans are for.
pub(crate) fn camera(rig: &Rig, settings: &DirectorSettings) -> Option<DeviceId> {
    if let Some(chosen) = &settings.camera {
        return rig
            .get(&chosen.0)
            .filter(|d| d.info().class == DeviceClass::Camera)
            .map(|d| d.id().clone());
    }
    let cameras = rig.devices().iter();
    let mut cameras: Vec<_> = cameras
        .filter(|d| d.info().class == DeviceClass::Camera)
        .map(|d| (rig.light_path(d.id()).len(), d.id().clone()))
        .collect();
    // the first of those that are alike
    cameras.sort_by_key(|(through, _)| std::cmp::Reverse(*through));
    cameras.into_iter().next().map(|(_, id)| id)
}

/// What a camera last said of itself.
pub(crate) fn camera_state(rig: &Rig, camera: &DeviceId) -> Option<CameraState> {
    match rig.get(&camera.0)?.snapshot().state? {
        DeviceState::Camera(state) => Some(state),
        _ => None,
    }
}

fn control(setting: Option<&CameraSetting>) -> Control {
    match setting {
        // a plan's values are not negative
        Some(CameraSetting { min, max, .. }) if *max >= 0 => Control::Range {
            minimum: (*min).max(0),
            maximum: *max,
        },
        _ => Control::Unsupported {},
    }
}

/// A default, if the camera could take it.
fn default(setting: Option<&CameraSetting>, wanted: Option<i32>) -> Option<i32> {
    wanted.filter(|value| control(setting).accepts(Some(*value)))
}

/// The wheel's slot of a filter in the report. None if there is no wheel.
pub(crate) fn slot(filter_id: &str) -> Option<u32> {
    filter_id.strip_prefix("filter-")?.parse().ok()
}

/// The report, or what it still waits for.
pub(crate) fn report(
    rig: &Rig,
    settings: &DirectorSettings,
    rig_id: Uuid,
) -> Result<Report, String> {
    let camera = camera(rig, settings).ok_or("The rig has no such camera")?;
    let state = camera_state(rig, &camera)
        .ok_or_else(|| format!("{camera} has not said yet what it can do"))?;
    let wheel = rig.behind(&camera, DeviceClass::FilterWheel);
    let mut names = BTreeMap::new();
    let mut filters = Vec::new();
    if let Some(wheel) = wheel {
        let Some(DeviceState::FilterWheel(state)) = wheel.snapshot().state else {
            return Err(format!(
                "{} has not said yet which filters it has",
                wheel.id()
            ));
        };
        for (slot, name) in state.slots.iter().enumerate() {
            let id = format!("filter-{slot}");
            let name = match name.trim() {
                "" => format!("Filter {}", slot + 1),
                name => name.to_owned(),
            };
            if name.len() > LONGEST_NAME || name.chars().any(char::is_control) {
                return Err(format!("PSF Guard takes no filter called {name:?}"));
            }
            names.insert(id.clone(), name);
            let position = i16::try_from(slot).map_err(|_| "The wheel has too many slots")?;
            let position = Some(position);
            filters.push(Filter { id, position });
        }
    } else {
        let name = settings.filter.clone().unwrap_or_else(|| NO_FILTER.into());
        names.insert(ONLY_FILTER.into(), name);
        filters.push(Filter {
            id: ONLY_FILTER.into(),
            position: None,
        });
    }
    let mut configuration = Configuration {
        rig_id: rig_id.to_string(),
        id: String::new(),
        camera_id: camera.0.clone(),
        filter_wheel_id: wheel.map(|wheel| wheel.id().0.clone()),
        filters,
        binning_modes: state
            .modes
            .bins
            .iter()
            .filter_map(|&b| i16::try_from(b).ok())
            .map(|b| Binning { x: b, y: b })
            .collect(),
        readout_modes: state.modes.readout_modes.clone(),
        gain: control(state.gain.as_ref()),
        offset: control(state.offset.as_ref()),
        exposure_min_ms: 1,
        exposure_max_ms: LONGEST_MS,
        enable_slew_center: rig.behind(&camera, DeviceClass::Mount).is_some(),
        dither_every: settings.mount_dither.map(|d| d.every).unwrap_or_else(|| {
            settings
                .guide
                .as_ref()
                .and_then(|guide| guide.dither.as_ref())
                .map_or(0, |dither| dither.every)
        }),
    };
    // another name whenever something in it changes
    let said = serde_json::to_vec(&(&configuration, &names)).map_err(|e| e.to_string())?;
    let digest = Sha256::digest(&said);
    let short: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    configuration.id = format!("capture-{short}");
    validate_configuration(&configuration)
        .map_err(|e| format!("PSF Guard cannot plan for this equipment ({e:?})"))?;
    let defaults = CameraDefaults {
        gain: default(state.gain.as_ref(), settings.gain),
        offset: default(state.offset.as_ref(), settings.offset),
    };
    let any = defaults.gain.is_some() || defaults.offset.is_some();
    Ok(Report {
        rotator: rig
            .behind(&camera, DeviceClass::Rotator)
            .is_some_and(|r| r.snapshot().connection == capture_types::Connection::Connected),
        configuration,
        filter_names: names,
        camera_defaults: any.then_some(defaults),
    })
}
