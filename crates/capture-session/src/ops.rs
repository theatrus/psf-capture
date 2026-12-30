//! What a camera's lights need around them: a centred target, guiding, the
//! right filter and focus, and a mount on the right side of its pier.
//!
//! An exposure run does all of it for its list of frames. A plan from PSF
//! Guard does the same, in an order PSF Guard's planner decides. Both do it
//! with [`Operations`], which one of them has for a camera at a time.

use crate::meridian;
#[path = "cloud.rs"]
pub mod cloud;
#[path = "cooling.rs"]
mod cooling;
#[path = "guide_loss.rs"]
mod guide_loss;
use crate::turns::{Loan, Turn};
use capture_astro::{Place, apparent, hour_angle, j2000, separation_arcsec};
use capture_device::{DeviceError, DeviceHandle, Rig, frame::now_ms};
use capture_focus::Autofocus;
use capture_guide::Guider;
use capture_pointing::Pointing;
use capture_safety::{Enlisted, Safety};
use capture_types::{
    AutofocusRequest, CenterOn, CenteringRequest, CenteringStage, Connection, DeviceClass,
    DeviceCommand, DeviceId, DeviceState, GuideRequest, GuideSettings, GuideStage, Guiding,
    ImageType, JournalRecord, MeridianFlip, MountState, PierSide,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// How far a mount may be from where it was centred, in arcseconds, by its
/// own account, before it is centred again. Guiding moves it by less.
const MOVED: f64 = 300.0;
/// How close to its target a mount is taken to be on it still, once the work
/// rests, in arcseconds. No mount that centres is further off.
const NEAR: f64 = 10.0 * 3600.0;

/// How long a mount may take to park, or to unpark.
const PARKS: Duration = Duration::from_secs(300);
/// How often it is looked at meanwhile.
const GLANCE: Duration = Duration::from_millis(100);

/// What a person wants of the work under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    Frames,
    Pause,
    /// Hold the run and cancel only its current scheduled exposure.
    Interrupt,
    End,
}

impl Wanted {
    pub fn paused(self) -> bool {
        matches!(self, Self::Pause | Self::Interrupt)
    }
}

/// Why something was not done.
#[derive(Debug)]
pub enum Miss {
    /// Another try may help.
    Failed(DeviceError),
    /// It has to wait for a person.
    Pause(String),
}

impl From<DeviceError> for Miss {
    fn from(e: DeviceError) -> Self {
        match e {
            DeviceError::Aborted(_) => stopped(),
            DeviceError::Storage(reason) | DeviceError::FocusHold(reason) => Self::Pause(reason),
            e => Self::Failed(e),
        }
    }
}

fn stopped() -> Miss {
    Miss::Pause("Someone stopped the equipment".into())
}

fn rejected(why: impl Into<String>) -> DeviceError {
    DeviceError::Rejected(why.into())
}

/// Centring `camera` on a target.
pub(crate) fn centering(camera: &DeviceId, on: &CenterOn) -> CenteringRequest {
    CenteringRequest {
        camera: camera.clone(),
        on: on.clone(),
    }
}

/// A mount's state. None if it cannot be asked.
pub(crate) fn mount_state(mount: &DeviceHandle) -> Option<MountState> {
    let now = mount.snapshot();
    match now.state {
        Some(DeviceState::Mount(m)) if now.connection == Connection::Connected => Some(m),
        _ => None,
    }
}

pub(crate) fn tracks(mount: &DeviceHandle) -> Option<bool> {
    mount_state(mount).map(|m| m.tracking)
}

/// Where a mount says it points.
fn place(mount: &DeviceHandle) -> Option<Place> {
    mount_state(mount).map(|m| j2000(m.ra_hours, m.dec_degrees, now_ms()))
}

/// Where a target is.
fn target(on: &CenterOn) -> Place {
    (on.ra_hours * 15.0, on.dec_degrees)
}

/// The hour angle of a right ascension (J-now) where a mount stands.
fn angle_from(mount: &MountState, ra_hours: f64, at_ms: u64) -> Option<f64> {
    Some(hour_angle(ra_hours, mount.sidereal_zero_ms?, at_ms))
}

fn minutes(minutes: f64) -> Duration {
    // a wait that ends early only looks again
    Duration::from_secs_f64((minutes * 60.0).max(0.001))
}

/// A manual flip may wait for the configured crossing. Require a known
/// side and a mount already near this target, including after a pause.
pub fn requested_flip(
    mount: Option<&MountState>,
    on: &CenterOn,
    flip: &MeridianFlip,
) -> Result<f64, DeviceError> {
    let mount = mount.ok_or_else(|| rejected("Connect the mount"))?;
    let side = mount
        .pier_side
        .ok_or_else(|| rejected("Unknown pier side"))?;
    let now = now_ms();
    if mount.slewing
        || separation_arcsec(j2000(mount.ra_hours, mount.dec_degrees, now), target(on)) > NEAR
    {
        return Err(rejected("Centre the target first"));
    }
    let angle = angle_from(mount, apparent(target(on), now).0, now)
        .ok_or_else(|| rejected("Set the mount site"))?;
    let past = meridian::past(angle, side);
    if flip.at_minutes - past > crate::FURTHEST_FLIP {
        return Err(rejected("The next flip is over two hours away"));
    }
    Ok(past)
}

