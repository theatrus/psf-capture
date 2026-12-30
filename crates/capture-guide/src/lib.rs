//! Guiding: the tomoshibi guider, on a rig's guide camera and mount.
//!
//! tomoshibi is a Rust port of PHD2's guiding core. It looks at each guide
//! frame, says how far the star has moved from its place, and which pulses
//! bring it back. This crate gives it the rig's devices, by way of their
//! owners, and tells the rig how it goes.
//!
//! Guiding has the guide camera to itself. It shares the mount: whatever
//! moves that, such as a slew, goes ahead and ends the guiding. An abort to
//! either ends it too.
//!
//! The first time, it calibrates: it moves the mount in small steps to see
//! which way the star goes. The calibration is kept, and used again until
//! the mount's guide rate or the camera's image scale is another one.
//! tomoshibi adjusts it for the declination. Each side of the pier has a
//! calibration of its own.
//!
//! What it does not do: choose the star's place in the frame, take darks,
//! or change its settings by itself. It looks for a lost star for as long
//! as it is let.

use capture_astro::ephemeris::Ephemeris;
use capture_device::{Claim, DeviceError, DeviceHandle, EndClaim, Rig, frame::now_ms};
use capture_store::StoreError;
use capture_tomoshibi::{Command, CommandError, Handle};
use capture_types::{
    AssistantRequest, Connection, DeviceClass, DeviceId, DeviceState, EventKind, GuideAssistant,
    GuideRequest, GuideSettings, GuideStage, Guiding, JournalRecord, MountState, PositionState,
};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::watch;
use tomoshibi::control::SettleParams;

mod calibration;
mod focus;
pub use focus::FocusHold;
mod clock;
mod darks;
mod devices;
mod evidence;
mod inspection;
pub use inspection::Inspection;
mod loss;
pub use loss::Loss;
pub mod recording;
pub mod replay;
mod work;
pub use work::motion::guide_motion;

use calibration::Calibrations;

