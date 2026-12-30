//! A single ASCOM camera on a blocking owner. Gain and offset overrides
//! last one exposure. The current readout mode stays fixed because a
//! mode switch can change both the geometry and legal gain range.
use super::{Connection, Result, uncertain};
use capture_device::{
    DeviceError, Driver, DriverInfo, Interrupt,
    frame::{Frame, Sensor, Shot, now_ms},
    not_for,
};
use capture_types::{
    CameraModes, CameraSetting, CameraState, Cooler, DeviceClass, DeviceCommand, DeviceState,
    ExposureSettings, ImageType, Readout, RegionLimits,
};
use std::time::{Duration, Instant};

pub struct Camera<T> {
    name: String,
    api: T,
    chip: Option<Chip>,
    frame: Option<Frame>,
    // Never start a second light while the first has an unknown outcome.
    started: bool,
    observed_busy: Option<u64>,
    generation: u64,
    verified: Verified,
    restore_error: Option<DeviceError>,
}

/// Only values explicitly set and read back on this owner. Never copy a
/// one-frame override, exposure, or movement into a replacement session.
#[derive(Default)]
struct Verified {
    gain: Option<i32>,
    offset: Option<i32>,
    cooling: Option<Option<i32>>,
}

#[derive(Clone)]
struct Chip {
    state: CameraState,
    pixel_um: Option<f64>,
    bayer: Option<(u32, u32)>,
    can_cool: bool,
    power: bool,
}

fn invalid(what: &str) -> DeviceError {
    DeviceError::Failed(format!("Check camera {what}"))
}

fn range(api: &mut impl Connection, key: &str) -> Result<Option<CameraSetting>> {
    let Some(value) = api.optional::<i32>(key)? else {
        return Ok(None);
    };
    // ASCOM also permits a list of named presets indexed from zero.
    let (min, max) = if let Some(min) = api.optional::<i32>(&format!("{key}min"))? {
        (min, api.get(&format!("{key}max"))?)
    } else {
        let Some(names) = api.optional::<Vec<String>>(&format!("{key}s"))? else {
            return Ok(None);
        };
        (0, i32::try_from(names.len()).map_err(|_| invalid(key))? - 1)
    };
    if !(min..=max).contains(&value) {
        return Err(invalid(key));
    }
    Ok(Some(CameraSetting { min, max, value }))
}

impl Chip {
    fn read(api: &mut impl Connection) -> Result<Self> {
        let model = api.get::<String>("name")?;
        let width = api.get::<u32>("cameraxsize")?;
        let height = api.get::<u32>("cameraysize")?;
        if model.trim().is_empty()
            || width == 0
            || height == 0
            || u64::from(width) * u64::from(height) > 256 * 1024 * 1024
        {
            return Err(invalid("identity and dimensions"));
        }
        let max = api.get::<u32>("maxbinx")?.min(api.get("maxbiny")?);
        if !(1..=1024).contains(&max) {
            return Err(invalid("binning"));
        }
        let mode = api.optional::<i16>("readoutmode")?.unwrap_or(0);
        let pixel_um = api
            .optional::<f64>("pixelsizex")?
            .filter(|v| v.is_finite() && *v > 0.);
        let bayer = if api.optional::<u32>("sensortype")? == Some(2) {
            Some((api.get("bayeroffsetx")?, api.get("bayeroffsety")?))
        } else {
            None
        };
        let can_cool = api.get("cansetccdtemperature")?;
        let power = can_cool && api.get("cangetcoolerpower")?;
        let state = CameraState {
            model: Some(model),
            width,
            height,
            modes: CameraModes {
                bins: (1..=max).collect(),
                readout_modes: vec![mode],
                region: Some(RegionLimits::default()),
            },
            gain: range(api, "gain")?,
            offset: range(api, "offset")?,
            can_abort: Some(api.get("canabortexposure")?),
            ..CameraState::default()
        };
        Ok(Self {
            state,
            pixel_um,
            bayer,
            can_cool,
            power,
        })
    }

    fn same_sensor(&self, other: &Self) -> bool {
        let a = &self.state;
        let b = &other.state;
        let limits = |v: Option<CameraSetting>| v.map(|x| (x.min, x.max));
        a.model == b.model
            && a.width == b.width
            && a.height == b.height
            && a.modes == b.modes
            && self.bayer == other.bayer
            && self.pixel_um == other.pixel_um
            && self.can_cool == other.can_cool
            && limits(a.gain) == limits(b.gain)
            && limits(a.offset) == limits(b.offset)
    }

