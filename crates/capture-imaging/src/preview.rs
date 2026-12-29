//! A compact overview and native-resolution regions. All views share the
//! same stretch, sensor origin and Bayer phase.

use capture_device::{Frame, frame::bin_pixels};
use image::codecs::{jpeg::JpegEncoder, png::PngEncoder};
use image::{ExtendedColorType, ImageEncoder, ImageError};
use seiza_fits::{BayerPattern, debayer_rgb16};
use seiza_stretch::{StretchParams, statistics_u16, stretch_u16_to_u8};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

pub const MAX_SIDE: usize = 2048;
const SAMPLE: usize = 262_144;

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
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
struct Region {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl View {
    pub fn tile(x: usize, y: usize, width: usize, height: usize, color: bool) -> Self {
        Self {
            x: Some(x),
            y: Some(y),
            width: Some(width),
            height: Some(height),
            color,
        }
    }

    pub fn is_tile(&self) -> bool {
        self.x.is_some() || self.y.is_some() || self.width.is_some() || self.height.is_some()
    }

    /// Reject invalid coordinates before sending any pixels.
    pub fn check(&self, frame: &Frame) -> Result<(), String> {
        self.region(frame.width, frame.height).map(|_| ())
    }

    fn region(&self, w: usize, h: usize) -> Result<Region, String> {
        if !self.is_tile() {
            return Ok(Region {
                x: 0,
                y: 0,
                width: w,
                height: h,
            });
        }
        let (Some(x), Some(y), Some(width), Some(height)) =
            (self.x, self.y, self.width, self.height)
        else {
            return Err("Supply x, y, width and height".into());
        };
        let inside = |start: usize, count: usize, edge: usize| {
            (1..=MAX_SIDE).contains(&count) && start < edge && count <= edge - start
        };
        if !inside(x, width, w) || !inside(y, height, h) {
            return Err(format!(
                "Choose up to {MAX_SIDE} pixels per side within the frame"
            ));
        }
        Ok(Region {
            x,
            y,
            width,
            height,
        })
    }

    /// The same renderer for an embedded server without a worker executable.
    pub fn render(self, frame: &Frame, max_side: usize) -> Result<Vec<u8>, String> {
        let render = Render::new(frame, self, max_side);
        let layout = render.layout()?;
        layout
            .encode(&layout.pixels(frame), &render)
            .map_err(|e| e.to_string())
    }
}

/// The receiver derives every size again before allocating.
#[derive(Serialize, Deserialize)]
pub(crate) struct Render {
    width: usize,
    height: usize,
    bayer: Option<String>,
    view: View,
    max_side: usize,
}

impl Render {
    pub(crate) fn new(frame: &Frame, view: View, max_side: usize) -> Self {
        Self {
            width: frame.width,
            height: frame.height,
            bayer: frame.sensor.bayer.map(Into::into),
            view,
            max_side,
        }
    }

    pub(crate) fn layout(&self) -> Result<Layout, String> {
        let count = self
            .width
            .checked_mul(self.height)
            .filter(|n| (1..=crate::worker::MAX_PIXELS).contains(n))
            .ok_or("Invalid preview size")?;
        if !(1..=MAX_SIDE).contains(&self.max_side) {
            return Err("Invalid preview limit".into());
        }
        let rect = self.view.region(self.width, self.height)?;
        let bayer = self.bayer.as_deref().and_then(BayerPattern::parse);
        // A single neighbour around the crop supports Seiza's bilinear
        // interpolation. Keep the raw origin for the Bayer phase.
        let area = if self.view.is_tile() && bayer.is_some() {
            let x = rect.x.saturating_sub(1);
            let y = rect.y.saturating_sub(1);
            Region {
                x,
                y,
                width: self.width.min(rect.x + rect.width + 1) - x,
                height: self.height.min(rect.y + rect.height + 1) - y,
            }
        } else {
            rect
        };
        let stride = count.div_ceil(SAMPLE) | 1;
        let sample = if self.view.is_tile() {
            count.div_ceil(stride)
        } else {
            0
        };
        Ok(Layout {
            rect,
            area,
            bayer,
            stride,
            sample,
        })
    }
}

pub(crate) struct Layout {
    rect: Region,
    area: Region,
    bayer: Option<BayerPattern>,
    stride: usize,
    sample: usize,
}

impl Layout {
    pub(crate) fn count(&self) -> usize {
        self.area.width * self.area.height + self.sample
    }