fn digest(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What holds the devices, as others are told.
pub const NAME: &str = "Guiding";

/// The longest guide exposure, in seconds.
const LONGEST: f64 = 60.0;
/// The largest dither, in pixels.
const WIDEST: f64 = 100.0;

/// The rig's guiding. One mount is guided at a time.
pub struct Guider {
    rig: Arc<Rig>,
    shared: Arc<Shared>,
    calibrations: Arc<Calibrations>,
}

/// What the guiding under way shares with whoever asks about it.
pub(crate) struct Shared {
    now: watch::Sender<Now>,
    live: Mutex<Option<Live>>,
    losses: Mutex<loss::History>,
    darks: Arc<darks::Library>,
}

#[derive(Clone, Default)]
pub(crate) struct Now {
    pub guiding: Option<Guiding>,
    /// How often it has settled, or run out of time to.
    pub settles: u64,
    pub settled: bool,
}

/// The guiding under way.
pub(crate) struct Live {
    pub(crate) inspection: Option<inspection::Selection>,
    end: EndClaim,
    /// Someone asked for its end, so it did not fail.
    asked: bool,
    /// The guider itself, once it runs.
    pub guider: Option<Handle>,
    identity: Arc<()>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Option<Live>> {
        self.live.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn asked(&self) -> bool {
        self.lock().as_ref().is_some_and(|live| live.asked)
    }
}

fn rejected<T>(why: impl Into<String>) -> Result<T, DeviceError> {
    Err(DeviceError::Rejected(why.into()))
}

impl Guider {
    /// Reads how guiding last ended back from the journal.
    pub fn new(rig: Arc<Rig>) -> Self {
        let guiding = last(&rig).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the last guiding cannot be read");
            None
        });
        let now = Now {
            guiding,
            settles: 0,
            settled: false,
        };
        Self {
            rig,
            shared: Arc::new(Shared {
                now: watch::Sender::new(now),
                live: Mutex::default(),
                losses: Mutex::default(),
                darks: Arc::default(),
            }),
            calibrations: Arc::default(),
        }
    }

    /// Keeps the calibrations and the guide logs in `folder`. Without one,
    /// a calibration lasts as long as the process, and there are no logs.
    pub fn keep_in(&self, folder: PathBuf) {
        self.shared.darks.keep_in(&folder);
        self.calibrations.keep_in(folder);
    }

    /// The guiding under way, or the last one.
    pub fn latest(&self) -> Option<Guiding> {
        self.shared.now.borrow().guiding.clone()
    }

    /// Whether it could be asked for so. Returns the camera and its mount.
    pub fn check(
        &self,
        settings: &GuideSettings,
    ) -> Result<(&DeviceHandle, &DeviceHandle), DeviceError> {
        let id = &settings.camera;
        let camera = self.rig.get(&id.0);
        let Some(camera) = camera.filter(|c| c.info().class == DeviceClass::Camera) else {
            return rejected(format!("The rig has no camera {id}"));
        };
        let Some(mount) = self.rig.behind(id, DeviceClass::Mount) else {
            return rejected(format!("{id} has no mount"));
        };
        if !(settings.seconds >= 0.01 && settings.seconds <= LONGEST) {
            return rejected(format!("A guide exposure takes 0.01 to {LONGEST} s"));
        }
        if let Some(period) = settings.predictive_pec.and_then(|pec| pec.worm_seconds) {
            if !(1.0..=86400.0).contains(&period) {
                return rejected("Set a worm period from 1 to 86400 s, or leave it blank");
            }
            if period <= 2.0 * settings.seconds {
                return rejected("Keep exposures shorter than half a worm cycle");
            }
        }
        if settings
            .scale_arcsec
            .is_some_and(|scale| !(0.05..=60.0).contains(&scale))
        {
            return rejected("The guide camera's scale is 0.05″ to 60″ for each pixel");
        }
        if !(settings.settle_pixels > 0.0 && settings.settle_pixels <= WIDEST) {
            return rejected(format!("Settling is within {WIDEST} pixels at most"));
        }
        if settings.settle_within_seconds > 3600
            || settings.settle_seconds > settings.settle_within_seconds
        {
            return rejected("Settling may take an hour at most, and no less than it has to last");
        }
        if !mount_state(mount)?.can_guide {
            return rejected("The mount takes no guide pulses");
        }
        Ok((camera, mount))
    }

    /// Starts and returns at once; the rig's bus carries its progress. Must
    /// be called inside a Tokio runtime.
    pub fn start(&self, request: GuideRequest) -> Result<Guiding, DeviceError> {
        self.begin(request, None, None, ())
    }

    /// Start a run's own guide session on a verified moving field. No
    /// ordinary GuideRequest can install or inherit a shift.
    pub fn follow(
        &self,
        request: GuideRequest,
        table: Arc<Ephemeris>,
    ) -> Result<Guiding, DeviceError> {
        if !self.rig.site().is_some_and(|site| table.for_site(site)) {
            return rejected("Check the moving target site");
        }
        self.begin(request, Some(table), None, ())
    }

    /// Measure an already calibrated mount without corrections. The caller
    /// holds off other operations and keeps safety enlisted until the end.
    pub fn assistant(
        &self,
        request: AssistantRequest,
        reservation: impl Send + 'static,
    ) -> Result<Guiding, DeviceError> {
        let AssistantRequest {
            settings,
            duration_seconds,
            backlash,
        } = request;
        if !(15..=1800).contains(&duration_seconds) {
            return rejected("Measure for 15–1800 seconds");
        }
        if settings.scale_arcsec.is_none() {
            return rejected("Enter the calibrated guide scale");
        }
        if settings.seconds * 5. > f64::from(duration_seconds) {
            return rejected("Allow at least five guide exposures");
        }
        // Never recalibrate or apply corrections as a side effect of an
        // assistant request. Only the explicit Dec test can send pulses.
        self.begin(
            GuideRequest {
                settings,
                recalibrate: false,
            },
            None,
            Some(Box::new(GuideAssistant {
                duration_seconds,
                backlash,
                ..Default::default()
            })),
            reservation,
        )
    }

    fn begin(
        &self,
        request: GuideRequest,
        table: Option<Arc<Ephemeris>>,
        assistant: Option<Box<GuideAssistant>>,
        reservation: impl Send + 'static,
    ) -> Result<Guiding, DeviceError> {
        let (_, mount) = self.check(&request.settings)?;
        let at = mount_state(mount)?;
        if at.slewing {
            return rejected("The mount is slewing");
        }
        if at.parked {
            return rejected("The mount is parked. Unpark it first");
        }
        if at.position_state == PositionState::Unknown {
            return rejected("The mount does not know where it points. Find its home first");
        }
        if !at.tracking {
            return rejected("The mount does not track");
        }
        let motion = table
            .as_deref()
            .map(|field| guide_motion(field, &request.settings, now_ms()))
            .transpose()?;
        let mut live = self.shared.lock();
        if live.is_some() {
            return rejected("The rig is guiding already");
        }
        let mut camera = vec![request.settings.camera.clone()];
        camera.extend(
            self.rig
                .devices()
                .iter()
                .filter(|d| d.info().class == DeviceClass::Rotator)
                .map(|d| d.id().clone()),
        );
        let owner = if assistant.is_some() {
            // No manual or automatic science exposure can share the test.
            camera.extend(
                self.rig
                    .devices()
                    .iter()
                    .filter(|c| {
                        c.info().class == DeviceClass::Camera
                            && c.id() != &request.settings.camera
                            && self
                                .rig
                                .light_path(c.id())
                                .iter()
                                .any(|m| m.id() == mount.id())
                    })
                    .map(|c| c.id().clone()),
            );
            "Guide test"
        } else {
            NAME
        };
        let mut claim = Claim::take(self.rig.clone(), camera, owner)?;
        claim.guide(mount.id().clone())?;
        let guiding = Guiding {
            motion,
            assistant,
            retry_reason: None,
            correction: None,
            lost_since_ms: None,
            mount: mount.id().clone(),
            started_at_ms: now_ms(),
            stage: GuideStage::Starting {},
            calibration: None,
            rms: None,
            warning: None,
            steps: Vec::new(),
            request,
        };
        self.rig
            .record(JournalRecord::GuidingStarted {
                request: guiding.request.clone(),
                mount: guiding.mount.clone(),
            })
            .map_err(|e| {
                DeviceError::Failed(format!(
                    "The journal could not record it, so guiding was not started: {e}"
                ))
            })?;
        *live = Some(Live {
            inspection: None,
            end: claim.end(),
            asked: false,
            guider: None,
            identity: Arc::new(()),
        });
        self.shared.now.send_replace(Now {
            guiding: Some(guiding.clone()),
            settles: 0,
            settled: false,
        });
        drop(live);
        publish(&self.rig, &guiding);
        let (rig, shared) = (self.rig.clone(), self.shared.clone());
        let work = work::Work::new(
            self.rig.clone(),
            self.shared.clone(),
            self.calibrations.clone(),
            claim,
            tokio::runtime::Handle::current(),
            guiding.clone(),
            table,
        );
        let go = move || {
            // one that crashed lets its devices go, and must not seem to go on
            let stage = catch_unwind(AssertUnwindSafe(move || work.go())).unwrap_or_else(|_| {
                tracing::error!("guiding crashed");
                GuideStage::Failed {
                    reason: "Guiding crashed".into(),
                }
            });
            drop(reservation);
            finish(&rig, &shared, stage);
        };
        let thread = std::thread::Builder::new().name("guiding".into()).spawn(go);
        if let Err(e) = thread {
            let reason = format!("Guiding could not start: {e}");
            let stage = GuideStage::Failed {
                reason: reason.clone(),
            };
            finish(&self.rig, &self.shared, stage);
            return Err(DeviceError::Failed(reason));
        }
        Ok(guiding)
    }

    /// Safety and shutdown can cancel a manual test without ending a
    /// different guide session that has since taken the output.
    pub fn cancel_assistant(&self) {
        let mut live = self.shared.lock();
        if let Some(live) = live.as_mut()
            && self
                .shared
                .now
                .borrow()
                .guiding
                .as_ref()
                .is_some_and(|g| g.assistant.is_some())
        {
            live.asked = true;
            live.end.cancel();
        }
    }

    /// Ends the guiding under way. Returns whether there was any.
    pub fn stop(&self) -> bool {
        let mut live = self.shared.lock();
        if let Some(live) = live.as_mut() {
            live.asked = true;
            live.end.cancel();
        }
        live.is_some()
    }

    /// Waits until none is under way.
    pub async fn ended(&self) {
        let mut changes = self.shared.now.subscribe();
        let ended = |now: &Now| now.guiding.as_ref().is_none_or(|g| g.stage.ended());
        // the sender is `self`'s, so the wait cannot fail
        let _ = changes.wait_for(ended).await;
    }

    /// Whether a dither could go so far.
    pub fn check_dither(pixels: f64) -> Result<(), DeviceError> {
        if pixels > 0.0 && pixels <= WIDEST {
            return Ok(());
        }
        rejected(format!("A dither goes up to {WIDEST} pixels"))
    }

    /// Moves the star's place at random, by up to `pixels` along each axis.
    /// The mount follows as it guides. Returns once that has begun, with
    /// the number to give [`Guider::settled`].
    pub async fn dither(&self, pixels: f64) -> Result<u64, DeviceError> {
        Self::check_dither(pixels)?;
        let live = self.shared.lock().as_ref().and_then(|l| l.guider.clone());
        let now = self.shared.now.borrow().clone();
        let (Some(guider), Some(guiding)) = (live, now.guiding) else {
            return rejected("Nothing is guiding");
        };
        if guiding.stage != (GuideStage::Guiding {}) {
            return rejected("Guiding has not settled");
        }
        let command = Command::Dither {
            pixels,
            ra_only: false,
            settle: settle(&guiding.request.settings),
        };
        // it answers between two frames
        tokio::task::spawn_blocking(move || guider.call(command))
            .await
            .map_err(|e| DeviceError::Failed(e.to_string()))?
            .map_err(|e| match e {
                CommandError::Stopped => DeviceError::Failed("Guiding has ended".into()),
                e => DeviceError::Rejected(format!("Guiding cannot dither now: {e:?}")),
            })?;
        Ok(now.settles)
    }

    /// Waits until it has settled more than `before` times and has its
    /// star, or has ended, and returns how it stands. Zero waits for the
    /// first time, and a dither has a number of its own. One that ran out
    /// of time to settle guides on, with a warning.
    pub async fn settled(&self, before: u64) -> Option<Guiding> {
        let mut changes = self.shared.now.subscribe();
        let there = |now: &Now| match &now.guiding {
            Some(g) => {
                g.stage.ended() || (now.settles > before && g.stage == GuideStage::Guiding {})
            }
            None => true,
        };
        let now = changes.wait_for(there).await;
        now.ok().and_then(|now| now.guiding.clone())
    }
}

