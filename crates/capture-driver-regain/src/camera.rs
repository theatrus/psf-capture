//! A camera through `regain-core`'s camera session.
//!
//! The session owns the worker process, its replacement after a fault, and
//! the settings to re-apply to a new worker. Bins and crops are specified
//! in the coordinates of the returned image.
//!
//! The camera need not be there when the daemon starts, and is connected
//! again when it is lost. An exposure connects it too, in regain's own way.
//! What it was set to is kept in a file, so that a run that is resumed after
//! a crash goes on with the same gain and a cold sensor.

use crate::worker::Retry;
use crate::{Connected, SEARCHING, Workers, runtime};
use anyhow::{Context, Result};
use capture_device::{
    DeviceError, Driver, DriverInfo, Frame, Interrupt, Sensor, Shot, frame, not_for,
};
use capture_types::{
    CameraModes, CameraSetting, CameraState, Cooler, DeviceClass, DeviceCommand, DeviceState,
    ExposureSettings, ImageType, Readout, Region, RegionLimits,
};
use chrono::{DateTime, Utc};
use regain_core::cooling::CoolingError;
use regain_core::{CancellationToken, Diagnostic, Exposure, Failure, RecoveryOptions, Selection};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest exposure a regain camera takes here, in seconds.
pub const MAX_EXPOSURE_SECONDS: f64 = 3600.0;
/// How often an idle camera's temperature is read.
const TEMPERATURE_POLL: Duration = Duration::from_secs(5);
/// How long a camera that failed is left alone, as regain does.
const REST: Duration = Duration::from_secs(5);
/// How long a setting may take, with its readback.
const SETTING_TIMEOUT: Duration = Duration::from_secs(20);

/// Which camera to open.
#[derive(Debug, Clone)]
pub struct CameraSelection {
    /// The model's name as regain's discovery reports it, such as
    /// "ZWO ASI2600MM Pro". regain's simulator is "ZWO Simulated".
    pub name: String,
    /// The camera's serial, to choose one of two of the same model.
    pub serial: Option<String>,
    /// Use regain's Direct USB backend instead of the vendor SDK.
    pub direct: bool,
    /// The file that keeps what the camera is set to. Without one it starts
    /// with its own settings each time.
    pub settings: Option<PathBuf>,
}

impl CameraSelection {
    /// regain's simulated ZWO camera, through the SDK backend.
    pub fn simulated() -> Self {
        Self {
            name: "ZWO Simulated".into(),
            serial: None,
            direct: false,
            settings: None,
        }
    }
}

/// What someone has set the camera to. None leaves the camera's own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// Whose these are. Another camera in its place starts with its own.
    model: String,
    #[serde(default)]
    serial: Option<String>,
    gain: Option<i32>,
    offset: Option<i32>,
    cool_to_c: Option<i32>,
}

impl Settings {
    fn read(file: Option<&Path>, model: &str) -> Self {
        let none = || Self {
            model: model.into(),
            ..Self::default()
        };
        let Some(file) = file.filter(|f| f.exists()) else {
            return none();
        };
        let read = std::fs::read(file).context("Could not read it");
        match read.and_then(|text| Ok(serde_json::from_slice::<Self>(&text)?)) {
            Ok(kept) if kept.model == model => kept,
            Ok(_) => none(),
            Err(e) => {
                tracing::warn!("the camera settings in {} are lost: {e:#}", file.display());
                none()
            }
        }
    }

    fn write(&self, file: Option<&Path>) {
        let Some(file) = file else { return };
        let new = file.with_extension("new");
        let written = serde_json::to_vec(&self)
            .map_err(std::io::Error::other)
            .and_then(|text| std::fs::write(&new, text))
            .and_then(|()| std::fs::rename(&new, file));
        if let Err(e) = written {
            tracing::error!("could not keep the camera's settings: {e}");
        }
    }
}

/// A camera through a regain camera session.
pub struct RegainCamera {
    workers: Workers,
    camera: CameraSelection,
    settings: Settings,
    cooling_window: Option<(u64, u64)>,
    /// None until the camera has been there for the first time.
    open: Option<Open>,
    retry: Retry,
    sequence: u64,
    last: Option<Frame>,
}