    pub(crate) fn pixels<'a>(&self, frame: &'a Frame) -> Cow<'a, [u16]> {
        if self.sample == 0 {
            return Cow::Borrowed(&frame.pixels);
        }
        // Never copy the whole sensor across the pipe for a zoomed tile.
        let mut data = Vec::with_capacity(self.count());
        for y in self.area.y..self.area.y + self.area.height {
            let i = y * frame.width + self.area.x;
            data.extend_from_slice(&frame.pixels[i..i + self.area.width]);
        }
        data.extend(frame.pixels.iter().step_by(self.stride).copied());
        Cow::Owned(data)
    }

    pub(crate) fn encode(&self, input: &[u16], render: &Render) -> Result<Vec<u8>, ImageError> {
        let (raw, sample) = input.split_at(self.area.width * self.area.height);
        let tile = render.view.is_tile();
        let rgb = render.view.color && self.bayer.is_some();
        let factor = if tile {
            1
        } else {
            render.width.max(render.height).div_ceil(render.max_side)
        };
        let width = self.rect.width.div_ceil(factor) as u32;
        let height = self.rect.height.div_ceil(factor) as u32;
        let pixels: Cow<'_, [u16]> = if let Some(pattern) = self.bayer {
            let channels = if factor > 1 {
                bin_color(raw, render.width, render.height, factor, pattern)
            } else {
                demosaic(raw, self.area, self.rect, pattern)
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
        } else {
            bin_pixels(self.area.width, self.area.height, raw, factor).2
        };
        // Sample both Bayer phases across the entire sensor so adjacent
        // tiles have the same stretch as the overview.
        let sample: Cow<'_, [u16]> = if tile {
            Cow::Borrowed(sample)
        } else if self.stride == 1 {
            Cow::Borrowed(raw)
        } else {
            Cow::Owned(raw.iter().step_by(self.stride).copied().collect())
        };
        let stretched =
            stretch_u16_to_u8(&pixels, &statistics_u16(&sample), &StretchParams::default());
        let kind = if rgb {
            ExtendedColorType::Rgb8
        } else {
            ExtendedColorType::L8
        };
        let mut out = Vec::new();
        if tile {
            PngEncoder::new(&mut out).write_image(&stretched, width, height, kind)?;
        } else {
            JpegEncoder::new_with_quality(&mut out, 90).encode(&stretched, width, height, kind)?;
        }
        Ok(out)
    }
}

fn demosaic(raw: &[u16], area: Region, rect: Region, pattern: BayerPattern) -> Vec<u16> {
    let rgb = debayer_rgb16(raw, area.width, area.height, pattern, area.x, area.y);
    if rect.width == area.width && rect.height == area.height {
        return rgb.data;
    }
    crop(
        &rgb.data,
        area.width,
        Region {
            x: rect.x - area.x,
            y: rect.y - area.y,
            ..rect
        },
        3,
    )
}

fn crop(pixels: &[u16], stride: usize, area: Region, channels: usize) -> Vec<u16> {
    let mut data = Vec::with_capacity(area.width * area.height * channels);
    for row in area.y..area.y + area.height {
        let start = (row * stride + area.x) * channels;
        data.extend_from_slice(&pixels[start..start + area.width * channels]);
    }
    data
}

/// Bin each channel independently so a full-resolution RGB buffer is
/// never needed for a large overview. Extend a one-pixel edge block
/// inward for the missing Bayer row or column.
fn bin_color(
    pixels: &[u16],
    width: usize,
    height: usize,
    factor: usize,
    pattern: BayerPattern,
) -> Vec<u16> {
    let channels: [usize; 4] = std::array::from_fn(|i| match pattern.as_str().as_bytes()[i] {
        b'R' => 0,
        b'G' => 1,
        _ => 2,
    });
    let mut out = Vec::with_capacity(3 * width.div_ceil(factor) * height.div_ceil(factor));
    for y in (0..height).step_by(factor) {
        let end_y = (y + factor).min(height);
        for x in (0..width).step_by(factor) {
            let end_x = (x + factor).min(width);
            let mut sum = [0_u64; 3];
            let mut count = [0_u64; 3];
            for row in y.min(end_y.saturating_sub(2))..end_y {
                for col in x.min(end_x.saturating_sub(2))..end_x {
                    let c = channels[2 * (row & 1) + (col & 1)];
                    sum[c] += u64::from(pixels[row * width + col]);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(frame: &Frame) -> Result<Vec<u8>, String> {
        View::default().render(frame, MAX_SIDE)
    }

    #[test]
    fn full_sensor_stretch_does_not_require_sending_the_full_sensor_for_tiles() {
        let mut f = frame(
            1500,
            1000,
            (0..1_500_000).map(|n| (n % 65536) as u16).collect(),
        );
        f.sensor.bayer = Some("BGGR");
        let request = Render::new(&f, View::tile(101, 99, 31, 31, true), MAX_SIDE);
        let layout = request.layout().unwrap();
        let wire = layout.pixels(&f);
        assert_eq!(wire.len(), layout.count());
        assert!(wire.len() <= 33 * 33 + SAMPLE);
        assert_eq!(wire[0], f.pixels[98 * 1500 + 100]);
        assert!(
            wire[33 * 33..]
                .iter()
                .eq(f.pixels.iter().step_by(layout.stride))
        );
        for side in [0, MAX_SIDE + 1] {
            assert!(Render::new(&f, View::default(), side).layout().is_err());
        }
        assert!(View::tile(usize::MAX, 1, 2, 2, false).check(&f).is_err());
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
                let mut f = f.clone();
                f.sensor.bayer = Some(pattern.as_str());
                let render = Render::new(&f, View::tile(x, y, width, height, true), MAX_SIDE);
                let layout = render.layout().unwrap();
                let data = layout.pixels(&f);
                let raw = &data[..data.len() - layout.sample];
                assert_eq!(
                    demosaic(raw, layout.area, r, pattern),
                    crop(&whole.data, 9, r, 3)
                );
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
            bin_color(&f.pixels, f.width, f.height, 3, BayerPattern::Rggb),
            [100, 200, 300].repeat(9)
        );
        for color in [false, true] {
            let view = View {
                color,
                ..Default::default()
            };
            let bytes = view.render(&f, MAX_SIDE).unwrap();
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
        let (w, h, out) = capture_device::frame::bin(&f, 2);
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