/// How a target stands to the meridian.
struct Standing {
    /// By how many minutes the mount is late to change sides.
    past: f64,
    mount: MountState,
    side: PierSide,
    /// The mount is not on the target.
    astray: bool,
}

impl Standing {
    fn requested(
        mount: Option<MountState>,
        on: &CenterOn,
        flip: &MeridianFlip,
    ) -> Result<Self, DeviceError> {
        let past = requested_flip(mount.as_ref(), on, flip)?;
        let mount = mount.ok_or_else(|| rejected("Connect the mount"))?;
        let side = mount
            .pier_side
            .ok_or_else(|| rejected("Unknown pier side"))?;
        Ok(Self {
            mount,
            side,
            past,
            astray: false,
        })
    }

    fn check(
        &self,
        safety: &Safety,
        pointing: &Pointing,
        on: &CenterOn,
        flip: &MeridianFlip,
        after_seconds: f64,
    ) -> Result<(), DeviceError> {
        let wait_seconds = ((flip.at_minutes - self.past) * 60.).max(0.);
        let tracking_seconds = if self.mount.tracking && !self.astray {
            ((flip.track_until() - self.past) * 60.).clamp(0., wait_seconds)
        } else {
            0.
        };
        safety
            .flip_clearance(
                &self.mount,
                target(on),
                pointing.ephemeris(on)?.as_deref(),
                now_ms(),
                capture_safety::FlipWindow {
                    from: self.side,
                    wait_seconds,
                    tracking_seconds,
                    after_seconds,
                },
            )
            .map_err(DeviceError::Rejected)
    }
}

/// Include the requested centring exposure, plus an AF sweep if enabled.
/// With five observations, reserve at least the rig's measured P90.
pub(super) fn recovery_seconds(
    rig: &Rig,
    focus: &Autofocus,
    camera: &DeviceId,
    on: &CenterOn,
    flip: &MeridianFlip,
) -> f64 {
    use capture_types::TimedStep;
    let report = rig.timings(None).ok();
    let measured = |step| {
        report
            .as_ref()
            .and_then(|r| {
                r.times
                    .iter()
                    .find(|t| t.device == *camera && t.step == step && t.count >= 5)
            })
            .map_or(0., |t| t.p90 / 1000.)
    };
    let mut seconds = on.seconds.max(measured(TimedStep::Center));
    if flip.refocus
        && let Some(settings) = focus
            .triggers()
            .iter()
            .find(|t| t.request.camera == *camera)
    {
        let sweep = &settings.request;
        let exposures = 2. * f64::from(sweep.side) + 3.;
        seconds += (exposures * sweep.seconds).max(measured(TimedStep::Autofocus));
    }
    seconds
}

/// Preview a requested wait before accepting it. The running session
/// repeats this with the actual next exposure and latest timing samples.
pub(super) fn check_requested(
    safety: &Safety,
    pointing: &Pointing,
    mount: Option<MountState>,
    on: &CenterOn,
    flip: &MeridianFlip,
    seconds: f64,
) -> Result<f64, DeviceError> {
    let on = &pointing.position_at(on, now_ms())?;
    let at = Standing::requested(mount, on, flip)?;
    at.check(safety, pointing, on, flip, seconds)?;
    Ok(at.past)
}

struct Rotation {
    required: capture_types::SkyAngle,
    measured: f64,
    motor: Option<capture_types::RotatorState>,
}

/// What the work with one camera is made of. Each of them ends early with
/// `false` or `None` when a person wants something other than frames, and
/// with [`Miss::Pause`] when someone stops the equipment.
pub struct Operations {
    pub(crate) routines: crate::routines::Registry,
    pub(crate) rig: Arc<Rig>,
    pub(crate) focus: Arc<Autofocus>,
    pub(crate) pointing: Arc<Pointing>,
    pub(crate) guider: Arc<Guider>,
    pub(crate) lost: Duration,
    pub(crate) wanted: watch::Receiver<Wanted>,
    pub(crate) camera: DeviceId,
    /// Ends when other work with the camera begins.
    pub(crate) turn: Turn,
    /// Keeps exposure runs off the camera until it is dropped. None for the
    /// runs' own.
    pub(crate) loan: Option<Loan>,
    pub(crate) safety: Safety,
    /// Says that the work goes on by itself. None once it is over, and for
    /// work that needs no sky.
    pub(crate) enlisted: Option<Enlisted>,
    /// The camera's aborts when the work was started or resumed, or was last
    /// interrupted for safety.
    pub(crate) stops: u64,
    /// How many of them were a person's, and how often the rig had been
    /// stopped for safety.
    stops_by_people: u64,
    acts: u64,
    /// Whether the mount tracked then, or since it was centred.
    pub(crate) tracked: bool,
    /// Where the mount said it pointed once it had been centred.
    centered_at: Option<Place>,
    // Last measured plate centre, independent of the mount's pointing error.
    pub(crate) solved_at: Option<Place>,
    rotation: Option<Rotation>,
    /// The side of the pier it was on then.
    pub(crate) side: Option<PierSide>,
    pub(crate) centered_off: Option<f64>,
    pub(crate) after_flip: Option<AutofocusRequest>,
    /// Its tracking was stopped, to wait for the flip.
    halted: bool,
    /// The guiding this work started, by when it did.
    pub(crate) guided: Option<u64>,
    protection: guide_loss::Protection,
    pub(crate) pattern: crate::mount_dither::Pattern,
    cooled: bool,
    missed: Option<capture_types::CloudField>,
}