pub(crate) fn settle(settings: &GuideSettings) -> SettleParams {
    SettleParams::new(
        settings.settle_pixels,
        settings.settle_seconds,
        settings.settle_within_seconds,
    )
}

/// A connected mount's state.
pub(crate) fn mount_state(mount: &DeviceHandle) -> Result<MountState, DeviceError> {
    let now = mount.snapshot();
    match (now.connection, now.state) {
        (Connection::Connected, Some(DeviceState::Mount(state))) => Ok(state),
        (Connection::Faulted { reason }, _) => Err(DeviceError::Failed(format!(
            "The mount has a fault: {reason}"
        ))),
        _ => Err(DeviceError::Lost("The mount is not connected".into())),
    }
}

pub(crate) fn publish(rig: &Rig, guiding: &Guiding) {
    rig.bus().publish(EventKind::Guiding {
        guiding: Box::new(guiding.clone()),
    });
}

/// Reports guiding that has ended, with its devices let go.
fn finish(rig: &Rig, shared: &Shared, stage: GuideStage) {
    tracing::info!(?stage, "guiding ended");
    let mut live = shared.lock();
    let mut now = shared.now.borrow().clone();
    let Some(guiding) = now.guiding.as_mut() else {
        return;
    };
    guiding.stage = stage;
    let report = Guiding {
        steps: Vec::new(),
        ..guiding.clone()
    };
    if let Err(e) = rig.record(JournalRecord::GuidingFinished {
        guiding: Box::new(report),
    }) {
        tracing::error!(error = %e, "journal");
    }
    *live = None;
    let guiding = guiding.clone();
    shared.now.send_replace(now);
    drop(live);
    publish(rig, &guiding);
}

/// How guiding last ended, by the journal. If the daemon did not live to
/// see it, it failed.
fn last(rig: &Rig) -> Result<Option<Guiding>, StoreError> {
    let started = rig.journal().last_of("guiding_started")?;
    let finished = rig.journal().last_of("guiding_finished")?;
    let Some(started) = started else {
        return Ok(None);
    };
    if let Some(finished) = finished.filter(|f| f.seq > started.seq)
        && let JournalRecord::GuidingFinished { guiding } = finished.record
    {
        return Ok(Some(*guiding));
    }
    let JournalRecord::GuidingStarted { request, mount } = started.record else {
        return Ok(None);
    };
    Ok(Some(Guiding {
        motion: None,
        assistant: None,
        retry_reason: None,
        correction: None,
        lost_since_ms: None,
        request,
        mount,
        started_at_ms: started.at_ms,
        stage: GuideStage::Failed {
            reason: "The daemon stopped while it guided".into(),
        },
        calibration: None,
        rms: None,
        warning: None,
        steps: Vec::new(),
    }))
}

/// A device's name, as part of a file's.
pub(crate) fn plain(id: &DeviceId) -> String {
    let keep = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    id.0.chars()
        .map(|c| if keep(c) { c } else { '_' })
        .collect()
}
