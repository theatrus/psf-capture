//! Sees to the equipment once it is not safe.
//!
//! This goes past whoever uses the rig, and through the same commands. It
//! acts once for each time that a source becomes unsafe, and only on a rig
//! in use: a person who goes on after that, or who is at a rig that stands
//! still, is left to it.

use crate::Shared;
use capture_device::{DeviceError, DeviceHandle};
use capture_types::{
    Connection, DeviceClass, DeviceCommand, DeviceState, ImageType, JournalRecord, MountState,
    SafetyAction, SafetyResponse,
};
use futures_util::future::join_all;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// How often a mount that goes on is told to stop.
const TRIES: u32 = 5;
const GLANCE: Duration = Duration::from_millis(50);

fn mount(device: &DeviceHandle) -> Option<MountState> {
    let now = device.snapshot();
    match now.state {
        Some(DeviceState::Mount(m)) if now.connection == Connection::Connected => Some(m),
        _ => None,
    }
}

/// Whether a camera looks at something else than the sky.
fn calibrates(device: &DeviceHandle) -> bool {
    use ImageType::{Bias, Dark, Flat};
    matches!(
        device.snapshot().running,
        Some(DeviceCommand::Expose {
            image_type: Bias | Dark | Flat,
            ..
        })
    )
}

fn exposes(device: &DeviceHandle) -> bool {
    let running = device.snapshot().running;
    matches!(running, Some(DeviceCommand::Expose { .. })) && !calibrates(device)
}

impl Shared {
    fn in_use(&self) -> bool {
        let devices = self.rig.devices().iter();
        let moves = |m: MountState| m.tracking || m.slewing;
        self.enlisted.load(Ordering::SeqCst) > 0
            || devices
                .into_iter()
                .any(|d| mount(d).is_some_and(moves) || exposes(d))
    }

    /// Does what is owed, for as long as the daemon runs.
    pub(crate) async fn supervise(self: Arc<Self>) {
        let mut changes = self.owed.subscribe();
        loop {
            let owed = match changes.wait_for(Option::is_some).await {
                Ok(owed) => *owed,
                Err(_) => return,
            };
            let Some(wanted) = owed else { continue };
            let uses = self.lock().acted || self.in_use();
            self.lock().busy = uses;
            if uses {
                let (action, problem) = self.act(wanted).await;
                match &problem {
                    Some(problem) => tracing::error!(?action, problem, "not safe"),
                    None => tracing::warn!(?action, "not safe"),
                }
                self.record(JournalRecord::SafetyActed { action, problem });
            }
            {
                let mut now = self.lock();
                (now.busy, now.done) = (false, now.done.max(Some(wanted)));
                now.acted |= uses;
            }
            // takes back what is owed, unless there is more by now
            self.look();
        }
    }

    async fn act(&self, wanted: SafetyResponse) -> (SafetyAction, Option<String>) {
        // before anything ends because of it
        self.acts.fetch_add(1, Ordering::SeqCst);
        let devices = self.rig.devices();
        let ends = devices.iter().filter(|d| match d.info().class {
            DeviceClass::Mount | DeviceClass::Focuser => true,
            DeviceClass::Camera => !calibrates(d),
            _ => false,
        });
        let mut problems = Vec::new();
        for (device, ended) in join_all(ends.map(async |d| (d, d.halt().await))).await {
            // a mount has another chance
            if let Err(e) = ended
                && device.info().class != DeviceClass::Mount
            {
                problems.push(format!("{} may go on: {e}", device.info().name));
            }
        }
        let mounts = devices
            .iter()
            .filter(|d| d.info().class == DeviceClass::Mount);
        let mut action = SafetyAction::Stopped;
        for device in mounts {
            let (did, problem) = self.see_to(device, wanted).await;
            action = did;
            problems.extend(problem);
        }
        let problem = (!problems.is_empty()).then(|| problems.join(". "));
        (action, problem)
    }

    /// Parks a mount, or else has it stand still.
    async fn see_to(
        &self,
        device: &DeviceHandle,
        wanted: SafetyResponse,
    ) -> (SafetyAction, Option<String>) {
        // whatever had it lets go of it
        let _ = tokio::time::timeout(self.pace.stops, device.free()).await;
        let mut problem = None;
        if wanted == SafetyResponse::Park {
            match self.park(device).await {
                Ok(()) => return (SafetyAction::Parked, None),
                Err(e) => problem = Some(format!("{} did not park: {e}", device.info().name)),
            }
        }
        let still = || mount(device).is_some_and(|m| !m.tracking && !m.slewing);
        for _ in 0..TRIES {
            if still() {
                return (SafetyAction::Stopped, problem);
            }
            // on its way to park, it may not take the other
            let halted = match mount(device).is_none_or(|m| m.slewing) {
                true => device.halt().await,
                false => Ok(()),
            };
            let stop = DeviceCommand::Tracking { enabled: false };
            if let Err(e) = halted.and(device.command(stop).await) {
                tracing::warn!(error = %e, "the mount does not stop yet");
            }
            let stands = async {
                while !still() {
                    tokio::time::sleep(GLANCE).await;
                }
            };
            let _ = tokio::time::timeout(self.pace.stops, stands).await;
        }
        let moves = format!("{} may still be moving", device.info().name);
        let problem = problem.map_or(moves.clone(), |p| format!("{p}. {moves}"));
        (SafetyAction::Stopped, Some(problem))
    }

    async fn park(&self, device: &DeviceHandle) -> Result<(), DeviceError> {
        let there = || mount(device).is_some_and(|m| m.parked && !m.slewing);
        if there() {
            return Ok(());
        }
        device.command(DeviceCommand::Park {}).await?;
        let stops = device.stops();
        let arrives = async {
            loop {
                if there() {
                    return Ok(());
                }
                // the roof may close on its way
                let blocked = self.lock().blocked();
                if let Some(why) = blocked {
                    let halted = device.halt().await;
                    let why = format!("It was stopped on its way. {why}");
                    return halted.and(Err(DeviceError::Failed(why)));
                }
                if device.stops() != stops {
                    let why = "Someone stopped it on its way";
                    return Err(DeviceError::Aborted(why.into()));
                }
                tokio::time::sleep(GLANCE).await;
            }
        };
        let arrived = tokio::time::timeout(self.pace.parks, arrives).await;
        arrived.unwrap_or_else(|_| {
            let minutes = self.pace.parks.as_secs() / 60;
            let why = format!("It had not after {minutes} minutes");
            Err(DeviceError::Failed(why))
        })
    }
}
