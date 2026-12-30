//! Simulated devices.
//!
//! The camera draws a star field with tomoshibi's synthetic frames (stars
//! with known positions, read and shot noise, a hot pixel). A frame is
//! returned at once; the exposure time is recorded, not waited for. Given
//! a view of the sky, it draws that instead.
//!
//! The focuser has a drive with real slack: the optics follow the motor
//! only once the slack is taken up, so a position reached from the other
//! side leaves the optics elsewhere. A camera linked to it blurs its stars
//! with the optics' distance from best focus. Together they let backlash
//! compensation, and later autofocus, run against something that behaves
//! like a rig.

use capture_device::{
    DeviceError, Driver, DriverInfo, Frame, Interrupt, Sensor, Shot, frame, not_for,
};
use capture_types::{
    Backend, CameraModes, CameraSetting, CameraState, DeviceClass, DeviceCommand, DeviceState,
    ExposureSettings, FilterWheelState, FocuserState, ImageType, Readout, RegionLimits,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};
use tomoshibi_synth::{Scene, StarSpec};

/// The longest exposure the simulated camera takes, in seconds.
pub const MAX_EXPOSURE_SECONDS: f64 = 3600.0;

/// Where a simulated focuser's optics are, shared with a camera.
#[derive(Debug, Clone, Default)]
pub struct FocusLink(Arc<AtomicI32>, Arc<AtomicI32>);

impl FocusLink {
    pub fn new(optics: i32) -> Self {
        Self(Arc::new(AtomicI32::new(optics)), Arc::default())
    }

    /// The optics' position, in focuser steps.
    pub fn optics(&self) -> i32 {
        self.0.load(Ordering::SeqCst)
    }

    fn set(&self, optics: i32) {
        self.0.store(optics, Ordering::SeqCst);
    }
}

/// How a camera's stars blur with focus.
#[derive(Debug, Clone)]
pub struct Defocus {
    pub link: FocusLink,
    /// The optics' position at best focus.
    pub best: i32,
    /// Added star width per step from best focus, as a standard deviation
    /// in pixels; the widths add in quadrature.
    pub sigma_per_step: f64,
}

/// What a camera sees as an exposure starts: stars as (x, y, flux at 1 s).
/// None if it cannot say.
pub type View = Box<dyn FnMut() -> Option<Vec<(f64, f64, f64)>> + Send>;

/// The width of a star in focus, as a standard deviation in pixels.
const SHARP: f64 = 1.5;

/// The largest gain, and the largest offset.
const MOST: i32 = 300;

fn setting(value: i32) -> CameraSetting {
    CameraSetting {
        value,
        min: 0,
        max: MOST,
    }
}

/// A simple thermal response shared by the demo rig and cooling tests.
struct SensorTemperature {
    degrees: f64,
    target: Option<i32>,
    last: Instant,
    read_at_ms: u64,
    rate: f64,
}

impl SensorTemperature {
    fn sample(&mut self) -> capture_types::Cooler {
        let target = self.target.map_or(12., f64::from);
        let dt = self.last.elapsed().as_secs_f64();
        if dt >= 0.25 {
            let step = dt * self.rate;
            self.degrees += (target - self.degrees).clamp(-step, step);
            self.last = Instant::now();
            self.read_at_ms = frame::now_ms();
        }
        capture_types::Cooler {
            target_c: self.target,
            min_c: -40,
            max_c: 30,
            power_percent: Some(match self.target {
                None => 0,
                Some(_) if self.degrees > target + 0.5 => 95,
                Some(_) => 35,
            }),
        }
    }
}

/// A simulated camera.
pub struct SimCamera {
    thermal: Option<SensorTemperature>,
    flat_rate: Option<Box<dyn FnMut() -> f64 + Send>>,
    name: String,
    width: usize,
    height: usize,
    /// Stars as (x, y, flux at 1 s, sigma).
    stars: Vec<(f64, f64, f64, f64)>,
    view: Option<View>,
    defocus: Option<Defocus>,
    /// Whether an exposure takes the time it asks for.
    real_time: bool,
    /// Default gain and offset, if available.
    settings: Option<(i32, i32)>,
    sequence: u64,
    last: Option<Frame>,
}

impl Default for SimCamera {
    fn default() -> Self {
        Self::new(640, 480)
    }
}

