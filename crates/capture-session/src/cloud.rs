//! Optional, local image-quality gate shared by both schedulers. Only
//! completed science lights enter the reference. Test lights never get
//! a run number, a plan reservation or a file.
use super::*;
use capture_types::{CloudField, CloudHold, FrameAnalysis, FrameSolve, FrameSummary, RunGuiding};
use std::collections::VecDeque;
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

const RETRY: u64 = 300_000;
const BUDGET: u64 = 3_600_000;
const NO_STARS: &str = "No stars";
const DIM: &str = "Star count down";
const GUIDE: &str = "Guide star lost";
const SOLVES: &str = "Two solves failed";

#[derive(Default)]
struct Reference {
    counts: VecDeque<u32>,
    baseline: Option<f64>,
    dim: u8,
    blank: u8,
}

impl Reference {
    fn add(&mut self, count: u32) -> Option<&'static str> {
        self.counts.push_front(count);
        self.counts.truncate(3);
        self.blank = if count == 0 {
            self.blank.saturating_add(1)
        } else {
            0
        };
        if self
            .baseline
            .is_some_and(|baseline| f64::from(count) < baseline / 2.)
        {
            self.dim = self.dim.saturating_add(1);
        } else {
            self.dim = 0;
        }
        if self.counts.len() == 3 {
            let mut sample = [self.counts[0], self.counts[1], self.counts[2]];
            sample.sort_unstable();
            let median = f64::from(sample[1]);
            if median > 0. {
                let was = self.baseline.unwrap_or(median);
                self.baseline = Some(was + (median - was).max(0.) * 0.1);
            }
        }
        if self.blank >= 3 {
            Some(NO_STARS)
        } else if self.dim >= 3 {
            Some(DIM)
        } else {
            None
        }
    }
}

pub(super) fn sky_failure(reason: &str) -> bool {
    !reason.to_lowercase().contains("catalog") && !reason.contains("Nothing here solves")
}

pub(super) fn field_of(on: &CenterOn, frame: &FrameSummary) -> CloudField {
    CloudField {
        on: on.clone(),
        seconds: frame.exposure_seconds,
        filter: frame.filter.clone(),
        settings: frame.settings,
        width: frame.width,
        height: frame.height,
    }
}

fn night(at: u64, lon: f64) -> u64 {
    // Consecutive nights are separated at local solar noon.
    (i128::from(at) + (lon * 240_000.) as i128 + 43_200_000)
        .div_euclid(86_400_000)
        .max(0) as u64
}

pub(crate) fn held(
    rig: &Rig,
    camera: &DeviceId,
    stamp: u64,
    now: u64,
) -> Result<bool, DeviceError> {
    let Some((_, lon)) = rig.site() else {
        return Ok(false);
    };
    let last = rig
        .journal()
        .last_cloud(camera)
        .map_err(|e| DeviceError::Storage(e.to_string()))?;
    Ok(
        matches!(last.map(|e|e.record), Some(JournalRecord::CloudChanged {
        run_started_at_ms, night: when, hold: Some(_), ..
    }) if run_started_at_ms == stamp && when == night(now, lon)),
    )
}

/// A worker may be replaced on pause. Persist the active trial and
/// the absolute deadline so a restart never restores an hour of retries.
pub struct Watch {
    enabled: bool,
    stamp: u64,
    site: Option<(f64, f64)>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    night: Option<u64>,
    remaining: u64,
    hold: Option<Box<CloudHold>>,
    references: VecDeque<(CloudField, Reference)>,
    pending: VecDeque<(u64, CloudField)>,
    solves: Option<Receiver<(u64, FrameSolve)>>,
    failures: u8,
    guide_since: u64,
    latest: Option<CloudField>,
    dirty: bool,
}

pub struct Recovery<'a> {
    pub guide: Option<&'a RunGuiding>,
    pub flip: Option<&'a MeridianFlip>,
    pub deadline: Option<u64>,
}

