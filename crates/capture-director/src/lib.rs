//! PSF Guard as the rig's Director.
//!
//! PSF Guard plans: it knows the projects, how many frames of each they
//! still want, and which the sky allows. This crate pairs the rig with one,
//! tells it what equipment the rig has, shows it what the rig does, and gets
//! the plan. PSF Guard takes a rig as a client that asks, so nothing has to
//! reach the rig from outside.
//!
//! It is the same tie N.I.N.A.'s Director plugin has, with the same types,
//! which come from PSF Guard's own repository.
//!
//! Nothing moves by itself: a plan that arrives is only shown.

use capture_device::frame::now_ms;
use capture_device::{DeviceError, Rig};
use capture_types::{
    DeviceClass, DeviceCommand, DeviceId, DeviceState, DirectorLink, DirectorPairing, DirectorPlan,
    DirectorSettings, DirectorState, EquipmentReport, EventKind, JournalRecord,
};
use client::{Client, Issued, Pulled, Report, Trouble};
use kept::{Kept, Pairing};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{Notify, watch};
use uuid::Uuid;

mod client;
mod kept;
mod plan;
mod report;

/// How often PSF Guard is asked, and told what the rig does.
const EVERY: Duration = Duration::from_secs(60);
/// How long what it is told holds, in milliseconds, before it counts as old.
const FRESH_MS: u64 = 150_000;
/// The longest filter name, in bytes.
const LONGEST_NAME: usize = 100;

fn rejected(why: impl Into<String>) -> DeviceError {
    DeviceError::Rejected(why.into())
}

/// The rig's tie to PSF Guard.
#[derive(Clone)]
pub struct Director {
    shared: Arc<Shared>,
}

struct Shared {
    rig: Arc<Rig>,
    client: Result<Client, Trouble>,
    /// Tells this run of the daemon from others.
    session: Uuid,
    now: Mutex<Now>,
    /// Held while PSF Guard is spoken to, so that two answers cannot
    /// overtake each other.
    speaking: tokio::sync::Mutex<()>,
    /// Asks for the next look now rather than when it is due.
    wake: Notify,
    closing: watch::Sender<bool>,
}

struct Now {
    /// Where to keep [`Kept`]. None keeps it only as long as the daemon runs.
    folder: Option<PathBuf>,
    kept: Kept,
    /// What PSF Guard was last told of the equipment, and whether it took it.
    told: Option<(Report, bool)>,
    /// Why it has not been told.
    waits: String,
    reached_at_ms: Option<u64>,
    problem: Option<String>,
    issued: Option<(Box<Issued>, String)>,
    plan: Option<DirectorPlan>,
    no_plan: Option<String>,
}

impl Now {
    fn new(folder: Option<PathBuf>, kept: Kept) -> Self {
        Self {
            folder,
            kept,
            told: None,
            waits: "PSF Guard has not been reached yet".into(),
            reached_at_ms: None,
            problem: None,
            issued: None,
            plan: None,
            no_plan: None,
        }
    }

    /// Forgets all that came by the pairing, or belongs to another one.
    fn anew(&mut self) {
        *self = Self::new(self.folder.take(), std::mem::take(&mut self.kept));
    }

