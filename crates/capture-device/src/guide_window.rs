//! Keep only corrections that can contribute to a light currently on
//! the sensor. The console history is too short for a long exposure.

use capture_types::{DeviceId, FrameSummary, GuideStep};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

#[derive(Default)]
pub(crate) struct Windows(HashMap<DeviceId, Vec<Weak<Window>>>);

#[derive(Default)]
pub(crate) struct Window(Mutex<Vec<(u64, f64)>>);

impl Windows {
    pub fn open(&mut self, mount: DeviceId) -> Arc<Window> {
        let window = Arc::new(Window::default());
        let active = self.0.entry(mount).or_default();
        active.retain(|old| old.strong_count() > 0);
        active.push(Arc::downgrade(&window));
        window
    }

    pub fn step(&self, mount: &DeviceId, step: &GuideStep, scale: Option<f64>) {
        let Some(scale) = scale.filter(|s| s.is_finite() && *s > 0.) else {
            return;
        };
        if step.settling {
            return;
        }
        let square = (step.ra.hypot(step.dec) * scale).powi(2);
        if !square.is_finite() {
            return;
        }
        for active in self
            .0
            .get(mount)
            .into_iter()
            .flatten()
            .filter_map(Weak::upgrade)
        {
            active
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((step.at_ms, square));
        }
    }
}

impl Window {
    pub fn rms(&self, frame: &FrameSummary) -> Option<f64> {
        self.between(frame.started_at_ms, frame.exposure_seconds)
    }

    fn between(&self, start: u64, seconds: f64) -> Option<f64> {
        let samples = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut sum = 0.;
        let mut count = 0;
        for &(at, square) in samples.iter() {
            if at >= start && ((at - start) as f64) < seconds * 1000. {
                count += 1;
                sum += square;
            }
        }
        (count > 0).then(|| (sum / f64::from(count)).sqrt())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_uses_the_matching_mount_interval_and_scale() {
        let mut windows = Windows::default();
        let mount = DeviceId::new("mount");
        let window = windows.open(mount.clone());
        let mut step = GuideStep {
            pec_period_seconds: None,
            frame: 1,
            at_ms: 100,
            ra: 3.,
            dec: 4.,
            ra_pulse_ms: 0,
            dec_pulse_ms: 0,
            snr: 10.,
            hfd: 2.,
            settling: false,
        };
        windows.step(&mount, &step, None);
        windows.step(&DeviceId::new("other"), &step, Some(1.));
        assert_eq!(window.between(100, 0.2), None);
        windows.step(&mount, &step, Some(0.4));
        let second = windows.open(mount.clone());
        step.at_ms = 200;
        windows.step(&mount, &step, Some(0.8));
        step.settling = true;
        windows.step(&mount, &step, Some(7.));
        step.at_ms = 300;
        step.settling = false;
        windows.step(&mount, &step, Some(8.));
        assert_eq!(window.between(100, 0.2), Some(10_f64.sqrt()));
        assert_eq!(second.between(100, 0.2), Some(4.));
        assert_eq!(window.between(101, 0.199), Some(4.));
        assert_eq!(second.between(400, 0.2), None);
    }
}