    fn pattern(&self, read: Readout) -> Option<&'static str> {
        if read.bin != 1 {
            return None;
        }
        let (x, y) = self.bayer?;
        Some(match ((x ^ read.region.x) & 1, (y ^ read.region.y) & 1) {
            (0, 0) => "RGGB",
            (0, 1) => "GBRG",
            (1, 0) => "GRBG",
            _ => "BGGR",
        })
    }
}

impl<T: Connection> Camera<T> {
    pub fn new(name: String, api: T) -> Self {
        Self {
            name,
            api,
            chip: None,
            frame: None,
            started: false,
            observed_busy: None,
            generation: 0,
            verified: Verified::default(),
            restore_error: None,
        }
    }

    fn current(&mut self, observing: bool) -> Result<CameraState> {
        self.observed_busy = None;
        self.api.connect()?;
        let busy = match self.api.get::<u32>("camerastate")? {
            0 => false,
            1..=4 if observing => true,
            _ => return Err(invalid("busy or in error")),
        };
        if !busy {
            self.started = false;
        }
        let generation = self.api.generation();
        let changed = self.generation != generation;
        if changed || self.chip.is_none() {
            let chip = Chip::read(&mut self.api)?;
            if changed
                && self
                    .chip
                    .as_ref()
                    .is_some_and(|old| !old.same_sensor(&chip))
            {
                return Err(DeviceError::Rejected("Camera changed. Check Setup".into()));
            }
            self.chip = Some(chip);
        }
        if busy {
            // A survivor may be exposing or downloading a frame from the
            // last daemon. Only read identity and settings until it is idle.
            let mut state = self.read_settings()?;
            state.busy = Some(true);
            self.observed_busy = Some(generation);
            return Ok(state);
        }
        if changed {
            let state = self.read_settings()?;
            self.generation = generation;
            self.restore_error = self.restore(&state).err();
        }
        if let Some(error) = &self.restore_error {
            return Err(uncertain(format!(
                "Check camera settings in Setup. {error}"
            )));
        }
        self.read_settings()
    }

    fn restore(&mut self, state: &CameraState) -> Result<()> {
        self.controls(self.verified.gain, self.verified.offset)?;
        if let Some(target) = self.verified.cooling
            && state.cooler.map(|c| c.target_c) != Some(target)
        {
            self.cooling(state, target)?;
        }
        Ok(())
    }

    fn read_settings(&mut self) -> Result<CameraState> {
        let chip = self.chip.as_ref().unwrap();
        let mut s = chip.state.clone();
        s.busy = Some(false);
        for (key, setting) in [("gain", &mut s.gain), ("offset", &mut s.offset)] {
            if let Some(setting) = setting {
                setting.value = self.api.get(key)?;
                if !(setting.min..=setting.max).contains(&setting.value) {
                    return Err(invalid(key));
                }
            }
        }
        s.temperature_c = self.api.optional("ccdtemperature")?;
        s.temperature_at_ms = s.temperature_c.map(|_| now_ms());
        if chip.can_cool {
            let on = self.api.get::<bool>("cooleron")?;
            // ASCOM exposes no target limits. This is the range offered
            // here. The camera can still reject a target within it.
            s.cooler = Some(Cooler {
                min_c: -50,
                max_c: 30,
                target_c: if on {
                    Some(self.api.get::<f64>("setccdtemperature")?.round() as i32)
                } else {
                    None
                },
                power_percent: if chip.power {
                    Some(self.api.get::<f64>("coolerpower")?.round() as i32)
                } else {
                    None
                },
            });
        }
        s.last_frame = self.frame.as_ref().map(|f| f.summary.clone());
        Ok(s)
    }

    /// Check both setting acknowledgements and actual values. Changes are
    /// serialized on this owner, before the shutter opens.
    fn number(&mut self, key: &str, label: &str, expected: i32) -> Result<()> {
        if self.api.get::<i32>(key)? == expected {
            return Ok(());
        }
        self.api.put(key, &[(label, expected.to_string())])?;
        if self.api.get::<i32>(key).map_err(uncertain)? != expected {
            return Err(invalid(label));
        }
        Ok(())
    }