/// What [`Operations`] are made of.
#[derive(Clone)]
pub(crate) struct Tools {
    pub(crate) routines: crate::routines::Registry,
    pub(crate) rig: Arc<Rig>,
    pub(crate) focus: Arc<Autofocus>,
    pub(crate) pointing: Arc<Pointing>,
    pub(crate) guider: Arc<Guider>,
    pub(crate) safety: Safety,
    pub(crate) lost: Duration,
}

impl Operations {
    pub(crate) fn new(
        tools: Tools,
        camera: DeviceId,
        turn: Turn,
        loan: Option<Loan>,
        wanted: watch::Receiver<Wanted>,
        tracked: bool,
    ) -> Self {
        let Tools {
            routines,
            rig,
            focus,
            pointing,
            guider,
            safety,
            lost,
        } = tools;
        let device = rig.get(&camera.0);
        Self {
            routines,
            acts: safety.acts(),
            stops_by_people: device.map_or(0, DeviceHandle::stops_by_people),
            stops: device.map_or(0, DeviceHandle::stops),
            enlisted: None,
            safety,
            rig,
            focus,
            pointing,
            guider,
            lost,
            wanted,
            camera,
            turn,
            loan,
            tracked,
            centered_at: None,
            solved_at: None,
            rotation: None,
            side: None,
            centered_off: None,
            after_flip: None,
            halted: false,
            guided: None,
            protection: Default::default(),
            pattern: Default::default(),
            cooled: false,
            missed: None,
        }
    }

    /// The camera it is for, which was there when the work began.
    pub fn camera(&self) -> &DeviceHandle {
        let camera = self.rig.get(&self.camera.0);
        camera.expect("a rig keeps its devices")
    }

    pub fn mount(&self) -> Option<&DeviceHandle> {
        self.rig.behind(&self.camera, DeviceClass::Mount)
    }

    /// Whether a plan can request an automatic turn on this camera.
    pub fn rotator_connected(&self) -> bool {
        self.rig
            .behind(&self.camera, DeviceClass::Rotator)
            .is_some_and(|d| d.snapshot().connection == Connection::Connected)
    }

    /// The mount's state. None if it cannot be asked.
    pub fn mount_state(&self) -> Option<MountState> {
        self.mount().and_then(mount_state)
    }

    pub fn wanted(&self) -> Wanted {
        *self.wanted.borrow()
    }

    /// The guiding under way, if this work started it.
    pub(crate) fn own_guiding(&self) -> Option<Guiding> {
        let guiding = self.guider.latest()?;
        (Some(guiding.started_at_ms) == self.guided).then_some(guiding)
    }

    /// Stops what guiding this work started.
    pub async fn stop_guiding(&mut self) {
        if self.own_guiding().is_some_and(|g| !g.stage.ended()) {
            self.guider.stop();
            self.guider.ended().await;
        }
        // so that its end is not taken for a person's doing
        self.guided = None;
    }

    /// Waits, until a person wants something else.
    pub async fn wait(&mut self, wait: Duration) -> Result<(), Miss> {
        let camera = self.rig.get(&self.camera.0).expect("checked at the start");
        tokio::select! {
            () = tokio::time::sleep(wait) => Ok(()),
            _ = self.wanted.changed() => Ok(()),
            () = camera.stopped(self.stops) => Err(stopped()),
        }
    }

    /// Fails if a person stopped the equipment, which nothing may move after.
    pub fn check(&self) -> Result<(), Miss> {
        let camera = self.rig.get(&self.camera.0).expect("checked at the start");
        match camera.stops() == self.stops {
            true => Ok(()),
            false => Err(stopped()),
        }
    }

    /// What watches the weather and the roof.
    pub fn safety(&self) -> &Safety {
        &self.safety
    }

    fn stopped_by_a_person(&self) -> bool {
        self.camera().stops_by_people() != self.stops_by_people
    }