struct Open {
    session: regain_core::Session,
    // Restore before accepting another exposure, also after a worker restart.
    restore_controls: Vec<(i32, i32)>,
    width: u32,
    height: u32,
    /// The session has lost its worker, and this driver has said so.
    failing: bool,
    /// When the temperature was read last.
    read_at: Instant,
    temperature_at_ms: Option<u64>,
    // dropped after the session, whose worker it drives
    runtime: tokio::runtime::Runtime,
    _connected: Connected,
}

impl Open {
    /// Whether the session has its worker. It keeps saying it is connected
    /// after a failure, because the next exposure starts another.
    fn alive(&self) -> bool {
        let status = self.session.snapshot();
        status.connected && status.control_connection_available
    }

    fn restore_controls(&mut self) -> Result<(), DeviceError> {
        while let Some(&(control, value)) = self.restore_controls.last() {
            self.set(control, value)?;
            self.restore_controls.pop();
        }
        Ok(())
    }

    fn override_controls(
        &mut self,
        state: &CameraState,
        settings: ExposureSettings,
    ) -> Result<(), DeviceError> {
        for (control, given, usual) in [
            (GAIN, settings.gain, state.gain),
            (OFFSET, settings.offset, state.offset),
        ] {
            if let (Some(value), Some(original)) = (given, usual)
                && value != original.value
            {
                self.restore_controls.push((control, original.value));
                self.set(control, value)?;
            }
        }
        Ok(())
    }

    /// Writes one of the camera's controls, and reads it back.
    fn set(&mut self, control: i32, value: i32) -> Result<(), DeviceError> {
        let Self {
            session, runtime, ..
        } = self;
        let token = CancellationToken::new();
        let value = i64::from(value);
        let set = runtime.block_on(async {
            if matches!(control, GAIN | OFFSET) {
                let deadline = tokio::time::Instant::now() + SETTING_TIMEOUT;
                let set = session.set_imaging_control(control, value, deadline, &token);
                return set.await.map(|_| ());
            }
            let receipt = session.cooling().submit(control, value, SETTING_TIMEOUT)?;
            session.service_cooling(&token).await?;
            receipt.wait().await?;
            Ok(())
        });
        set.map_err(classify)
    }

    /// The limits of a control that can be written.
    fn limits(&self, control: i32) -> Option<(i32, i32)> {
        let status = self.session.snapshot();
        let control = status.controls.get(&control).filter(|c| c.writable)?;
        let whole = |v: i64| v.clamp(i32::MIN.into(), i32::MAX.into()) as i32;
        Some((whole(control.min), whole(control.max)))
    }

    /// Refuses what the camera cannot be set to, before anything is sent.
    fn check(&self, control: i32, value: i32) -> Result<(), DeviceError> {
        let what = match control {
            GAIN => "gain",
            OFFSET => "offset",
            _ => "cooler",
        };
        match self.limits(control) {
            None => Err(DeviceError::Rejected(format!("The camera has no {what}"))),
            Some((min, max)) if !(min..=max).contains(&value) => Err(DeviceError::Rejected(
                format!("The camera's {what} takes {min} to {max}, not {value}"),
            )),
            Some(_) => Ok(()),
        }
    }

    fn cool(&mut self, target_c: i32) -> Result<(), DeviceError> {
        self.check(TARGET_TEMPERATURE, target_c)?;
        // the target first, or it would cool to the last one meanwhile
        self.set(TARGET_TEMPERATURE, target_c)?;
        self.set(COOLER_ON, 1)
    }

    /// Sets a camera that was just opened as it was.
    fn restore(&mut self, settings: &Settings) -> Result<(), DeviceError> {
        let mut each = |control, value: Option<i32>| {
            let Some(value) = value else { return Ok(()) };
            let set = match control {
                TARGET_TEMPERATURE => self.cool(value),
                _ => self
                    .check(control, value)
                    .and_then(|()| self.set(control, value)),
            };
            match set {
                Err(DeviceError::Rejected(why)) => {
                    // another camera's settings, perhaps
                    tracing::warn!("a kept camera setting does not fit: {why}");
                    Ok(())
                }
                other => other,
            }
        };
        each(GAIN, settings.gain)?;
        each(OFFSET, settings.offset)?;
        each(TARGET_TEMPERATURE, settings.cool_to_c)
    }
}

