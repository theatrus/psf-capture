//! A frame's FITS header, in the keywords N.I.N.A. writes, so PSF Guard's
//! importer and other tools read it unchanged.
//!
//! A value nobody reported is left out. So is one that changed while the
//! shutter was open, such as the filter: a header that guesses is worse
//! than one that is silent.

use capture_astro::j2000;
use capture_device::images::Exposure;
use capture_types::{
    Connection, DeviceState, DeviceSummary, FilterWheelState, FocuserState, ImageType, MountState,
    PierSide, PositionState,
};
use chrono::{DateTime, Local, SecondsFormat, TimeDelta, Utc};
use seiza_fits::{HeaderValue, ImagePart, ImageSamples, WriteHeaderCard, write_images_to};

/// The longest text one card holds, with room for its quotes.
const TEXT: usize = 60;

pub fn image_type(image_type: ImageType) -> &'static str {
    match image_type {
        ImageType::Light => "LIGHT",
        ImageType::Focus => "FOCUS",
        ImageType::Dark => "DARK",
        ImageType::Flat => "FLAT",
        ImageType::Bias => "BIAS",
        ImageType::Guide => "GUIDE",
    }
}

pub fn started(exposure: &Exposure) -> DateTime<Utc> {
    time(exposure.frame.summary.started_at_ms)
}

/// A time in milliseconds since the Unix epoch.
pub fn time(ms: u64) -> DateTime<Utc> {
    let ms = i64::try_from(ms).unwrap_or_default();
    DateTime::from_timestamp_millis(ms).unwrap_or_default()
}

/// The state of each device in the light path that was at rest, and read,
/// both when the exposure started and when it ended.
fn steady<'a, T: 'a>(
    exposure: &Exposure<'a>,
    pick: impl Fn(&'a DeviceState) -> Option<T>,
) -> Option<(&'a DeviceSummary, T, T)> {
    let read = |device: &'a DeviceSummary| {
        let answers = device.connection == Connection::Connected && device.running.is_none();
        device.state.as_ref().filter(|_| answers).and_then(&pick)
    };
    exposure
        .before
        .iter()
        .zip(exposure.after)
        .find_map(|(before, after)| Some((before, read(before)?, read(after)?)))
}

/// The filter the whole exposure went through, and its wheel.
pub fn filter<'a>(exposure: &Exposure<'a>) -> Option<(&'a str, &'a str)> {
    let named = |s: &'a FilterWheelState| {
        let slot = usize::try_from(s.current.filter(|_| !s.moving)?).ok()?;
        s.slots.get(slot).map(String::as_str)
    };
    let (wheel, before, after) = steady(exposure, |s| match s {
        DeviceState::FilterWheel(s) => named(s),
        _ => None,
    })?;
    (before == after).then_some((before, wheel.name.as_str()))
}

/// Text as FITS allows it: printable ASCII, and short enough for a card.
pub(super) fn text(value: &str) -> String {
    let ascii = value.chars().map(|c| match c {
        'α' => 'a',
        'β' => 'b',
        ' '..='~' => c,
        _ => '?',
    });
    ascii.take(TEXT).collect()
}

struct Cards(Vec<WriteHeaderCard>);

impl Cards {
    fn add(&mut self, keyword: &str, value: HeaderValue, comment: &str) {
        let card = WriteHeaderCard::new(keyword, value).with_comment(comment);
        // the writer refuses a whole file for one bad card, and the frame
        // matters more
        let alone = ImagePart {
            name: None,
            width: 1,
            height: 1,
            samples: ImageSamples::U16 {
                samples: &[0],
                planes: 1,
            },
            headers: std::slice::from_ref(&card),
        };
        match write_images_to(std::io::sink(), &[alone]) {
            Ok(()) => self.0.push(card),
            Err(e) => tracing::warn!(keyword, error = %e, "left out of a frame's header"),
        }
    }

    fn text(&mut self, keyword: &str, value: &str) {
        if !value.is_empty() {
            self.add(keyword, HeaderValue::String(text(value)), "");
        }
    }

    fn float(&mut self, keyword: &str, value: Option<f64>, comment: &str) {
        if let Some(value) = value.filter(|v| v.is_finite()) {
            self.add(keyword, HeaderValue::Float(value), comment);
        }
    }

    fn integer(&mut self, keyword: &str, value: Option<i64>, comment: &str) {
        if let Some(value) = value {
            self.add(keyword, HeaderValue::Integer(value), comment);
        }
    }
}

