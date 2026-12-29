//! Give Tomoshibi a known worm period or let the model learn one.
//! A new session always starts with a new model. No tracking history
//! crosses a calibration, a rig change, or a restart.

use capture_device::DeviceError;
use capture_types::PecSettings;
use std::sync::{Arc, Mutex};
use tomoshibi::algorithm::{AlgorithmContext, GuideAlgorithm, PredictivePec};
use tomoshibi::profile::{AlgorithmConfig, RigProfile};

/// The runner owns the algorithm. Its event consumer only reads the period.
#[derive(Clone, Default)]
pub(super) struct Period(Arc<Mutex<Option<f64>>>);

impl Period {
    pub(super) fn get(&self) -> Option<f64> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, seconds: Option<f64>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = seconds;
    }

    pub(super) fn configure(
        &self,
        profile: &mut RigProfile,
        settings: PecSettings,
    ) -> Result<Box<dyn GuideAlgorithm + Send>, DeviceError> {
        let mut pec = PredictivePec::default();
        if let Some(min_move) = profile.x_algorithm.min_move() {
            pec.set_min_move(min_move);
        }
        let seed = pec.hyperparameters().pk_period_length;
        if let Some(seconds) = settings.worm_seconds {
            let mut params = pec.hyperparameters();
            params.pk_period_length = seconds;
            if !pec.set_hyperparameters(&params) {
                return Err(DeviceError::Rejected("Check worm period".into()));
            }
            pec.set_compute_period(false);
        }

        profile.x_algorithm = AlgorithmConfig::PredictivePec {
            control_gain: pec.control_gain(),
            prediction_gain: pec.prediction_gain(),
            min_move: pec.min_move(),
        };
        self.set(settings.worm_seconds);
        if settings.worm_seconds.is_some() {
            return Ok(Box::new(pec));
        }
        Ok(Box::new(Learning {
            pec,
            seed,
            period: self.clone(),
        }))
    }
}

/// Observe changes to the automatic estimate without treating its initial
/// guess as a measurement. Forward every lifecycle event, including dither
/// settlement, so the model uses Tomoshibi's normal retention policy.
struct Learning {
    pec: PredictivePec,
    seed: f64,
    period: Period,
}

impl Learning {
    fn observe(&self) {
        let seconds = self.pec.hyperparameters().pk_period_length;
        self.period
            .set((seconds.is_finite() && seconds > 0. && seconds != self.seed).then_some(seconds));
    }
}

impl GuideAlgorithm for Learning {
    fn name(&self) -> &'static str {
        self.pec.name()
    }
    fn log_name(&self) -> &'static str {
        self.pec.log_name()
    }
    fn settings_summary(&self) -> String {
        self.pec.settings_summary()
    }
    fn min_move(&self) -> f64 {
        self.pec.min_move()
    }
    fn set_context(&mut self, ctx: &AlgorithmContext) {
        self.pec.set_context(ctx);
    }
    fn result(&mut self, input: f64) -> f64 {
        let correction = self.pec.result(input);
        self.observe();
        correction
    }
    fn deduce_result(&mut self) -> f64 {
        let correction = self.pec.deduce_result();
        self.observe();
        correction
    }
    fn reset(&mut self) {
        self.pec.reset();
        self.observe();
    }
    fn guiding_started(&mut self) {
        self.pec.guiding_started();
        self.observe();
    }
    fn guiding_stopped(&mut self) {
        self.pec.guiding_stopped();
    }
    fn guiding_paused(&mut self) {
        self.pec.guiding_paused();
    }
    fn guiding_resumed(&mut self) {
        self.pec.guiding_resumed();
    }
    fn guiding_dithered(&mut self, amount: f64) {
        self.pec.guiding_dithered(amount);
    }
    fn guiding_dither_settle_done(&mut self, success: bool) {
        self.pec.guiding_dither_settle_done(success);
    }
    fn direct_move_applied(&mut self, amount: f64) {
        self.pec.direct_move_applied(amount);
    }
    fn guiding_enabled(&mut self) {
        self.pec.guiding_enabled();
    }
    fn guiding_disabled(&mut self) {
        self.pec.guiding_disabled();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;
    use tomoshibi::algorithm::Hysteresis;

    // Close the loop on six turns of a worm with a 240 s fundamental,
    // a weaker second harmonic and deterministic centroid noise. Supply
    // the measured residual, not the true gear error, to the algorithm.
    fn track(mut algorithm: Box<dyn GuideAlgorithm + Send>, period: Option<&Period>) -> f64 {
        algorithm.guiding_started();
        let mut offset = 0.;
        let mut squares = vec![];
        for i in 1..=720 {
            let phase = TAU * i as f64 / 120.;
            let error = 4. * phase.sin() + 0.4 * (2. * phase).sin() - offset;
            let noise = 0.015 * (i as f64 * 1.9).sin();
            algorithm.set_context(&AlgorithmContext {
                time_ms: i * 2000,
                exposure_ms: 2000,
                snr: 60.,
                ..Default::default()
            });
            let correction = algorithm.result(error + noise);
            assert!(correction.is_finite() && correction.abs() < 4.);
            offset += correction;
            if i == 40
                && let Some(report) = period
            {
                assert_eq!(report.get(), None, "seed reported as measured");
            }
            if i > 480 {
                squares.push(error * error);
            }
        }
        algorithm.guiding_stopped();
        (squares.iter().sum::<f64>() / squares.len() as f64).sqrt()
    }

    #[test]
    fn learns_a_period_and_honours_a_known_one() {
        let mut profile = RigProfile::default();
        profile.x_algorithm.set_min_move(0.05);
        let mut usual = Hysteresis::default();
        usual.set_min_move(0.05);
        let baseline = track(Box::new(usual), None);
        let report = Period::default();
        let automatic = report
            .configure(&mut profile, PecSettings::default())
            .unwrap();
        assert_eq!(automatic.min_move(), 0.05);
        let learned = track(automatic, Some(&report));
        let estimated = report.get().expect("period estimate");
        let fixed = report
            .configure(
                &mut profile,
                PecSettings {
                    worm_seconds: Some(240.),
                },
            )
            .unwrap();
        assert!(
            fixed
                .settings_summary()
                .contains("Auto-adjust period length = Off")
        );
        let known = track(fixed, None);
        assert_eq!(report.get(), Some(240.));
        eprintln!(
            "RMS in pixels: hysteresis {baseline:.4}, learned {learned:.4} ({estimated:.2} s), fixed {known:.4}"
        );
        assert!(known < baseline && learned < baseline);
        assert!((estimated - 240.).abs() < 12.);
        let _new = report
            .configure(&mut profile, PecSettings::default())
            .unwrap();
        assert_eq!(report.get(), None);
    }
}