impl SimCamera {
    /// Optional variable illumination in ADU per second at unity gain.
    pub fn with_flat_rate(mut self, rate: impl FnMut() -> f64 + Send + 'static) -> Self {
        self.flat_rate = Some(Box::new(rate));
        self
    }

    pub fn new(width: usize, height: usize) -> Self {
        // a fixed field, spread over the frame and well inside its edges
        let mut rng = tomoshibi_synth::Rng::new(7);
        let stars = (0..10)
            .map(|i| {
                let x = 40.0 + rng.uniform() * (width as f64 - 80.0);
                let y = 40.0 + rng.uniform() * (height as f64 - 80.0);
                let flux = 40_000.0 / f64::from(i + 1);
                (x, y, flux, 1.4 + rng.uniform() * 0.4)
            })
            .collect();
        Self {
            name: "Simulated guide camera".into(),
            width,
            height,
            stars,
            view: None,
            defocus: None,
            real_time: false,
            settings: None,
            thermal: None,
            flat_rate: None,
            sequence: 0,
            last: None,
        }
    }

    /// A wider range of stars for short focus exposures without a local
    /// star catalogue. A supplied sky view still takes precedence.
    pub fn with_focus_field(mut self) -> Self {
        let mut rng = tomoshibi_synth::Rng::new(71);
        self.stars.extend((0..60).map(|i| {
            let x = 42.0 + rng.uniform() * (self.width as f64 - 84.0);
            let y = 42.0 + rng.uniform() * (self.height as f64 - 84.0);
            let flux = 350_000.0 / (1.0 + f64::from(i) / 6.0);
            (x, y, flux, 1.4 + rng.uniform() * 0.4)
        }));
        self
    }

    /// A camera whose stars blur as a linked focuser leaves best focus.
    pub fn with_defocus(mut self, name: impl Into<String>, defocus: Defocus) -> Self {
        self.name = name.into();
        self.defocus = Some(defocus);
        self
    }

    /// Move the built-in star field in delivered pixels, with a possible
    /// 180 degree flip. Wrap at the sensor edges to keep stars available.
    pub fn with_field_motion(
        self,
        mut motion: impl FnMut() -> Option<(f64, f64, bool)> + Send + 'static,
    ) -> Self {
        let stars = self.stars.clone();
        let (width, height) = (self.width as f64, self.height as f64);
        self.looking_at(Box::new(move || {
            let (dx, dy, flip) = motion()?;
            let shift = |at: f64, delta: f64, size: f64| {
                let pixel = at + delta;
                (if flip { size - 1. - pixel } else { pixel }).rem_euclid(size)
            };
            Some(
                stars
                    .iter()
                    .map(|&(x, y, flux, _)| (shift(x, dx, width), shift(y, dy, height), flux))
                    .collect(),
            )
        }))
    }

    /// A camera that sees what `view` says, not a fixed field.
    pub fn looking_at(mut self, view: View) -> Self {
        self.view = Some(view);
        self
    }

    /// A camera whose exposures take as long as they ask for. Without
    /// this they are over at once.
    pub fn in_real_time(mut self) -> Self {
        self.real_time = true;
        self
    }

    /// Enable a cooler. A rate of zero simulates a stuck sensor.
    pub fn with_cooler(mut self, degrees_per_second: f64) -> Self {
        self.thermal = Some(SensorTemperature {
            degrees: 12.,
            target: None,
            last: Instant::now(),
            read_at_ms: frame::now_ms(),
            rate: degrees_per_second.max(0.),
        });
        self
    }

    /// A camera with a gain and an offset to set.
    pub fn with_settings(mut self) -> Self {
        self.settings = Some((100, 30));
        self
    }

    /// The star width added by defocus, as a standard deviation in pixels.
    fn blur(&self) -> f64 {
        self.defocus.as_ref().map_or(0.0, |d| {
            (f64::from(d.link.optics())
                - f64::from(d.best)
                - f64::from(d.link.1.load(Ordering::SeqCst)))
            .abs()
                * d.sigma_per_step
        })
    }

