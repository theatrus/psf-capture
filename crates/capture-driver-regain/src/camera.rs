//! A camera through `regain-core`'s camera session.
//!
//! The session owns the worker process, its replacement after a fault, and
//! the settings to re-apply to a new worker. This driver asks it for full
//! frames and measures them.

use crate::{Workers, connect_apart, runtime};
use anyhow::{Context, Result};
use capture_device::{DeviceError, Driver, DriverInfo, Frame, Interrupt, frame, not_for};
use capture_types::{Backend, CameraState, DeviceClass, DeviceCommand, DeviceState};
use regain_core::{CancellationToken, Diagnostic, Exposure, Failure, RecoveryOptions, Selection};
use std::path::PathBuf;
use std::sync::Arc;

/// The longest exposure a regain camera takes here, in seconds.
pub const MAX_EXPOSURE_SECONDS: f64 = 3600.0;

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
    /// The vendor SDK library. Defaults to the one beside the worker.
    pub sdk: Option<PathBuf>,
}

impl CameraSelection {
    /// regain's simulated ZWO camera, through the SDK backend.
    pub fn simulated() -> Self {
        Self {
            name: "ZWO Simulated".into(),
            serial: None,
            direct: false,
            sdk: None,
        }
    }
}

/// A camera through a regain camera session.
pub struct RegainCamera {
    name: String,
    session: regain_core::Session,
    width: u32,
    height: u32,
    sequence: u64,
    last: Option<Frame>,
    // dropped after the session, whose worker it drives
    runtime: tokio::runtime::Runtime,
}

impl RegainCamera {
    /// Opens the camera, starting its worker. Blocks until the camera
    /// answers or fails.
    pub fn connect(workers: &Workers, camera: CameraSelection) -> Result<Self> {
        let workers = workers.clone();
        connect_apart(move || Self::open(workers, camera))
    }

    fn open(workers: Workers, camera: CameraSelection) -> Result<Self> {
        let runtime = runtime()?;
        let library = if cfg!(windows) {
            "ASICamera2.dll"
        } else if cfg!(target_os = "macos") {
            "libASICamera2.dylib"
        } else {
            "libASICamera2.so"
        };
        let regain = regain_core::Runtime {
            directory: workers.directory().to_owned(),
            sdk: camera
                .sdk
                .clone()
                .unwrap_or_else(|| workers.directory().join(library)),
            simulate: workers.simulate(),
            sdk_simulation: None,
        };
        let selection = Selection {
            name: camera.name.clone(),
            serial: camera.serial.clone(),
            direct: camera.direct,
            sdk_fallback: false,
            recovery: RecoveryOptions::default(),
        };
        let mut session = regain_core::Session::new(selection, regain, diagnostics())?;
        let token = CancellationToken::new();
        runtime
            .block_on(session.connect(&token))
            .with_context(|| format!("Could not open {}", camera.name))?;
        let info = session.snapshot().info;
        let dimension = |key: &str| {
            info[key]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0)
                .with_context(|| format!("regain reported no {key} for {}", camera.name))
        };
        let (width, height) = (dimension("width")?, dimension("height")?);
        let serial = session.snapshot().serial.unwrap_or_default();
        Ok(Self {
            name: if serial.is_empty() {
                camera.name
            } else {
                format!("{} ({serial})", camera.name)
            },
            session,
            width,
            height,
            sequence: 0,
            last: None,
            runtime,
        })
    }

    /// A full frame, cut to the sizes regain accepts: a width that is a
    /// multiple of 8 and a height that is even.
    fn full_frame(&self, microseconds: u64) -> Exposure {
        Exposure {
            width: self.width - self.width % 8,
            height: self.height - self.height % 2,
            bin: 1,
            x: 0,
            y: 0,
            microseconds,
            dark: false,
        }
    }

    fn expose(&mut self, seconds: f64, interrupt: &Interrupt) -> Result<(), DeviceError> {
        if !(seconds > 0.0 && seconds <= MAX_EXPOSURE_SECONDS) {
            return Err(DeviceError::Rejected(format!(
                "Exposure must be more than 0 and at most {MAX_EXPOSURE_SECONDS} s"
            )));
        }
        let exposure = self.full_frame((seconds * 1e6).round().max(1.0) as u64);
        let taken = self
            .runtime
            .block_on(async {
                // a token of its own: a cancelled one stays cancelled
                let token = CancellationToken::new();
                let capture = self.session.capture(exposure, &token);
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
        self.sequence += 1;
        self.last = Some(frame::measure(
            taken.exposure.width as usize,
            taken.exposure.height as usize,
            pixels,
            self.sequence,
            seconds,
        )?);
        Ok(())
    }
}

/// Sorts a failed session call into the five results. An exposure moves
/// nothing, so a failure that is not a refusal is one to retry within
/// budget; the session has already run its own recovery.
fn classify(error: anyhow::Error) -> DeviceError {
    let message = format!("{error:#}");
    match error.downcast_ref::<Failure>() {
        Some(Failure::Invalid(_)) => DeviceError::Rejected(message),
        Some(Failure::Cancelled) => DeviceError::Aborted("The exposure was aborted".into()),
        Some(Failure::UncertainControl { .. }) => DeviceError::Uncertain(message),
        _ => DeviceError::Failed(message),
    }
}

/// regain's diagnostics, into the daemon's log. A worker's routine records
/// are debug; its warnings and errors keep their level.
fn diagnostics() -> Diagnostic {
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
            name: self.name.clone(),
            backend: Backend::Regain,
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let status = self.session.snapshot();
        if !status.connected {
            // the next exposure reconnects; until then, say why it dropped
            return Err(DeviceError::Lost(
                status
                    .error
                    .or(status.retry.last_failure)
                    .unwrap_or_else(|| "The camera's worker is not connected".into()),
            ));
        }
        Ok(DeviceState::Camera(CameraState {
            width: self.width,
            height: self.height,
            last_frame: self.last.as_ref().map(|f| f.summary.clone()),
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
            DeviceCommand::Expose { seconds } => self.expose(seconds, interrupt),
            // it has ended any exposure by the time it runs
            DeviceCommand::Abort {} => Ok(()),
            _ => Err(not_for(DeviceClass::Camera, command)),
        }
    }

    fn close(&mut self) {
        self.runtime.block_on(self.session.close());
    }
}
