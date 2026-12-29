//! Local probes use the configured rig's site and image volume. A drive
//! stalled in the OS never blocks the supervisor or piles up more readers.
use crate::alpaca::Answer;
use capture_device::{Rig, frame::now_ms};
use capture_types::{
    SafetyLimit, SafetyMetric, SafetyReading, SafetySample, SafetySource, SafetyTest,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, oneshot};

pub(super) fn reading(
    limit: SafetyLimit,
    value: f64,
    age_seconds: f64,
    max_age: f64,
) -> SafetyReading {
    SafetyReading {
        safe: limit.allows(value) && (0.0..max_age).contains(&age_seconds),
        roof: None,
        sample: Some(SafetySample {
            limit,
            value,
            age_seconds,
        }),
    }
}

pub(super) struct Local {
    disk: Arc<Semaphore>,
}

impl Default for Local {
    fn default() -> Self {
        Self {
            disk: Arc::new(Semaphore::new(1)),
        }
    }
}

impl Local {
    async fn value(
        &self,
        rig: &Rig,
        source: &SafetySource,
        limit: SafetyLimit,
    ) -> Result<f64, String> {
        match limit.metric {
            SafetyMetric::SunAltitude => {
                let site = rig.site().ok_or("Set the site for the Sun limit")?;
                capture_astro::night::sun_altitude(site, now_ms())
                    .ok_or_else(|| "Check site and time".into())
            }
            SafetyMetric::DiskFree => {
                let images = rig.images().ok_or("Set the image folder")?.clone();
                let permit = self
                    .disk
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| "Image drive is still busy")?;
                let (send, task) = oneshot::channel();
                // A network filesystem can block beyond any process-local
                // timeout. A detached read must not hold the Tokio runtime.
                std::thread::Builder::new()
                    .name("disk-check".into())
                    .spawn(move || {
                        let result = images.available_bytes();
                        drop(permit);
                        let _ = send.send(result);
                    })
                    .map_err(|e| e.to_string())?;
                let timeout = Duration::from_secs_f64(source.timing().timeout_seconds);
                let result = tokio::time::timeout(timeout, task)
                    .await
                    .map_err(|_| "Image drive timed out")?;
                let bytes = result.map_err(|_| "Image drive check failed")??;
                Ok(bytes as f64 / 1_000_000_000.)
            }
            _ => Err("Choose a local source".into()),
        }
    }

    pub(super) async fn ask(&self, rig: &Rig, source: &SafetySource, sent: Instant) -> Answer {
        let Some(limit) = source.limit else {
            return Answer::Fault("Missing limit".into());
        };
        match self.value(rig, source, limit).await {
            Ok(v) => Answer::Reading(reading(
                limit,
                v,
                sent.elapsed().as_secs_f64(),
                source.timing().max_age_seconds,
            )),
            Err(why) => Answer::Fault(why),
        }
    }
}

pub(super) async fn test(local: &Local, rig: &Rig, source: &SafetySource) -> SafetyTest {
    let start = Instant::now();
    let answer = local.ask(rig, source, start).await;
    let (reading, problem) = match answer {
        Answer::Reading(reading) => (Some(reading), None),
        Answer::Failed { why, .. } | Answer::Fault(why) => (None, Some(why)),
    };
    SafetyTest {
        reading,
        problem,
        milliseconds: u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX),
    }
}
