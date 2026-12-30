//! An attended, one-shot flip. Borrow a paused camera, verify the same
//! slew/solve, focus and settling as a run, then release it without ever
//! advancing the run or saving a science exposure.
use super::*;
use capture_types::{
    DeviceCommand, FlipCommand, FlipReport, FlipRequest, FlipStage, GuideStage, PositionState,
};

pub(super) fn sweep(focus: &Autofocus, camera: &DeviceId) -> Result<AutofocusRequest, DeviceError> {
    focus
        .triggers()
        .into_iter()
        .find(|t| t.request.camera == *camera)
        .map(|t| t.request)
        .ok_or_else(|| rejected("Save an AF sweep for this camera first"))
}

impl ExposureRuns {
    fn rehearsal_plan(&self, mut request: FlipRequest) -> Result<FlipReport, DeviceError> {
        let state = self.safety.state();
        if state.acting || *self.closing.borrow() {
            return Err(rejected("Equipment is stopping"));
        }
        if let Some(reason) = self.safety.refuses(true) {
            return Err(rejected(reason.reason));
        }
        let mut stamp = now_ms();
        if let Some(previous) = state.rehearsal {
            if previous.active() {
                return Err(rejected("A flip check is in progress"));
            }
            if previous.held() {
                return Err(rejected("Check the previous flip first"));
            }
            stamp = stamp.max(previous.started_at_ms.saturating_add(1));
        }
        if lock(&self.runs)
            .values()
            .any(|r| !r.run.stage.ended() && !matches!(r.run.stage, ExposureStage::Paused { .. }))
            || self.turns.lent(&request.camera)
        {
            return Err(rejected("Pause the run or end the plan first"));
        }
        self.check_flip(&request.camera, &request.flip)?;
        let center = centering(&request.camera, &request.on);
        let (camera, mount) = self.pointing.check_target(&center)?;
        if camera.snapshot().running.is_some()
            || mount
                .snapshot()
                .running
                .as_ref()
                .is_some_and(DeviceCommand::moves)
            || self.pointing.latest().is_some_and(|c| !c.stage.ended())
            || self.focus.latest().is_some_and(|f| !f.stage.ended())
        {
            return Err(rejected("Wait for the current command"));
        }
        let m = mount_state(mount).ok_or_else(|| rejected("Connect the mount"))?;
        let past = ops::check_requested(
            &self.safety,
            &self.pointing,
            Some(m.clone()),
            &request.on,
            &request.flip,
            ops::recovery_seconds(
                &self.rig,
                &self.focus,
                &request.camera,
                &request.on,
                &request.flip,
            ),
        )?;
        self.pointing.check(&center)?;
        if past < request.flip.at_minutes {
            return Err(rejected(format!(
                "Flip in {:.1} min",
                request.flip.at_minutes - past
            )));
        }
        let from = m.pier_side.ok_or_else(|| rejected("Check pier side"))?;
        if let Some(g) = self.guider.latest().filter(|g| !g.stage.ended()) {
            if request
                .guide
                .as_ref()
                .is_some_and(|s| s != &g.request.settings)
            {
                return Err(rejected("Review active guiding"));
            }
            request.guide = Some(g.request.settings);
        }
        if let Some(settings) = &request.guide {
            self.check_guiding(&request.camera, &guiding(settings))?;
        }
        Ok(FlipReport {
            request,
            mount: mount.id().clone(),
            from,
            to: None,
            stage: FlipStage::Preview,
            started_at_ms: stamp,
            centered_at_ms: None,
            settled_at_ms: None,
            focused_at_ms: None,
            finished_at_ms: None,
            off_arcsec: None,
            reason: None,
            acknowledged: false,
        })
    }