    /// Whether the equipment was stopped for safety since the work began or
    /// last recovered from that. What failed then did so for that reason,
    /// and not because a person wants the equipment.
    pub fn overruled(&self) -> bool {
        self.safety.acts() != self.acts && !self.stopped_by_a_person()
    }

    /// Gets ready to go on after that, once nothing is being stopped or
    /// parked any more. The target has to be centred again.
    pub async fn recover(&mut self) -> Result<(), Miss> {
        loop {
            if self.stopped_by_a_person() {
                return Err(stopped());
            }
            // in this order, so that one that begins now is not missed
            let acts = self.safety.acts();
            let stops = self.camera().stops();
            if !self.safety.state().acting {
                (self.acts, self.stops) = (acts, stops);
                break;
            }
            if self.wanted() != Wanted::Frames {
                return Ok(());
            }
            tokio::time::sleep(GLANCE).await;
        }
        self.stop_guiding().await;
        (self.centered_at, self.tracked, self.halted) = (None, false, false);
        Ok(())
    }

    /// Waits until nobody else uses the camera or what it looks through.
    pub async fn free(&mut self) -> Result<bool, Miss> {
        let camera = self.rig.get(&self.camera.0).expect("checked at the start");
        let path = self.rig.light_path(&self.camera);
        let free = async {
            camera.free().await;
            for device in &path {
                // Guiding holds a rotator still to preserve its calibration.
                // Waiting for that lock here stalls the second guided light.
                let compatible =
                    (device.info().class == DeviceClass::Rotator).then_some(capture_guide::NAME);
                device.free_except(compatible).await;
            }
        };
        tokio::select! {
            biased;
            () = camera.stopped(self.stops) => Err(stopped()),
            // a person who pauses need not wait for whoever has the camera
            _ = self.wanted.wait_for(|wanted| *wanted != Wanted::Frames) => Ok(false),
            () = free => Ok(true),
        }
    }

    /// The mount's state, and the target's hour angle.
    fn target_from(&self, on: &CenterOn) -> Result<(MountState, f64), DeviceError> {
        let mount = self.mount_state();
        let mount = mount.ok_or_else(|| DeviceError::Lost("The mount is not connected".into()))?;
        let now = now_ms();
        let on = &self.pointing.position_at(on, now)?;
        let (ra_hours, _) = apparent(target(on), now);
        let angle = angle_from(&mount, ra_hours, now);
        let angle = angle.ok_or_else(|| rejected("The mount has no site"))?;
        Ok((mount, angle))
    }

    /// Fails if the mount does not say enough.
    fn standing(&self, on: &CenterOn, flip: &MeridianFlip) -> Result<Standing, DeviceError> {
        let (mount, hour_angle) = self.target_from(on)?;
        // one that stands still for the flip is behind the sky, no more
        let astray = !self.halted && self.astray();
        let side = match astray {
            true => meridian::usual_side(hour_angle, flip.at_minutes),
            false => mount.pier_side.ok_or_else(|| {
                DeviceError::Failed("The mount does not say which side of its pier it is on".into())
            })?,
        };
        Ok(Standing {
            past: meridian::past(hour_angle, side),
            mount,
            side,
            astray,
        })
    }

    /// Whether the mount was on the target and tracked, and now does not
    /// track.
    fn stands_still(&self, at: &Standing) -> bool {
        self.centered_at.is_some() && self.tracked && !at.mount.tracking
    }

    /// Whether a light of `seconds` ends before the mount has tracked as
    /// far as it may.
    pub fn fits(
        &self,
        on: &CenterOn,
        flip: &MeridianFlip,
        seconds: f64,
    ) -> Result<bool, DeviceError> {
        Ok(self.fits_at(&self.standing(on, flip)?, flip, seconds))
    }

    fn fits_at(&self, at: &Standing, flip: &MeridianFlip, seconds: f64) -> bool {
        // past the meridian, a mount may stop at a limit of its own
        let at_limit = self.stands_still(at) && at.past > 0.0;
        at.past + seconds / 60.0 <= flip.track_until() && !at_limit
    }

    /// Whether the mount was on its target and tracked, and something else
    /// than this work stopped it.
    pub fn stalled(&self) -> bool {
        let path = self.rig.light_path(&self.camera);
        self.tracked && !self.halted && path.iter().any(|d| tracks(d) == Some(false))
    }

    pub async fn stop_tracking(&self) -> Result<(), DeviceError> {
        let Some(mount) = self.mount() else {
            return Ok(());
        };
        mount
            .command(DeviceCommand::Tracking { enabled: false })
            .await
    }

