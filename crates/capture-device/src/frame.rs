//! A frame a camera driver took, and how frames are measured.
//!
//! Capture uses Seiza's Hocus Focus 4 detector with the rig's star
//! profile. The guider has a star finder of its own. See
//! [`crate::analysis`] for where that happens.

use crate::DeviceError;
pub use capture_store::now_ms;
use capture_types::{FrameHfr, FrameStats, FrameSummary, ImageType, StarProfile, StarSummary};
use seiza_fits::{BayerPattern, debayer_rgb16};
use seiza_stars::hocus_focus_star_detection::{
    DefocusOptions, HocusFocusParams, HocusFocusStar, TelescopeClass, detect_stars_hocus_focus,
};
use std::borrow::Cow;
use std::sync::Arc;

/// The mean of each `factor` × `factor` block. Blocks at the right and
/// bottom edges may be cut short, so no pixel is left out.
pub fn bin(frame: &Frame, factor: usize) -> (usize, usize, Cow<'_, [u16]>) {
    bin_pixels(frame.width, frame.height, &frame.pixels, factor)
}

/// As [bin], for a worker with a raw pixel buffer and no device state.
pub fn bin_pixels(
    source_width: usize,
    source_height: usize,
    pixels: &[u16],
    factor: usize,
) -> (usize, usize, Cow<'_, [u16]>) {
    if factor <= 1 {
        return (source_width, source_height, Cow::Borrowed(pixels));
    }
    let width = source_width.div_ceil(factor);
    let height = source_height.div_ceil(factor);
    let mut out = Vec::with_capacity(width * height);
    let mut sums = vec![0u64; width];
    for rows in pixels.chunks(source_width * factor) {
        sums.fill(0);
        for row in rows.chunks(source_width) {
            for (sum, block) in sums.iter_mut().zip(row.chunks(factor)) {
                *sum += block.iter().map(|&p| u64::from(p)).sum::<u64>();
            }
        }
        let tall = rows.len() / source_width;
        out.extend(sums.iter().enumerate().map(|(x, &sum)| {
            let wide = factor.min(source_width - x * factor);
            (sum / (wide * tall) as u64) as u16
        }));
    }
    (width, height, Cow::Owned(out))
}

/// A 16-bit frame. Cloning it shares the pixels.
#[derive(Debug, Clone)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// Row by row, from the top left.
    pub pixels: Arc<[u16]>,
    pub sensor: Sensor,
    pub metadata: Metadata,
    pub summary: FrameSummary,
}

/// A per-exposure check owned by the run. The camera owner calls it
/// after queue and storage waits. Drivers need no knowledge of catalogs.
pub trait MovingTarget: std::fmt::Debug + Send + Sync {
    fn check(
        &self,
        mount: Option<&capture_types::MountState>,
        start: u64,
        seconds: f64,
    ) -> Result<(), String>;
    /// Actual shutter midpoint, in J2000 degrees. Never extrapolate.
    fn at(&self, at: u64) -> Option<(f64, f64)>;
}

/// Information known at capture time. These values accompany the command
/// to the device owner, so an intervening manual command never borrows them.
#[derive(Debug, Clone, Default)]
pub struct Metadata {
    /// The trial flag prevents saving a test frame even if it is in range.
    pub flat: Option<crate::FlatGate>,
    /// Geographic latitude and east longitude, in degrees.
    pub site: Option<(f64, f64)>,
    /// The requested target in J2000 degrees, independent of mount feedback.
    pub target: Option<(f64, f64)>,
    pub moving: Option<Arc<dyn MovingTarget>>,
    /// Requested sky angle and the measured PA of the last centering solve.
    /// The latter describes the solve frame, never a solution of this light.
    pub sky_angles: Option<(f64, f64)>,
    pub plan_capture_id: Option<String>,
    pub plan_series: Option<(u64, String)>,
    pub run_frame: Option<(u64, u64)>,
    /// The run can cancel this one light without stopping another command.
    pub cancel_light: Option<crate::Interrupt>,
    pub guide_lost: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// A calibration identifier only when supplied by the producer.
    pub calibration_id: Option<String>,
    /// Half-flux radius measured on this raw frame before file creation.
    pub hfr_pixels: Option<f64>,
    pub optics: capture_types::Optics,
}

/// What the camera says about a frame. What it does not say stays out of
/// the file's header.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sensor {
    /// Actual bin, mode and binned sensor window, when known.
    pub readout: Option<capture_types::Readout>,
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