#[derive(PartialEq, Eq)]
pub enum Status {
    Ready,
    Waiting,
    Exhausted,
}

impl Watch {
    pub fn new(enabled: bool, stamp: u64, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self {
            enabled,
            stamp,
            site: None,
            clock: Arc::new(clock),
            night: None,
            remaining: BUDGET,
            hold: None,
            references: VecDeque::new(),
            pending: VecDeque::new(),
            solves: None,
            failures: 0,
            guide_since: now_ms(),
            latest: None,
            dirty: false,
        }
    }

    /// Use a managed plan's site when there is no local site.
    pub fn with_site(mut self, lat: f64, lon: f64) -> Self {
        self.site = Some((lat, lon));
        self
    }

    fn begin(&mut self, ops: &Operations) -> Result<(), Miss> {
        if self.night.is_some() {
            return Ok(());
        }
        let Some((_, lon)) = ops.rig.site().or(self.site) else {
            return Err(Miss::Pause("Set the site for cloud holds".into()));
        };
        let noon = night((self.clock)(), lon);
        let last = ops
            .rig
            .journal()
            .last_cloud(&ops.camera)
            .map_err(|e| Miss::Pause(e.to_string()))?;
        if let Some(JournalRecord::CloudChanged {
            run_started_at_ms,
            night,
            remaining_ms,
            hold,
            ..
        }) = last.map(|e| e.record)
            && night == noon
        {
            self.remaining = remaining_ms;
            // Never replay the old target or unpark for a different run.
            if run_started_at_ms == self.stamp {
                self.hold = hold;
            } else if let Some(old) = hold {
                self.remaining = self
                    .remaining
                    .min(old.expires_at_ms.saturating_sub((self.clock)()));
            }
            if let Some(h) = self.hold.as_mut() {
                if h.trial.take().is_some() {
                    h.blocked = Some("Trial interrupted".into());
                    h.retry_at_ms = (self.clock)().saturating_add(RETRY);
                }
                self.dirty = true;
            }
        }
        self.solves = Some(ops.camera().saved_solves());
        self.night = Some(noon);
        Ok(())
    }

    fn record(&mut self, ops: &Operations) -> Result<(), Miss> {
        if !self.dirty {
            return Ok(());
        }
        let remaining_ms = self.hold.as_ref().map_or(self.remaining, |hold| {
            hold.expires_at_ms
                .saturating_sub((self.clock)())
                .min(self.remaining)
        });
        let record = JournalRecord::CloudChanged {
            camera: ops.camera.clone(),
            run_started_at_ms: self.stamp,
            night: self.night.expect("started"),
            remaining_ms,
            hold: self.hold.clone(),
        };
        ops.rig
            .record(record)
            .map_err(|e| Miss::Pause(e.to_string()))?;
        self.dirty = false;
        Ok(())
    }

    fn reference(&mut self, field: &CloudField) -> &mut Reference {
        let entry = self
            .references
            .iter()
            .position(|(key, _)| key == field)
            .and_then(|index| self.references.remove(index))
            .unwrap_or_else(|| (field.clone(), Reference::default()));
        self.references.push_front(entry);
        self.references.truncate(64);
        &mut self.references[0].1
    }

    fn trip(&mut self, field: CloudField, reason: &str) {
        if self.hold.is_some() {
            return;
        }
        let now = (self.clock)();
        let reference = self.reference(&field).baseline;
        self.hold = Some(Box::new(CloudHold {
            field,
            reference,
            reason: reason.into(),
            blocked: None,
            trial: None,
            retry_at_ms: now.saturating_add(RETRY),
            expires_at_ms: now.saturating_add(self.remaining),
        }));
        self.pending.clear();
        self.dirty = true;
    }

