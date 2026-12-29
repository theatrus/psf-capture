//! Paired monotone sweeps. Keep the same optical path and exposure for
//! all legs. Only the return to the starting position uses compensation.
use super::*;
use FocusDirection::{Inward, Outward};
use capture_types::{BacklashEstimate, BacklashReport, BacklashRequest, FocusSweep};

impl Autofocus {
    /// Keep run admission and safety monitoring in force through restoration.
    pub fn measure_backlash(
        &self,
        input: BacklashRequest,
        reservation: impl Send + Sync + 'static,
    ) -> Result<AutofocusRun, DeviceError> {
        let BacklashRequest {
            request,
            pairs,
            firmware,
        } = input;
        let calibration = Calibration::Backlash {
            pairs,
            firmware,
            reservation: Box::new(reservation),
        };
        self.begin_with(request, None, None, Some(calibration), false)
            .map(|(run, _)| run)
    }
}

pub(super) fn restored(run: &AutofocusRun) -> bool {
    run.backlash.as_deref().is_some_and(|b| b.restored)
}

/// The entire sweep, both reversals and the final return must fit.
/// The caller already checked step and side.
pub(super) fn plan(
    request: &AutofocusRequest,
    at: &FocuserState,
    pairs: u32,
    firmware: Option<bool>,
) -> Result<BacklashReport, DeviceError> {
    if !(2..=3).contains(&pairs) {
        return Err(DeviceError::Rejected("Choose 2 or 3 pairs".into()));
    }
    if at.moving {
        return Err(DeviceError::Rejected("Wait for the focuser".into()));
    }
    let preload = (2 * request.step).max(at.overshoot);
    let span = i64::from(request.step) * i64::from(request.side) + i64::from(preload);
    if i64::from(at.position) < span || i64::from(at.position) + span > i64::from(at.max_position) {
        return Err(DeviceError::Rejected(format!(
            "Allow {span} steps on each side. Reduce the step or move closer to mid-travel"
        )));
    }
    Ok(BacklashReport {
        pairs,
        firmware,
        approach: at.approach,
        overshoot: at.overshoot,
        preload,
        restored: false,
        direction: None,
        sweeps: Vec::new(),
        estimate: None,
        warning: None,
    })
}

impl Sweep {
    pub(super) async fn run_backlash(&mut self) -> AutofocusStage {
        let result = self.pairs().await;
        let start = self.run.start_position;
        let failed = result.err().map(|p| p.0);
        let mut return_error = None;
        if self.moved && self.claim.ending() != Ending::Stopped {
            self.stage(AutofocusStage::Returning {
                reason: "Restore focus".into(),
            });
            let back = DeviceCommand::MoveFocuser { position: start };
            if let Err(e) = self.claim.restore(&self.run.focuser, back).await {
                return_error = Some(format!("Could not restore focus to {start}. {e}"));
            }
        }
        let state = focuser_state(&self.rig, &self.run.focuser).ok();
        let position = state.as_ref().map(|f| f.position);
        let b = self.run.backlash.as_deref_mut().unwrap();
        b.direction = None;
        if self.claim.ending() == Ending::Stopped {
            return AutofocusStage::Stopped { position };
        }
        if let Some(reason) = return_error {
            return AutofocusStage::Failed { reason, position };
        }
        if !state
            .as_ref()
            .is_some_and(|f| !f.moving && f.position == start && !f.uncompensated)
        {
            return AutofocusStage::Failed {
                reason: format!("Check focus. Could not confirm return to {start}"),
                position,
            };
        }
        b.restored = true;
        if self.claim.ending() == Ending::Cancelled {
            return AutofocusStage::Cancelled { position };
        }
        if let Some(reason) = failed {
            return AutofocusStage::Failed { reason, position };
        }
        match estimate(b, &self.run.request) {
            Ok((value, warning)) => {
                b.estimate = Some(value);
                b.warning = warning.map(String::from);
            }
            Err(why) => b.warning = Some(why.into()),
        }
        AutofocusStage::Calibrated {}
    }

    async fn pairs(&mut self) -> Result<(), Problem> {
        let b = self.run.backlash.as_ref().unwrap();
        let preload = b.preload as i32;
        let pairs = b.pairs;
        let side = self.run.request.side as i32;
        for _ in 0..pairs {
            for direction in [Outward, Inward] {
                self.run.backlash.as_mut().unwrap().direction = Some(direction);
                self.run.points.clear();
                self.run.curve = None;
                let delta = direction.sign() * self.step;
                let first = self.run.start_position - side * delta;
                self.survey_position(first - direction.sign() * preload)
                    .await?;
                let begin = self.frames.len();
                for i in 0..=2 * side {
                    let position = first + i * delta;
                    self.survey_position(position).await?;
                    let frame = self.expose(Purpose::Point).await?;
                    let (hfr, problem) = match self.measured(frame).await? {
                        Ok(hfr) => (Some(hfr), None),
                        Err(why) => (None, Some(why)),
                    };
                    self.run.points.push(FocusPoint {
                        position,
                        hfr,
                        problem,
                        left_out: None,
                    });
                    if let Some(curve) = self.fit()
                        && i == 2 * side
                    {
                        self.suggest(&curve, begin);
                    }
                    self.publish();
                }
                self.run.backlash.as_mut().unwrap().sweeps.push(FocusSweep {
                    direction,
                    points: self.run.points.clone(),
                    curve: self.run.curve.clone(),
                    temperature_c: self.at.temperature_c,
                });
                // Stop spending time on a blank field or an unbracketed
                // minimum. The failed leg remains in the report.
                if let Err(reason) = quality(
                    self.run.backlash.as_ref().unwrap().sweeps.last().unwrap(),
                    self.step as f64,
                ) {
                    return Err(Problem(reason.into()));
                }
            }
        }
        Ok(())
    }

