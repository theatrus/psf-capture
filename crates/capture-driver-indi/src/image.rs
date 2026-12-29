//! Decode INDI FITS with Seiza. Keep integer ADUs. The camera owner expects
//! top-down rows and the CFA pattern at the top left of the delivered window.
use crate::{Result, link::failed};
use capture_device::{Frame, Sensor, Shot};
use seiza_fits::{FitsImage, Pixels, RowOrder};

pub fn decode(bytes: &[u8], mut shot: Shot) -> Result<Frame> {
    let image = FitsImage::from_bytes(bytes).map_err(failed)?;
    let read = shot
        .sensor
        .readout
        .ok_or_else(|| failed("Missing camera readout"))?;
    let (w, h) = (image.width, image.height);
    if image.planes != 1
        || w != read.region.width as usize
        || h != read.region.height as usize
        || ["XBINNING", "YBINNING"].iter().any(|k| {
            image
                .header_f64(k)
                .is_some_and(|bin| bin != f64::from(read.bin))
        })
    {
        return Err(failed("FITS geometry differs from the requested window"));
    }
    if image.header("BLANK").is_some() {
        return Err(failed("Check FITS blank pixels"));
    }
    let physical = |key: &str| image.header_f64(key).filter(|v| v.is_finite());
    if let Some(actual) = physical("EXPTIME") {
        if actual < 0. || (actual - shot.seconds).abs() > (shot.seconds * 0.01).max(0.005) {
            return Err(failed("FITS exposure differs from the requested duration"));
        }
        shot.seconds = actual;
    }
    let sensor = &mut shot.sensor;
    sensor.temperature_c = physical("CCD-TEMP").or(sensor.temperature_c);
    sensor.pixel_um = sensor.pixel_um.or_else(|| {
        physical("XPIXSZ")
            .filter(|v| *v > 0.)
            .map(|v| v / f64::from(read.bin))
    });
    if let Some(pattern) = image.bayer_pattern() {
        let offset = |key: &str| physical(key).unwrap_or(0.).rem_euclid(2.) as u32;
        sensor.bayer = Sensor::bayer_at(
            pattern.as_str(),
            read.bin,
            offset("XBAYROFF"),
            offset("YBAYROFF"),
        );
    }
    let bottom = image.row_order() == Some(RowOrder::BottomUp);
    let unscaled = physical("BSCALE").unwrap_or(1.) == 1. && physical("BZERO").unwrap_or(0.) == 0.;
    let mut pixels = match image.pixels {
        Pixels::U16(pixels) => pixels,
        Pixels::U8(pixels) if unscaled => pixels.into_iter().map(u16::from).collect(),
        _ => return Err(failed("Select unsigned 8- or 16-bit FITS")),
    };
    if bottom {
        let (upper, lower) = pixels.split_at_mut((h / 2) * w);
        for (a, b) in upper.chunks_exact_mut(w).zip(lower.rchunks_exact_mut(w)) {
            a.swap_with_slice(b);
        }
    }
    Frame::new(w, h, pixels, shot)
}
