//! A frame as the console shows it: binned to a size a phone can hold,
//! stretched, and encoded.
//!
//! The stretch is N.I.N.A.'s auto-stretch, from Seiza, so a frame looks as
//! it does there and in PSF Guard. A one-shot-colour frame comes out grey,
//! with its mosaic visible when it is small enough not to be binned.

use capture_device::Frame;
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageError};
use seiza_stretch::{StretchParams, statistics_u16, stretch_u16_to_u8};
use std::borrow::Cow;

/// The most pixels a preview has along either side.
pub const MAX_SIDE: usize = 2048;
const QUALITY: u8 = 90;

pub fn jpeg(frame: &Frame) -> Result<Vec<u8>, ImageError> {
    let factor = frame.width.max(frame.height).div_ceil(MAX_SIDE).max(1);
    let (width, height, pixels) = bin(frame, factor);
    let stretched = stretch_u16_to_u8(&pixels, &statistics_u16(&pixels), &StretchParams::default());
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, QUALITY).encode(
        &stretched,
        width as u32,
        height as u32,
        ExtendedColorType::L8,
    )?;
    Ok(out)
}

/// The mean of each `factor` × `factor` block. Blocks at the right and
/// bottom edges may be cut short, so no pixel is left out.
fn bin(frame: &Frame, factor: usize) -> (usize, usize, Cow<'_, [u16]>) {
    if factor == 1 {
        return (frame.width, frame.height, Cow::Borrowed(&frame.pixels));
    }
    let width = frame.width.div_ceil(factor);
    let height = frame.height.div_ceil(factor);
    let mut out = Vec::with_capacity(width * height);
    let mut sums = vec![0u64; width];
    for rows in frame.pixels.chunks(frame.width * factor) {
        sums.fill(0);
        for row in rows.chunks(frame.width) {
            for (sum, block) in sums.iter_mut().zip(row.chunks(factor)) {
                *sum += block.iter().map(|&p| u64::from(p)).sum::<u64>();
            }
        }
        let tall = rows.len() / frame.width;
        out.extend(sums.iter().enumerate().map(|(x, &sum)| {
            let wide = factor.min(frame.width - x * factor);
            (sum / (wide * tall) as u64) as u16
        }));
    }
    (width, height, Cow::Owned(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: usize, height: usize, pixels: Vec<u16>) -> Frame {
        let shot = capture_device::Shot {
            sequence: 1,
            seconds: 1.0,
            image_type: capture_types::ImageType::Light,
            started_at_ms: 0,
            sensor: Default::default(),
        };
        Frame::new(width, height, pixels, shot).unwrap()
    }

    #[test]
    fn binning_averages_whole_and_cut_blocks() {
        let f = frame(5, 3, (0..15).collect());
        let (w, h, out) = bin(&f, 2);
        assert_eq!((w, h), (3, 2));
        // rows 0–1: {0,1,5,6}, {2,3,7,8}, {4,9}; row 2: {10,11}, {12,13}, {14}
        assert_eq!(*out, [3, 5, 6, 10, 12, 14]);
    }

    #[test]
    fn a_large_frame_is_binned_to_fit_and_a_small_one_keeps_its_size() {
        let size = |f: &Frame| {
            let image = image::load_from_memory(&jpeg(f).unwrap()).unwrap();
            (image.width(), image.height())
        };
        assert_eq!(size(&frame(320, 240, vec![900; 320 * 240])), (320, 240));
        assert_eq!(size(&frame(4100, 40, vec![900; 4100 * 40])), (1367, 14));
    }

    #[test]
    fn a_star_stays_brighter_than_the_sky() {
        // a sky with some spread, as the stretch needs
        let mut pixels: Vec<u16> = (0..64 * 64).map(|i| 600 + (i * 7 % 16) as u16).collect();
        for y in 30..34 {
            for x in 30..34 {
                pixels[y * 64 + x] = 9000;
            }
        }
        let image = image::load_from_memory(&jpeg(&frame(64, 64, pixels)).unwrap())
            .unwrap()
            .into_luma8();
        let star = image.get_pixel(31, 31).0[0];
        let sky = image.get_pixel(5, 5).0[0];
        assert!(star > 220 && sky < 120, "star {star}, sky {sky}");
    }
}