    /// Changes what is kept, once it is on the disk.
    fn keep(&mut self, change: impl FnOnce(&mut Kept)) -> std::io::Result<()> {
        let mut kept = self.kept.clone();
        change(&mut kept);
        if let Some(folder) = &self.folder {
            kept.save(folder)?;
        }
        self.kept = kept;
        Ok(())
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn state(&self) -> DirectorState {
        let now = self.lock();
        let link = now.kept.pairing.as_ref().map(|pairing| DirectorLink {
            address: pairing.address.clone(),
            in_the_open: client::in_the_open(&pairing.address),
            reached_at_ms: now.reached_at_ms,
            problem: now.problem.clone(),
            report: match &now.told {
                Some((_, true)) => EquipmentReport::Taken {},
                Some((_, false)) => EquipmentReport::Offered {},
                None => EquipmentReport::Waiting {
                    reason: now.waits.clone(),
                },
            },
        });
        DirectorState {
            link,
            camera: report::camera(&self.rig, &now.kept.settings),
            settings: now.kept.settings.clone(),
            plan: now.plan.clone(),
            no_plan: now.no_plan.clone(),
        }
    }

    fn publish(&self) {
        let director = Box::new(self.state());
        self.rig.bus().publish(EventKind::Director { director });
    }

    fn record(&self, record: JournalRecord) {
        if let Err(e) = self.rig.record(record) {
            tracing::error!(error = %e, "journal");
        }
    }

    fn client(&self) -> Result<&Client, DeviceError> {
        let failed = |e: &Trouble| DeviceError::Failed(e.to_string());
        self.client.as_ref().map_err(failed)
    }

    /// Exposures whose plan leaves gain and offset to the camera are taken
    /// with what it was set to when it first said so, until someone says
    /// otherwise.
    fn settings(&self) -> DirectorSettings {
        let mut now = self.lock();
        let mut settings = now.kept.settings.clone();
        let camera = report::camera(&self.rig, &settings);
        if let Some(state) = camera.and_then(|camera| report::camera_state(&self.rig, &camera)) {
            settings.gain = settings.gain.or(state.gain.map(|g| g.value));
            settings.offset = settings.offset.or(state.offset.map(|o| o.value));
        }
        if settings != now.kept.settings
            && let Err(e) = now.keep(|kept| kept.settings = settings.clone())
        {
            tracing::error!(error = %e, "the gain and offset for plans could not be kept");
        }
        settings
    }

    /// Tells PSF Guard of the equipment if it does not know it yet, and what
    /// the rig does, and gets the plan if it is another one.
    async fn look(&self) {
        let _alone = self.speaking.lock().await;
        let (pairing, profile) = {
            let now = self.lock();
            match (&now.kept.pairing, now.kept.profile_id) {
                (Some(pairing), Some(profile)) => (pairing.clone(), profile),
                _ => return,
            }
        };
        let result = self.exchange(&pairing, profile).await;
        {
            let mut now = self.lock();
            if now.kept.pairing.as_ref() != Some(&pairing) {
                return;
            }
            match result {
                Ok(()) => {
                    if now.problem.take().is_some() {
                        tracing::info!("PSF Guard answers again");
                    }
                    now.reached_at_ms = Some(now_ms());
                }
                Err(trouble) => {
                    let problem = trouble.to_string();
                    if now.problem.as_ref() != Some(&problem) {
                        tracing::warn!(%problem, "PSF Guard");
                    }
                    now.problem = Some(problem);
                }
            }
        }
        self.publish();
    }

    async fn exchange(&self, pairing: &Pairing, profile: Uuid) -> Result<(), Trouble> {
        let client = match &self.client {
            Ok(client) => client,
            Err(e) => return Err(Trouble::Unreachable(e.to_string())),
        };
        let settings = self.settings();
        match report::report(&self.rig, &settings, pairing.rig_id) {
            Ok(report) => {
                let known = matches!(&self.lock().told, Some((told, _)) if *told == report);
                if !known {
                    let taken = client.report(pairing, profile, &report, now_ms()).await?;
                    tracing::info!(taken, "PSF Guard was told of the equipment");
                    self.lock().told = Some((report, taken));
                }
            }
            Err(waits) => self.lock().waits = waits,
        }
        let (status, revision, tag) = {
            let status = self.status(&settings);
            let now = self.lock();
            let issued = now.issued.as_ref();
            let revision = issued.map(|(issued, _)| issued.revision.clone());
            (status, revision, issued.map(|(_, tag)| tag.clone()))
        };
        client
            .status(
                pairing,
                profile,
                self.session,
                revision.as_deref(),
                status,
                now_ms(),
            )
            .await?;
        // the report's standing changes when someone accepts it over there,
        // which shows only in the plan
        let pulled = client.program(pairing, profile, tag.as_deref()).await?;
        let mut now = self.lock();
        match pulled {
            Pulled::Unchanged => {}
            Pulled::None(why) => {
                (now.issued, now.plan, now.no_plan) = (None, None, Some(why));
            }
            Pulled::New { issued, tag } => {
                let planned_for = &issued.program.configuration;
                let report = match &mut now.told {
                    Some((report, taken)) if report.configuration == *planned_for => {
                        *taken = true;
                        Some(&*report)
                    }
                    _ => None,
                };
                let plan = plan::shown(&issued, report);
                now.plan = Some(plan);
                (now.issued, now.no_plan) = (Some((issued, tag)), None);
            }
        }
        Ok(())
    }

    /// What the rig does, in the words PSF Guard shows.
    fn status(&self, settings: &DirectorSettings) -> Value {
        let mut status = json!({ "phase": "Idle", "fresh_for_ms": FRESH_MS });
        let Some(camera) = report::camera(&self.rig, settings) else {
            return status;
        };
        let exposing = self.rig.get(&camera.0).and_then(|c| c.summary().running);
        if matches!(exposing, Some(DeviceCommand::Expose { .. })) {
            status["phase"] = json!("Exposing");
        }
        let mount = self.rig.behind(&camera, DeviceClass::Mount);
        if let Some(DeviceState::Mount(mount)) = mount.and_then(|m| m.snapshot().state) {
            let (ra, dec) = capture_astro::j2000(mount.ra_hours, mount.dec_degrees, now_ms());
            status["pointing"] = json!({ "ra_degrees": ra, "dec_degrees": dec });
            if mount.parked {
                status["phase"] = json!("Parked");
            }
        }
        status
    }
}

impl Director {
    pub fn new(rig: Arc<Rig>) -> Self {
        Self {
            shared: Arc::new(Shared {
                rig,
                client: Client::new(),
                session: Uuid::new_v4(),
                now: Mutex::new(Now::new(None, Kept::default())),
                speaking: tokio::sync::Mutex::default(),
                wake: Notify::new(),
                closing: watch::Sender::new(false),
            }),
        }
    }

