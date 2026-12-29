use super::*;
use capture_device::{Claim, Ending};
use capture_types::{PolicyHold, RunPolicy};

/// Dropping the future during service shutdown or a panic must not
/// report success, or run the remainder when the daemon comes back.
struct Invocation {
    registry: Registry,
    rig: Arc<Rig>,
    run: RoutineRun,
    cancel: watch::Receiver<bool>,
    start: Instant,
    finished: bool,
}

impl Invocation {
    fn begin(
        registry: &Registry,
        rig: &Arc<Rig>,
        state: &mut State,
        r: Routine,
        hook: Option<Hook>,
        session_ms: Option<u64>,
    ) -> ResultOf<Self> {
        state.ready(&r.camera)?;
        let run = RoutineRun {
            id: Uuid::new_v4().to_string(),
            name: r.name,
            camera: r.camera,
            revision: state.book.revision,
            hook,
            session_ms,
            actor: operator::current(),
            acknowledged_by: None,
            started_at_ms: now_ms(),
            stage: Stage::Running {},
            elapsed_ms: 0,
            steps: r.steps,
            results: vec![],
        };
        persist(rig, &run)?;
        let (stop, cancel) = watch::channel(false);
        state.active.insert(
            run.id.clone(),
            Active {
                run: run.clone(),
                cancel: stop,
            },
        );
        Ok(Self {
            registry: registry.clone(),
            rig: rig.clone(),
            run,
            cancel,
            start: Instant::now(),
            finished: false,
        })
    }

    fn publish(&mut self) -> ResultOf<()> {
        let mut state = self.registry.lock();
        if *self.cancel.borrow() {
            self.run.stage = Stage::Cancelling {};
        }
        self.run.elapsed_ms = self.start.elapsed().as_millis() as u64;
        persist(&self.rig, &self.run)?;
        if let Some(active) = state.active.get_mut(&self.run.id) {
            active.run = self.run.clone();
        }
        Ok(())
    }

    fn finish(&mut self, stage: Stage) -> ResultOf<()> {
        let mut state = self.registry.lock();
        self.run.stage = stage;
        self.run.elapsed_ms = self.start.elapsed().as_millis() as u64;
        let result = persist(&self.rig, &self.run);
        state.active.remove(&self.run.id);
        if result.is_err() {
            self.run.stage = Stage::Interrupted {
                reason: "Could not save routine result. Check equipment".into(),
            };
        }
        if matches!(self.run.stage, Stage::Interrupted { .. }) {
            state.interrupted.push(self.run.clone());
        } else {
            state.remember(self.run.clone());
        }
        self.finished = true;
        result
    }

    async fn drive(mut self, ops: &mut Operations, holds: &[PolicyHold]) -> ResultOf<()> {
        let safety = matches!(self.run.hook, Some(Hook::Safe | Hook::Unsafe));
        let mut failed = None;
        for step in self.run.steps.clone() {
            if *self.cancel.borrow() || ops.wanted() != Wanted::Frames {
                break;
            }
            if !safety && let Err(e) = allowed(ops, &step) {
                failed = Some(e);
                break;
            }
            let start = Instant::now();
            let result = execute(ops, step, &mut self.cancel, holds).await;
            match result {
                Ok(Some(result)) => {
                    self.run.results.push(RoutineResult {
                        elapsed_ms: start.elapsed().as_millis() as u64,
                        result,
                    });
                    if let Err(e) = self.publish() {
                        failed = Some(e.to_string());
                        break;
                    }
                }
                Ok(None) => break,
                Err(reason) => {
                    failed = Some(reason);
                    break;
                }
            }
        }
        let stage = if *self.cancel.borrow() {
            Stage::Cancelled {}
        } else if let Some(reason) = failed {
            Stage::Failed { reason }
        } else if self.run.results.len() != self.run.steps.len() {
            Stage::Cancelled {}
        } else {
            Stage::Complete {}
        };
        self.finish(stage)?;
        match &self.run.stage {
            Stage::Complete {} => Ok(()),
            Stage::Failed { reason } => Err(rejected(format!("{}. {reason}", self.run.name))),
            _ => Err(rejected(format!("{} cancelled", self.run.name))),
        }
    }
}