impl Sensor {
    /// The first sample after shifting the CFA origin. Combined pixels lose
    /// their original Bayer pattern.
    pub fn bayer_at(pattern: &str, bin: u32, x: u32, y: u32) -> Option<&'static str> {
        let patterns = ["RGGB", "GRBG", "GBRG", "BGGR"];
        let index = patterns.iter().position(|&p| p == pattern)?;
        (bin == 1).then_some(patterns[index ^ (x as usize & 1) ^ ((y as usize & 1) << 1)])
    }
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

impl Frame {
    /// An initial plate scale in arcseconds per output pixel. Only use
    /// the readout reported for this exposure. A crop says nothing about binning.
    pub fn nominal_scale_arcsec(&self) -> Option<f64> {
        let pitch = self.sensor.pixel_um? * f64::from(self.sensor.readout?.bin);
        seiza_stars::hocus_focus_star_detection::pixel_scale_arcsec(
            self.metadata.optics.focal_length_mm?,
            pitch,
        )
        .filter(|scale| scale.is_finite() && *scale > 0.)
    }

    /// A 16-bit frame, row by row, `width` × `height`.
    pub fn new(
        width: usize,
        height: usize,
        pixels: Vec<u16>,
        shot: Shot,
    ) -> Result<Self, DeviceError> {
        Self::from_shared(width, height, pixels.into(), shot)
    }

    /// Accept a frame already read into shared storage without a second
    /// full-size allocation for the camera, reviewers and image writer.
    pub fn from_shared(
        width: usize,
        height: usize,
        pixels: Arc<[u16]>,
        shot: Shot,
    ) -> Result<Self, DeviceError> {
        if shot.sensor.readout.is_some_and(|r| {
            r.bin == 0 || r.region.width as usize != width || r.region.height as usize != height
        }) {
            return Err(DeviceError::Failed(
                "Camera returned a different frame size".into(),
            ));
        }
        if pixels.is_empty() || Some(pixels.len()) != width.checked_mul(height) {
            return Err(DeviceError::Failed(format!(
                "The frame has {} pixels where {width} × {height} were expected",
                pixels.len()
            )));
        }
        Ok(Self {
            width,
            height,
            pixels,
            metadata: Metadata::default(),
            summary: FrameSummary {
                backend: None,
                flat: None,
                panel_brightness: None,
                settings: shot
                    .sensor
                    .readout
                    .map(|r| capture_types::ExposureSettings {
                        gain: shot.sensor.gain.and_then(|n| i32::try_from(n).ok()),
                        offset: shot.sensor.offset.and_then(|n| i32::try_from(n).ok()),
                        bin: Some(r.bin),
                        readout_mode: Some(r.readout_mode),
                        region: Some(r.region),
                    }),
                plan_capture_id: None,
                plan_series: None,
                run_frame: None,
                guide_rms_arcsec: None,
                bayer: shot.sensor.bayer.map(str::to_owned),
                object: None,
                filter: None,
                capture_id: None,
                retry_save: None,
                mount_moved: false,
                guide_lost: false,
                sequence: shot.sequence,
                width: width as u32,
                height: height as u32,
                exposure_seconds: shot.seconds,
                started_at_ms: shot.started_at_ms,
                image_type: shot.image_type,
                file: None,
            },
            sensor: shot.sensor,
        })
    }
}

/// The most stars named one by one. The camera's state carries them each
/// time it changes, so a rich field's thousands would be too much.
const NAMED_STARS: usize = 100;
/// The fewest unsaturated stars worth leaving the saturated ones out for.
const ENOUGH_STARS: usize = 3;

/// Measures a 16-bit frame, row by row, `width` × `height`. `bayer` is a
/// colour sensor's filter pattern, as [`Sensor`] has it. A large frame
/// takes a second or two.
///
/// `defocused` also looks for stars far out of focus, rings and all. It
/// takes longer, and a galaxy may pass for one, so only focusing wants it.
pub fn measure(
    width: usize,
    height: usize,
    pixels: &[u16],
    bayer: Option<&str>,
    defocused: bool,
) -> Result<FrameStats, String> {
    measure_with_profile(
        width,
        height,
        pixels,
        bayer,
        defocused,
        StarProfile::Standard,
    )
}