    /// Parks the mount, or unparks it, and waits until it says that it is.
    /// Many take the command at once and are on their way for minutes.
    pub async fn park(&self, parked: bool) -> Result<(), Miss> {
        self.check()?;
        let mount = self.mount();
        let mount = mount.ok_or_else(|| rejected("The camera has no mount"))?;
        let there = || mount_state(mount).is_some_and(|m| m.parked == parked && !m.slewing);
        if there() {
            return Ok(());
        }
        mount
            .command(match parked {
                true => DeviceCommand::Park {},
                false => DeviceCommand::Unpark {},
            })
            .await?;
        let arrives = async {
            while !there() {
                tokio::time::sleep(GLANCE).await;
            }
        };
        let camera = self.rig.get(&self.camera.0).expect("checked at the start");
        tokio::select! {
            biased;
            () = camera.stopped(self.stops) => Err(stopped()),
            arrived = tokio::time::timeout(PARKS, arrives) => arrived.map_err(|_| {
                let what = if parked { "parked" } else { "unparked" };
                let minutes = PARKS.as_secs() / 60;
                let why = format!("The mount had not {what} after {minutes} minutes");
                Miss::Failed(DeviceError::Failed(why))
            }),
        }
    }

    /// Lets the mount stand still while there is nothing to take. It is
    /// centred again before the next light.
    pub async fn rest(&mut self) -> Result<(), DeviceError> {
        self.stop_guiding().await;
        self.centered_at = None;
        self.tracked = false;
        self.halted = false;
        match self.mount_state() {
            Some(m) if m.tracking => self.stop_tracking().await,
            _ => Ok(()),
        }
    }

    /// Waits for the flip, if a light of `seconds` would last too long
    /// before it. Returns whether the mount has to be sent to the target
    /// anew; None if a person wants something else meanwhile. `tell` hears
    /// when the flip is due while it waits, and None once it goes on.
    pub async fn await_flip(
        &mut self,
        on: &CenterOn,
        flip: &MeridianFlip,
        seconds: f64,
        tell: &(dyn Fn(Option<u64>) + Send + Sync),
    ) -> Result<Option<bool>, Miss> {
        self.wait_for_flip(on, flip, seconds, false, tell).await
    }

    pub async fn wait_for_flip(
        &mut self,
        on: &CenterOn,
        flip: &MeridianFlip,
        seconds: f64,
        requested: bool,
        tell: &(dyn Fn(Option<u64>) + Send + Sync),
    ) -> Result<Option<bool>, Miss> {
        let mut waited = false;
        loop {
            let on = &self
                .pointing
                .position_at(on, now_ms())
                .map_err(|e| Miss::Pause(e.to_string()))?;
            let at = if requested {
                Standing::requested(self.mount_state(), on, flip)
                    .map_err(|e| Miss::Pause(e.to_string()))?
            } else {
                self.standing(on, flip)?
            };
            let left = flip.at_minutes - at.past;
            let due = left <= 0.0;
            let fits = !requested && self.fits_at(&at, flip, seconds);
            let after =
                || recovery_seconds(&self.rig, &self.focus, &self.camera, on, flip) + seconds;
            if due || !fits {
                at.check(&self.safety, &self.pointing, on, flip, after())
                    .map_err(|e| Miss::Pause(e.to_string()))?;
            } else if at.astray
                && let Some(from) = at.mount.pier_side
                && from != at.side
            {
                // A fresh goto can change sides immediately. Once the
                // wait ends, usual_side already predicts the destination.
                self.safety
                    .flip_clearance(
                        &at.mount,
                        target(on),
                        self.pointing.ephemeris(on)?.as_deref(),
                        now_ms(),
                        capture_safety::FlipWindow {
                            from,
                            wait_seconds: 0.,
                            tracking_seconds: 0.,
                            after_seconds: after(),
                        },
                    )
                    .map_err(Miss::Pause)?;
            }
            if due || fits {
                if waited {
                    tell(None);
                }
                return Ok(Some(due || waited));
            }
            if self.stands_still(&at) && !self.halted && at.past <= 0.0 {
                return Err(Miss::Pause("The mount no longer tracks".into()));
            }
            waited = true;
            self.stop_guiding().await;
            let mut next = left;
            if at.mount.tracking && !at.astray && (requested || self.centered_at.is_some()) {
                next = flip.track_until() - at.past;
                if next <= 0.0 {
                    self.stop_tracking().await?;
                    self.halted = true;
                    continue;
                }
                next = next.min(left);
            }
            tell(Some(now_ms() + minutes(left).as_millis() as u64));
            // A moving object's transit time changes during the wait.
            if on.motion.is_some() {
                next = next.min(0.25);
            }
            let camera = self.rig.get(&self.camera.0).expect("checked at the start");
            tokio::select! {
                biased;
                () = camera.stopped(self.stops) => return Err(stopped()),
                _ = self.wanted.changed() => return Ok(None),
                () = tokio::time::sleep(minutes(next)) => {}
            }
        }
    }

