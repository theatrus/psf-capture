//! A compact overview and native-resolution regions. All views share the
//! same stretch, sensor origin and Bayer phase.

use super::ApiError;
use capture_device::{Frame, frame::bin};
use image::codecs::{jpeg::JpegEncoder, png::PngEncoder};
use image::{ExtendedColorType, ImageEncoder, ImageError};
use seiza_fits::{BayerPattern, debayer_rgb16};
use seiza_stretch::{StretchParams, statistics_u16, stretch_u16_to_u8};
use serde::Deserialize;
use std::borrow::Cow;

pub const MAX_SIDE: usize = 2048;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    #[serde(default)]
    color: bool,
    x: Option<usize>,
    y: Option<usize>,
    width: Option<usize>,
    height: Option<usize>,
}

#[derive(Clone, Copy)]
pub struct Region {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl View {
    pub fn is_tile(&self) -> bool {
        self.x.is_some() || self.y.is_some() || self.width.is_some() || self.height.is_some()
    }

    pub fn region(&self, frame: &Frame) -> Result<Option<Region>, ApiError> {
        if !self.is_tile() {
            return Ok(None);
        }
        let (Some(x), Some(y), Some(width), Some(height)) =
            (self.x, self.y, self.width, self.height)
        else {
            return Err(ApiError::BadRequest("Supply x, y, width and height".into()));
        };
        let inside = |start: usize, count: usize, edge: usize| {
            (1..=MAX_SIDE).contains(&count) && start < edge && count <= edge - start
        };
        if !inside(x, width, frame.width) || !inside(y, height, frame.height) {
            return Err(ApiError::BadRequest(format!(
                "Choose up to {MAX_SIDE} pixels per side within the frame"
            )));
        }
        Ok(Some(Region {
            x,
            y,
            width,
            height,
        }))
    }

    pub fn render(self, frame: &Frame, region: Option<Region>) -> Result<Vec<u8>, ImageError> {
        self.render_at(frame, region, MAX_SIDE)
    }

    fn render_at(
        self,
        frame: &Frame,
        region: Option<Region>,
        max_side: usize,
    ) -> Result<Vec<u8>, ImageError> {
        let bayer = frame.sensor.bayer.and_then(BayerPattern::parse);
        let rgb = self.color && bayer.is_some();
        let factor = if region.is_some() {
            1
        } else {
            frame.width.max(frame.height).div_ceil(max_side)
        };
        let rect = region.unwrap_or(Region {
            x: 0,
            y: 0,
            width: frame.width,
            height: frame.height,
        });
        let width = rect.width.div_ceil(factor) as u32;
        let height = rect.height.div_ceil(factor) as u32;
        let pixels: Cow<'_, [u16]> = if let Some(pattern) = bayer {
            let channels = if factor > 1 {
                bin_color(frame, factor, pattern)
            } else {
                demosaic(frame, rect, pattern)
            };
            if rgb {
                Cow::Owned(channels)
            } else {
                Cow::Owned(
                    channels
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .map(|p| {
                            ((u32::from(p[0]) + 2 * u32::from(p[1]) + u32::from(p[2])) / 4) as u16
                        })
                        .collect(),
                )
            }
        } else if region.is_some() {
            Cow::Owned(crop(&frame.pixels, frame.width, rect, 1))
        } else {
            bin(frame, factor).2
        };
        // Sample the entire sensor, including both Bayer phases. A tile
        // containing only sky must not brighten beside a tile with a star.
        let stride = frame.pixels.len().div_ceil(262_144) | 1;
        let sample: Cow<'_, [u16]> = if stride == 1 {
            Cow::Borrowed(&frame.pixels)
        } else {
            Cow::Owned(frame.pixels.iter().step_by(stride).copied().collect())
        };
        let stretched =
            stretch_u16_to_u8(&pixels, &statistics_u16(&sample), &StretchParams::default());
        let kind = if rgb {
            ExtendedColorType::Rgb8
        } else {
            ExtendedColorType::L8
        };
        let mut out = Vec::new();
        if region.is_some() {
            PngEncoder::new(&mut out).write_image(&stretched, width, height, kind)?;
        } else {
            JpegEncoder::new_with_quality(&mut out, 90).encode(&stretched, width, height, kind)?;
        }
        Ok(out)
    }
}

fn crop(pixels: &[u16], stride: usize, area: Region, channels: usize) -> Vec<u16> {
    let mut data = Vec::with_capacity(area.width * area.height * channels);
    for row in area.y..area.y + area.height {
        let start = (row * stride + area.x) * channels;
        data.extend_from_slice(&pixels[start..start + area.width * channels]);
    }
    data
}