    fn expose(
        &mut self,
        seconds: f64,
        image_type: ImageType,
        settings: ExposureSettings,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        if !(seconds > 0.0 && seconds <= MAX_EXPOSURE_SECONDS) {
            return Err(DeviceError::Rejected(format!(
                "Exposure must be more than 0 and at most {MAX_EXPOSURE_SECONDS} s"
            )));
        }
        let DeviceState::Camera(camera) = self.state()? else {
            unreachable!()
        };
        let readout = camera.readout(settings).map_err(DeviceError::Rejected)?;
        let gain = settings.gain.or(camera.gain.map(|v| v.value));
        let offset = settings.offset.or(camera.offset.map(|v| v.value));
        let started_at_ms = frame::now_ms();
        let seen = self.view.as_mut().and_then(|view| view());
        if self.real_time && !interrupt.sleep(Duration::from_secs_f64(seconds)) {
            return Err(DeviceError::Aborted("The exposure was aborted".into()));
        }
        self.sequence += 1;
        // a slow drift, so frames differ as a mount's would
        let drift = self.sequence as f64 * 0.25;
        let level = match image_type {
            ImageType::Flat => {
                let rate = self.flat_rate.as_mut().map_or(29_400., |value| value());
                (600. + rate * seconds).clamp(0., 65535.)
            }
            _ => 600.0,
        };
        let mut scene = Scene::new(self.width, self.height, level)
            .with_noise(if readout.readout_mode == 1 { 4.0 } else { 8.0 }, 1.0)
            .with_hot_pixel(17, 23, 65_000);
        let blur = self.blur();
        let stars = match (image_type, seen) {
            (ImageType::Light | ImageType::Focus | ImageType::Guide, Some(seen)) => {
                seen.into_iter().map(|(x, y, f)| (x, y, f, SHARP)).collect()
            }
            (ImageType::Light | ImageType::Focus | ImageType::Guide, None) => self
                .stars
                .iter()
                .map(|&(x, y, flux, sigma)| (x + drift, y - drift * 0.5, flux, sigma))
                .collect(),
            // the others do not look at the sky
            _ => Vec::new(),
        };
        for (x, y, flux, sigma) in stars {
            scene = scene.with_star(StarSpec {
                x,
                y,
                flux: flux * seconds.min(10.0),
                sigma: sigma.hypot(blur),
            });
        }
        let mut pixels = window(scene.render(self.sequence), self.width, readout);
        if gain != Some(100) || offset != Some(30) {
            let scale = 2f64.powf(f64::from(gain.unwrap_or(100) - 100) / 100.);
            let bias = f64::from(offset.unwrap_or(30) - 30);
            if scale != 1. || bias != 0. {
                for p in &mut pixels {
                    *p = (f64::from(*p) * scale + bias).round() as u16;
                }
            }
        }
        self.last = Some(Frame::new(
            readout.region.width as usize,
            readout.region.height as usize,
            pixels,
            Shot {
                sequence: self.sequence,
                seconds,
                image_type,
                started_at_ms,
                sensor: Sensor {
                    model: self.name.clone(),
                    readout: Some(readout),
                    temperature_c: camera.temperature_c,
                    target_c: camera.cooler.and_then(|c| c.target_c).map(f64::from),
                    gain: gain.map(i64::from),
                    offset: offset.map(i64::from),
                    ..Sensor::default()
                },
            },
        )?);
        Ok(())
    }
}

fn window(full: Vec<u16>, stride: usize, readout: Readout) -> Vec<u16> {
    let r = readout.region;
    let bin = readout.bin as usize;
    let (width, height) = (r.width as usize, r.height as usize);
    if bin == 1 && width == stride && full.len() == width * height {
        return full;
    }
    let mut out = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let top = ((r.y as usize + y) * stride + r.x as usize + x) * bin;
            let sum: u32 = (0..bin)
                .map(|row| {
                    let i = top + row * stride;
                    full[i..i + bin].iter().copied().map(u32::from).sum::<u32>()
                })
                .sum();
            out.push((sum / (bin * bin) as u32) as u16);
        }
    }
    out
}

