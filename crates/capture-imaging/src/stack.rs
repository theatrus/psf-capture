//! In-memory, uncalibrated preview for the current run. Seiza handles
//! registration, normalization and integration. No files are written.
use capture_device::{Frame, Sensor, Shot, frame::bin_pixels};
use capture_types::ImageType;
use seiza_stacking::{FrameDisposition, LinearImage, LiveStacker, StackOptions};

const SIDE: usize = 1280;

#[derive(Default)]
pub struct Stack(Option<Box<LiveStacker>>);

impl Stack {
    fn check(&self, expected: u32) -> Result<(), String> {
        if self.0.as_ref().map_or(0, |s| s.view().accepted_frames) != expected {
            return Err("Stack reset. Try again".into());
        }
        Ok(())
    }

    /// Returns false for a registration or quality rejection. The count
    /// protects the caller from a new process silently losing earlier frames.
    pub fn push(
        &mut self,
        expected: u32,
        width: usize,
        height: usize,
        pixels: &[u16],
        bayer: bool,
    ) -> Result<bool, String> {
        self.check(expected)?;
        if width == 0 || height == 0 || width.checked_mul(height) != Some(pixels.len()) {
            return Err("Invalid stack dimensions".into());
        }
        let mut factor = width.max(height).div_ceil(SIDE);
        // A Bayer overview averages whole CFA periods, including when
        // the camera is small enough that it needs no other reduction.
        if bayer {
            factor = factor.next_multiple_of(2)
        }
        let (width, height, samples) = bin_pixels(width, height, pixels, factor);
        let image = LinearImage::new(
            width,
            height,
            1,
            samples.iter().copied().map(f32::from).collect(),
        )
        .map_err(|e| e.to_string())?;
        if let Some(stack) = &mut self.0 {
            if stack.view().width != width || stack.view().height != height {
                return Err("Frame size changed".into());
            }
            return stack
                .push_linear(image)
                .map(|outcome| matches!(outcome, FrameDisposition::Accepted(_)))
                .map_err(|e| e.to_string());
        }
        let options = StackOptions {
            track_clipping: false,
            ..StackOptions::default()
        };
        // Too few reference stars should let the next light seed the stack.
        if let Ok(stack) = LiveStacker::from_linear(image, options) {
            self.0 = Some(Box::new(stack));
            self.check(1)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn preview(&self, expected: u32) -> Result<Vec<u8>, String> {
        self.check(expected)?;
        let view = self.0.as_ref().ok_or("No aligned lights")?.view();
        let pixels = view
            .mean
            .iter()
            .zip(view.coverage)
            .map(|(&mean, &count)| if count == 0 { 0 } else { mean.round() as u16 })
            .collect();
        let image = Frame::new(
            view.width,
            view.height,
            pixels,
            Shot {
                sequence: 0,
                started_at_ms: 0,
                seconds: 0.,
                image_type: ImageType::Light,
                sensor: Sensor::default(),
            },
        )
        .map_err(|e| e.to_string())?;
        crate::preview::View::default().render(&image, SIDE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(dx: usize, dy: usize) -> Vec<u16> {
        let mut seed = 42u32;
        let mut number = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 16) as usize
        };
        let mut pixels: Vec<u16> = (0..640 * 480)
            .map(|_| (300 + number() % 32) as u16)
            .collect();
        for _ in 0..90 {
            let x = number() % 580 + 24 + dx;
            let y = number() % 420 + 24 + dy;
            let peak = 4000. + (number() % 20000) as f64;
            for row in y - 9..=y + 9 {
                for col in x - 9..=x + 9 {
                    let d2 = row.abs_diff(y).pow(2) + col.abs_diff(x).pow(2);
                    pixels[row * 640 + col] = pixels[row * 640 + col]
                        .saturating_add((peak * (-(d2 as f64) / 7.).exp()) as u16);
                }
            }
        }
        pixels
    }
    #[test]
    fn register_stars_across_a_dither_and_reject_blanks() {
        let mut stack = Stack::default();
        assert!(
            !stack
                .push(0, 640, 480, &vec![100; 640 * 480], false)
                .unwrap()
        );
        let ref_pixels = field(0, 0);
        assert!(stack.push(0, 640, 480, &ref_pixels, false).unwrap());
        assert!(stack.push(1, 640, 480, &field(5, 4), false).unwrap());
        assert!(
            !stack
                .push(2, 640, 480, &vec![100; 640 * 480], false)
                .unwrap()
        );
        let view = stack.0.as_ref().unwrap().view();
        assert_eq!(view.accepted_frames, 2);
        let peak = ref_pixels.iter().enumerate().max_by_key(|p| p.1).unwrap().0;
        assert_eq!(view.coverage[peak], 2);
        assert!(
            view.mean[peak] > f32::from(ref_pixels[peak]) * 0.95,
            "peak after alignment"
        );
        let jpeg = stack.preview(2).unwrap();
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
        assert!(stack.preview(1).is_err());
        assert!(
            Stack::default()
                .push(1, 640, 480, &ref_pixels, false)
                .is_err()
        );
        assert!(stack.push(2, 640, 480, &[], false).is_err());
    }

    #[test]
    fn average_bayer_periods_in_a_bounded_overview() {
        let mut stack = Stack::default();
        assert!(stack.push(0, 640, 480, &field(0, 0), true).unwrap());
        let view = stack.0.as_ref().unwrap().view();
        assert_eq!((view.width, view.height, view.channels), (320, 240, 1));
        assert!(stack.push(1, 640, 480, &field(4, 6), true).unwrap());
    }
}