    /// Sees which side of its pier the mount went to. One that is on the
    /// wrong side is stopped, since nobody knows how much further it can
    /// go.
    async fn check_side(&mut self, on: &CenterOn, flip: &MeridianFlip) -> Result<(), Miss> {
        let (mount, hour_angle) = self.target_from(on)?;
        if mount.position_state == capture_types::PositionState::Unknown {
            self.centered_at = None;
            let _ = self.stop_tracking().await;
            return Err(Miss::Pause(
                "Position lost after slew. Check the mount".into(),
            ));
        }
        let side = mount.pier_side;
        let late = side.is_none_or(|side| meridian::past(hour_angle, side) >= flip.at_minutes);
        if late {
            self.centered_at = None;
            let stopped = match self.stop_tracking().await {
                Ok(()) => "so it was stopped".into(),
                Err(e) => format!("and could not be stopped: {e}"),
            };
            let where_ = match side {
                Some(side) => format!("stayed on the {} side of its pier", meridian::name(side)),
                None => "does not say which side of its pier it is on".into(),
            };
            let why = format!("The mount {where_}, {stopped}");
            return Err(Miss::Failed(DeviceError::Failed(why)));
        }
        if let (Some(before), Some(now), Some(mount)) =
            (self.side, side, self.mount().map(|d| d.id().clone()))
            && before != now
        {
            if flip.refocus {
                self.after_flip = Some(crate::rehearsal::sweep(&self.focus, &self.camera)?);
            }
            let record = JournalRecord::MeridianFlipped {
                camera: self.camera.clone(),
                mount,
                pier_side: now,
            };
            if let Err(e) = self.rig.record(record) {
                tracing::error!(error = %e, "journal");
            }
        }
        self.side = side;
        Ok(())
    }

    /// The operator may have changed the pointing, parked the mount or
    /// aborted a manual exposure. Keep the safety and camera reservation.
    pub fn after_manual_work(&mut self) {
        self.pattern.centered();
        self.protection = Default::default();
        self.cooled = false;
        self.stops_by_people = self.camera().stops_by_people();
        self.stops = self.camera().stops();
        self.acts = self.safety.acts();
        (self.centered_at, self.side, self.tracked, self.halted) = (None, None, false, false);
    }

    /// Keep the configured tracking limit active during manual work.
    pub async fn guard_tracking(&self, flip: &MeridianFlip) -> Result<(), DeviceError> {
        if let Some(mount) = self.mount_state()
            && mount.tracking
            && !mount.slewing
            && let (Some(angle), Some(side)) = (
                angle_from(&mount, mount.ra_hours, now_ms()),
                mount.pier_side,
            )
            && meridian::past(angle, side) >= flip.track_until()
        {
            self.stop_tracking().await?;
        }
        Ok(())
    }

    /// Lets others have the camera, as the work is over.
    pub fn give_back(&mut self) {
        (self.loan, self.enlisted) = (None, None);
    }

    /// Once the work rests, stops the mount from tracking its target further
    /// than it may, since nobody flips it then. Ends when other work with
    /// the camera begins.
    pub async fn watch_meridian(&mut self, on: &CenterOn, flip: &MeridianFlip) {
        self.give_back();
        loop {
            let left = match self.mount_state() {
                // one that does not answer may do so later
                None => 1.0,
                Some(mount) => {
                    let now = now_ms();
                    let there = j2000(mount.ra_hours, mount.dec_degrees, now);
                    // Once a run ends, protect the last physical field.
                    // The body may keep moving or its table may expire.
                    let field = if on.motion.is_some() {
                        self.centered_at.unwrap_or_else(|| target(on))
                    } else {
                        target(on)
                    };
                    let near = separation_arcsec(there, field) <= NEAR;
                    // by its own account, as it may never have been centred
                    let angle = angle_from(&mount, mount.ra_hours, now);
                    match (angle, mount.pier_side) {
                        (Some(angle), Some(side)) if near && mount.tracking => {
                            flip.track_until() - meridian::past(angle, side)
                        }
                        _ => return,
                    }
                }
            };
            if left <= 0.0 {
                tracing::warn!(camera = %self.camera, "the mount reached its meridian limit");
                if let Err(e) = self.stop_tracking().await {
                    tracing::error!(error = %e, "the mount could not be stopped");
                }
                return;
            }
            tokio::select! {
                () = self.turn.over() => return,
                () = tokio::time::sleep(minutes(left)) => {}
            }
        }
    }

    /// Whether the mount was centred since the work began.
    pub fn centered(&self) -> bool {
        self.centered_at.is_some()
    }

    /// Recenter after a motor change would exceed the solved sky tolerance.
    /// Never subtract a mechanical position directly from a sky angle.
    pub fn turned(&self) -> bool {
        let Some(lock) = &self.rotation else {
            return false;
        };
        let Some(then) = lock.motor else {
            return false;
        };
        let Some(now) = self
            .rig
            .behind(&self.camera, DeviceClass::Rotator)
            .and_then(|m| capture_pointing::rotation_state(m).ok())
        else {
            return true;
        };
        let moved = now.degrees - then.degrees;
        let delta = if then.travel.reversed { -moved } else { moved };
        then.travel != now.travel
            || !matches!(lock.required.correction(lock.measured + delta), Ok(None))
    }