impl Driver for SimCamera {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Camera,
            name: self.name.clone(),
            backend: Backend::Simulator,
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let cooler = self.thermal.as_mut().map(SensorTemperature::sample);
        Ok(DeviceState::Camera(CameraState {
            busy: Some(false),
            cooler,
            temperature_at_ms: self.thermal.as_ref().map(|t| t.read_at_ms),
            temperature_c: self
                .thermal
                .as_ref()
                .map(|t| (t.degrees * 10.).round() / 10.),
            modes: CameraModes {
                bins: [1, 2, 4]
                    .into_iter()
                    .filter(|&b| b as usize <= self.width.min(self.height))
                    .collect(),
                readout_modes: vec![0, 1],
                region: Some(RegionLimits::default()),
            },
            width: self.width as u32,
            height: self.height as u32,
            gain: self.settings.map(|(gain, _)| setting(gain)),
            offset: self.settings.map(|(_, offset)| setting(offset)),
            last_frame: self.last.as_ref().map(|f| f.summary.clone()),
            ..CameraState::default()
        }))
    }

    fn frame(&self) -> Option<Frame> {
        self.last.clone()
    }

    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        match *command {
            DeviceCommand::Expose {
                seconds,
                image_type,
                settings,
                ..
            } => self.expose(seconds, image_type, settings.unwrap_or_default(), interrupt),
            DeviceCommand::SetCamera { gain, offset } if self.settings.is_some() => {
                let values = gain.into_iter().chain(offset);
                for value in values {
                    if !(0..=MOST).contains(&value) {
                        return Err(DeviceError::Rejected(format!(
                            "The camera takes 0 to {MOST}, not {value}"
                        )));
                    }
                }
                self.settings = self
                    .settings
                    .map(|(g, o)| (gain.unwrap_or(g), offset.unwrap_or(o)));
                Ok(())
            }
            DeviceCommand::Cool { target_c } if self.thermal.is_some() => {
                if !(-40..=30).contains(&target_c) {
                    return Err(DeviceError::Rejected("Set −40 to 30 °C".into()));
                }
                let t = self.thermal.as_mut().unwrap();
                t.sample();
                t.target = Some(target_c);
                Ok(())
            }
            DeviceCommand::CoolerOff {} if self.thermal.is_some() => {
                let t = self.thermal.as_mut().unwrap();
                t.sample();
                t.target = None;
                Ok(())
            }
            // it has ended any exposure by the time it runs
            DeviceCommand::Abort {} => Ok(()),
            _ => Err(not_for(DeviceClass::Camera, command)),
        }
    }
}

/// A simulated focuser whose drive has slack.
///
/// The optics sit between `motor - backlash` and `motor`: moving out, the
/// motor drags them from behind; moving in, it pushes them from in front.
/// A reversal turns the motor through the slack before the optics move.
pub struct SimFocuser {
    motor: i32,
    max: i32,
    backlash: i32,
    step_time: Duration,
    link: FocusLink,
}

impl SimFocuser {
    /// A focuser at `position` in `0..=max`, with `backlash` steps of
    /// slack. Its optics start at `position`.
    pub fn new(position: i32, max: i32, backlash: i32, link: FocusLink) -> Self {
        link.set(position);
        Self {
            motor: position,
            max,
            backlash,
            step_time: Duration::from_micros(20),
            link,
        }
    }

    /// How long each step takes; moves block for it, as a real focuser's
    /// move does until it reports it has stopped.
    pub fn with_step_time(mut self, step_time: Duration) -> Self {
        self.step_time = step_time;
        self
    }

    fn move_to(&mut self, position: i32, interrupt: &Interrupt) -> Result<(), DeviceError> {
        if !(0..=self.max).contains(&position) {
            return Err(DeviceError::Rejected(format!(
                "Position {position} is outside the focuser's travel, 0 to {}",
                self.max
            )));
        }
        let from = self.motor;
        let steps = (position - from).unsigned_abs();
        let started = Instant::now();
        let ended = interrupt.sleep(self.step_time.saturating_mul(steps));
        self.motor = if ended {
            position
        } else {
            let done = started.elapsed().as_secs_f64() / self.step_time.as_secs_f64();
            // `done` is less than `steps`, or the move would have ended
            from + (position - from).signum() * (done as i32).min(steps as i32)
        };
        let optics = self
            .link
            .optics()
            .clamp(self.motor - self.backlash, self.motor);
        self.link.set(optics);
        if ended {
            Ok(())
        } else {
            Err(DeviceError::Aborted(format!(
                "The move to {position} was aborted at {}",
                self.motor
            )))
        }
    }
}

impl Driver for SimFocuser {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Focuser,
            name: "Simulated focuser".into(),
            backend: Backend::Simulator,
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        Ok(DeviceState::Focuser(FocuserState {
            can_abort: None,
            temperature_compensation: Some(false),
            position: self.motor,
            max_position: self.max,
            moving: false,
            temperature_c: Some(12.0),
            last_direction: None,
            approach: None,
            overshoot: 0,
            uncompensated: false,
        }))
    }

    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        match *command {
            DeviceCommand::MoveFocuser { position } => self.move_to(position, interrupt),
            // moves finish before the owner can send anything else
            DeviceCommand::Abort {} => Ok(()),
            _ => Err(not_for(DeviceClass::Focuser, command)),
        }
    }
}

