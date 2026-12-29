//! Covered guide exposures, their master darks and Tomoshibi defect maps.
//! The operator chooses one correction per matching setup. Only the
//! guide camera adapter applies it, to its own private copy of a frame.
use super::Guider;
use capture_device::{Claim, DeviceError, EndClaim, Ending, Frame, Rig, frame::now_ms, operator};
use capture_types::{
    Connection, DeviceClass, DeviceCommand, DeviceId, EventKind, GuideDark, GuideDarkAction,
    GuideDarkJob, GuideDarkMode, GuideDarks, ImageType,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

mod correction;
mod file;
mod stack;
#[cfg(test)]
mod tests;
pub(super) use correction::Corrector;

const TOLERANCE_C: f64 = 3.;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    dark: GuideDark,
    key: String,
    bytes: u64,
    digest: String,
}

fn key(rig: &Rig, camera: &DeviceId, frame: &Frame) -> Result<String, String> {
    let info = rig.get(&camera.0).ok_or("Camera missing")?.info();
    let sensor = &frame.sensor;
    let description = serde_json::to_vec(&(
        camera,
        &info.name,
        info.backend,
        rig.camera_profile(camera),
        &sensor.model,
        sensor.gain,
        sensor.offset,
        sensor.pixel_um,
        sensor.bayer,
        frame.width,
        frame.height,
        frame.summary.settings,
    ))
    .map_err(|e| e.to_string())?;
    Ok(crate::digest(&description))
}

fn exposure(frame: &Frame) -> u32 {
    (frame.summary.exposure_seconds * 1000.).round() as u32
}
fn near(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() <= TOLERANCE_C,
        (None, None) => true,
        _ => false,
    }
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    problem: Option<String>,
    job: Option<GuideDarkJob>,
    end: Option<EndClaim>,
    committing: bool,
}

impl State {
    fn view(&self) -> GuideDarks {
        GuideDarks {
            items: self
                .entries
                .iter()
                .rev()
                .map(|item| item.dark.clone())
                .collect(),
            job: self.job.clone(),
            problem: self.problem.clone(),
        }
    }
    fn publish(&self, rig: &Rig) -> GuideDarks {
        let view = self.view();
        rig.bus().publish(EventKind::GuideDarks {
            library: Box::new(view.clone()),
        });
        view
    }
}

#[derive(Default)]
pub(super) struct Library {
    folder: OnceLock<PathBuf>,
    state: Mutex<State>,
    /// Serialise changes to the on-disk list without making event readers
    /// or cancellation wait for the disk.
    writes: Mutex<()>,
}
fn reject(reason: impl Into<String>) -> DeviceError {
    DeviceError::Rejected(reason.into())
}

impl Library {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub(super) fn keep_in(&self, base: &Path) {
        let dir = base.join("darks");
        if self.folder.set(dir.clone()).is_err() {
            return;
        }
        match file::open(&dir) {
            Ok(entries) => self.state().entries = entries,
            Err(why) => self.state().problem = Some(why),
        }
    }
    fn dir(&self) -> Result<&Path, DeviceError> {
        self.folder
            .get()
            .map(PathBuf::as_path)
            .ok_or_else(|| reject("Choose a guide data folder"))
    }
    fn edit(
        &self,
        rig: &Rig,
        id: u64,
        mode: Option<GuideDarkMode>,
    ) -> Result<GuideDarks, DeviceError> {
        let _write = self.writes.lock().unwrap_or_else(|p| p.into_inner());
        let mut entries = {
            let state = self.state();
            if state.end.is_some() {
                return Err(reject("Finish the darks first"));
            }
            state.entries.clone()
        };
        let position = entries
            .iter()
            .position(|item| item.dark.id == id)
            .ok_or_else(|| reject("Guide dark not found"))?;
        let selected = entries[position].clone();
        let folder = self.dir()?;
        if let Some(mode) = mode {
            if mode != GuideDarkMode::Off {
                if let Err(why) = file::load(folder, &selected) {
                    let mut state = self.state();
                    state.entries[position].dark.problem = Some(why.clone());
                    state.publish(rig);
                    return Err(reject(why));
                }
                for entry in &mut entries {
                    if entry.key == selected.key
                        && entry.dark.exposure_ms == selected.dark.exposure_ms
                        && near(entry.dark.temperature_c, selected.dark.temperature_c)
                    {
                        entry.dark.mode = GuideDarkMode::Off;
                    }
                }
                entries[position].dark.problem = None;
            }
            entries[position].dark.mode = mode;
        } else {
            entries.remove(position);
        }
        file::index(folder, &entries).map_err(DeviceError::Storage)?;
        if mode.is_none() {
            file::discard(folder, &selected);
        }
        let mut state = self.state();
        state.entries = entries;
        Ok(state.publish(rig))
    }
    fn cancel(&self, rig: &Rig, id: u64) -> Result<GuideDarks, DeviceError> {
        let mut state = self.state();
        if state.committing {
            return Err(reject("Saving the dark"));
        }
        let end = state
            .end
            .clone()
            .ok_or_else(|| reject("No darks in progress"))?;
        let job = state
            .job
            .as_mut()
            .filter(|job| job.id == id)
            .ok_or_else(|| reject("Check the current stack"))?;
        job.stopping = true;
        end.cancel();
        Ok(state.publish(rig))
    }