    /// Whether the mount has yet to be centred, or was moved since.
    pub fn astray(&self) -> bool {
        let now = self.mount_state();
        if self.turned() || now.is_some_and(|m| m.slewing) {
            return true;
        }
        match (self.centered_at, self.mount().and_then(place)) {
            (None, _) => true,
            (Some(then), Some(now)) => separation_arcsec(then, now) > MOVED,
            // a mount that cannot be asked cannot be centred either
            (Some(_), None) => false,
        }
    }

    /// Has the mount centre a target, and sees that it is on the right side
    /// of its pier then.
    pub async fn center(&mut self, on: &CenterOn, flip: Option<&MeridianFlip>) -> Result<(), Miss> {
        // the mount is about to move
        self.stop_guiding().await;
        self.centered_off = None;
        if flip.is_some() && self.side.is_none() {
            self.side = self.mount_state().and_then(|m| m.pier_side);
        }
        let ended = self.send_to(on).await;
        let Some(flip) = flip else {
            return ended;
        };
        let side = self.check_side(on, flip).await;
        let failed_flip = side.is_err() || self.after_flip.is_some() && ended.is_err();
        if failed_flip
            && flip.park_on_failure
            && self.wanted() == Wanted::Frames
            && self.check().is_ok()
            && !self.overruled()
            && self
                .mount_state()
                .is_some_and(|m| m.position_state != capture_types::PositionState::Unknown)
            && !matches!(ended, Err(Miss::Pause(_)))
        {
            let reason = match side.as_ref().err().or(ended.as_ref().err()) {
                Some(Miss::Pause(why)) => why.clone(),
                Some(Miss::Failed(e)) => e.to_string(),
                None => "Flip failed".to_owned(),
            };
            return Err(Miss::Pause(match self.park(true).await {
                Ok(()) => format!("{reason}. Mount parked"),
                Err(_) => format!("{reason}. Check park"),
            }));
        }
        ended.and(side)
    }

    async fn send_to(&mut self, on: &CenterOn) -> Result<(), Miss> {
        self.centered_at = None;
        self.solved_at = None;
        self.rotation = None;
        self.missed = None;
        let request = centering(&self.camera, on);
        let ended = self.pointing.center(request, self.stops).await?;
        match ended.stage {
            CenteringStage::Centered { off_arcsec } => self.centered_off = Some(off_arcsec),
            CenteringStage::Failed { reason } => {
                // A centre already tried two solve exposures. Do not
                // mistake a missing catalog or a motor fault for clouds.
                if ended.looks.len() >= 2
                    && ended.looks.iter().rev().take(2).all(|look| {
                        matches!(&look.result, capture_types::CenteringResult::Unsolved {reason}
                        if cloud::sky_failure(reason))
                    })
                    && let Some(frame) = self.camera().frame()
                {
                    self.missed = Some(cloud::field_of(on, &frame.summary));
                }
                let why = format!("The target could not be centred: {reason}");
                return Err(Miss::Failed(DeviceError::Failed(why)));
            }
            CenteringStage::Cancelled {} => {
                return Err(Miss::Pause("Someone cancelled the centring".into()));
            }
            _ => return Err(stopped()),
        }
        if let Some(capture_types::CenteringResult::Solved { solution, .. }) =
            ended.looks.last().map(|l| &l.result)
        {
            self.solved_at = Some((solution.ra_hours * 15., solution.dec_degrees));
        }
        if let Some(required) = on.angle {
            let Some(capture_types::CenteringResult::Solved { solution, .. }) =
                ended.looks.last().map(|l| &l.result)
            else {
                return Err(Miss::Pause("Check the sky angle".into()));
            };
            let measured = solution.rotation_degrees;
            if !matches!(required.correction(measured), Ok(None)) {
                return Err(Miss::Pause("Verify the sky angle".into()));
            }
            let motor = self
                .rig
                .behind(&self.camera, DeviceClass::Rotator)
                .map(capture_pointing::rotation_state)
                .transpose()?;
            self.rotation = Some(Rotation {
                required,
                measured,
                motor,
            });
        }
        self.pattern.centered();
        self.centered_at = self.mount().and_then(place);
        self.tracked = true;
        self.halted = false;
        Ok(())
    }