impl RegainCamera {
    /// The camera `camera` names. It is connected by the owner's first look,
    /// and again whenever it is lost.
    pub fn new(workers: &Workers, camera: CameraSelection) -> Self {
        Self {
            workers: workers.clone(),
            settings: Settings::read(camera.settings.as_deref(), &camera.name),
            cooling_window: None,
            camera,
            open: None,
            retry: Retry::new("the camera"),
            sequence: 0,
            last: None,
        }
    }

    /// The process that has the camera, while it is connected.
    pub fn worker_id(&self) -> Option<u32> {
        self.open.as_ref()?.session.snapshot().process_id
    }

    /// The daemon supplies the time window of a matching, resolved
    /// checkpoint. Never transfer a cooler setting across an unknown gap.
    pub fn with_cooling_evidence(
        mut self,
        evidence: Option<capture_types::CoolingEvidence>,
    ) -> Self {
        match evidence {
            Some(e)
                if Some(e.target_c) == self.settings.cool_to_c
                    && self.settings.serial.as_ref().is_some_and(|serial| {
                        !serial.trim().is_empty()
                            && e.model == format!("{}, serial {serial}", self.settings.model)
                    }) =>
            {
                self.cooling_window = Some((e.from_ms, e.until_ms));
            }
            _ => self.settings.cool_to_c = None,
        }
        self
    }

