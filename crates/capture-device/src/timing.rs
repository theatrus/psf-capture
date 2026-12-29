//! Measured times are evidence for planning. They never set a timeout.
//! Include only operations that returned successfully. A driver accepting
//! a slew is not arrival. Pointing measures that operation separately.

use super::{DeviceCommand, DeviceId, DeviceState, JournalRecord, Owner, Rig};
use crate::{BacklashConfig, focuser};
use capture_types::{ImageType, Measurements, StepTime, TimedStep};
use std::time::{Duration, Instant};

fn timed(step: TimedStep, elapsed: Duration) -> StepTime {
    StepTime {
        step,
        value: elapsed.as_secs_f64() * 1000.0,
    }
}

impl Rig {
    pub fn setup_seq(&self) -> u64 {
        self.shared.setup_seq.get().copied().unwrap_or_default()
    }

    /// Non-command work, such as a slew followed by confirmed settling.
    pub fn measured(&self, device: &DeviceId, step: TimedStep, elapsed: Duration) {
        let measurements = Measurements {
            setup: self.setup_seq(),
            readings: vec![timed(step, elapsed)],
        };
        if let Err(error) = self
            .shared
            .record(Some(device), JournalRecord::StepMeasured { measurements })
        {
            tracing::warn!(%error, "saving operation timing");
        }
    }
}

impl Owner {
    /// The published snapshot still has the state from before the command.
    /// Refresh follows CommandFinished.
    pub(super) fn measurements(
        &self,
        command: &DeviceCommand,
        began: Instant,
        driver: Option<Duration>,
        survey: bool,
    ) -> Option<Measurements> {
        use TimedStep::*;
        let elapsed = began.elapsed();
        let before = self.board.snapshot.borrow();
        let readings = match (command, &before.state) {
            (DeviceCommand::MoveFocuser { position }, Some(DeviceState::Focuser(f)))
                if !f.moving =>
            {
                let legs = match f.approach {
                    Some(approach) => {
                        focuser::plan(
                            f.position,
                            *position,
                            f.last_direction,
                            BacklashConfig {
                                approach,
                                overshoot: if survey { 0 } else { f.overshoot },
                            },
                            f.max_position,
                        )
                        .legs
                    }
                    None => vec![*position],
                };
                let mut at = f.position;
                let mut travel = 0u64;
                for leg in legs {
                    travel += u64::from(at.abs_diff(leg));
                    at = leg;
                }
                if travel == 0 || elapsed.is_zero() {
                    return None;
                }
                vec![
                    timed(FocusMove, elapsed),
                    StepTime {
                        step: FocusSpeed,
                        value: travel as f64 / elapsed.as_secs_f64(),
                    },
                ]
            }
            (DeviceCommand::SelectFilter { slot }, Some(DeviceState::FilterWheel(w)))
                if !w.moving && w.current.is_some_and(|old| old != *slot) =>
            {
                vec![timed(FilterChange, elapsed)]
            }
            (DeviceCommand::Rotate { degrees }, Some(DeviceState::Rotator(r)))
                if !r.moving && (r.degrees - degrees).abs() > 0.001 =>
            {
                vec![timed(Rotate, elapsed)]
            }
            (
                DeviceCommand::Expose {
                    image_type: ImageType::Light,
                    save,
                    ..
                },
                _,
            ) => {
                // An accelerated simulator may have returned before the light's
                // nominal duration. That tells us nothing about readout time.
                let driver = driver?;
                let readout = driver.checked_sub(command.duration())?;
                let mut readings = vec![timed(Readout, readout)];
                if *save {
                    readings.push(timed(Save, elapsed.saturating_sub(driver)));
                    readings.push(timed(
                        CaptureOverhead,
                        elapsed.checked_sub(command.duration())?,
                    ));
                }
                readings
            }
            _ => return None,
        };
        Some(Measurements {
            setup: *self.shared.setup_seq.get()?,
            readings,
        })
    }
}

use capture_types::{DeviceClass, ObservedTimes, Outcome, StepSummary, TimingReport, TimingSample};
use std::collections::BTreeMap;

const LIMIT: usize = 2048;

fn median(values: &[f64]) -> f64 {
    let n = values.len();
    values[(n - 1) / 2].midpoint(values[n / 2])
}