/// A simulated filter wheel.
pub struct SimFilterWheel {
    shifts: Option<(FocusLink, Vec<i32>)>,
    slots: Vec<String>,
    current: u32,
    slot_time: Duration,
}

impl Default for SimFilterWheel {
    fn default() -> Self {
        Self::new(["L", "R", "G", "B", "Ha", "OIII", "SII"])
    }
}

impl SimFilterWheel {
    pub fn new<S: Into<String>>(slots: impl IntoIterator<Item = S>) -> Self {
        Self {
            shifts: None,
            slots: slots.into_iter().map(Into::into).collect(),
            current: 0,
            slot_time: Duration::from_millis(50),
        }
    }

    /// Set the shift in best focus introduced by each piece of glass.
    pub fn with_focus_offsets(mut self, link: FocusLink, shifts: Vec<i32>) -> Self {
        link.1.store(
            shifts.first().copied().unwrap_or_default(),
            Ordering::SeqCst,
        );
        self.shifts = Some((link, shifts));
        self
    }

    /// How long the wheel takes per slot it turns through.
    pub fn with_slot_time(mut self, slot_time: Duration) -> Self {
        self.slot_time = slot_time;
        self
    }

    fn select(&mut self, slot: u32) -> Result<(), DeviceError> {
        let count = u32::try_from(self.slots.len()).unwrap_or(u32::MAX);
        if slot >= count {
            return Err(DeviceError::Rejected(format!(
                "The wheel has slots 0 to {}; there is no slot {slot}",
                count.saturating_sub(1)
            )));
        }
        // the wheel turns one way, as most do
        let turns = (slot + count - self.current) % count;
        std::thread::sleep(self.slot_time.saturating_mul(turns));
        self.current = slot;
        if let Some((link, shifts)) = &self.shifts {
            link.1.store(
                shifts.get(slot as usize).copied().unwrap_or_default(),
                Ordering::SeqCst,
            );
        }
        Ok(())
    }
}

impl Driver for SimFilterWheel {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::FilterWheel,
            name: "Simulated filter wheel".into(),
            backend: Backend::Simulator,
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        Ok(DeviceState::FilterWheel(FilterWheelState {
            slots: self.slots.clone(),
            current: Some(self.current),
            moving: false,
        }))
    }

    fn command(&mut self, command: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        match *command {
            DeviceCommand::SelectFilter { slot } => self.select(slot),
            _ => Err(not_for(DeviceClass::FilterWheel, command)),
        }
    }
}

/// Uses the same mechanical bounds and direction as a hardware rotator.
pub struct SimRotator(capture_types::RotatorState);

impl SimRotator {
    pub fn new(travel: capture_types::RotatorTravel) -> Self {
        Self(capture_types::RotatorState {
            travel,
            moving: false,
            degrees: travel.min_degrees,
        })
    }
}