    /// Claim only the failed centering of this scheduler. Safety
    /// interventions and operator stops always take precedence.
    pub fn failed_center(&mut self, ops: &mut Operations) -> bool {
        let Some(field) = ops.missed.take() else {
            return false;
        };
        if !self.enabled
            || ops.wanted() != Wanted::Frames
            || ops.overruled()
            || ops.check().is_err()
        {
            return false;
        }
        self.trip(field, SOLVES);
        true
    }

    fn check_solves(&mut self) {
        while let Some(solves) = self.solves.as_mut() {
            let (issued, result) = match solves.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Lagged(_)) => {
                    self.failures = 0;
                    continue;
                }
                Err(_) => break,
            };
            let Some(index) = self.pending.iter().position(|(id, _)| *id == issued) else {
                continue;
            };
            let (_, field) = self.pending.remove(index).unwrap();
            match result {
                FrameSolve::Solved { .. } => self.failures = 0,
                FrameSolve::Failed { reason, .. } if !sky_failure(&reason) => self.failures = 0,
                FrameSolve::Failed { .. } => {
                    self.failures += 1;
                    if self.failures >= 2 {
                        self.trip(field, SOLVES);
                        break;
                    }
                }
            }
        }
    }

    /// Ask before exposing so even an instant result has a receiver.
    pub fn listen(&self, ops: &Operations) -> Option<Receiver<FrameAnalysis>> {
        self.enabled.then(|| ops.camera().analyses())
    }

    pub async fn saved(
        &mut self,
        ops: &Operations,
        on: &CenterOn,
        frame: &FrameSummary,
        listener: Option<Receiver<FrameAnalysis>>,
    ) {
        let Some(listener) = listener.filter(|_| !frame.mount_moved) else {
            return;
        };
        let field = field_of(on, frame);
        self.latest = Some(field.clone());
        if let Some(id) = frame.capture_id {
            self.pending.push_front((id, field.clone()));
            self.pending.truncate(64);
        }
        if let Some(n) = count(listener, frame.sequence).await
            && let Some(reason) = self.reference(&field).add(n)
        {
            self.trip(field, reason);
        }
        self.check_solves();
        self.check_guide(ops);
    }

    fn check_guide(&mut self, ops: &Operations) {
        if let Some(field) = self.latest.clone()
            && ops.guider.obscured_since(self.guide_since)
        {
            self.trip(field, GUIDE);
        }
    }
}

