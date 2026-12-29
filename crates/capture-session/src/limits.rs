//! Resolve each night's limits once. Resuming a paused run must never
//! move dawn or a setting target to the following night.

use crate::rejected;
use capture_astro::{
    night::{Site, night},
    sets_below,
};
use capture_device::{DeviceError, Rig};
use capture_types::{ExposureRequest, ExposureStage, RunDeadline};
use std::sync::Arc;
use std::time::Duration;

pub(super) type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub(super) fn check(rig: &Rig, request: &ExposureRequest) -> Result<(), DeviceError> {
    let Some(limits) = &request.limits else {
        return Ok(());
    };
    if let Some(floor) = limits.min_altitude_degrees {
        if !(0.0..=90.0).contains(&floor) {
            return Err(rejected("Use an altitude from 0° to 90°"));
        }
        if request.center_on.is_none() {
            return Err(rejected("Choose a target for the altitude limit"));
        }
    }
    if (limits.dawn || limits.min_altitude_degrees.is_some()) && rig.site().is_none() {
        return Err(rejected("Set the site for dawn or altitude limits"));
    }
    if limits
        .stop_at_ms
        .is_some_and(|ms| ms > 8_640_000_000_000_000)
    {
        return Err(rejected("Invalid stop time"));
    }
    Ok(())
}

pub(super) fn resolve(
    rig: &Rig,
    request: &ExposureRequest,
    now: u64,
) -> Result<Option<RunDeadline>, DeviceError> {
    let Some(limits) = &request.limits else {
        return Ok(None);
    };
    let mut deadlines = Vec::new();
    if let Some(at_ms) = limits.stop_at_ms {
        deadlines.push(RunDeadline {
            at_ms,
            reason: "Stop time".into(),
        });
    }
    if let Some((lat, lon)) = rig.site() {
        if limits.dawn {
            let site = Site {
                latitude_degrees: lat,
                longitude_degrees: lon,
                elevation_meters: 0.,
            };
            let night = night(site, now, 12.0).map_err(rejected)?;
            deadlines.push(RunDeadline {
                at_ms: night.dawn_ms,
                reason: "Dawn".into(),
            });
        }
        if let Some(floor) = limits.min_altitude_degrees
            && let Some(target) = &request.center_on
            && let Some(at_ms) = sets_below(
                (lat, lon),
                (target.ra_hours * 15., target.dec_degrees),
                floor,
                now,
            )
        {
            deadlines.push(RunDeadline {
                at_ms,
                reason: format!("Altitude {floor}°"),
            });
        }
    }
    Ok(deadlines.into_iter().min_by_key(|d| d.at_ms))
}

#[derive(Clone)]
pub(super) struct Cutoff {
    pub(super) clock: Clock,
    pub(super) deadline: Option<RunDeadline>,
}

impl Cutoff {
    pub(super) fn reached(&self, seconds: f64) -> Option<ExposureStage> {
        let deadline = self.deadline.as_ref()?;
        let end = (self.clock)().saturating_add((seconds * 1000.).ceil() as u64);
        (end > deadline.at_ms).then(|| ExposureStage::Limited {
            reason: deadline.reason.clone(),
        })
    }

    /// Wake long equipment, retry and flip waits without aborting a frame.
    pub(super) async fn alarm(&self) {
        let Some(deadline) = &self.deadline else {
            return std::future::pending().await;
        };
        loop {
            let left = deadline.at_ms.saturating_sub((self.clock)());
            if left == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(left.min(30_000))).await;
        }
    }
}