pub fn cards(exposure: &Exposure) -> Vec<WriteHeaderCard> {
    let mut cards = Cards(Vec::new());
    let (summary, sensor) = (&exposure.frame.summary, &exposure.frame.sensor);
    let seconds = summary.exposure_seconds;

    cards.text("IMAGETYP", image_type(summary.image_type));
    provenance(exposure, &mut cards);
    // PSF Guard finds a frame's target by it
    cards.text("OBJECT", exposure.object.unwrap_or_default());
    cards.float("EXPOSURE", Some(seconds), "[s] Exposure duration");
    cards.float("EXPTIME", Some(seconds), "[s] Exposure duration");
    let start = started(exposure);
    let utc = |at: DateTime<Utc>| {
        at.to_rfc3339_opts(SecondsFormat::Millis, true)
            .trim_end_matches('Z')
            .to_owned()
    };
    cards.text("TIMESYS", "UTC");
    cards.text("DATE-OBS", &utc(start));
    let half = TimeDelta::try_milliseconds((seconds * 500.0) as i64).unwrap_or_default();
    cards.text("DATE-AVG", &utc(start + half));
    let local = start.with_timezone(&Local);
    cards.text(
        "DATE-LOC",
        &local.format("%Y-%m-%dT%H:%M:%S%.3f").to_string(),
    );

    cards.text("INSTRUME", &sensor.model);
    cards.text("CAMERAID", &exposure.camera.0);
    let bin = sensor.readout.map_or(1, |r| r.bin);
    cards.integer("XBINNING", Some(i64::from(bin)), "");
    cards.integer("YBINNING", Some(i64::from(bin)), "");
    if let Some(r) = sensor.readout {
        cards.integer("READMODE", Some(i64::from(r.readout_mode)), "Readout mode");
        cards.integer(
            "XORGSUBF",
            Some(i64::from(r.region.x) * i64::from(bin)),
            "Sensor X origin, unbinned",
        );
        cards.integer(
            "YORGSUBF",
            Some(i64::from(r.region.y) * i64::from(bin)),
            "Sensor Y origin, unbinned",
        );
    }
    cards.integer("GAIN", sensor.gain, "Sensor gain");
    cards.integer("OFFSET", sensor.offset, "Sensor gain offset");
    cards.float(
        "XPIXSZ",
        sensor.pixel_um.map(|v| v * f64::from(bin)),
        "[um] Pixel X axis size",
    );
    cards.float(
        "YPIXSZ",
        sensor.pixel_um.map(|v| v * f64::from(bin)),
        "[um] Pixel Y axis size",
    );
    cards.float("SET-TEMP", sensor.target_c, "[degC] CCD setpoint");
    cards.float("CCD-TEMP", sensor.temperature_c, "[degC] CCD temperature");
    cards.text("ROWORDER", "TOP-DOWN");
    if let Some(bayer) = sensor.bayer {
        cards.text("BAYERPAT", bayer);
        cards.integer("XBAYROFF", Some(0), "");
        cards.integer("YBAYROFF", Some(0), "");
    }

    if let Some((filter, wheel)) = filter(exposure) {
        cards.text("FWHEEL", wheel);
        cards.text("FILTER", filter);
    }
    focuser(exposure, &mut cards);
    cards.integer(
        "FLATLVL",
        summary.panel_brightness.map(i64::from),
        "Panel brightness, driver units",
    );
    if let Some(flat) = summary.flat {
        cards.text(
            "FLATSRC",
            match flat.source {
                capture_types::FlatSource::Panel => "Panel",
                capture_types::FlatSource::Twilight => "Twilight",
            },
        );
        cards.integer(
            "FLATTGT",
            Some(i64::from(flat.target_adu)),
            "[ADU] Target level",
        );
        cards.integer(
            "FLATMED",
            Some(i64::from(flat.median_adu)),
            "[ADU] Median signal",
        );
        cards.float("FLATCLIP", Some(flat.clipped_percent), "[%] Clipped pixels");
        cards.float("ROTMECH", flat.rotation, "[deg] Mechanical angle");
    }
    if summary.guide_lost {
        cards.text("GUIDELOS", "Lost");
    }
    if exposure.frame.summary.mount_moved {
        cards.text("MOUNTMOV", "Moved");
    } else {
        mount(exposure, &mut cards);
    }
    cards.text(
        "SWCREATE",
        concat!("PSF Capture ", env!("CARGO_PKG_VERSION")),
    );
    cards.0
}

/// Write requested coordinates separately from the mount's measured
/// pointing. Round before splitting so the seconds never read 60.
fn sexagesimal(value: f64, hours: bool) -> String {
    let ticks = (value.abs() * 360000.).round() as u64;
    let sign = if hours {
        ""
    } else if value.is_sign_negative() {
        "-"
    } else {
        "+"
    };
    let whole = ticks / 360000;
    let whole = if hours { whole % 24 } else { whole };
    format!(
        "{sign}{whole:02} {:02} {:02}.{:02}",
        ticks / 6000 % 60,
        ticks / 100 % 60,
        ticks % 100
    )
}