impl Drop for Invocation {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish(Stage::Interrupted {
                reason: "Routine interrupted. Check equipment".into(),
            });
        }
    }
}

fn message(e: Miss) -> String {
    match e {
        Miss::Pause(reason) => reason,
        Miss::Failed(e) => e.to_string(),
    }
}

fn allowed(ops: &Operations, step: &Step) -> Result<(), String> {
    ops.check().map_err(message)?;
    if ops.safety.state().acting {
        return Err("Safety work in progress".into());
    }
    if matches!(
        step,
        Step::Autofocus { .. } | Step::Cool { .. } | Step::Dither { .. } | Step::Wait { .. }
    ) {
        if let Some(reason) = ops.safety.forbids() {
            return Err(reason);
        }
        ops.rig
            .available_path(&ops.camera)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn snapshot(ops: &Operations) -> String {
    let state = ops.camera().snapshot();
    let mut readings = vec![format!("Camera {:?}", state.connection)];
    if let Some(DeviceState::Camera(c)) = state.state
        && let Some(t) = c.temperature_c
    {
        readings.push(format!("{t:.1} °C"));
    }
    if let Some(m) = ops.mount_state() {
        readings.push(
            if m.parked {
                "Parked"
            } else if m.tracking {
                "Tracking"
            } else {
                "Idle"
            }
            .into(),
        );
    }
    if let Some(d) = ops.rig.behind(&ops.camera, DeviceClass::Focuser)
        && let Some(DeviceState::Focuser(f)) = d.snapshot().state
    {
        readings.push(format!("Focus {}", f.position));
    }
    readings.push(match ops.safety.verdict() {
        capture_types::SafetyVerdict::Safe {} => "Safe".into(),
        capture_types::SafetyVerdict::Unsafe { reason } => format!("Unsafe · {reason}"),
        capture_types::SafetyVerdict::Settling { .. } => "Settling".into(),
        capture_types::SafetyVerdict::Unwatched {} => "Unmonitored".into(),
    });
    readings.join(" · ")
}

async fn execute(
    ops: &mut Operations,
    step: Step,
    cancel: &mut watch::Receiver<bool>,
    holds: &[PolicyHold],
) -> Result<Option<String>, String> {
    let done = match step {
        Step::Note { text } => text,
        Step::Snapshot {} => snapshot(ops),
        Step::CheckDevice { device } => {
            let state = ops.rig.get(&device.0).map(|d| d.snapshot());
            if !state.is_some_and(|s| s.connection == Connection::Connected && s.state.is_some()) {
                return Err(format!("Connect {device}"));
            }
            format!("{device} connected")
        }
        Step::CheckTracking {} => {
            if !ops
                .mount_state()
                .is_some_and(|m| m.tracking && !m.slewing && !m.parked)
            {
                return Err("Check mount tracking".into());
            }
            "Tracking".into()
        }
        Step::Wait { seconds } => {
            let duration = Duration::from_secs(u64::from(seconds));
            let deadline = Instant::now() + duration;
            loop {
                tokio::select! {
                    _=cancel.wait_for(|c|*c)=>return Ok(None),
                    result=ops.wait(deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(200)))=>result.map_err(message)?,
                }
                if ops.wanted() != Wanted::Frames {
                    return Ok(None);
                }
                if let Some(reason) = ops.safety.forbids() {
                    return Err(reason);
                }
                if Instant::now() >= deadline {
                    break;
                }
            }
            format!("Waited {seconds} s")
        }
        Step::Cool { policy } => {
            if !ops
                .cool_while(policy, |_| {}, || *cancel.borrow())
                .await
                .map_err(message)?
            {
                return Ok(None);
            }
            format!("Stable at {} °C", policy.target_c)
        }
        Step::Autofocus { request } => {
            if RunPolicy::Autofocus.paused(holds, now_ms()) {
                return Ok(Some("Skipped · AF paused".into()));
            }
            if ops.mount().is_some()
                && !ops
                    .mount_state()
                    .is_some_and(|m| m.tracking && !m.slewing && !m.parked)
            {
                return Err("Check mount tracking before AF".into());
            }
            ops.focus
                .requested_while(request, ops.stops, cancel.clone())
                .await
                .map_err(|e| e.to_string())?;
            "Focused".into()
        }
        Step::Dither { pixels } => {
            if RunPolicy::Dither.paused(holds, now_ms()) {
                return Ok(Some("Skipped · Dither paused".into()));
            }
            let guide = ops.guider.latest().ok_or("Start guiding")?;
            if guide.stage.ended() || ops.mount().is_none_or(|m| m.id() != &guide.mount) {
                return Err("Guide this mount first".into());
            }
            let ids = ops
                .rig
                .devices()
                .iter()
                .filter(|d| {
                    d.info().class == DeviceClass::Camera
                        && d.id() != &guide.request.settings.camera
                        && ops
                            .rig
                            .light_path(d.id())
                            .iter()
                            .any(|m| m.id() == &guide.mount)
                })
                .map(|d| d.id().clone())
                .collect();
            let claim = Claim::take(ops.rig.clone(), ids, "Dither").map_err(|e| e.to_string())?;
            if !ops.dither(pixels).await.map_err(message)? {
                return Ok(None);
            }
            if claim.ending() != Ending::None {
                return Err("Dither interrupted".into());
            }
            format!("Settled · {pixels} px")
        }
    };
    Ok(Some(done))
}

impl ExposureRuns {
    pub fn run_routine(&self, request: InvokeRoutine) -> ResultOf<RoutineRun> {
        let runs = lock(&self.runs);
        self.check_manual_test(runs.values().map(|k| &k.run.stage))?;
        self.check_loops()?;
        let mut state = self.routines.lock();
        state.checked(request.revision)?;
        let r = state
            .book
            .routines
            .iter()
            .find(|r| r.name == request.name)
            .cloned()
            .ok_or_else(|| rejected("No such routine"))?;
        self.validate_list(&r)?;
        self.rig.available_path(&r.camera)?;
        let permit = self
            .pulse
            .clone()
            .try_acquire_owned()
            .map_err(|_| rejected("Wait for the test pulse"))?;
        let (keep, wanted) = watch::channel(Wanted::Frames);
        let turn = Turns::default().next(&r.camera);
        let mut ops = Operations::new(self.tools(), r.camera.clone(), turn, None, wanted, false);
        ops.enlisted = Some(self.safety.enlist());
        let job = Invocation::begin(&self.routines, &self.rig, &mut state, r, None, None)?;
        let run = job.run.clone();
        let mut closing = self.closing.subscribe();
        tokio::spawn(operator::run(operator::current(), async move {
            let (_keep, _permit) = (keep, permit);
            tokio::select! {
                biased;
                _=closing.wait_for(|c|*c)=>{},
                result=job.drive(&mut ops,&[])=>{
                    if let Err(e)=result{tracing::warn!(error=%e,"Manual routine ended");}
                }
            }
        }));
        Ok(run)
    }
}

impl Operations {
    /// Returns true when a list ran. Callers must recheck time, safety
    /// and dispatch after the hook.
    pub async fn hook(
        &mut self,
        hook: Hook,
        session_ms: u64,
        holds: &[PolicyHold],
    ) -> ResultOf<bool> {
        if self.wanted() != Wanted::Frames {
            return Ok(false);
        }
        let job = {
            let mut state = self.routines.lock();
            state.readable()?;
            let Some(r) = state
                .book
                .routines
                .iter()
                .find(|r| r.camera == self.camera && r.hooks.contains(&hook))
                .cloned()
            else {
                return Ok(false);
            };
            if matches!(hook, Hook::SessionStart | Hook::SessionEnd)
                && let Some(previous) = self
                    .rig
                    .journal()
                    .session_routine(&self.camera, session_ms, hook == Hook::SessionEnd)
                    .map_err(|e| DeviceError::Storage(e.to_string()))?
                && let JournalRecord::RoutineProgress { run } = previous.record
                && (run.stage == Stage::Complete {} || run.acknowledged_by.is_some())
            {
                return Ok(false);
            }
            Invocation::begin(
                &self.routines,
                &self.rig,
                &mut state,
                r,
                Some(hook),
                Some(session_ms),
            )?
        };
        job.drive(self, holds).await?;
        Ok(true)
    }
}