async fn count(mut listener: Receiver<FrameAnalysis>, seq: u64) -> Option<u32> {
    let result = async {
        loop {
            match listener.recv().await.ok()? {
                FrameAnalysis::Done { sequence, stats } if sequence == seq => {
                    return Some(stats.star_count);
                }
                FrameAnalysis::Failed { sequence, .. } if sequence == seq => return None,
                FrameAnalysis::Failed { sequence, .. } | FrameAnalysis::Done { sequence, .. }
                    if sequence > seq =>
                {
                    return None;
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), result)
        .await
        .ok()
        .flatten()
}

impl Watch {
    /// The last requested light can trip the detector too. Park in that
    /// case but do not schedule another slew or trial for a finished job.
    pub(crate) async fn finish(&mut self, ops: &mut Operations) -> Result<(), Miss> {
        if self.hold.is_some() {
            Self::secure(ops).await?;
        }
        Ok(())
    }

    /// Called at a boundary with no camera command or plan reservation
    /// outstanding. A sleeping hold always yields to pause, end and dawn.
    pub async fn service(
        &mut self,
        ops: &mut Operations,
        plan: Recovery<'_>,
        report: impl Fn(Option<Box<CloudHold>>) + Send + Sync,
    ) -> Result<Status, Miss> {
        if !self.enabled {
            return Ok(Status::Ready);
        }
        self.begin(ops)?;
        self.check_solves();
        self.check_guide(ops);
        if self.hold.is_none() {
            return Ok(if self.remaining == 0 {
                Status::Exhausted
            } else {
                Status::Ready
            });
        }
        if self.dirty {
            report(self.hold.clone());
            let recorded = self.record(ops);
            Self::secure(ops).await?;
            recorded?;
        }
        let now = (self.clock)();
        let hold = self.hold.as_ref().unwrap();
        if now >= hold.expires_at_ms {
            self.remaining = 0;
            self.hold = None;
            self.dirty = true;
            self.record(ops)?;
            report(None);
            return Ok(Status::Exhausted);
        }
        if ops.wanted() != Wanted::Frames || plan.deadline.is_some_and(|end| now >= end) {
            return Ok(Status::Waiting);
        }
        if now < hold.retry_at_ms {
            let end = hold
                .retry_at_ms
                .min(hold.expires_at_ms)
                .min(plan.deadline.unwrap_or(u64::MAX));
            ops.wait(Duration::from_millis(end.saturating_sub(now).min(1_000)))
                .await?;
            return Ok(Status::Waiting);
        }
        let result = self.trial(ops, &plan, &report).await;
        ops.missed = None;
        let mut stop = None;
        match result {
            Ok(()) => {
                let released = self.hold.take().unwrap();
                self.remaining = released
                    .expires_at_ms
                    .saturating_sub((self.clock)())
                    .min(self.remaining);
                let reference = self.reference(&released.field);
                *reference = Reference {
                    baseline: released.reference,
                    ..Default::default()
                };
                self.failures = 0;
                self.guide_since = now_ms();
                self.latest = None;
            }
            Err(miss) => {
                let reason = match miss {
                    Miss::Pause(reason) => {
                        stop = Some(reason.clone());
                        reason
                    }
                    Miss::Failed(e) => e.to_string(),
                };
                let hold = self.hold.as_mut().unwrap();
                hold.blocked = Some(reason);
                hold.trial = None;
                hold.retry_at_ms = (self.clock)().saturating_add(RETRY);
            }
        }
        self.dirty = true;
        let recorded = self.record(ops);
        report(self.hold.clone());
        if self.hold.is_some() || self.remaining == 0 {
            Self::secure(ops).await?;
        }
        recorded?;
        if let Some(why) = stop {
            return Err(Miss::Pause(why));
        }
        Ok(Status::Waiting)
    }

    async fn secure(ops: &mut Operations) -> Result<(), Miss> {
        ops.check()?;
        ops.stop_guiding().await;
        // Do not park through an independent session's guide pulses.
        if let Some(g) = ops.guider.latest()
            && !g.stage.ended()
            && ops.mount().is_some_and(|m| m.id() == &g.mount)
        {
            ops.guider.stop();
            ops.guider.ended().await;
        }
        ops.protection = Default::default();
        (ops.centered_at, ops.tracked, ops.halted) = (None, false, false);
        ops.park(true).await.map_err(|e| match e {
            Miss::Failed(why) => Miss::Pause(format!("Check park. {why}")),
            other => other,
        })
    }

    fn gate(&self, ops: &Operations, deadline: Option<u64>, seconds: f64) -> Result<(), Miss> {
        ops.check()?;
        let now = (self.clock)();
        let hold = self.hold.as_ref().unwrap();
        let end = hold.expires_at_ms.min(deadline.unwrap_or(u64::MAX));
        if ops.wanted() != Wanted::Frames
            || now.saturating_add((seconds * 1000.).ceil() as u64) >= end
        {
            return Err(rejected("Trial interrupted").into());
        }
        let site = ops
            .rig
            .site()
            .or(self.site)
            .ok_or_else(|| rejected("Set the site"))?;
        let target = target(&ops.pointing.position_at(&hold.field.on, now)?);
        ops.safety
            .cloud_clearance(site, target, now)
            .map_err(rejected)?;
        Ok(())
    }

    async fn trial(
        &mut self,
        ops: &mut Operations,
        plan: &Recovery<'_>,
        report: &impl Fn(Option<Box<CloudHold>>),
    ) -> Result<(), Miss> {
        let field = self.hold.as_ref().unwrap().field.clone();
        self.gate(ops, plan.deadline, 2. * field.seconds)?;
        if !ops.free().await? {
            return Err(rejected("Trial interrupted").into());
        }
        self.gate(ops, plan.deadline, 2. * field.seconds)?;
        let hold = self.hold.as_mut().unwrap();
        hold.trial = Some(1);
        hold.blocked = None;
        self.dirty = true;
        self.record(ops)?;
        report(self.hold.clone());
        self.gate(ops, plan.deadline, 2. * field.seconds)?;
        ops.park(false).await?;
        self.gate(ops, plan.deadline, 2. * field.seconds)?;
        ops.center(&field.on, plan.flip).await?;
        self.gate(ops, plan.deadline, 2. * field.seconds)?;
        if let Some(filter) = &field.filter {
            ops.select_filter(filter).await?;
        }
        self.gate(ops, plan.deadline, 2. * field.seconds)?;
        if let Some(guide) = plan.guide
            && !ops.guide_field(guide, Some(&field.on)).await?
        {
            return Err(rejected("Check guiding").into());
        }
        let since = now_ms();
        let mut baseline = self.hold.as_ref().unwrap().reference;
        for trial in 1..=2 {
            self.gate(ops, plan.deadline, field.seconds)?;
            if ops.stalled() || ops.astray() {
                return Err(rejected("Check tracking").into());
            }
            if let Some(flip) = plan.flip
                && !ops.fits(&field.on, flip, field.seconds)?
            {
                return Err(rejected("Wait for the flip").into());
            }
            self.hold.as_mut().unwrap().trial = Some(trial);
            report(self.hold.clone());
            let listener = ops.camera().analyses();
            let receipt = ops
                .camera()
                .command_with_metadata(
                    DeviceCommand::Expose {
                        settings: field.settings,
                        seconds: field.seconds,
                        image_type: ImageType::Light,
                        save: false,
                        object: field.on.name.clone(),
                    },
                    Some(ops.stops),
                    None,
                )
                .await?
                .ok_or_else(|| rejected("Missing trial"))?;
            if receipt.mount_moved || field_of(&field.on, &receipt) != field {
                return Err(rejected("Check trial settings").into());
            }
            let n = count(listener, receipt.sequence)
                .await
                .ok_or_else(|| rejected("Check star count"))?;
            if !clear(n, baseline) || ops.guider.obscured_since(since) {
                return Err(rejected(format!("Trial {trial} · {n} stars")).into());
            }
            baseline.get_or_insert(f64::from(n));
        }
        self.gate(ops, plan.deadline, 0.)?;
        Ok(())
    }
}

fn clear(n: u32, reference: Option<f64>) -> bool {
    n > 0 && reference.is_none_or(|r| f64::from(n) >= 0.8 * r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clouds_are_relative_to_a_stable_sample_and_clearing_needs_eighty_percent() {
        let mut reference = Reference::default();
        for n in [80, 1000, 100] {
            assert_eq!(reference.add(n), None);
        }
        assert_eq!(reference.baseline, Some(100.));
        for n in [50, 20, 10, 51, 20, 10] {
            assert_eq!(reference.add(n), None);
        }
        assert_eq!(reference.add(49), Some(DIM));
        assert_eq!(reference.baseline, Some(100.));
        assert!(!clear(79, reference.baseline));
        assert!(clear(80, reference.baseline));
        assert!(!clear(0, None));
        for n in [120, 120, 120] {
            reference.add(n);
        }
        let raised = reference.baseline.unwrap();
        assert!(raised > 100. && raised < 120.);
        assert!(!sky_failure("There is no star catalog to solve with"));
        assert!(!sky_failure("Nothing here solves frames"));
        assert!(sky_failure("Too few stars"));
    }
}