/// Keep a single telescope class throughout the night and in offline replays.
pub fn measure_with_profile(
    width: usize,
    height: usize,
    pixels: &[u16],
    bayer: Option<&str>,
    defocused: bool,
    star_profile: StarProfile,
) -> Result<FrameStats, String> {
    if pixels.is_empty() || width.checked_mul(height) != Some(pixels.len()) {
        return Err(format!(
            "The frame could not be measured: it has {} pixels, not {width} × {height}",
            pixels.len()
        ));
    }
    let sum: u64 = pixels.iter().map(|&p| u64::from(p)).sum();
    // The filters over a colour sensor's pixels differ in brightness, which
    // would pass for structure.
    let luma = bayer
        .and_then(BayerPattern::parse)
        .map(|pattern| debayer_rgb16(pixels, width, height, pattern, 0, 0).to_luma_u16());
    let class =
        TelescopeClass::from_name(star_profile.as_str()).ok_or("Unknown Seiza star profile")?;
    let params = HocusFocusParams {
        defocus: defocused.then(DefocusOptions::default),
        ..HocusFocusParams::v4_for_telescope_class(class)
    };
    let full = params.saturation_threshold;
    let mut found =
        detect_stars_hocus_focus(luma.as_deref().unwrap_or(pixels), width, height, &params);
    let sound = |s: &HocusFocusStar| {
        [s.position.0, s.position.1, s.hfr, s.snr, s.flux]
            .iter()
            .all(|v| v.is_finite())
    };
    found.stars.retain(sound);
    if luma.is_some() {
        // one saturated colour is lost in the mean of three
        for star in &mut found.stars {
            star.saturated |= f64::from(peak(width, height, pixels, star)) >= full;
        }
    }
    found.stars.sort_by(|a, b| b.flux.total_cmp(&a.flux));
    let hfr = summarize(&found.stars);
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let field = field_map(&found.stars, width, height);
    let named = found.stars.iter().take(NAMED_STARS);
    Ok(FrameStats {
        field,
        star_profile,
        mean_adu: sum as f64 / pixels.len() as f64,
        max_adu: pixels.iter().copied().max().unwrap_or(0),
        background_adu: finite(found.background_mean),
        noise_adu: finite(found.noise_sigma),
        star_count: count(found.stars.len()),
        saturated_count: count(found.stars.iter().filter(|s| s.saturated).count()),
        hfr,
        stars: named
            .map(|s| StarSummary {
                x: hundredths(s.position.0),
                y: hundredths(s.position.1),
                hfr: hundredths(s.hfr),
                snr: hundredths(s.snr),
                saturated: s.saturated,
            })
            .collect(),
    })
}

/// Do this before limiting the overlay. The brightest stars alone can
/// miss an entire corner. Saturated HFR is unreliable even in sparse fields.
fn field_map(
    stars: &[HocusFocusStar],
    width: usize,
    height: usize,
) -> Option<Box<capture_types::FieldStats>> {
    use capture_types::{FieldCell, FieldStats};
    use seiza_stars::tilt::{TiltStar, analyze_cells, tilt_summary};
    let usable: Vec<_> = stars
        .iter()
        .filter(|star| !star.saturated && star.hfr > 0.)
        .map(|star| TiltStar {
            x: star.position.0,
            y: star.position.1,
            hfr: star.hfr,
            // Only HFR is used in the summary. No PSF fit is required.
            eccentricity: star.psf_model.as_ref().map_or(0., |psf| psf.eccentricity),
            theta: star.psf_model.as_ref().map(|psf| psf.major_axis_theta()),
        })
        .collect();
    if usable.is_empty() {
        return None;
    }
    let measured = analyze_cells(&usable, width, height);
    let cells = measured
        .iter()
        .map(|cell| FieldCell {
            stars: u32::try_from(cell.star_count).unwrap_or(u32::MAX),
            hfr: cell.median_hfr.map(hundredths),
        })
        .collect();
    let reliable: Vec<_> = measured
        .into_iter()
        .filter(|cell| cell.star_count >= ENOUGH_STARS)
        .collect();
    let summary = tilt_summary(&reliable);
    Some(Box::new(FieldStats {
        cells,
        minimum_stars: ENOUGH_STARS as u32,
        spread_percent: summary.tilt_percent.map(hundredths),
        curvature_percent: summary.curvature_percent.map(hundredths),
    }))
}

