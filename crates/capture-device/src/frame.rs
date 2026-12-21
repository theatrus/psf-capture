//! A frame a camera driver took: its pixels, and what was measured on it.
//!
//! Every camera measures its frames the same way, with tomoshibi's port of
//! PHD2's star finder, as the guider will. The owner does it once the frame
//! is saved, on its own thread for now; the design record moves measurement into the analysis
//! worker, so a large frame cannot hold up the owner.

use crate::DeviceError;
use capture_types::{FrameSummary, ImageType, StarSummary};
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
    /// A 16-bit frame, row by row, `width` × `height`, not yet measured.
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
                mean_adu: 0.0,
                max_adu: 0,
                stars: Vec::new(),
            },
        })
    }

    /// The summary, with what can be measured on the frame. A large one
    /// takes seconds.
    pub fn measure(&self) -> FrameSummary {
        let sum: f64 = self.pixels.iter().map(|&p| f64::from(p)).sum();
        let mut summary = self.summary.clone();
        summary.mean_adu = sum / self.pixels.len() as f64;
        summary.max_adu = self.pixels.iter().copied().max().unwrap_or(0);
        summary.stars = self.stars();
        summary
    }

    fn stars(&self) -> Vec<StarSummary> {
        let frame = match GuideFrame::new(self.width, self.height, self.pixels.to_vec()) {
            Ok(frame) => frame,
            Err(e) => {
                tracing::warn!(error = ?e, "no stars could be looked for");
                return Vec::new();
            }
        };
        let params = AutoFindParams {
            max_stars: MULTI_STAR_LIST_SIZE,
            ..AutoFindParams::default()
        };
        auto_find(&frame, &params)
            .map(|found| {
                let stars = found.stars.iter().map(|f| StarSummary {
                    x: f.star.x,
                    y: f.star.y,
                    hfd: f.star.hfd,
                    snr: f.star.snr,
                });
                stars.collect()
            })
            .unwrap_or_default()
    }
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
        let summary = frame.measure();
        assert_eq!(summary.sequence, 3);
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
