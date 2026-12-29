//! Square bins and delivered (binned) pixels throughout the capture API.
//! Drivers convert to device coordinates once, at the hardware boundary.

use super::{CameraSetting, CameraState};
use serde::{Deserialize, Serialize};

/// Per-exposure overrides. A missing field uses the camera's usual value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct ExposureSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub gain: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub offset: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub bin: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub readout_mode: Option<i16>,
    /// In binned pixels, from the top left. Omit for the largest aligned frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub region: Option<Region>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CameraModes {
    /// The first entry is the default.
    pub bins: Vec<u32>,
    pub readout_modes: Vec<i16>,
    /// None for full-frame-only cameras.
    pub region: Option<RegionLimits>,
}

impl Default for CameraModes {
    fn default() -> Self {
        Self {
            bins: vec![1],
            readout_modes: vec![0],
            region: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RegionLimits {
    /// Minimum sensor area and origin alignment, in unbinned pixels.
    pub min_width: u32,
    pub min_height: u32,
    pub x_alignment: u32,
    pub y_alignment: u32,
    /// Size increments, in binned pixels.
    pub width_step: u32,
    pub height_step: u32,
}

impl Default for RegionLimits {
    fn default() -> Self {
        Self {
            min_width: 1,
            min_height: 1,
            x_alignment: 1,
            y_alignment: 1,
            width_step: 1,
            height_step: 1,
        }
    }
}

/// A checked exposure, without any driver-specific units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Readout {
    pub bin: u32,
    pub readout_mode: i16,
    pub region: Region,
}

fn check_setting(
    name: &str,
    given: Option<i32>,
    limits: Option<CameraSetting>,
) -> Result<(), String> {
    if let Some(value) = given {
        let Some(CameraSetting { min, max, .. }) = limits else {
            return Err(format!("The camera has no {name} control"));
        };
        if !(min..=max).contains(&value) {
            return Err(format!("Set {name} between {min} and {max}"));
        }
    }
    Ok(())
}

impl CameraState {
    /// Called at run validation and again by the driver after any reconnect.
    pub fn readout(&self, settings: ExposureSettings) -> Result<Readout, String> {
        check_setting("gain", settings.gain, self.gain)?;
        check_setting("offset", settings.offset, self.offset)?;
        let bin = settings
            .bin
            .or_else(|| self.modes.bins.first().copied())
            .unwrap_or(1);
        let readout_mode = settings
            .readout_mode
            .or_else(|| self.modes.readout_modes.first().copied())
            .unwrap_or(0);
        if bin == 0 || !self.modes.bins.contains(&bin) {
            return Err(format!("Unsupported binning {bin}×{bin}"));
        }
        if !self.modes.readout_modes.contains(&readout_mode) {
            return Err(format!("Unsupported readout mode {readout_mode}"));
        }
        if settings.region.is_some() && self.modes.region.is_none() {
            return Err("The camera requires a full frame".into());
        }
        let limits = self.modes.region.unwrap_or_default();
        let w = self.width / bin;
        let h = self.height / bin;
        let dx = limits.width_step.max(1);
        let dy = limits.height_step.max(1);
        let region = settings.region.unwrap_or(Region {
            x: 0,
            y: 0,
            width: w - w % dx,
            height: h - h % dy,
        });
        let Region {
            x,
            y,
            width,
            height,
        } = region;
        if width == 0 || height == 0 || width > w || height > h || x > w - width || y > h - height {
            return Err(format!("Keep the region inside {w} × {h} pixels"));
        }
        // The bounds above also guarantee that products by bin cannot overflow.
        if !(x * bin).is_multiple_of(limits.x_alignment.max(1))
            || !(y * bin).is_multiple_of(limits.y_alignment.max(1))
            || !width.is_multiple_of(dx)
            || !height.is_multiple_of(dy)
            || width * bin < limits.min_width
            || height * bin < limits.min_height
        {
            return Err("Check the camera's region size and alignment".into());
        }
        Ok(Readout {
            bin,
            readout_mode,
            region,
        })
    }
}