/// The brightest pixel within a star's half-flux radius.
fn peak(width: usize, height: usize, pixels: &[u16], star: &HocusFocusStar) -> u16 {
    let radius = star.hfr.max(1.0);
    let span = |center: f64, size: usize| {
        let first = (center - radius).floor().max(0.0) as usize;
        first.min(size)..((center + radius).ceil().max(0.0) as usize + 1).min(size)
    };
    let columns = span(star.position.0, width);
    span(star.position.1, height)
        .flat_map(|y| &pixels[y * width..][columns.clone()])
        .copied()
        .max()
        .unwrap_or(0)
}

/// The size of a frame's stars.
fn summarize(stars: &[HocusFocusStar]) -> Option<FrameHfr> {
    let open: Vec<f64> = stars
        .iter()
        .filter(|s| !s.saturated)
        .map(|s| s.hfr)
        .collect();
    let mut sizes = match open.len() {
        n if n >= ENOUGH_STARS => open,
        _ => stars.iter().map(|s| s.hfr).collect(),
    };
    let median = median(&mut sizes)?;
    let mut off: Vec<f64> = sizes.iter().map(|hfr| (hfr - median).abs()).collect();
    Some(FrameHfr {
        median,
        spread: 1.483 * self::median(&mut off)?,
        stars: u32::try_from(sizes.len()).unwrap_or(u32::MAX),
    })
}

fn median(values: &mut [f64]) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    let upper = values.get(middle)?;
    Some(match values.len() % 2 {
        1 => *upper,
        _ => (values[middle - 1] + upper) / 2.0,
    })
}