    fn connect(&mut self) -> Result<Open> {
        let camera = &self.camera;
        let connected = self.workers.connected()?;
        let runtime = runtime()?;
        let selection = Selection {
            name: camera.name.clone(),
            serial: camera.serial.clone(),
            direct: camera.direct,
            sdk_fallback: false,
            recovery: RecoveryOptions::default(),
        };
        let needs_sdk = selection.vendor() == "zwo" && !camera.direct;
        let regain = self.workers.regain(needs_sdk)?;
        let mut session = regain_core::Session::new(selection, regain, diagnostics())?;
        let token = CancellationToken::new();
        runtime.block_on(session.connect(&token))?;
        let info = session.snapshot().info;
        let dimension = |key: &str| {
            info[key]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0)
                .with_context(|| format!("regain reported no {key} for the camera"))
        };
        let (width, height) = (dimension("width")?, dimension("height")?);
        let mut open = Open {
            session,
            restore_controls: Vec::new(),
            width,
            height,
            failing: false,
            read_at: Instant::now(),
            temperature_at_ms: Some(frame::now_ms()),
            runtime,
            _connected: connected,
        };
        let serial = open
            .session
            .snapshot()
            .serial
            .filter(|s| !s.trim().is_empty());
        if serial.is_none() || serial != self.settings.serial {
            self.settings = Settings {
                model: camera.name.clone(),
                serial,
                ..Default::default()
            };
        }
        if let Some((from, until)) = self.cooling_window
            && !(from..=until).contains(&frame::now_ms())
        {
            self.settings.cool_to_c = None;
        }
        if let Err(e) = open.restore(&self.settings) {
            open.runtime.block_on(open.session.close());
            return Err(anyhow::anyhow!("Its settings were not restored: {e}"));
        }
        self.cooling_window = None;
        tracing::info!(name = camera.name, "the camera is connected");
        Ok(open)
    }

    /// Has the session start another worker, which goes on cooling where the
    /// last one was. That needs the camera's serial.
    fn reconnect(open: &mut Open) -> Result<()> {
        let token = CancellationToken::new();
        let Open {
            session, runtime, ..
        } = open;
        runtime.block_on(async {
            session.connect(&token).await?;
            session.refresh(&token).await
        })?;
        open.read_at = Instant::now();
        open.temperature_at_ms = Some(frame::now_ms());
        Ok(())
    }

    /// The connected camera. If it is not there, and it is time to try,
    /// this connects it.
    fn look(&mut self) -> Result<&mut Open, DeviceError> {
        if self.workers.searching() {
            if let Some(mut open) = self.open.take() {
                // it is cooled again when it is back
                open.runtime.block_on(open.session.close());
                self.retry.let_go(SEARCHING);
            }
            return Err(self.retry.lost());
        }
        if let Some(open) = &mut self.open {
            if open.alive() {
                open.failing = false;
            } else if !open.failing {
                open.failing = true;
                let status = open.session.snapshot();
                let why = status.error.or(status.retry.last_failure);
                let why = why.unwrap_or_else(|| "The camera's worker ended".into());
                let lost = self.retry.gone(why);
                self.retry.after(REST);
                return Err(lost);
            }
        }
        let open = match self.open.take() {
            Some(open) if !open.failing => open,
            kept if !self.retry.due() => {
                self.open = kept;
                return Err(self.retry.lost());
            }
            Some(mut open) if open.session.snapshot().serial.is_some() => {
                let connected = Self::reconnect(&mut open);
                if let Err(e) = connected {
                    // kept, for what it knows of the cooler
                    self.open = Some(open);
                    return Err(self.retry.failed(&e));
                }
                tracing::info!(name = self.camera.name, "the camera is connected again");
                open.failing = false;
                open
            }
            _ => self.connect().map_err(|e| self.retry.failed(&e))?,
        };
        self.retry.connected();
        let open = self.open.insert(open);
        open.restore_controls()?;
        Ok(open)
    }

    fn change(
        &mut self,
        change: impl FnOnce(&mut Open, &mut Settings) -> Result<(), DeviceError>,
    ) -> Result<(), DeviceError> {
        let Some(open) = self.open.as_mut().filter(|open| open.alive()) else {
            return Err(self.retry.lost());
        };
        open.restore_controls()?;
        let mut settings = self.settings.clone();
        change(open, &mut settings)?;
        settings.write(self.camera.settings.as_deref());
        self.settings = settings;
        Ok(())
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
        let DeviceState::Camera(state) = self.state()? else {
            unreachable!()
        };
        let readout = state.readout(settings).map_err(DeviceError::Rejected)?;
        let result = self
            .open
            .as_mut()
            .expect("connected")
            .override_controls(&state, settings)
            .and_then(|()| self.capture(seconds, image_type, readout, interrupt));
        // A completed frame still belongs to this exposure if a control
        // failed on the way back. The next state read retries restoration.
        if let Some(open) = self.open.as_mut()
            && let Err(e) = open.restore_controls()
        {
            tracing::warn!(error=%e,"waiting to restore camera settings");
        }
        result
    }

    fn capture(
        &mut self,
        seconds: f64,
        image_type: ImageType,
        readout: Readout,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        // a camera with a shutter keeps it closed for these
        let dark = matches!(image_type, ImageType::Dark | ImageType::Bias);
        let Some(Open {
            session, runtime, ..
        }) = &mut self.open
        else {
            return Err(self.retry.lost());
        };
        let Region {
            x,
            y,
            width,
            height,
        } = readout.region;
        let exposure = Exposure {
            width,
            height,
            bin: readout.bin,
            x,
            y,
            microseconds: (seconds * 1e6).round().max(1.0) as u64,
            dark,
        };
        let asked_at_ms = frame::now_ms();
        let taken = runtime
            .block_on(async {
                // a token of its own: a cancelled one stays cancelled
                let token = CancellationToken::new();
                let capture = session.capture(exposure, &token);
                tokio::pin!(capture);
                tokio::select! {
                    taken = &mut capture => taken,
                    () = interrupt.raised() => {
                        // the session stops the camera, and answers once
                        // it has
                        token.cancel();
                        capture.await
                    }
                }
            })
            .map_err(classify)?;
        let pixels = frame::pixels_from_le_bytes(&taken.pixels)?;
        let e = &taken.exposure;
        let mut sensor = sensor(&session.snapshot());
        sensor.readout = Some(Readout {
            bin: e.bin,
            readout_mode: readout.readout_mode,
            region: Region {
                x: e.x,
                y: e.y,
                width: e.width,
                height: e.height,
            },
        });
        sensor.bayer = sensor.bayer.and_then(|bayer| shifted_bayer(bayer, e));
        self.sequence += 1;
        self.last = Some(Frame::new(
            taken.exposure.width as usize,
            taken.exposure.height as usize,
            pixels,
            Shot {
                sequence: self.sequence,
                seconds,
                image_type,
                // regain may have had to take it again, so its own time
                started_at_ms: started(&taken.metadata).unwrap_or(asked_at_ms),
                sensor,
            },
        )?);
        Ok(())
    }
}

