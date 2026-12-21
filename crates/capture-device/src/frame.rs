//! A frame a camera driver took: its pixels, and what was measured on it.
//!
//! Every camera measures its frames the same way, with tomoshibi's port of
//! PHD2's star finder, as the guider will. This runs on the camera's owner
//! thread for now; the design record moves measurement into the analysis
//! worker, so a large frame cannot hold up the owner.

use crate::DeviceError;
use capture_types::{FrameSummary, StarSummary};
use std::sync::Arc;
use tomoshibi::GuideFrame;
use tomoshibi::autofind::{AutoFindParams, MULTI_STAR_LIST_SIZE, auto_find};

/// A measured 16-bit frame. Cloning it shares the pixels.
#[derive(Debug, Clone)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// Row by row, from the top left.
    pub pixels: Arc<[u16]>,
    pub summary: FrameSummary,
}

/// Measures a 16-bit frame, row by row, `width` × `height`.
pub fn measure(
    width: usize,
    height: usize,
    pixels: Vec<u16>,
    sequence: u64,
    exposure_seconds: f64,
) -> Result<Frame, DeviceError> {
    if pixels.is_empty() || pixels.len() != width * height {
        return Err(DeviceError::Failed(format!(
            "The frame has {} pixels where {width} × {height} were expected",
            pixels.len()
        )));
    }
    let sum: f64 = pixels.iter().map(|&p| f64::from(p)).sum();
    let mean_adu = sum / pixels.len() as f64;
    let max_adu = pixels.iter().copied().max().unwrap_or(0);
    let frame = GuideFrame::new(width, height, pixels)
        .map_err(|e| DeviceError::Failed(format!("The frame could not be measured: {e:?}")))?;
    let stars = auto_find(
        &frame,
        &AutoFindParams {
            max_stars: MULTI_STAR_LIST_SIZE,
            ..AutoFindParams::default()
        },
    )
    .map(|found| {
        found
            .stars
            .iter()
            .map(|f| StarSummary {
                x: f.star.x,
                y: f.star.y,
                hfd: f.star.hfd,
                snr: f.star.snr,
            })
            .collect()
    })
    .unwrap_or_default();
    Ok(Frame {
        width,
        height,
        pixels: frame.into_data().into(),
        summary: FrameSummary {
            sequence,
            width: width as u32,
            height: height as u32,
            exposure_seconds,
            mean_adu,
            max_adu,
            stars,
        },
    })
}

/// Reads little-endian 16-bit pixels, as regain's workers send them.
pub fn pixels_from_le_bytes(bytes: &[u8]) -> Result<Vec<u16>, DeviceError> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(DeviceError::Failed(format!(
            "A 16-bit frame cannot have {} bytes",
            bytes.len()
        )));
    }
    Ok(pairs.iter().map(|&p| u16::from_le_bytes(p)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_frame_has_its_level_and_no_stars() {
        let frame = measure(64, 48, vec![1000; 64 * 48], 3, 2.0).unwrap();
        assert_eq!((frame.width, frame.height), (64, 48));
        assert_eq!(*frame.pixels, [1000; 64 * 48]);
        let summary = frame.summary;
        assert_eq!(summary.sequence, 3);
        assert_eq!(summary.mean_adu, 1000.0);
        assert_eq!(summary.max_adu, 1000);
        assert!(summary.stars.is_empty());
    }

    #[test]
    fn a_frame_of_the_wrong_size_fails() {
        assert!(measure(64, 48, vec![0; 10], 1, 1.0).is_err());
        assert!(measure(0, 0, Vec::new(), 1, 1.0).is_err());
    }

    #[test]
    fn pixels_are_little_endian() {
        assert_eq!(
            pixels_from_le_bytes(&[0x34, 0x12, 0xff, 0x00]).unwrap(),
            [0x1234, 0x00ff]
        );
        assert!(pixels_from_le_bytes(&[1, 2, 3]).is_err());
    }
}