    fn build(
        self: &Arc<Self>,
        rig: Arc<Rig>,
        camera: DeviceId,
        seconds: f64,
        frames: u32,
        covered: bool,
    ) -> Result<GuideDarks, DeviceError> {
        if !covered {
            return Err(reject("Cover the guide camera first"));
        }
        if !(0.001..=60.).contains(&seconds) || !(2..=64).contains(&frames) {
            return Err(reject("Use 2 to 64 darks of 0.001 to 60 s"));
        }
        let device = rig
            .get(&camera.0)
            .filter(|d| d.info().class == DeviceClass::Camera)
            .ok_or_else(|| reject("Choose a camera"))?;
        if device.snapshot().connection != Connection::Connected {
            return Err(reject("Connect the camera"));
        }
        let _folder = self.dir()?;
        let mut state = self.state();
        if let Some(why) = &state.problem {
            return Err(reject(why.clone()));
        }
        if state.end.is_some() {
            return Err(reject("Darks in progress"));
        }
        let id = state
            .entries
            .iter()
            .map(|item| item.dark.id)
            .chain(state.job.iter().map(|job| job.id))
            .max()
            .map_or_else(now_ms, |last| now_ms().max(last.saturating_add(1)));
        let exposure_ms = (seconds * 1000.).round() as u32;
        let job = GuideDarkJob {
            id,
            camera: camera.clone(),
            exposure_ms,
            total: frames,
            done: 0,
            active: true,
            stopping: false,
            problem: None,
        };
        let command = DeviceCommand::Expose {
            seconds: f64::from(exposure_ms) / 1000.,
            image_type: ImageType::Dark,
            save: false,
            settings: None,
            object: None,
        };
        device.may(&command)?;
        let claim = Claim::take(rig.clone(), vec![camera], "Guide darks")?;
        state.end = Some(claim.end());
        state.job = Some(job.clone());
        let view = state.publish(&rig);
        let library = self.clone();
        let runtime = tokio::runtime::Handle::current();
        let actor = operator::current();
        let worker = rig.clone();
        // This worker also owns all FITS I/O, stacking and defect-map
        // creation. Keep the claim until it succeeds or unwinds.
        let work = tokio::task::spawn_blocking(move || {
            runtime.block_on(operator::run(
                actor,
                library.take(&worker, &claim, &job, command),
            ))
        });
        let library = self.clone();
        tokio::spawn(async move {
            let result = work
                .await
                .unwrap_or_else(|_| Err("Guide dark worker failed".into()));
            let mut state = library.state();
            state.end = None;
            state.committing = false;
            if let Some(job) = state.job.as_mut() {
                job.active = false;
                job.problem = result.err().filter(|_| !job.stopping);
            }
            state.publish(&rig);
        });
        Ok(view)
    }