    fn controls(&mut self, gain: Option<i32>, offset: Option<i32>) -> Result<()> {
        if let Some(n) = gain {
            self.number("gain", "Gain", n)?;
        }
        if let Some(n) = offset {
            self.number("offset", "Offset", n)?;
        }
        Ok(())
    }

    fn window(&mut self, read: Readout, stop: &Interrupt) -> Result<()> {
        let r = read.region;
        // Reset each origin before increasing the size. Recheck after
        // binning, which may reset the other axis on symmetric cameras.
        let fields = [
            ("binx", "BinX", read.bin),
            ("biny", "BinY", read.bin),
            ("numx", "NumX", r.width),
            ("numy", "NumY", r.height),
            ("startx", "StartX", r.x),
            ("starty", "StartY", r.y),
        ];
        self.number("startx", "StartX", 0)?;
        self.number("starty", "StartY", 0)?;
        for (key, name, value) in fields {
            stop.check()?;
            self.number(key, name, value as i32)?;
        }
        for (key, name, value) in fields {
            if self.api.get::<u32>(key)? != value {
                return Err(invalid(name));
            }
        }
        if self.api.optional::<i16>("readoutmode")?.unwrap_or(0) != read.readout_mode {
            return Err(invalid("readout mode"));
        }
        Ok(())
    }

    fn halt(&mut self) -> Result<()> {
        if !self.started {
            return Ok(());
        }
        self.abort_active()
    }

