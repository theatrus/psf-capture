//! Manual camera loops use the normal device owner and an exclusive
//! camera claim. Only the latest frame and a small status stay in memory.
use super::{ExposureRuns, LONGEST, lock, rejected};
use capture_device::{Claim, DeviceError, Ending, Rig, frame::now_ms, operator};
use capture_safety::Safety;
use capture_types::{
    CameraLoop, Connection, DeviceClass, DeviceCommand, DeviceId, EventKind, ExposureRequest,
    ExposureStage, ImageType, LoopRequest, LoopStage,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::time::Instant;

#[derive(Default, Clone)]
pub(super) struct Loops(Arc<Mutex<BTreeMap<DeviceId, CameraLoop>>>);

impl Loops {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<DeviceId, CameraLoop>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn publish(rig: &Rig, preview: &CameraLoop) {
    rig.bus().publish(EventKind::CameraLoop {
        preview: preview.clone(),
    });
}

fn uses(request: &ExposureRequest, camera: &DeviceId) -> bool {
    &request.camera == camera
        || request
            .guide
            .as_ref()
            .is_some_and(|g| &g.settings.camera == camera)
}

fn ready(rig: &Rig, safety: &Safety, request: &LoopRequest) -> Result<(), DeviceError> {
    let id = &request.camera;
    let camera = rig
        .get(&id.0)
        .filter(|d| d.info().class == DeviceClass::Camera)
        .ok_or_else(|| rejected(format!("The rig has no camera {id}")))?;
    if camera.snapshot().connection != Connection::Connected {
        return Err(DeviceError::Lost(format!("Connect {id}")));
    }
    if safety.state().acting {
        return Err(rejected("Wait for safety shutdown"));
    }
    if request.image_type == ImageType::Light
        && let Some(reason) = safety.forbids()
    {
        return Err(rejected(reason));
    }
    Ok(())
}

impl ExposureRuns {
    pub fn camera_loops(&self) -> Vec<CameraLoop> {
        self.loops.lock().values().cloned().collect()
    }

    /// Check again before a plan or rehearsal borrows a camera.
    pub fn check_loops(&self) -> Result<(), DeviceError> {
        self.no_loop(|_| true)
    }

    pub(super) fn check_camera_loops(&self, request: &ExposureRequest) -> Result<(), DeviceError> {
        self.no_loop(|camera| uses(request, camera))
    }

    fn no_loop(&self, uses: impl Fn(&DeviceId) -> bool) -> Result<(), DeviceError> {
        self.check_pulse()?;
        if let Some(camera) = self.guider.stacking().filter(|camera| uses(camera)) {
            return Err(rejected(format!("Finish darks on {camera} first")));
        }
        if let Some((id, _)) = self
            .loops
            .lock()
            .iter()
            .find(|(id, p)| p.stage.active() && uses(id))
        {
            return Err(rejected(format!("End the loop on {id} first")));
        }
        Ok(())
    }

    /// The caller keeps this guard through the device reservation.
    fn reserve_manual(
        &self,
        camera: &DeviceId,
        paused_plan: bool,
    ) -> Result<MutexGuard<'_, super::Runs>, DeviceError> {
        let runs = lock(&self.runs);
        self.check_pulse()?;
        if *self.closing.borrow() {
            return Err(rejected("Capture is stopping"));
        }
        if self.safety.state().rehearsal.is_some_and(|r| r.active()) {
            return Err(rejected("Wait for the flip check"));
        }
        if !paused_plan && self.turns.lent(camera) {
            return Err(rejected("Pause the plan first"));
        }
        if runs.values().any(|k| {
            !k.run.stage.ended()
                && !matches!(k.run.stage, ExposureStage::Paused { .. })
                && uses(&k.run.request, camera)
        }) {
            return Err(rejected("Pause the run first"));
        }
        self.rig.storage_clear(camera)?;
        if self.safety.state().acting {
            return Err(rejected("Wait for safety shutdown"));
        }
        Ok(runs)
    }

    pub fn build_darks(
        &self,
        camera: DeviceId,
        seconds: f64,
        frames: u32,
        covered: bool,
        paused_plan: bool,
    ) -> Result<capture_types::GuideDarks, DeviceError> {
        let _reserve = self.reserve_manual(&camera, paused_plan)?;
        self.guider.build_darks(camera, seconds, frames, covered)
    }

    /// The Director verifies its paused state under the same lock that
    /// resumes the plan. A local caller never borrows a lent camera.
    pub fn start_loop(
        &self,
        request: LoopRequest,
        paused_plan: bool,
    ) -> Result<CameraLoop, DeviceError> {
        if !(request.seconds > 0. && request.seconds <= LONGEST) {
            return Err(rejected(format!("Use up to {LONGEST} s")));
        }
        if matches!(request.image_type, ImageType::Focus | ImageType::Guide) {
            return Err(rejected("Use Light, Dark, Flat or Bias"));
        }
        let camera = &request.camera;
        let _reserve = self.reserve_manual(camera, paused_plan)?;
        ready(&self.rig, &self.safety, &request)?;
        let command = DeviceCommand::Expose {
            image_type: request.image_type,
            seconds: request.seconds,
            save: false,
            settings: None,
            object: None,
        };
        self.rig
            .get(&camera.0)
            .expect("checked camera")
            .may(&command)?;
        let mut loops = self.loops.lock();
        if loops.get(camera).is_some_and(|p| p.stage.active()) {
            return Err(rejected("The loop is running already"));
        }
        let claim = Claim::take(self.rig.clone(), vec![camera.clone()], "Preview")?;
        let preview = CameraLoop {
            started_at_ms: now_ms(),
            frames: 0,
            request: request.clone(),
            stage: LoopStage::Running {},
        };
        loops.insert(camera.clone(), preview.clone());
        publish(&self.rig, &preview);
        let worker = Preview {
            safety: self.safety.clone(),
            rig: self.rig.clone(),
            request,
            command,
            loops: self.loops.clone(),
        };
        // Keep the same operator attribution on each test frame.
        let loops = self.loops.clone();
        let rig = self.rig.clone();
        let camera = preview.request.camera.clone();
        let job = tokio::spawn(operator::run(operator::current(), worker.go(claim)));
        tokio::spawn(async move {
            let stage = match job.await {
                Ok(Ok(()) | Err(DeviceError::Aborted(_))) => LoopStage::Stopped {},
                Ok(Err(error)) => LoopStage::Failed {
                    reason: error.to_string(),
                },
                Err(_) => LoopStage::Failed {
                    reason: "Preview stopped unexpectedly".into(),
                },
            };
            // The worker dropped the claim before we announce that a new
            // loop, a run or a focus sweep can use the camera.
            let mut all = loops.lock();
            let preview = all.get_mut(&camera).expect("loops are never removed");
            preview.stage = stage;
            publish(&rig, preview);
        });
        Ok(preview)
    }

    /// Finish in flight. This also works on a camera without Abort.
    pub fn end_loop(&self, camera: &DeviceId) -> Result<CameraLoop, DeviceError> {
        let mut all = self.loops.lock();
        let preview = all
            .get_mut(camera)
            .filter(|p| p.stage.active())
            .ok_or_else(|| rejected(format!("No loop on {camera}")))?;
        preview.stage = LoopStage::Finishing {};
        publish(&self.rig, preview);
        Ok(preview.clone())
    }

    pub fn finish_manual(&self) {
        self.guider.cancel_darks();
        self.guider.cancel_assistant();
        for preview in self.loops.lock().values_mut().filter(|p| p.stage.active()) {
            preview.stage = LoopStage::Finishing {};
            publish(&self.rig, preview);
        }
    }
}

struct Preview {
    safety: Safety,
    rig: Arc<Rig>,
    request: LoopRequest,
    command: DeviceCommand,
    loops: Loops,
}

impl Preview {
    async fn go(self, claim: Claim) -> Result<(), DeviceError> {
        let camera = &self.request.camera;
        let _watch = (self.request.image_type == ImageType::Light).then(|| self.safety.enlist());
        loop {
            if !matches!(self.loops.lock()[camera].stage, LoopStage::Running {})
                || claim.ending() != Ending::None
            {
                return Ok(());
            }
            ready(&self.rig, &self.safety, &self.request)?;
            let began = Instant::now();
            claim.command(camera, self.command.clone()).await?;
            {
                let mut all = self.loops.lock();
                let preview = all.get_mut(camera).expect("a live camera loop");
                preview.frames += 1;
                publish(&self.rig, preview);
            }
            // Very short exposures should leave room for analysis and UI.
            claim
                .wait(tokio::time::sleep_until(began + Duration::from_millis(100)))
                .await?;
        }
    }
}