    pub(super) fn stop_rehearsal(&self) {
        if let Some(tx) = self
            .rehearsal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            tx.send_replace(Wanted::End);
        }
    }

    pub fn rehearsal(&self, command: FlipCommand) -> Result<FlipReport, DeviceError> {
        let mut active = self.rehearsal.lock().unwrap_or_else(|e| e.into_inner());
        let latest = |stamp| {
            self.safety
                .state()
                .rehearsal
                .filter(|r| r.started_at_ms == stamp)
                .map(|r| *r)
                .ok_or_else(|| rejected("Review the latest flip"))
        };
        match command {
            FlipCommand::Preview { request } => self.rehearsal_plan(request),
            FlipCommand::Start {
                request,
                expected_side,
            } => {
                let mut report = self.rehearsal_plan(request.clone())?;
                if expected_side != report.from || report.request != request {
                    return Err(rejected("Pier side or guiding changed. Check again"));
                }
                let (tx, rx) = watch::channel(Wanted::Frames);
                let mut ops = self.lend(&request.camera, rx)?;
                // Take over the current guide session only after consent to
                // restore these exact settings on the new side.
                if let Some(g) = self.guider.latest().filter(|g| !g.stage.ended()) {
                    if Some(&g.request.settings) != request.guide.as_ref() {
                        return Err(rejected("Guiding changed. Check again"));
                    }
                    ops.guided = Some(g.started_at_ms);
                }
                ops.side = Some(report.from);
                report.stage = FlipStage::Centering;
                self.safety.report_flip(&report)?;
                *active = Some(tx);
                tokio::spawn(rehearse(ops, report.clone()));
                Ok(report)
            }
            FlipCommand::Stop { started_at_ms } => {
                let report = latest(started_at_ms)?;
                if !report.active() {
                    return Err(rejected("Flip check ended"));
                }
                if let Some(tx) = active.as_ref() {
                    tx.send_replace(Wanted::End);
                }
                match report.stage {
                    FlipStage::Centering => {
                        self.pointing.cancel();
                    }
                    FlipStage::Focusing => {
                        self.focus.cancel();
                    }
                    FlipStage::Guiding => {
                        self.guider.stop();
                    }
                    _ => {}
                }
                Ok(report)
            }
            FlipCommand::Acknowledge { started_at_ms } => {
                let mut report = latest(started_at_ms)?;
                if !report.held() {
                    return Err(rejected("No flip hold"));
                }
                report.acknowledged = true;
                self.safety.report_flip(&report)?;
                Ok(report)
            }
        }
    }
}

fn guiding(settings: &capture_types::GuideSettings) -> RunGuiding {
    RunGuiding {
        follow_target: false,
        settings: settings.clone(),
        dither: None,
        loss: None,
    }
}

fn clear(ops: &Operations) -> Result<(), Miss> {
    ops.check()?;
    if ops.wanted() != Wanted::Frames {
        return Err(Miss::Pause("Flip stopped".into()));
    }
    if let Some(reason) = ops.safety.refuses(true) {
        return Err(Miss::Pause(reason.reason));
    }
    if ops.overruled() {
        return Err(Miss::Pause("Safety stopped the flip".into()));
    }
    Ok(())
}

fn verified(ops: &Operations, report: &FlipReport) -> Result<(), Miss> {
    clear(ops)?;
    if !ops.mount_state().is_some_and(|m| {
        m.position_state != PositionState::Unknown
            && !m.parked
            && !m.slewing
            && m.tracking
            && m.pier_side.is_some_and(|s| s != report.from)
    }) {
        return Err(Miss::Pause("Check tracking, position and pier side".into()));
    }
    Ok(())
}