    fn abort_active(&mut self) -> Result<()> {
        if self.api.get::<u32>("camerastate").map_err(uncertain)? != 0 {
            if !self
                .api
                .get::<bool>("canabortexposure")
                .map_err(uncertain)?
            {
                return Err(uncertain("Wait for the exposure"));
            }
            self.api.put("abortexposure", &[]).map_err(uncertain)?;
            let since = Instant::now();
            while self.api.get::<u32>("camerastate").map_err(uncertain)? != 0 {
                if since.elapsed() > Duration::from_secs(5) {
                    return Err(uncertain("Camera still busy"));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        self.started = false;
        Ok(())
    }

    fn shoot(&mut self, mut shot: Shot, stop: &Interrupt) -> Result<Frame> {
        let seconds = shot.seconds;
        let light = !matches!(shot.image_type, ImageType::Dark | ImageType::Bias);
        let can_abort = self.chip.as_ref().unwrap().state.can_abort == Some(true);
        let started = Instant::now();
        stop.check()?;
        self.started = true;
        shot.started_at_ms = now_ms();
        self.api.put(
            "startexposure",
            &[
                ("Duration", seconds.to_string()),
                ("Light", light.to_string()),
            ],
        )?;
        loop {
            let poll = Duration::from_millis(50);
            if can_abort && !stop.sleep(poll) {
                self.halt()?;
                return Err(DeviceError::Aborted("Exposure aborted".into()));
            }
            if !can_abort {
                std::thread::sleep(poll);
            }
            let ready = self.api.get::<bool>("imageready").map_err(uncertain)?;
            if ready {
                break;
            }
            if self.api.get::<u32>("camerastate").map_err(uncertain)? == 5 {
                return Err(invalid("exposure"));
            }
            if started.elapsed().as_secs_f64() > seconds + 60. {
                self.halt()?;
                return Err(uncertain("Exposure timed out"));
            }
        }
        self.started = false;
        stop.check()?;
        let r = shot.sensor.readout.unwrap().region;
        if let Some(actual) = self
            .api
            .optional::<f64>("lastexposureduration")?
            .filter(|n| *n > 0. && n.is_finite())
        {
            shot.seconds = actual;
        }
        let (width, height) = (r.width as usize, r.height as usize);
        let pixels = self.api.image(width, height, stop)?;
        Frame::from_shared(width, height, pixels, shot)
    }

    fn expose(
        &mut self,
        state: CameraState,
        settings: ExposureSettings,
        seconds: f64,
        image_type: ImageType,
        stop: &Interrupt,
    ) -> Result<()> {
        if !(0.0..=3600.).contains(&seconds) || seconds == 0. && image_type != ImageType::Bias {
            return Err(DeviceError::Rejected("Check exposure time".into()));
        }
        let read = state.readout(settings).map_err(DeviceError::Rejected)?;
        self.window(read, stop)?;
        let chip = self.chip.as_ref().unwrap();
        let old_gain = state.gain.map(|c| c.value);
        let old_offset = state.offset.map(|c| c.value);
        let shot = Shot {
            seconds,
            image_type,
            sequence: self
                .frame
                .as_ref()
                .map_or(1, |last| last.summary.sequence + 1),
            started_at_ms: 0,
            sensor: Sensor {
                model: state.model.unwrap_or_default(),
                readout: Some(read),
                gain: settings.gain.or(old_gain).map(i64::from),
                offset: settings.offset.or(old_offset).map(i64::from),
                bayer: chip.pattern(read),
                pixel_um: chip.pixel_um,
                temperature_c: state.temperature_c,
                target_c: state.cooler.and_then(|c| c.target_c).map(f64::from),
            },
        };
        let result = self
            .controls(settings.gain, settings.offset)
            .and_then(|_| self.shoot(shot, stop));
        let gain = settings.gain.and(old_gain);
        let offset = settings.offset.and(old_offset);
        if gain.is_some() || offset.is_some() {
            // A PUT with no reply may have changed the setting. Do not
            // write while a shutter operation is still in doubt.
            if self.api.get::<u32>("camerastate").map_err(uncertain)? != 0 {
                return Err(uncertain("Camera busy. Check gain and offset"));
            }
            self.controls(gain, offset).map_err(uncertain)?;
        }
        self.frame = Some(result?);
        Ok(())
    }

    fn cooling(&mut self, state: &CameraState, target: Option<i32>) -> Result<()> {
        let limits = state
            .cooler
            .ok_or_else(|| DeviceError::Rejected("No cooler control".into()))?;
        if let Some(t) = target {
            if !(limits.min_c..=limits.max_c).contains(&t) {
                return Err(DeviceError::Rejected("Check cooler target".into()));
            }
            self.api
                .put("setccdtemperature", &[("SetCCDTemperature", t.to_string())])?;
            if (self
                .api
                .get::<f64>("setccdtemperature")
                .map_err(uncertain)?
                - f64::from(t))
            .abs()
                > 0.1
            {
                return Err(invalid("cooler target"));
            }
        }
        self.api
            .put("cooleron", &[("CoolerOn", target.is_some().to_string())])?;
        if self.api.get::<bool>("cooleron").map_err(uncertain)? != target.is_some() {
            return Err(invalid("cooler"));
        }
        Ok(())
    }
}

impl<T: Connection> Driver for Camera<T> {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Camera,
            name: self.name.clone(),
            backend: self.api.backend(),
        }
    }
    fn state(&mut self) -> Result<DeviceState> {
        let state = self.current(true);
        if state.is_err() && self.generation == 0 {
            self.chip = None;
        }
        state.map(DeviceState::Camera)
    }
    fn command(&mut self, command: &DeviceCommand, stop: &Interrupt) -> Result<()> {
        if matches!(command, DeviceCommand::Abort {}) {
            // An explicit Stop can also end a surviving exposure we
            // observed on this connection. Disconnect never claims one.
            if self.observed_busy.take() == Some(self.api.generation()) {
                return self.abort_active();
            }
            return self.halt();
        }
        stop.check()?;
        let state = self.current(false)?;
        stop.check()?;
        match *command {
            DeviceCommand::Expose {
                seconds,
                settings,
                image_type,
                ..
            } => self.expose(
                state,
                settings.unwrap_or_default(),
                seconds,
                image_type,
                stop,
            ),
            DeviceCommand::SetCamera { gain, offset } => {
                state
                    .readout(ExposureSettings {
                        gain,
                        offset,
                        ..Default::default()
                    })
                    .map_err(DeviceError::Rejected)?;
                self.controls(gain, offset)?;
                self.verified.gain = gain.or(self.verified.gain);
                self.verified.offset = offset.or(self.verified.offset);
                Ok(())
            }
            DeviceCommand::Cool { target_c } => {
                self.cooling(&state, Some(target_c))?;
                self.verified.cooling = Some(Some(target_c));
                Ok(())
            }
            DeviceCommand::CoolerOff {} => {
                self.cooling(&state, None)?;
                self.verified.cooling = Some(None);
                Ok(())
            }
            _ => Err(not_for(DeviceClass::Camera, command)),
        }
    }
    fn frame(&self) -> Option<Frame> {
        self.frame.clone()
    }
    fn close(&mut self) {
        let _ = self.halt();
        self.api.close();
    }
}
