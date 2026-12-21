//! A frame a camera driver took, and how frames are measured.
//!
//! Every camera's frames are measured the same way, with tomoshibi's port
//! of PHD2's star finder, as the guider will. See [`crate::analysis`] for
//! where that happens.

use crate::DeviceError;
use capture_types::{FrameStats, FrameSummary, ImageType, StarSummary};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tomoshibi::GuideFrame;
use tomoshibi::autofind::{AutoFindParams, MULTI_STAR_LIST_SIZE, auto_find};

/// A 16-bit frame. Cloning it shares the pixels.
#[derive(Debug, Clone)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// Row by row, from the top left.
    pub pixels: Arc<[u16]>,
    pub sensor: Sensor,
    pub summary: FrameSummary,
}

/// What the camera says about a frame. What it does not say stays out of
/// the file's header.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sensor {
    /// The camera's model.
    pub model: String,
    pub gain: Option<i64>,
    pub offset: Option<i64>,
    /// The width of an unbinned pixel, in micrometres.
    pub pixel_um: Option<f64>,
    /// A colour sensor's filter pattern from the frame's top left, such as
    /// "RGGB".
    pub bayer: Option<&'static str>,
    pub temperature_c: Option<f64>,
    /// What the cooler holds, while it is on.
    pub target_c: Option<f64>,
}

/// One exposure, as a driver took it.
#[derive(Debug, Clone)]
pub struct Shot {
    /// Counts the camera's frames since it connected.
    pub sequence: u64,
    pub seconds: f64,
    pub image_type: ImageType,
    /// When it started, in milliseconds since the Unix epoch.
    pub started_at_ms: u64,
    pub sensor: Sensor,
}

/// The time now, in milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl Frame {
    /// A 16-bit frame, row by row, `width` × `height`.
    pub fn new(
        width: usize,
        height: usize,
        pixels: Vec<u16>,
        shot: Shot,
    ) -> Result<Self, DeviceError> {
        if pixels.is_empty() || pixels.len() != width * height {
            return Err(DeviceError::Failed(format!(
                "The frame has {} pixels where {width} × {height} were expected",
                pixels.len()
            )));
        }
        Ok(Self {
            width,
            height,
            pixels: pixels.into(),
            sensor: shot.sensor,
            summary: FrameSummary {
                sequence: shot.sequence,
                width: width as u32,
                height: height as u32,
                exposure_seconds: shot.seconds,
                started_at_ms: shot.started_at_ms,
                image_type: shot.image_type,
                file: None,
            },
        })
    }
}

/// Measures a 16-bit frame, row by row, `width` × `height`. A large one
/// takes seconds.
pub fn measure(width: usize, height: usize, pixels: Vec<u16>) -> Result<FrameStats, String> {
    let sum: f64 = pixels.iter().map(|&p| f64::from(p)).sum();
    let mean_adu = sum / pixels.len().max(1) as f64;
    let max_adu = pixels.iter().copied().max().unwrap_or(0);
    let frame = GuideFrame::new(width, height, pixels)
        .map_err(|e| format!("The frame could not be measured: {e:?}"))?;
    let params = AutoFindParams {
        max_stars: MULTI_STAR_LIST_SIZE,
        ..AutoFindParams::default()
    };
    // a frame with no star is not an error
    let found = auto_find(&frame, &params).map(|f| f.stars);
    let stars = found.unwrap_or_default().into_iter().map(|f| StarSummary {
        x: f.star.x,
        y: f.star.y,
        hfd: f.star.hfd,
        snr: f.star.snr,
    });
    Ok(FrameStats {
        mean_adu,
        max_adu,
        stars: stars.collect(),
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

    fn shot() -> Shot {
        Shot {
            sequence: 3,
            seconds: 2.0,
            image_type: ImageType::Light,
            started_at_ms: 0,
            sensor: Sensor::default(),
        }
    }

    #[test]
    fn a_flat_frame_has_its_level_and_no_stars() {
        let frame = Frame::new(64, 48, vec![1000; 64 * 48], shot()).unwrap();
        assert_eq!((frame.width, frame.height), (64, 48));
        assert_eq!(*frame.pixels, [1000; 64 * 48]);
        assert_eq!(frame.summary.sequence, 3);
        let summary = measure(64, 48, frame.pixels.to_vec()).unwrap();
        assert_eq!(summary.mean_adu, 1000.0);
        assert_eq!(summary.max_adu, 1000);
        assert!(summary.stars.is_empty());
    }

    #[test]
    fn a_frame_of_the_wrong_size_fails() {
        assert!(Frame::new(64, 48, vec![0; 10], shot()).is_err());
        assert!(Frame::new(0, 0, Vec::new(), shot()).is_err());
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