/// When regain started the exposure it returned.
fn started(metadata: &serde_json::Value) -> Option<u64> {
    let started: DateTime<Utc> = metadata["startedUtc"].as_str()?.parse().ok()?;
    u64::try_from(started.timestamp_millis()).ok()
}

/// ZWO's numbers for its controls, which regain keeps.
const GAIN: i32 = 0;
const OFFSET: i32 = 5;
const TEMPERATURE: i32 = 8;
const COOLER_POWER: i32 = 15;
const TARGET_TEMPERATURE: i32 = 16;
const COOLER_ON: i32 = 17;

fn modes(info: &serde_json::Value) -> CameraModes {
    let number = |key: &str| {
        info.get(key)
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0)
    };
    let mut bins: Vec<u32> = info["bins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| u32::try_from(b.as_u64()?).ok())
        .filter(|&b| b > 0)
        .collect();
    bins.sort_unstable();
    bins.dedup();
    let alignment = number("originAlignment");
    CameraModes {
        bins,
        readout_modes: vec![0],
        region: Some(RegionLimits {
            min_width: number("minimumWidth").unwrap_or(8),
            min_height: number("minimumHeight").unwrap_or(2),
            x_alignment: alignment
                .or_else(|| number("originAlignmentX"))
                .unwrap_or(1),
            y_alignment: number("originAlignmentY").unwrap_or(if alignment.is_some() {
                2
            } else {
                1
            }),
            width_step: 8,
            height_step: 2,
        }),
    }
}

// A shifted crop starts on a different colour. Do not guess a Bayer
// pattern once the camera has combined sensor pixels.
fn shifted_bayer(bayer: &str, e: &Exposure) -> Option<&'static str> {
    Sensor::bayer_at(bayer, e.bin, e.x, e.y)
}

/// What regain knows of the camera, for the frame's header.
fn sensor(status: &regain_core::Status) -> Sensor {
    let info = &status.info;
    let value = |control| status.values.get(&control).copied();
    Sensor {
        readout: None,
        model: info["name"].as_str().unwrap_or_default().into(),
        gain: value(GAIN),
        offset: value(OFFSET),
        pixel_um: info["pixelSize"].as_f64().filter(|&um| um > 0.0),
        bayer: match (info["color"].as_bool(), info["bayer"].as_u64()) {
            (Some(true), Some(0)) => Some("RGGB"),
            (Some(true), Some(1)) => Some("BGGR"),
            (Some(true), Some(2)) => Some("GRBG"),
            (Some(true), Some(3)) => Some("GBRG"),
            _ => None,
        },
        // tenths of a degree, unlike the target
        temperature_c: value(TEMPERATURE).map(|t| t as f64 / 10.0),
        target_c: value(COOLER_ON)
            .filter(|&on| on != 0)
            .and_then(|_| value(TARGET_TEMPERATURE))
            .map(|t| t as f64),
    }
}

/// Sorts a failed session call into the five results. An exposure moves
/// nothing, so a failure that is not a refusal is one to retry within
/// budget; the session has already run its own recovery.
fn classify(error: anyhow::Error) -> DeviceError {
    let message = format!("{error:#}");
    match error.downcast_ref::<CoolingError>() {
        Some(CoolingError::Invalid(_)) => return DeviceError::Rejected(message),
        Some(CoolingError::Unavailable) => return DeviceError::Lost(message),
        Some(CoolingError::Uncertain { .. }) => return DeviceError::Uncertain(message),
        _ => {}
    }
    match error.downcast_ref::<Failure>() {
        Some(Failure::Invalid(_)) => DeviceError::Rejected(message),
        Some(Failure::Cancelled) => DeviceError::Aborted("The exposure was aborted".into()),
        Some(Failure::UncertainControl { .. }) => DeviceError::Uncertain(message),
        _ => DeviceError::Failed(message),
    }
}

/// regain's diagnostics, into the daemon's log. A worker's routine records
/// are debug; its warnings and errors keep their level.
pub(crate) fn diagnostics() -> Diagnostic {
    Arc::new(|level, event, message| match level {
        "error" => tracing::error!(target: "regain", event, "{message}"),
        "warning" | "warn" => tracing::warn!(target: "regain", event, "{message}"),
        _ => tracing::debug!(target: "regain", event, "{message}"),
    })
}