    /// Keeps the pairing and the settings in `folder`, and reads what is
    /// there.
    pub fn keep_in(&self, folder: PathBuf) {
        let kept = Kept::load(&folder).unwrap_or_else(|e| {
            let file = folder.join(kept::FILE);
            tracing::error!(file = %file.display(), error = %e, "the pairing with PSF Guard cannot be read, so the rig counts as not paired");
            Kept::default()
        });
        *self.shared.lock() = Now::new(Some(folder), kept);
    }

    /// Stays in touch with PSF Guard until [`Director::close`].
    pub fn begin(&self) {
        let shared = self.shared.clone();
        tokio::spawn(async move {
            let mut closing = shared.closing.subscribe();
            let looks = async {
                loop {
                    shared.look().await;
                    let _ = tokio::time::timeout(EVERY, shared.wake.notified()).await;
                }
            };
            tokio::select! {
                () = looks => {}
                _ = closing.wait_for(|closing| *closing) => {}
            }
        });
    }

    /// Asks nothing more, as the daemon stops.
    pub fn close(&self) {
        self.shared.closing.send_replace(true);
    }

    pub fn state(&self) -> DirectorState {
        self.shared.state()
    }

    /// Redeems a pairing code. The rig is then this PSF Guard's, and no
    /// longer another's.
    pub async fn pair(&self, wanted: DirectorPairing) -> Result<DirectorState, DeviceError> {
        let shared = &self.shared;
        let address = client::address(&wanted.address).map_err(rejected)?;
        let code = client::code(&wanted.code).map_err(rejected)?;
        let client = shared.client()?;
        {
            let _alone = shared.speaking.lock().await;
            // a code is spent by asking, so the file has to be there before
            let unkept = |e| DeviceError::Failed(format!("The pairing could not be kept: {e}"));
            let profile = {
                let mut now = shared.lock();
                let profile = now.kept.profile_id.unwrap_or_else(Uuid::new_v4);
                now.keep(|kept| kept.profile_id = Some(profile))
                    .map_err(unkept)?;
                profile
            };
            let paired = client.pair(&address, &code, profile).await;
            let pairing = paired.map_err(|e| match e {
                Trouble::Refused { message, .. } => rejected(message),
                other => DeviceError::Failed(other.to_string()),
            })?;
            let record = JournalRecord::DirectorPaired {
                address: pairing.address.clone(),
            };
            tracing::info!(address = %pairing.address, "paired with PSF Guard");
            let mut now = shared.lock();
            now.keep(|kept| kept.pairing = Some(pairing))
                .map_err(unkept)?;
            now.anew();
            drop(now);
            shared.record(record);
        }
        shared.look().await;
        Ok(shared.state())
    }

    /// Forgets the pairing. PSF Guard still lists the rig's credential,
    /// which someone has to remove there.
    pub async fn unpair(&self) -> Result<DirectorState, DeviceError> {
        let shared = &self.shared;
        {
            let _alone = shared.speaking.lock().await;
            let mut now = shared.lock();
            if now.kept.pairing.is_none() {
                return Err(rejected("The rig is not paired with a PSF Guard"));
            }
            now.keep(|kept| kept.pairing = None).map_err(|e| {
                DeviceError::Failed(format!(
                    "The rig is still paired, since that could not be kept: {e}"
                ))
            })?;
            now.anew();
        }
        shared.record(JournalRecord::DirectorUnpaired {});
        shared.publish();
        Ok(shared.state())
    }

    /// Changes what plans need to know of the rig, and tells PSF Guard.
    pub fn set(&self, mut settings: DirectorSettings) -> Result<DirectorState, DeviceError> {
        let shared = &self.shared;
        if let Some(camera) = &settings.camera {
            self.is_camera(camera)?;
        }
        if let Some(filter) = settings.filter.take() {
            let filter = filter.trim();
            if filter.len() > LONGEST_NAME || filter.chars().any(char::is_control) {
                return Err(rejected("That cannot be a filter's name"));
            }
            settings.filter = (!filter.is_empty()).then(|| filter.to_owned());
        }
        shared
            .lock()
            .keep(|kept| kept.settings = settings)
            .map_err(|e| DeviceError::Failed(format!("The settings could not be kept: {e}")))?;
        shared.publish();
        shared.wake.notify_one();
        Ok(shared.state())
    }

    fn is_camera(&self, id: &DeviceId) -> Result<(), DeviceError> {
        let class = self.shared.rig.get(&id.0).map(|d| d.info().class);
        match class {
            Some(DeviceClass::Camera) => Ok(()),
            Some(_) => Err(rejected(format!("{id} is not a camera"))),
            None => Err(rejected(format!("The rig has no {id}"))),
        }
    }

    /// Asks PSF Guard now, rather than when the next look is due.
    pub async fn refresh(&self) -> Result<DirectorState, DeviceError> {
        if self.shared.lock().kept.pairing.is_none() {
            return Err(rejected("The rig is not paired with a PSF Guard"));
        }
        self.shared.look().await;
        let state = self.shared.state();
        match state.link.as_ref().and_then(|link| link.problem.clone()) {
            Some(problem) => Err(DeviceError::Failed(problem)),
            None => Ok(state),
        }
    }
}