/// JSON has no other numbers.
fn finite(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

/// To the hundredth, which is as much as a star's values mean, and shorter
/// to send.
fn hundredths(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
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
        let summary = measure(64, 48, &frame.pixels, None, false).unwrap();
        assert_eq!(summary.mean_adu, 1000.0);
        assert_eq!(summary.max_adu, 1000);
        assert_eq!((summary.background_adu, summary.star_count), (1000.0, 0));
        assert_eq!((summary.hfr, summary.stars), (None, Vec::new()));
    }

    /// Stars of `sigma` pixels on a noisy sky, `peak` high.
    fn sky(stars: &[(f64, f64, f64)], sigma: f64) -> Vec<u16> {
        let mut seed = 1_u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(seed >> 16) / 65536.0 * 20.0
        };
        let mut pixels = Vec::new();
        for y in 0..240 {
            for x in 0..320 {
                let light = stars.iter().map(|&(cx, cy, peak)| {
                    let r2 = (f64::from(x) - cx).powi(2) + (f64::from(y) - cy).powi(2);
                    peak * (-r2 / (2.0 * sigma * sigma)).exp()
                });
                pixels.push((600.0 + light.sum::<f64>() + noise()).min(65535.0) as u16);
            }
        }
        pixels
    }

    #[test]
    fn optics_select_the_detector_and_do_not_just_label_the_result() {
        let pixels = sky(
            &[
                (150.25, 100.5, 20_000.0),
                (250., 60., 15_000.),
                (80., 180., 10_000.),
                (240., 190., 5_000.),
            ],
            2.,
        );
        let measured =
            |profile| measure_with_profile(320, 240, &pixels, None, false, profile).unwrap();
        let standard = measured(StarProfile::Standard);
        assert_eq!(standard, measure(320, 240, &pixels, None, false).unwrap());
        let wide = measured(StarProfile::WideField);
        let long = measured(StarProfile::LongFocal);
        assert_eq!(wide.star_count, 4);
        assert_eq!(long.star_count, 4);
        assert_ne!(wide.hfr, standard.hfr);
    }

    #[test]
    fn the_field_includes_faint_stars_outside_the_overlay() {
        // Fifteen by twelve stars. The soft bottom right is too faint
        // to contribute to the overlay.
        let (width, height) = (720, 576);
        let mut seed = 1_u32;
        let mut pixels = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let soft = x >= 480 && y >= 384;
                let sigma = if soft { 2.65 } else { 1.85 };
                let peak = if soft { 4000. } else { 20000. };
                let dx = (x % 48) as f64 - 24.3;
                let dy = (y % 48) as f64 - 24.2;
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = f64::from(seed >> 16) / 65536. * 20.;
                pixels.push(
                    (600. + noise + peak * (-(dx * dx + dy * dy) / (2. * sigma * sigma)).exp())
                        as u16,
                );
            }
        }
        let stats = measure(width, height, &pixels, None, false).unwrap();
        assert_eq!(stats.stars.len(), NAMED_STARS);
        assert!(
            stats
                .stars
                .iter()
                .all(|star| star.x < 480. || star.y < 384.)
        );
        let field = stats.field.as_ref().unwrap();
        assert_eq!(field.cells.len(), 9);
        assert_eq!(
            field.cells.iter().map(|c| c.stars).sum::<u32>(),
            stats.star_count
        );
        assert!(field.cells[8].stars >= 15, "{field:?}");
        assert!(field.cells[8].hfr.unwrap() > field.cells[0].hfr.unwrap() * 1.25);
        assert!(field.spread_percent.unwrap() > 25.);
        assert!(field.curvature_percent.unwrap() > 5.);
    }

    #[test]
    fn stars_have_their_place_and_size() {
        // the brightest is saturated, and larger for it
        let stars = [
            (60.0, 60.0, 3e5),
            (150.25, 100.5, 20_000.0),
            (250.0, 60.0, 15_000.0),
            (80.0, 180.0, 10_000.0),
            (240.0, 190.0, 5_000.0),
        ];
        let stats = measure(320, 240, &sky(&stars, 2.0), None, false).unwrap();
        assert_eq!((stats.star_count, stats.saturated_count), (5, 1));
        assert_eq!(stats.stars.len(), 5);
        let field = stats.field.as_ref().unwrap();
        assert_eq!(field.cells[0].stars, 0);
        assert!(field.cells[0].hfr.is_none());
        assert_eq!(field.cells.iter().map(|cell| cell.stars).sum::<u32>(), 4);
        assert!(field.spread_percent.is_none() && field.curvature_percent.is_none());
        assert!((stats.background_adu - 610.0).abs() < 3.0, "{stats:?}");
        assert!(stats.noise_adu > 3.0 && stats.noise_adu < 9.0, "{stats:?}");
        for (found, &(x, y, peak)) in stats.stars.iter().zip(&stars) {
            assert!((found.x - x).abs() < 0.1 && (found.y - y).abs() < 0.1);
            assert_eq!(found.saturated, peak > 1e5);
        }
        // Hocus Focus's is the mean distance of the light, σ√(π/2)
        let hfr = stats.hfr.unwrap();
        assert_eq!(hfr.stars, 4);
        assert!((hfr.median - 2.5).abs() < 0.2, "{hfr:?}");
        assert!(hfr.spread < 0.2, "{hfr:?}");
        assert!(stats.stars[0].hfr > hfr.median * 1.2, "{stats:?}");

        // too few are left without it
        let two = measure(320, 240, &sky(&stars[..2], 2.0), None, false).unwrap();
        assert_eq!(two.hfr.unwrap().stars, 2);
    }

    #[test]
    fn a_colour_frame_is_measured_as_a_plain_one() {
        let stars = [
            (60.0, 60.0, 3e5),
            (150.0, 100.0, 20_000.0),
            (250.0, 60.0, 15_000.0),
            (80.0, 180.0, 10_000.0),
        ];
        // half the light through red, a quarter through blue
        let mut pixels = sky(&stars, 2.5);
        for (i, p) in pixels.iter_mut().enumerate() {
            *p = match (i / 320 % 2, i % 320 % 2) {
                (0, 0) => *p / 2,
                (1, 1) => *p / 4,
                _ => *p,
            };
        }
        let stats = measure(320, 240, &pixels, Some("RGGB"), false).unwrap();
        assert_eq!((stats.star_count, stats.saturated_count), (4, 1));
        let hfr = stats.hfr.unwrap().median;
        assert!((hfr - 3.1).abs() < 0.4, "{hfr}");
    }

    #[test]
    fn a_strange_frame_is_no_harm() {
        for (width, height) in [(1, 1), (2, 1), (1, 40), (7, 5), (33, 3)] {
            for bayer in [None, Some("RGGB"), Some("nonsense")] {
                let dark = vec![0; width * height];
                let stats = measure(width, height, &dark, bayer, false).unwrap();
                assert_eq!(stats.star_count, 0);
                let white = vec![u16::MAX; width * height];
                measure(width, height, &white, bayer, true).unwrap();
            }
        }
        assert!(measure(3, 3, &[0; 8], None, false).is_err());
        assert!(measure(0, 0, &[], None, false).is_err());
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