    async fn take(
        &self,
        rig: &Rig,
        claim: &Claim,
        job: &GuideDarkJob,
        command: DeviceCommand,
    ) -> Result<(), String> {
        let camera = rig.get(&job.camera.0).ok_or("Camera missing")?;
        let mut stack = stack::Stack::default();
        for done in 1..=job.total {
            if claim.ending() != Ending::None {
                return Err("Darks stopped".into());
            }
            let previous = camera.frame().map(|frame| frame.summary.sequence);
            claim
                .command(&job.camera, command.clone())
                .await
                .map_err(|e| e.to_string())?;
            let frame = camera
                .frame()
                .filter(|f| {
                    Some(f.summary.sequence) != previous && f.summary.image_type == ImageType::Dark
                })
                .ok_or("Missing dark frame")?;
            stack.add(rig, job, &frame)?;
            let mut state = self.state();
            state.job.as_mut().expect("active job").done = done;
            state.publish(rig);
        }
        if claim.ending() != Ending::None {
            return Err("Darks stopped".into());
        }
        let (mut entry, master) = stack.finish(job)?;
        let _write = self.writes.lock().unwrap_or_else(|p| p.into_inner());
        if claim.ending() != Ending::None {
            return Err("Darks stopped".into());
        }
        let dir = self.dir().map_err(|e| e.to_string())?;
        file::save(dir, &mut entry, &master)?;
        let mut entries = {
            let mut state = self.state();
            if claim.ending() != Ending::None {
                drop(state);
                file::discard(dir, &entry);
                return Err("Darks stopped".into());
            }
            state.committing = true;
            state.entries.clone()
        };
        entries.push(entry.clone());
        if let Err(why) = file::index(dir, &entries) {
            file::discard(dir, &entry);
            return Err(why);
        }
        self.state().entries = entries;
        Ok(())
    }
}

impl Guider {
    pub fn stacking(&self) -> Option<DeviceId> {
        self.shared
            .darks
            .state()
            .job
            .as_ref()
            .filter(|job| job.active)
            .map(|job| job.camera.clone())
    }
    pub fn cancel_darks(&self) {
        let id = self
            .shared
            .darks
            .state()
            .job
            .as_ref()
            .filter(|job| job.active)
            .map(|job| job.id);
        if let Some(id) = id {
            let _ = self.shared.darks.cancel(&self.rig, id);
        }
    }
    pub fn darks(&self) -> GuideDarks {
        self.shared.darks.state().view()
    }
    /// Read a verified master for inspection on a blocking worker.
    /// Keep disk reads out of the library lock so Cancel stays responsive.
    pub fn dark_frame(&self, id: u64) -> Result<Option<Frame>, DeviceError> {
        let library = &self.shared.darks;
        let entry = library
            .state()
            .entries
            .iter()
            .find(|e| e.dark.id == id)
            .cloned();
        let Some(entry) = entry else { return Ok(None) };
        let master = file::load(library.dir()?, &entry).map_err(reject)?;
        let dark = entry.dark;
        Frame::new(
            dark.width as usize,
            dark.height as usize,
            master.frame().data().to_vec(),
            capture_device::Shot {
                sequence: id,
                started_at_ms: id,
                seconds: f64::from(dark.exposure_ms) / 1000.0,
                image_type: ImageType::Dark,
                sensor: capture_device::Sensor {
                    model: dark.model,
                    gain: dark.gain,
                    offset: dark.offset,
                    temperature_c: dark.temperature_c,
                    ..Default::default()
                },
            },
        )
        .map(Some)
    }
    /// Start a stack after the Director and local runs give up the camera.
    pub fn build_darks(
        &self,
        camera: DeviceId,
        seconds: f64,
        frames: u32,
        covered: bool,
    ) -> Result<GuideDarks, DeviceError> {
        self.shared
            .darks
            .build(self.rig.clone(), camera, seconds, frames, covered)
    }
    /// Selection and discard do I/O. Keep them off the web runtime.
    pub async fn edit_darks(&self, action: GuideDarkAction) -> Result<GuideDarks, DeviceError> {
        let library = self.shared.darks.clone();
        let rig = self.rig.clone();
        let (id, mode) = match action {
            GuideDarkAction::Select { id, mode } => (id, Some(mode)),
            GuideDarkAction::Discard { id } => (id, None),
            GuideDarkAction::Cancel { id } => return library.cancel(&rig, id),
            GuideDarkAction::Build { .. } => return Err(reject("Check camera availability first")),
        };
        tokio::task::spawn_blocking(move || library.edit(&rig, id, mode))
            .await
            .map_err(|e| DeviceError::Failed(e.to_string()))?
    }
}