    async fn survey_position(&mut self, position: i32) -> Result<(), Problem> {
        self.stage(AutofocusStage::Measuring { position });
        self.moved = true;
        self.claim.survey_move(&self.run.focuser, position).await?;
        self.at = focuser_state(&self.rig, &self.run.focuser)?;
        if self.at.moving || self.at.position != position {
            return Err(Problem(format!("Focuser did not settle at {position}")));
        }
        Ok(())
    }
}

struct Vertex {
    position: f64,
    error: f64,
}

fn quality(sweep: &FocusSweep, step: f64) -> Result<Vertex, &'static str> {
    let Some(c) = &sweep.curve else {
        return Err("No curve. Check stars and exposure");
    };
    let used = || {
        sweep
            .points
            .iter()
            .filter(|p| p.left_out.is_none() && p.hfr.is_some())
    };
    if used().count() < 5 || c.r_squared < LEAST_R_SQUARED {
        return Err("Weak curve. Check stars and exposure");
    }
    if used()
        .filter(|p| f64::from(p.position) < c.position)
        .count()
        < 2
        || used()
            .filter(|p| f64::from(p.position) > c.position)
            .count()
            < 2
    {
        return Err("Focus near edge. Run AF first");
    }
    let (Some(sigma), Some(stability)) = (c.position_error, c.stability) else {
        return Err("Uncertain minimum. Add points");
    };
    let error = sigma.max(stability).max(0.5);
    if error > step / 3.0 {
        return Err("Unstable minimum. Check seeing and step size");
    }
    if c.line
        .first()
        .zip(c.line.last())
        .is_none_or(|(a, z)| a.1.min(z.1) < 1.35 * c.hfr)
    {
        return Err("Flat curve. Increase step size");
    }
    Ok(Vertex {
        position: c.position,
        error,
    })
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

fn variance(values: &[f64]) -> f64 {
    let center = mean(values);
    values.iter().map(|x| (x - center).powi(2)).sum::<f64>() / (values.len() - 1) as f64
}

fn estimate(
    b: &BacklashReport,
    request: &AutofocusRequest,
) -> Result<(BacklashEstimate, Option<&'static str>), &'static str> {
    let count = b.pairs as usize;
    if count < 2 || b.sweeps.len() != count * 2 {
        return Err("Need two complete pairs");
    }
    let step = f64::from(request.step);
    let mut out = Vec::new();
    let mut inward = Vec::new();
    let mut shifts = Vec::new();
    let mut noise = 0.;
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for sweep in &b.sweeps {
        if let Some(t) = sweep.temperature_c {
            low = low.min(t);
            high = high.max(t);
        }
    }
    if high - low > 1. {
        return Err("Temperature changed. Repeat when stable");
    }
    for [outbound, inbound] in b.sweeps.as_chunks::<2>().0 {
        if outbound.direction != Outward || inbound.direction != Inward {
            return Err("Missing reversal");
        }
        let a = quality(outbound, step)?;
        let z = quality(inbound, step)?;
        noise += a.error.powi(2) + z.error.powi(2);
        out.push(a.position);
        inward.push(z.position);
        shifts.push(a.position - z.position);
    }
    let steps = mean(&shifts);
    let uncertainty = (variance(&shifts) + noise / count as f64).sqrt();
    let (a, z) = (variance(&out).sqrt(), variance(&inward).sqrt());
    if a.max(z) > step / 3. || uncertainty > step / 3. {
        return Err("Sweeps disagree. Repeat when stable");
    }
    if steps < -2. * uncertainty {
        return Err("Reversed shift. Check compensation and drift");
    }
    let approach = if (a - z).abs() <= uncertainty {
        b.approach.unwrap_or(Outward)
    } else if a < z {
        Outward
    } else {
        Inward
    };
    let upper = (steps + 2. * uncertainty).ceil();
    let warning = match b.firmware {
        None => Some("Check firmware compensation first"),
        Some(true) => Some("Firmware compensates. Leave software correction off"),
        _ if steps <= 2. * uncertainty => Some("Shift within uncertainty"),
        _ if upper >= f64::from(b.preload) => Some("Shift near preload. Increase step size"),
        _ => None,
    };
    let advice = b
        .sweeps
        .iter()
        .map(|s| s.curve.as_ref()?.advice.as_ref())
        .collect::<Option<Vec<_>>>()
        .ok_or("Missing sweep measurements")?;
    let median = |mut xs: Vec<f64>| {
        xs.sort_by(f64::total_cmp);
        (xs[count] + xs[count - 1]) * 0.5
    };
    let combined = capture_types::FocusAdvice {
        step: median(advice.iter().map(|v| f64::from(v.step)).collect()).round() as u32,
        step_limited: advice.iter().any(|v| v.step_limited),
        seconds: median(advice.iter().map(|v| v.seconds).collect()),
        exposure_limited: advice.iter().any(|v| v.exposure_limited),
        snr20: advice
            .iter()
            .map(|v| v.snr20)
            .collect::<Option<Vec<_>>>()
            .map(median),
        relative_error: advice
            .iter()
            .filter_map(|v| v.relative_error)
            .reduce(f64::max),
    };
    Ok((
        BacklashEstimate {
            steps,
            uncertainty,
            approach,
            overshoot: warning.is_none().then_some(upper as u32),
            advice: combined,
        },
        warning,
    ))
}