fn summarize(device: DeviceId, step: TimedStep, samples: Vec<TimingSample>) -> StepSummary {
    let count = samples.len();
    let mut values: Vec<_> = samples.iter().map(|s| s.value).collect();
    values.sort_unstable_by(f64::total_cmp);
    let middle = median(&values);
    let p90 = values[(count * 9).div_ceil(10) - 1];
    let mad = (count > 1).then(|| {
        for value in &mut values {
            *value = (*value - middle).abs();
        }
        values.sort_unstable_by(f64::total_cmp);
        median(&values)
    });
    StepSummary {
        device,
        step,
        count,
        median: middle,
        mad,
        p90,
        samples,
    }
}

impl Rig {
    /// Read only. Never change the planner's budgets from an observation.
    pub fn timings(&self, setup: Option<u64>) -> Result<TimingReport, capture_store::StoreError> {
        let current = self.setup_seq();
        let setup = setup.unwrap_or(current);
        let (entries, earlier) = self.journal().timings(setup, LIMIT + 1)?;
        let mut grouped = BTreeMap::<_, Vec<TimingSample>>::new();
        let truncated = entries.len() > LIMIT;
        let through_ms = entries.first().map(|e| e.at_ms);
        for entry in entries.into_iter().take(LIMIT) {
            let Some(device) = entry.device else { continue };
            let (issued, data) = match entry.record {
                JournalRecord::CommandFinished {
                    issued,
                    outcome: Outcome::Done,
                    measurements: Some(m),
                } => (Some(issued), m),
                JournalRecord::StepMeasured { measurements } => (None, measurements),
                _ => continue,
            };
            for sample in data.readings {
                if sample.value.is_finite() && sample.value >= 0. {
                    grouped
                        .entry((device.clone(), sample.step))
                        .or_default()
                        .push(TimingSample {
                            issued,
                            seq: entry.seq,
                            at_ms: entry.at_ms,
                            value: sample.value,
                        });
                }
            }
        }
        let times: Vec<_> = grouped
            .into_iter()
            .map(|((device, step), samples)| summarize(device, step, samples))
            .collect();
        let mut step_times = Vec::new();
        if setup == current {
            // An old set of IDs can describe a different optical path. Only
            // join the camera and wheel for the rig that actually owns them.
            let estimate = |device: &DeviceId, step| {
                times
                    .iter()
                    .find(|m| &m.device == device && m.step == step && m.count >= 5)
                    .map(|m| m.p90.ceil() as u64)
            };
            for camera in self
                .devices()
                .iter()
                .filter(|d| d.info().class == DeviceClass::Camera)
            {
                let id = camera.id();
                let wheel = self.behind(id, DeviceClass::FilterWheel);
                let observed = ObservedTimes {
                    camera: id.clone(),
                    filter_ms: wheel.and_then(|w| estimate(w.id(), TimedStep::FilterChange)),
                    center_ms: estimate(id, TimedStep::Center),
                    capture_overhead_ms: estimate(id, TimedStep::CaptureOverhead),
                    dither_ms: estimate(id, TimedStep::Dither),
                };
                if [
                    observed.filter_ms,
                    observed.center_ms,
                    observed.capture_overhead_ms,
                    observed.dither_ms,
                ]
                .into_iter()
                .any(|v| v.is_some())
                {
                    step_times.push(observed);
                }
            }
        }
        Ok(TimingReport {
            current,
            setup,
            earlier,
            through_ms,
            truncated,
            times,
            step_times,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn measured_timings_use_median_mad_and_nearest_rank() {
        let samples = [10., 12., 11., 200.]
            .into_iter()
            .enumerate()
            .map(|(i, value)| TimingSample {
                seq: i as u64,
                at_ms: 0,
                issued: None,
                value,
            })
            .collect();
        let r = summarize(DeviceId::new("camera"), TimedStep::Readout, samples);
        assert_eq!((r.median, r.mad, r.p90), (11.5, Some(1.), 200.));
    }

    #[test]
    fn measured_timings_do_not_mix_equipment_loads() {
        let journal = Arc::new(capture_store::Journal::in_memory().unwrap());
        let camera = DeviceId::new("camera");
        for setup in [12, 18, 21] {
            let rig = Rig::new(journal.clone());
            rig.shared.setup_seq.set(setup).unwrap();
            rig.measured(&camera, TimedStep::Center, Duration::from_millis(setup));
            let latest = rig.timings(None).unwrap();
            assert_eq!(latest.times[0].count, 1);
            assert_eq!(latest.times[0].median, setup as f64);
            if setup == 21 {
                assert_eq!(latest.earlier, Some(18));
                let old = rig.timings(latest.earlier).unwrap();
                assert_eq!(old.earlier, Some(12));
                assert_eq!(old.times[0].median, 18.);
                assert!(old.step_times.is_empty());
            }
        }
    }
}