fn provenance(exposure: &Exposure, cards: &mut Cards) {
    let frame = exposure.frame;
    let meta = &frame.metadata;
    let positive = |value: Option<f64>| value.filter(|v| v.is_finite() && *v > 0.);
    if let Some((lat, lon)) = meta.site
        && (-90.0..=90.).contains(&lat)
        && (-180.0..=180.).contains(&lon)
    {
        cards.float("SITELAT", Some(lat), "[deg] Geographic latitude");
        cards.float("SITELONG", Some(lon), "[deg] East longitude");
    }
    let optics = &meta.optics;
    cards.text("PSFSTAR", optics.star_profile.unwrap_or_default().as_str());
    if let Some(name) = &optics.telescope {
        cards.text("TELESCOP", name);
    }
    let length = positive(optics.focal_length_mm);
    let diameter = positive(optics.aperture_mm);
    cards.float("FOCALLEN", length, "[mm] Effective focal length");
    cards.float("APTDIA", diameter, "[mm] Aperture diameter");
    if let Some((f, d)) = length.zip(diameter) {
        cards.float("FOCRATIO", Some(f / d), "Focal ratio");
    }
    if let Some(id) = &meta.calibration_id {
        cards.text("PGCALID", id);
    }
    if let Some((filter_name, _)) = filter(exposure) {
        cards.float(
            "PGBAND",
            positive(optics.bandpass_nm.get(filter_name).copied()),
            "[nm] Filter bandpass",
        );
    }
    if frame.summary.image_type != ImageType::Light {
        return;
    }
    if let Some((ra, dec)) = meta.target
        && ra.is_finite()
        && (-90.0..=90.0).contains(&dec)
    {
        cards.text("OBJCTRA", &sexagesimal(ra.rem_euclid(360.) / 15., true));
        cards.text("OBJCTDEC", &sexagesimal(dec, false));
    }
    if let Some((wanted, measured)) = meta.sky_angles {
        cards.float(
            "PSFREQPA",
            Some(wanted),
            "[deg] Requested sky position angle",
        );
        cards.float("PSFSOLPA", Some(measured), "[deg] Last centering solve PA");
    }
    if let Some((_, before, after)) = steady(exposure, |s| match s {
        DeviceState::Rotator(m) if !m.moving => Some(m.degrees),
        _ => None,
    }) && before == after
    {
        cards.float("ROTMECH", Some(after), "[deg] Mechanical angle");
    }
    if let Some(id) = &meta.plan_capture_id {
        cards.text("PGCAPID", id);
    }
    cards.float(
        "PGGRMS",
        frame.summary.guide_rms_arcsec.filter(|v| *v >= 0.),
        "[arcsec] Total guiding RMS during exposure",
    );
    cards.float(
        "PGHFR",
        positive(meta.hfr_pixels),
        "[px] Half-flux radius of this frame",
    );
}

fn focuser(exposure: &Exposure, cards: &mut Cards) {
    let focuser = |s: &FocuserState| (!s.moving).then_some((s.position, s.temperature_c));
    let Some((device, before, after)) = steady(exposure, |s| match s {
        DeviceState::Focuser(s) => focuser(s),
        _ => None,
    }) else {
        return;
    };
    cards.text("FOCNAME", &device.name);
    if before.0 == after.0 {
        let position = Some(i64::from(before.0));
        cards.integer("FOCPOS", position, "[step] Focuser position");
        cards.integer("FOCUSPOS", position, "[step] Focuser position");
    }
    cards.float("FOCTEMP", before.1, "[degC] Focuser temperature");
    cards.float("FOCUSTEM", before.1, "[degC] Focuser temperature");
}

/// Where the mount pointed as the exposure started, in J2000 degrees, and
/// its state then. None if it did not know, then or at the end.
pub fn pointing<'a>(exposure: &Exposure<'a>) -> Option<((f64, f64), &'a MountState)> {
    pointed(exposure, |m| m.position_state != PositionState::Unknown)
}

/// Where the mount said it pointed, whether or not it knew.
pub fn reported(exposure: &Exposure) -> Option<(f64, f64)> {
    pointed(exposure, |_| true).map(|(at, _)| at)
}

fn pointed<'a>(
    exposure: &Exposure<'a>,
    counts: impl Fn(&MountState) -> bool,
) -> Option<((f64, f64), &'a MountState)> {
    if exposure.frame.summary.mount_moved {
        return None;
    }
    let (_, mount, _) = steady(exposure, |s| match s {
        DeviceState::Mount(s) if !s.slewing && counts(s) => Some(s),
        _ => None,
    })?;
    let at = exposure.frame.summary.started_at_ms;
    Some((j2000(mount.ra_hours, mount.dec_degrees, at), mount))
}

fn mount(exposure: &Exposure, cards: &mut Cards) {
    let Some(((ra, dec), mount)) = pointing(exposure) else {
        return;
    };
    cards.float("RA", Some(ra), "[deg] RA of telescope");
    cards.float("DEC", Some(dec), "[deg] Declination of telescope");
    cards.float("EQUINOX", Some(2000.0), "Equinox of RA and DEC");
    match mount.pier_side {
        Some(PierSide::East) => cards.text("PIERSIDE", "East"),
        Some(PierSide::West) => cards.text("PIERSIDE", "West"),
        None => {}
    }
}