impl Driver for SimRotator {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Rotator,
            backend: Backend::Simulator,
            name: "Simulated rotator".into(),
        }
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        Ok(DeviceState::Rotator(self.0))
    }
    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        match *command {
            DeviceCommand::Rotate { degrees } => {
                self.0
                    .travel
                    .allow(self.0.degrees, degrees)
                    .map_err(DeviceError::Rejected)?;
                interrupt.check()?;
                self.0.degrees = degrees;
                Ok(())
            }
            DeviceCommand::Abort {} => Ok(()),
            _ => Err(not_for(DeviceClass::Rotator, command)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::FrameStats;

    fn last(camera: &mut SimCamera) -> FrameStats {
        let frame = camera.frame().expect("a frame");
        frame::measure(frame.width, frame.height, &frame.pixels, None, false).unwrap()
    }

    #[test]
    fn frames_carry_stars_the_finder_sees() {
        let mut camera = SimCamera::default();
        camera
            .command(&DeviceCommand::look(2.0), &Interrupt::default())
            .unwrap();
        let frame = last(&mut camera);
        assert_eq!(camera.frame().unwrap().summary.sequence, 1);
        assert_eq!(camera.frame().unwrap().pixels.len(), 640 * 480);
        assert!(
            frame.mean_adu > 590.0 && frame.mean_adu < 700.0,
            "{frame:?}"
        );
        assert!(
            frame.stars.len() >= 5,
            "the finder sees most of the ten stars: {:?}",
            frame.stars
        );
        let brightest = &frame.stars[0];
        assert!(brightest.hfr > 1.0 && brightest.hfr < 3.0, "{brightest:?}");
        assert!(
            frame
                .stars
                .iter()
                .all(|s| (s.x - 17.0).abs() > 2.0 || (s.y - 23.0).abs() > 2.0),
            "the hot pixel is not a star"
        );

        camera
            .command(&DeviceCommand::look(2.0), &Interrupt::default())
            .unwrap();
        assert_eq!(camera.frame().unwrap().summary.sequence, 2);
    }

    #[test]
    fn bad_exposures_and_other_commands_are_refused() {
        let mut camera = SimCamera::default();
        for seconds in [0.0, -1.0, f64::NAN, 4000.0] {
            assert!(matches!(
                camera.command(&DeviceCommand::look(seconds), &Interrupt::default()),
                Err(DeviceError::Rejected(_))
            ));
        }
        assert!(matches!(
            camera.command(&DeviceCommand::Park {}, &Interrupt::default()),
            Err(DeviceError::Rejected(_))
        ));
    }

    fn move_to(driver: &mut dyn Driver, position: i32) {
        driver
            .command(
                &DeviceCommand::MoveFocuser { position },
                &Interrupt::default(),
            )
            .unwrap();
    }

    fn focuser_state(driver: &mut dyn Driver) -> FocuserState {
        match driver.state().unwrap() {
            DeviceState::Focuser(f) => f,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_drive_has_slack() {
        let link = FocusLink::default();
        let mut focuser = SimFocuser::new(1000, 5000, 40, link.clone());
        move_to(&mut focuser, 1200);
        assert_eq!(link.optics(), 1160, "dragged from behind");
        move_to(&mut focuser, 1180);
        assert_eq!(link.optics(), 1160, "the reversal is inside the slack");
        move_to(&mut focuser, 1100);
        assert_eq!(link.optics(), 1100, "pushed from in front");
        assert_eq!(focuser_state(&mut focuser).position, 1100);
        assert!(matches!(
            focuser.command(
                &DeviceCommand::MoveFocuser { position: 5001 },
                &Interrupt::default()
            ),
            Err(DeviceError::Rejected(_))
        ));
    }

    #[test]
    fn compensation_makes_a_position_repeatable() {
        use capture_device::{BacklashConfig, Compensated};
        use capture_types::FocusDirection;

        let optics_at_1000 = |overshoot| {
            let link = FocusLink::default();
            let config = BacklashConfig {
                approach: FocusDirection::Outward,
                overshoot,
            };
            let mut focuser = Compensated::new(
                Box::new(SimFocuser::new(2000, 5000, 40, link.clone())),
                config,
            );
            move_to(&mut focuser, 1000);
            let from_above = link.optics();
            move_to(&mut focuser, 500);
            move_to(&mut focuser, 1000);
            let from_below = link.optics();
            (from_above, from_below, focuser_state(&mut focuser))
        };

        let (above, below, state) = optics_at_1000(100);
        assert_eq!(above, below, "both approaches end outward");
        assert_eq!(above, 960);
        assert_eq!(state.last_direction, Some(FocusDirection::Outward));
        assert!(!state.uncompensated);

        let (above, below, _) = optics_at_1000(0);
        assert_eq!(above - below, 40, "without it the slack shows");
    }

    #[test]
    fn a_survey_sees_the_slack_and_a_normal_move_takes_it_back_up() {
        use capture_device::{BacklashConfig, Compensated};
        use capture_types::FocusDirection;
        let link = FocusLink::default();
        let mut f = Compensated::new(
            Box::new(SimFocuser::new(2000, 5000, 40, link.clone())),
            BacklashConfig {
                approach: FocusDirection::Outward,
                overshoot: 100,
            },
        );
        let interrupt = Interrupt::default();
        f.survey_move(1000, &interrupt).unwrap();
        assert_eq!(link.optics(), 1000);
        assert!(focuser_state(&mut f).uncompensated);
        assert!(matches!(
            f.survey_move(6000, &interrupt),
            Err(DeviceError::Rejected(_))
        ));
        // Moving just ten steps outward hasn't taken up forty steps of slack.
        f.survey_move(1010, &interrupt).unwrap();
        assert_eq!(link.optics(), 1000);
        move_to(&mut f, 1010);
        assert_eq!(link.optics(), 970);
        assert!(!focuser_state(&mut f).uncompensated);
    }

    #[test]
    fn the_last_direction_starts_unknown_and_cramped_moves_are_flagged() {
        use capture_device::{BacklashConfig, Compensated};
        use capture_types::FocusDirection;

        let config = BacklashConfig {
            approach: FocusDirection::Outward,
            overshoot: 100,
        };
        let mut focuser = Compensated::new(
            Box::new(SimFocuser::new(50, 5000, 40, FocusLink::default())),
            config,
        );
        assert_eq!(focuser_state(&mut focuser).last_direction, None);
        move_to(&mut focuser, 20);
        let state = focuser_state(&mut focuser);
        assert!(state.uncompensated, "no room to overshoot below 20");
        assert_eq!(state.last_direction, Some(FocusDirection::Inward));
        assert!(matches!(
            focuser.command(
                &DeviceCommand::MoveFocuser { position: -5 },
                &Interrupt::default()
            ),
            Err(DeviceError::Rejected(_))
        ));
        move_to(&mut focuser, 300);
        assert!(!focuser_state(&mut focuser).uncompensated);
    }

    #[test]
    fn defocus_blurs_the_stars() {
        let link = FocusLink::new(1000);
        let mut camera = SimCamera::default().with_defocus(
            "Simulated main camera",
            Defocus {
                link: link.clone(),
                best: 1000,
                sigma_per_step: 0.01,
            },
        );
        camera
            .command(&DeviceCommand::look(2.0), &Interrupt::default())
            .unwrap();
        let sharp = last(&mut camera).hfr.unwrap().median;
        link.set(1250);
        camera
            .command(&DeviceCommand::look(2.0), &Interrupt::default())
            .unwrap();
        let soft = last(&mut camera).hfr.unwrap().median;
        assert!(soft > sharp * 1.5, "{sharp} then {soft}");
        assert_eq!(camera.info().name, "Simulated main camera");
    }

    #[test]
    fn the_wheel_selects_slots_it_has() {
        let mut wheel = SimFilterWheel::default().with_slot_time(Duration::ZERO);
        wheel
            .command(
                &DeviceCommand::SelectFilter { slot: 4 },
                &Interrupt::default(),
            )
            .unwrap();
        let DeviceState::FilterWheel(state) = wheel.state().unwrap() else {
            panic!()
        };
        assert_eq!(state.current, Some(4));
        assert_eq!(state.slots[4], "Ha");
        assert!(matches!(
            wheel.command(
                &DeviceCommand::SelectFilter { slot: 7 },
                &Interrupt::default()
            ),
            Err(DeviceError::Rejected(_))
        ));
        assert!(matches!(
            wheel.command(&DeviceCommand::Park {}, &Interrupt::default()),
            Err(DeviceError::Rejected(_))
        ));
    }

    /// Runs a command and raises an abort `after` it started.
    fn aborted(driver: &mut dyn Driver, command: DeviceCommand, after: Duration) -> DeviceError {
        let interrupt = Interrupt::default();
        let raiser = interrupt.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(after);
            raiser.raise();
        });
        let result = driver.command(&command, &interrupt);
        thread.join().unwrap();
        result.unwrap_err()
    }

    #[test]
    fn an_abort_stops_a_focuser_partway_and_an_exposure_at_once() {
        let soon = Duration::from_millis(50);
        let link = FocusLink::default();
        let mut focuser = SimFocuser::new(5000, 10_000, 40, link.clone())
            .with_step_time(Duration::from_millis(1));
        let error = aborted(
            &mut focuser,
            DeviceCommand::MoveFocuser { position: 0 },
            soon,
        );
        assert!(matches!(error, DeviceError::Aborted(_)), "{error:?}");
        let DeviceState::Focuser(state) = focuser.state().unwrap() else {
            panic!("not a focuser")
        };
        assert!(
            (1000..4990).contains(&state.position),
            "partway: {}",
            state.position
        );

        let mut camera = SimCamera::default().in_real_time();
        let error = aborted(&mut camera, DeviceCommand::look(60.0), soon);
        assert!(matches!(error, DeviceError::Aborted(_)), "{error:?}");
        assert!(camera.frame().is_none(), "the frame is discarded");
    }
}