async fn attempt(ops: &mut Operations, report: &mut FlipReport) -> Result<(), Miss> {
    clear(ops)?;
    ops.stop_guiding().await;
    clear(ops)?;
    if ops.mount_state().and_then(|m| m.pier_side) != Some(report.from) {
        return Err(Miss::Pause("Pier side changed before slew".into()));
    }
    // The rehearsal owns the response to failure, including a later
    // failure to recover guiding or focus. Only park once.
    let mut flip = report.request.flip.clone();
    flip.park_on_failure = false;
    ops::check_requested(
        &ops.safety,
        &ops.pointing,
        ops.mount_state(),
        &report.request.on,
        &flip,
        ops::recovery_seconds(&ops.rig, &ops.focus, &ops.camera, &report.request.on, &flip),
    )
    .map_err(|why| Miss::Pause(why.to_string()))?;
    ops.center(&report.request.on, Some(&flip)).await?;
    verified(ops, report)?;
    report.to = ops.mount_state().and_then(|m| m.pier_side);
    report.off_arcsec = ops.centered_off;
    if !report
        .off_arcsec
        .is_some_and(|off| off <= report.request.on.tolerance_arcsec)
    {
        return Err(Miss::Pause("Verify the solved field".into()));
    }
    report.centered_at_ms = Some(now_ms());
    if let Some(settings) = &report.request.guide {
        report.stage = FlipStage::Guiding;
        ops.safety.report_flip(report)?;
        if !ops.guide(&guiding(settings)).await? {
            return Err(Miss::Pause("Guiding interrupted".into()));
        }
        verified(ops, report)?;
        report.settled_at_ms = Some(now_ms());
    }
    if flip.refocus {
        report.stage = FlipStage::Focusing;
        ops.safety.report_flip(report)?;
        let request = ops
            .after_flip
            .clone()
            .ok_or_else(|| Miss::Pause("Missing AF sweep".into()))?;
        ops.focus_once(request).await?;
        report.focused_at_ms = Some(now_ms());
    }
    verified(ops, report)?;
    if report.request.guide.is_some()
        && !ops.guider.latest().is_some_and(|g| {
            Some(g.started_at_ms) == ops.guided
                && matches!(g.stage, GuideStage::Guiding {})
                && g.lost_since_ms.is_none()
        })
    {
        return Err(Miss::Pause("Guide star lost".into()));
    }
    Ok(())
}

async fn rehearse(mut ops: Operations, mut report: FlipReport) {
    let outcome = {
        let mut wanted = ops.wanted.clone();
        let rig = ops.rig.clone();
        let camera = rig.get(&ops.camera.0).expect("checked camera");
        let flight = attempt(&mut ops, &mut report);
        tokio::pin!(flight);
        // A stop can arrive between the last check and acquisition of
        // the centring claim. Abort the camera as well as cancelling the
        // running phase, then let that phase release its devices.
        tokio::select! {
            biased;
            _=async{let _=wanted.wait_for(|w|*w!=Wanted::Frames).await;}=>{
                let _=camera.halt().await;
                let _=flight.await;
                Err(Miss::Pause("Flip stopped".into()))
            },
            answer=&mut flight=>answer
        }
    };
    let result = outcome.and_then(|()| {
        clear(&ops)?;
        report.stage = FlipStage::Passed;
        report.finished_at_ms = Some(now_ms());
        ops.safety.report_flip(&report).map_err(Miss::from)
    });
    if let Err(miss) = result {
        let mut reason = match miss {
            Miss::Pause(s) => s,
            Miss::Failed(e) => e.to_string(),
        };
        ops.stop_guiding().await;
        let stopped = ops.wanted() != Wanted::Frames || ops.check().is_err() || ops.overruled();
        report.stage = if stopped {
            FlipStage::Stopped
        } else {
            FlipStage::Failed
        };
        if !ops.overruled() && !ops.safety.state().acting {
            if let Some(mount) = ops.mount()
                && ops.mount_state().is_some_and(|m| m.slewing)
            {
                let _ = mount.halt().await;
            }
            if let Err(e) = ops.stop_tracking().await {
                reason.push_str(&format!(". Check tracking: {e}"))
            }
            if !stopped
                && report.request.flip.park_on_failure
                && clear(&ops).is_ok()
                && ops
                    .mount_state()
                    .is_some_and(|m| m.position_state != PositionState::Unknown)
            {
                let mut wanted = ops.wanted.clone();
                let parked = tokio::select! {
                    biased;
                    _=async{let _=wanted.wait_for(|w|*w!=Wanted::Frames).await;}=>{
                        if let Some(mount)=ops.mount(){let _=mount.halt().await;}
                        report.stage=FlipStage::Stopped;
                        false
                    },
                    result=ops.park(true)=>result.is_ok()
                };
                reason.push_str(if parked {
                    ". Mount parked"
                } else {
                    ". Check park"
                });
            }
        }
        report.to = ops.mount_state().and_then(|m| m.pier_side);
        report.reason = Some(reason);
        report.finished_at_ms = Some(now_ms());
        if let Err(e) = ops.safety.report_flip(&report) {
            tracing::error!(error=%e,"flip failed")
        }
    }
}
