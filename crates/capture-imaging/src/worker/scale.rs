//! Reuse a verified solution only on the same optical train.

use capture_device::Frame;
use capture_types::DeviceId;

pub(super) struct MeasuredScale {
    camera: DeviceId,
    model: String,
    pixel_um: Option<f64>,
    telescope: Option<String>,
    focal_mm: Option<f64>,
    readout: Option<(i16, u32)>,
    size: (usize, usize),
    arcsec: f64,
}

impl MeasuredScale {
    pub(super) fn new(camera: &DeviceId, frame: &Frame, arcsec: f64) -> Option<Self> {
        if !arcsec.is_finite() || arcsec <= 0. {
            return None;
        }
        let optics = &frame.metadata.optics;
        Some(Self {
            camera: camera.clone(),
            model: frame.sensor.model.clone(),
            pixel_um: frame.sensor.pixel_um,
            telescope: optics.telescope.clone(),
            focal_mm: optics.focal_length_mm,
            readout: frame.sensor.readout.map(|r| (r.readout_mode, r.bin)),
            size: (frame.width, frame.height),
            arcsec,
        })
    }

    pub(super) fn for_frame(&self, camera: &DeviceId, frame: &Frame) -> Option<f64> {
        let optics = &frame.metadata.optics;
        if camera != &self.camera
            || self.model != frame.sensor.model
            || self.pixel_um != frame.sensor.pixel_um
            || self.telescope != optics.telescope
            || self.focal_mm != optics.focal_length_mm
        {
            return None;
        }
        // A crop does not change the pixel scale. Two 800-pixel frames
        // may have very different fields when one is binned.
        match (self.readout, frame.sensor.readout) {
            (Some((mode, bin)), Some(r)) if mode == r.readout_mode && bin > 0 && r.bin > 0 => {
                let scale = self.arcsec * f64::from(r.bin) / f64::from(bin);
                (scale.is_finite() && scale > 0.).then_some(scale)
            }
            (None, None) if self.size == (frame.width, frame.height) => Some(self.arcsec),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_device::{Sensor, Shot};
    use capture_types::{ImageType, Readout, Region, StarProfile};

    fn image(width: u32, bin: u32) -> Frame {
        let mut frame = Frame::new(
            width as usize,
            10,
            vec![0; width as usize * 10],
            Shot {
                sequence: 1,
                seconds: 0.1,
                image_type: ImageType::Light,
                started_at_ms: 0,
                sensor: Sensor {
                    model: "Main".into(),
                    pixel_um: Some(4.0),
                    readout: Some(Readout {
                        bin,
                        readout_mode: 1,
                        region: Region {
                            x: 0,
                            y: 0,
                            width,
                            height: 10,
                        },
                    }),
                    ..Sensor::default()
                },
            },
        )
        .unwrap();
        frame.metadata.optics.focal_length_mm = Some(800.);
        frame
    }

    #[test]
    fn measured_scale_tracks_binning_independently_of_crop_and_star_profile() {
        let id = DeviceId::new("main");
        let frame = image(20, 2);
        let measured = MeasuredScale::new(&id, &frame, 2.2).unwrap();
        assert!((frame.nominal_scale_arcsec().unwrap() - 2.06265).abs() < 1e-9);
        assert_eq!(measured.for_frame(&id, &image(20, 1)), Some(1.1));
        let mut crop = image(10, 2);
        crop.metadata.optics.star_profile = Some(StarProfile::WideField);
        assert_eq!(measured.for_frame(&id, &crop), Some(2.2));
        assert_eq!(measured.for_frame(&DeviceId::new("guide"), &crop), None);
        crop.sensor.readout.as_mut().unwrap().readout_mode = 2;
        assert_eq!(measured.for_frame(&id, &crop), None);
        crop = image(20, 2);
        crop.metadata.optics.focal_length_mm = Some(600.);
        assert_eq!(measured.for_frame(&id, &crop), None);
        crop = image(20, 2);
        crop.sensor.model = "Other".into();
        assert_eq!(measured.for_frame(&id, &crop), None);
    }

    #[test]
    fn missing_or_invalid_readouts_never_imply_a_bin() {
        let id = DeviceId::new("main");
        let mut frame = image(20, 1);
        frame.sensor.readout.as_mut().unwrap().bin = 0;
        assert_eq!(frame.nominal_scale_arcsec(), None);
        assert!(MeasuredScale::new(&id, &frame, f64::NAN).is_none());
        frame.sensor.readout = None;
        let measured = MeasuredScale::new(&id, &frame, 1.5).unwrap();
        assert_eq!(frame.nominal_scale_arcsec(), None);
        assert_eq!(measured.for_frame(&id, &frame), Some(1.5));
        assert_eq!(measured.for_frame(&id, &image(20, 1)), None);
        let mut other = image(10, 1);
        other.sensor.readout = None;
        assert_eq!(measured.for_frame(&id, &other), None);
        for pitch in [None, Some(-1.), Some(f64::NAN), Some(f64::MAX)] {
            let mut f = image(20, 2);
            f.sensor.pixel_um = pitch;
            assert_eq!(f.nominal_scale_arcsec(), None);
        }
        let mut f = image(20, 2);
        f.metadata.optics.focal_length_mm = None;
        assert_eq!(f.nominal_scale_arcsec(), None);
    }
}