    /// Has a guide camera guide, if it does not yet, and waits until that
    /// has settled. Guiding that someone else started on the same camera
    /// will do.
    async fn guide_once(
        &mut self,
        settings: &GuideSettings,
        table: Option<&Arc<capture_astro::ephemeris::Ephemeris>>,
    ) -> Result<bool, Miss> {
        if let Some(own) = self.own_guiding() {
            match own.stage {
                GuideStage::Ended {} => {
                    return Err(Miss::Pause("Someone stopped the guiding".into()));
                }
                GuideStage::Stopped {} => return Err(stopped()),
                GuideStage::Held { reason } if table.is_some() => return Err(Miss::Pause(reason)),
                _ => {}
            }
        }
        match self.guider.latest().filter(|g| !g.stage.ended()) {
            Some(now) if now.assistant.is_some() => {
                return Err(Miss::Pause("Finish the guide test".into()));
            }
            Some(now) if now.motion.is_some() || table.is_some() => {
                if self.guided != Some(now.started_at_ms)
                    || now.request.settings.camera != settings.camera
                    || now.motion.as_ref().map(|m| m.table.as_str()) != table.map(|t| t.id())
                {
                    return Err(Miss::Pause("Stop guiding before changing targets".into()));
                }
            }
            Some(now) if now.request.settings.camera == settings.camera => {
                if now.request.settings.predictive_pec != settings.predictive_pec {
                    return Err(Miss::Pause("Stop guiding to change RA settings".into()));
                }
            }
            Some(now) => {
                let other = now.request.settings.camera;
                return Err(Miss::Failed(rejected(format!("{other} is guiding"))));
            }
            None => {
                let request = GuideRequest {
                    settings: settings.clone(),
                    recalibrate: false,
                };
                let started = match table {
                    Some(table) => self
                        .guider
                        .follow(request, table.clone())
                        .map_err(|e| Miss::Pause(e.to_string()))?,
                    None => self.guider.start(request)?,
                };
                self.guided = Some(started.started_at_ms);
            }
        }
        self.settle(0).await
    }

    /// Moves the guide star a little, and waits until guiding has settled.
    pub async fn dither(&mut self, pixels: f64) -> Result<bool, Miss> {
        let started = std::time::Instant::now();
        let before = self.guider.dither(pixels).await?;
        let settled = self.settle(before).await?;
        if settled {
            self.rig.measured(
                &self.camera,
                capture_types::TimedStep::Dither,
                started.elapsed(),
            );
        }
        Ok(settled)
    }

    /// Waits until guiding has settled more than `before` times.
    async fn settle(&mut self, before: u64) -> Result<bool, Miss> {
        let failed = |why: String| Miss::Failed(DeviceError::Failed(why));
        let camera = self.rig.get(&self.camera.0).expect("checked at the start");
        loop {
            let guiding = tokio::select! {
                biased;
                () = camera.stopped(self.stops) => return Err(stopped()),
                _ = self.wanted.wait_for(|wanted| *wanted != Wanted::Frames) => return Ok(false),
                guiding = self.guider.settled(before) => guiding,
                () = tokio::time::sleep(self.lost) => self.guider.latest(),
            };
            return match guiding.map(|g| g.stage) {
                Some(GuideStage::Guiding {}) => Ok(true),
                Some(GuideStage::StarLost {}) => {
                    // the next try may find another star
                    self.stop_guiding().await;
                    Err(failed("The guide star is lost".into()))
                }
                Some(GuideStage::Held { reason }) => Err(Miss::Pause(reason)),
                Some(GuideStage::Failed { reason }) => {
                    Err(failed(format!("Guiding failed: {reason}")))
                }
                Some(GuideStage::Ended {}) => {
                    Err(Miss::Pause("Someone stopped the guiding".into()))
                }
                Some(GuideStage::Stopped {}) => Err(stopped()),
                // calibrating or settling takes longer
                _ => continue,
            };
        }
    }

    /// Turns the camera's wheel to a filter, by its name.
    pub async fn select_filter(&self, filter: &str) -> Result<(), DeviceError> {
        let (wheel, slot, there) = self.rig.filter_slot(&self.camera, filter)?;
        match there {
            true => Ok(()),
            false => wheel.command(DeviceCommand::SelectFilter { slot }).await,
        }
    }

    /// Turns the camera's wheel to a slot, counted from 0.
    pub async fn select_slot(&self, slot: u32) -> Result<(), DeviceError> {
        let wheel = self.rig.behind(&self.camera, DeviceClass::FilterWheel);
        let wheel = wheel.ok_or_else(|| rejected("The camera has no filter wheel"))?;
        match wheel.snapshot().state {
            Some(DeviceState::FilterWheel(now)) if now.current == Some(slot) => Ok(()),
            _ => wheel.command(DeviceCommand::SelectFilter { slot }).await,
        }
    }

    /// Focuses, if that is due before a light.
    pub async fn focus(&mut self, holds: &[capture_types::PolicyHold]) -> Result<(), Miss> {
        if let Some(request) = self.after_flip.clone() {
            return self.focus_once(request).await;
        }
        self.focus
            .ready_for_run(&self.camera, self.stops, holds)
            .await
            .map_err(|error| match error {
                DeviceError::Aborted(reason) if !self.stopped_by_a_person() => Miss::Pause(reason),
                other => other.into(),
            })
    }

    /// The run waits for a requested sweep, even with all triggers off.
    pub async fn focus_once(&mut self, request: AutofocusRequest) -> Result<(), Miss> {
        self.focus
            .requested(request, self.stops)
            .await
            .map_err(|e| match e {
                DeviceError::Aborted(_) => stopped(),
                e => Miss::Pause(e.to_string()),
            })?;
        self.after_flip = None;
        Ok(())
    }
}
