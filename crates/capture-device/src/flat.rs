//! Automatic flats are judged on the delivered, unstretched pixels,
//! before publishing a saved file or a run receipt.
use crate::{DeviceError, Frame};
use capture_types::{
    AutoFlat, Connection, DeviceClass, DeviceState, DeviceSummary, FlatReading, ImageType,
};

#[derive(Debug, Clone)]
pub struct FlatGate {
    pub config: AutoFlat,
    pub probe: bool,
    pub filter: Option<String>,
    pub rotation: Option<f64>,
}

fn position(path: &[DeviceSummary]) -> Option<f64> {
    let d = path.iter().find(|d| d.class == DeviceClass::Rotator)?;
    if d.connection == Connection::Connected
        && d.running.is_none()
        && let Some(DeviceState::Rotator(now)) = &d.state
        && !now.moving
    {
        return Some(now.degrees);
    }
    None
}

impl FlatGate {
    pub(crate) fn inspect(
        &self,
        frame: &mut Frame,
        before: &[DeviceSummary],
        after: &[DeviceSummary],
    ) -> Result<bool, DeviceError> {
        let summary = &mut frame.summary;
        if summary.image_type != ImageType::Flat || frame.pixels.is_empty() {
            return Err(DeviceError::Failed("Missing flat pixels".into()));
        }
        if self.filter != summary.filter {
            return Err(DeviceError::Rejected("Filter changed during flat".into()));
        }
        if let Some(target) = self.rotation
            && [before, after].into_iter().any(|path| {
                position(path).is_none_or(|p| !p.is_finite() || (p - target).abs() > 0.1)
            })
        {
            return Err(DeviceError::Rejected("Rotation changed during flat".into()));
        }
        let reading = self.measure(&frame.pixels);
        summary.flat = Some(reading);
        if !reading.accepted {
            summary.run_frame = None;
        }
        Ok(reading.accepted)
    }

    fn measure(&self, pixels: &[u16]) -> FlatReading {
        let mut counts = vec![0usize; 65536];
        for &p in pixels {
            counts[p as usize] += 1;
        }
        let clipped = counts[65_000..].iter().sum::<usize>();
        let mut total = 0;
        let median = counts
            .iter()
            .position(|n| {
                total += n;
                total > pixels.len() / 2
            })
            .unwrap_or_default() as u16;
        let target = self.config.target_adu;
        let accepted = !self.probe
            && clipped * 1000 <= pixels.len()
            && f64::from(target.abs_diff(median)) * 100.
                <= f64::from(target) * self.config.tolerance_percent;
        FlatReading {
            source: self.config.source,
            target_adu: target,
            median_adu: median,
            clipped_percent: clipped as f64 * 100. / pixels.len() as f64,
            accepted,
            rotation: self.rotation,
        }
    }
}

#[test]
fn saturated_pixels_cannot_pass_as_a_good_flat() {
    let mut gate = FlatGate {
        config: AutoFlat {
            source: capture_types::FlatSource::Panel,
            brightness: None,
            target_adu: 30000,
            tolerance_percent: 5.,
            min_seconds: 0.01,
            max_seconds: 10.,
            rotation: None,
        },
        probe: true,
        filter: None,
        rotation: None,
    };
    let mut pixels = vec![30000; 1000];
    assert!(!gate.measure(&pixels).accepted);
    gate.probe = false;
    pixels[0] = 65535;
    assert!(gate.measure(&pixels).accepted);
    pixels[1] = 65000;
    let bad = gate.measure(&pixels);
    assert_eq!(bad.median_adu, 30000);
    assert_eq!(bad.clipped_percent, 0.2);
    assert!(!bad.accepted);
}
