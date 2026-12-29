//! Bound flat convergence and keep the equipment still through each frame.
use crate::{Miss, Wanted, Worker, rejected};
use capture_device::{Claim, DeviceError, FlatGate, Metadata, Rig};
use capture_types::{
    AutoFlat, Connection, DeviceClass, DeviceCommand, DeviceId, DeviceState, ExposureStage,
    ExposureStep, FlatReading, ImageType, JournalRecord,
};

const MAX_TRIALS: u32 = 8;

pub(super) fn check(rig: &Rig, camera: &DeviceId, step: &ExposureStep) -> Result<(), DeviceError> {
    let Some(config) = step.auto_flat else {
        return Ok(());
    };
    if step.image_type != ImageType::Flat {
        return Err(rejected("Choose Flat for automatic exposure"));
    }
    config.check(step.seconds).map_err(rejected)?;
    if let Some(degrees) = config.rotation {
        let (_, now) = rotation(rig, camera)?;
        now.travel.allow(now.degrees, degrees).map_err(rejected)?;
    }
    Ok(())
}

fn rotation<'a>(
    rig: &'a Rig,
    camera: &DeviceId,
) -> Result<
    (
        &'a capture_device::DeviceHandle,
        capture_types::RotatorState,
    ),
    DeviceError,
> {
    if let Some(rotator) = rig.behind(camera, DeviceClass::Rotator)
        && let state = rotator.summary()
        && state.connection == Connection::Connected
        && let Some(DeviceState::Rotator(now)) = state.state
        && !now.moving
        && now.degrees.is_finite()
    {
        return Ok((rotator, now));
    }
    Err(rejected("Connect and stop the rotator"))
}

/// One probe per contiguous filter/angle and after each resume. All
/// following frames also pass the gate so changing sky brightness cannot
/// leave bad frames on disk.
pub(super) struct Tuning {
    index: usize,
    seconds: f64,
    trials: u32,
    last: Option<u16>,
}

impl Tuning {
    pub(super) fn adjust(current: &mut Option<Self>, index: usize, step: &mut ExposureStep) {
        if step.auto_flat.is_none() {
            *current = None;
            return;
        }
        if let Some(tuning) = current
            && tuning.index == index
        {
            step.seconds = tuning.seconds;
        } else {
            *current = Some(Self {
                index,
                seconds: step.seconds,
                trials: 0,
                last: None,
            });
        }
    }

    fn next(&mut self, policy: AutoFlat, reading: FlatReading) -> Result<(), Miss> {
        let above = reading.clipped_percent > 0.1;
        let factor = f64::from(policy.target_adu) / f64::from(reading.median_adu.max(1));
        let factor = if above { factor.min(0.5) } else { factor };
        let next =
            (self.seconds * factor.clamp(0.1, 10.)).clamp(policy.min_seconds, policy.max_seconds);
        // Camera durations are normally reported in microseconds. Keep
        // saved durations usable as matching dark exposure settings.
        let next = if next >= 0.000_001 {
            ((next * 1_000_000.).round() / 1_000_000.).clamp(policy.min_seconds, policy.max_seconds)
        } else {
            next
        };
        let probe = self.last.is_none();
        self.last = Some(reading.median_adu);
        if reading.accepted {
            self.trials = 0;
        } else {
            self.trials += 1;
            let in_range = !above
                && f64::from(reading.median_adu.abs_diff(policy.target_adu)) * 100.
                    <= f64::from(policy.target_adu) * policy.tolerance_percent;
            if self.trials >= MAX_TRIALS
                || (!(probe && in_range) && (self.seconds - next).abs() <= f64::EPSILON)
            {
                return Err(Miss::Pause(format!(
                    "Flat at {} ADU after {} tries. Check brightness or exposure limits",
                    reading.median_adu, self.trials
                )));
            }
        }
        self.seconds = next;
        Ok(())
    }
}