/// Keep one neighbour outside each tile for bilinear interpolation.
fn demosaic(frame: &Frame, rect: Region, pattern: BayerPattern) -> Vec<u16> {
    if rect.width == frame.width && rect.height == frame.height {
        return debayer_rgb16(&frame.pixels, frame.width, frame.height, pattern, 0, 0).data;
    }
    let x = rect.x.saturating_sub(1);
    let y = rect.y.saturating_sub(1);
    let width = frame.width.min(rect.x + rect.width + 1) - x;
    let height = frame.height.min(rect.y + rect.height + 1) - y;
    let raw = crop(
        &frame.pixels,
        frame.width,
        Region {
            x,
            y,
            width,
            height,
        },
        1,
    );
    let rgb = debayer_rgb16(&raw, width, height, pattern, x, y);
    crop(
        &rgb.data,
        width,
        Region {
            x: rect.x - x,
            y: rect.y - y,
            ..rect
        },
        3,
    )
}

/// Bin each channel independently so a full-resolution RGB buffer is
/// never needed for a large overview. Extend a one-pixel edge block
/// inward for the missing Bayer row or column.
fn bin_color(frame: &Frame, factor: usize, pattern: BayerPattern) -> Vec<u16> {
    let channels: [usize; 4] = std::array::from_fn(|i| match pattern.as_str().as_bytes()[i] {
        b'R' => 0,
        b'G' => 1,
        _ => 2,
    });
    let mut out =
        Vec::with_capacity(3 * frame.width.div_ceil(factor) * frame.height.div_ceil(factor));
    for y in (0..frame.height).step_by(factor) {
        let end_y = (y + factor).min(frame.height);
        for x in (0..frame.width).step_by(factor) {
            let end_x = (x + factor).min(frame.width);
            let mut sum = [0_u64; 3];
            let mut count = [0_u64; 3];
            for row in y.min(end_y.saturating_sub(2))..end_y {
                for col in x.min(end_x.saturating_sub(2))..end_x {
                    let c = channels[2 * (row & 1) + (col & 1)];
                    sum[c] += u64::from(frame.pixels[row * frame.width + col]);
                    count[c] += 1;
                }
            }
            for c in 0..3 {
                out.push((sum[c] / count[c].max(1)) as u16);
            }
        }
    }
    out
}

/// One request pins one frame. The browser cannot race two exposures
/// or have to ask for a tile after its source has gone away.
pub fn guide_view(
    camera: capture_types::DeviceId,
    inspection: capture_guide::Inspection,
) -> Result<capture_types::GuideView, ImageError> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use capture_types::{GuideStar, GuideView};
    let frame = &inspection.frame;
    let image = STANDARD.encode(View::default().render_at(frame, None, 896)?);
    let star = if let Some(s) = inspection.star() {
        let center_x = (s.x.round() as usize).min(frame.width - 1);
        let center_y = (s.y.round() as usize).min(frame.height - 1);
        let x = center_x
            .saturating_sub(15)
            .min(frame.width.saturating_sub(31));
        let y = center_y
            .saturating_sub(15)
            .min(frame.height.saturating_sub(31));
        let width = 31.min(frame.width);
        let height = 31.min(frame.height);
        let rect = Region {
            x,
            y,
            width,
            height,
        };
        let crop = STANDARD.encode(View::default().render(frame, Some(rect))?);
        let i = center_y * frame.width + x;
        Some(GuideStar {
            x: s.x,
            y: s.y,
            snr: s.snr,
            hfd: s.hfd,
            mass: s.mass,
            peak: s.peak,
            saturated: capture_guide::Inspection::saturated(&s),
            crop,
            left: x as u32,
            top: y as u32,
            profile: frame.pixels[i..i + width].to_vec(),
        })
    } else {
        None
    };
    Ok(GuideView {
        camera,
        frame: frame.summary.clone(),
        source: inspection.source,
        image,
        star,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(frame: &Frame) -> Result<Vec<u8>, ImageError> {
        View::default().render(frame, None)
    }

    #[test]
    fn odd_tiles_and_edges_match_the_full_color_image() {
        let f = frame(9, 7, (0..63).map(|i| i * 811).collect());
        for pattern in [
            BayerPattern::Rggb,
            BayerPattern::Gbrg,
            BayerPattern::Bggr,
            BayerPattern::Grbg,
        ] {
            let whole = debayer_rgb16(&f.pixels, 9, 7, pattern, 0, 0);
            for (x, y, width, height) in [(0, 0, 1, 1), (1, 3, 4, 4), (4, 4, 5, 3), (8, 6, 1, 1)] {
                let r = Region {
                    x,
                    y,
                    width,
                    height,
                };
                assert_eq!(demosaic(&f, r, pattern), crop(&whole.data, 9, r, 3));
            }
        }
    }

    #[test]
    fn color_binning_keeps_the_last_row_and_column_in_phase() {
        let mut f = frame(
            7,
            7,
            (0..49)
                .map(|i| [100, 200, 200, 300][i % 7 % 2 + 2 * (i / 7 % 2)])
                .collect(),
        );
        f.sensor.bayer = Some("RGGB");
        assert_eq!(
            bin_color(&f, 3, BayerPattern::Rggb),
            [100, 200, 300].repeat(9)
        );
        for color in [false, true] {
            let view = View {
                color,
                ..Default::default()
            };
            let bytes = view.render(&f, None).unwrap();
            assert_eq!(
                image::load_from_memory(&bytes).unwrap().color().has_color(),
                color
            );
        }
    }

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