impl Driver for RegainCamera {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Camera,
            name: match &self.camera.serial {
                Some(serial) => format!("{} ({serial})", self.camera.name),
                None => self.camera.name.clone(),
            },
            backend: self.workers.backend(),
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let open = self.look()?;
        let (width, height) = (open.width, open.height);
        if open.read_at.elapsed() >= TEMPERATURE_POLL {
            open.read_at = Instant::now();
            let token = CancellationToken::new();
            let read = open.session.refresh_environment(&token);
            if let Err(e) = open.runtime.block_on(read) {
                tracing::debug!("the camera's temperature was not read: {e:#}");
                open.temperature_at_ms = None;
                // that ends its worker, which this look finds
                self.look()?;
            } else {
                open.temperature_at_ms = Some(frame::now_ms());
            }
        }
        let name = self.camera.name.clone();
        let last_frame = self.last.as_ref().map(|f| f.summary.clone());
        let open = self.look()?;
        let status = open.session.snapshot();
        let value = |control: i32| {
            let value = status.values.get(&control)?;
            i32::try_from(*value).ok()
        };
        let setting = |control| {
            let (min, max) = open.limits(control)?;
            let value = value(control)?;
            Some(CameraSetting { value, min, max })
        };
        let cooler = open.limits(COOLER_ON).and(open.limits(TARGET_TEMPERATURE));
        Ok(DeviceState::Camera(CameraState {
            // A fresh exclusive session has no pending request. The owner
            // cannot poll this driver while its exposure is outstanding.
            busy: Some(false),
            model: Some(match &status.serial {
                Some(serial) => format!("{name}, serial {serial}"),
                None => name,
            }),
            width,
            height,
            modes: modes(&status.info),
            gain: setting(GAIN),
            offset: setting(OFFSET),
            temperature_c: sensor(&status).temperature_c,
            temperature_at_ms: open.temperature_at_ms,
            cooler: cooler.map(|(min_c, max_c)| Cooler {
                target_c: value(COOLER_ON)
                    .filter(|&on| on != 0)
                    .and_then(|_| value(TARGET_TEMPERATURE)),
                power_percent: value(COOLER_POWER),
                min_c,
                max_c,
            }),
            last_frame,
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
            DeviceCommand::SetCamera { gain, offset } => {
                if gain.or(offset).is_none() {
                    return Err(DeviceError::Rejected(
                        "Give the gain, the offset or both".into(),
                    ));
                }
                self.change(|open, settings| {
                    let given = [(GAIN, gain), (OFFSET, offset)];
                    let given = given.map(|(control, value)| value.map(|v| (control, v)));
                    for (control, value) in given.into_iter().flatten() {
                        open.check(control, value)?;
                    }
                    for (control, value) in given.into_iter().flatten() {
                        open.set(control, value)?;
                    }
                    settings.gain = gain.or(settings.gain);
                    settings.offset = offset.or(settings.offset);
                    Ok(())
                })
            }
            DeviceCommand::Cool { target_c } => self.change(|open, settings| {
                open.cool(target_c)?;
                settings.cool_to_c = Some(target_c);
                Ok(())
            }),
            DeviceCommand::CoolerOff {} => self.change(|open, settings| {
                open.check(COOLER_ON, 0)?;
                open.set(COOLER_ON, 0)?;
                settings.cool_to_c = None;
                Ok(())
            }),
            // it has ended any exposure by the time it runs
            DeviceCommand::Abort {} => Ok(()),
            _ => Err(not_for(DeviceClass::Camera, command)),
        }
    }

    fn close(&mut self) {
        if let Some(Open {
            session, runtime, ..
        }) = &mut self.open
        {
            // which turns the cooler off
            runtime.block_on(session.close());
        }
        // so it stays off at the next start, unlike after a crash
        if self.workers.stays_cold(self.camera.settings.as_ref()) {
            return;
        }
        if self.settings.cool_to_c.take().is_some() {
            self.settings.write(self.camera.settings.as_deref());
        }
    }
}