impl Worker {
    async fn train(
        &self,
        step: &ExposureStep,
        config: AutoFlat,
    ) -> Result<(Claim, FlatGate), Miss> {
        let wheel = self.rig.behind(&self.camera, DeviceClass::FilterWheel);
        let rotator = self.rig.behind(&self.camera, DeviceClass::Rotator);
        let devices = [wheel, rotator]
            .into_iter()
            .flatten()
            .map(|d| d.id().clone())
            .collect();
        let claim = Claim::take(self.rig.clone(), devices, "Automatic flats")?;
        if self.ops.camera().stops() != self.ops.stops {
            return Err(Miss::Pause("Check equipment after Stop".into()));
        }
        let filter = if let Some(wheel) = wheel {
            let summary = wheel.summary();
            if summary.connection != Connection::Connected {
                return Err(Miss::Pause("Connect the filter wheel".into()));
            }
            let name = match summary.state {
                Some(DeviceState::FilterWheel(w)) if !w.moving => {
                    w.current.and_then(|n| w.slots.get(n as usize).cloned())
                }
                _ => None,
            }
            .ok_or_else(|| Miss::Pause("Check filter position".into()))?;
            if step.filter.as_ref().is_some_and(|wanted| wanted != &name) {
                return Err(Miss::Pause("Filter did not reach its slot".into()));
            }
            Some(name)
        } else {
            None
        };
        let mut angle = None;
        if rotator.is_some() || config.rotation.is_some() {
            let read = || rotation(&self.rig, &self.camera).map_err(|e| Miss::Pause(e.to_string()));
            let (device, mut now) = read()?;
            if let Some(degrees) = config.rotation {
                now.travel
                    .allow(now.degrees, degrees)
                    .map_err(Miss::Pause)?;
                if (now.degrees - degrees).abs() > 0.1 {
                    self.safe()?;
                    claim
                        .command(device.id(), DeviceCommand::Rotate { degrees })
                        .await
                        .map_err(|e| Miss::Pause(e.to_string()))?;
                    now = read()?.1;
                    if (now.degrees - degrees).abs() > 0.1 {
                        return Err(Miss::Pause("Check flat rotation".into()));
                    }
                }
            }
            angle = Some(now.degrees);
        }
        let probe = self.tuning.as_ref().is_none_or(|t| t.last.is_none());
        Ok((
            claim,
            FlatGate {
                config,
                filter,
                rotation: angle,
                probe,
            },
        ))
    }

    pub(super) async fn flat(
        &mut self,
        step: &ExposureStep,
        config: AutoFlat,
        position: (u64, u64),
    ) -> Result<bool, Miss> {
        self.safe()?;
        let (_claim, gate) = self.train(step, config).await?;
        if self.ops.wanted() != Wanted::Frames || self.cutoff.reached(step.seconds).is_some() {
            return Ok(false);
        }
        self.safe()?;
        let tuning = self.tuning.as_ref().expect("adjusted by next");
        self.update(|kept| {
            if *kept.wanted.borrow() == Wanted::Frames {
                kept.run.stage = ExposureStage::FindingFlat {
                    attempt: tuning.trials + 1,
                    seconds: step.seconds,
                    previous_adu: tuning.last,
                };
            }
            false
        });
        let metadata = Metadata {
            flat: Some(gate),
            run_frame: Some(position),
            ..Default::default()
        };
        let frame = self
            .ops
            .expose(
                step.seconds,
                ImageType::Flat,
                None,
                Some(metadata),
                step.settings,
                &[],
            )
            .await?
            .ok_or_else(|| Miss::Pause("Flat interrupted".into()))?;
        let reading = frame
            .flat
            .ok_or_else(|| Miss::Pause("Missing flat measurement".into()))?;
        if reading.accepted {
            if frame.file.is_none() {
                return Err(Miss::Pause("Flat missing from disk".into()));
            }
        } else {
            self.rig
                .record(JournalRecord::FlatTrial {
                    camera: self.camera.clone(),
                    filter: frame.filter,
                    seconds: frame.exposure_seconds,
                    reading,
                })
                .map_err(|e| Miss::Pause(e.to_string()))?;
        }
        self.tuning
            .as_mut()
            .expect("adjusted by next")
            .next(config, reading)?;
        Ok(reading.accepted)
    }
}
