//! IERS Bulletin A, as published in USNO finals2000A.daily. UTC is
//! still the clock for equipment, journal entries and exposure timing.
//! Only the astronomical calculations here use UT1 and pole motion.
//!
//! <https://maia.usno.navy.mil/ser7/readme.finals2000A>
use anyhow::{Context, Result, ensure};
use capture_types::{EarthQuality, EarthReport, EarthSample};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::OnceLock;

pub const FILE: &str = "finals2000A.daily";
pub const URL: &str = "https://maia.usno.navy.mil/ser7/finals2000A.daily";
pub const LIMIT: usize = 128 * 1024;
const DAY: u64 = 86_400_000;
const MJD_EPOCH: u64 = 40587;
static ACTIVE: OnceLock<Source> = OnceLock::new();

#[derive(Debug)]
struct Row {
    at_ms: u64,
    day: i32,
    predicted: bool,
    value: EarthSample,
}

fn row(text: &str) -> Result<Row> {
    ensure!(
        text.is_ascii() && (78..=200).contains(&text.len()),
        "Expected a fixed-width daily record"
    );
    let mjd: u64 = text[7..15]
        .trim()
        .strip_suffix(".00")
        .context("Expected midnight UTC")?
        .parse()?;
    ensure!((41_683..=88_068).contains(&mjd), "Invalid date");
    let year: i32 = text[..2].trim().parse()?;
    let year = year + if mjd >= 51_544 { 2000 } else { 1900 };
    let month: i32 = text[2..4].trim().parse()?;
    let day: i32 = text[4..6].trim().parse()?;
    let (_, date) = sofars::cal::cal2jd(year, month, day)
        .map_err(|_| anyhow::anyhow!("Invalid calendar date"))?;
    ensure!(date == mjd as f64, "The day and MJD disagree");
    let predicted = |flag| match flag {
        b'I' => Ok(false),
        b'P' => Ok(true),
        _ => anyhow::bail!("Missing IERS measurement or prediction flag"),
    };
    let poles = predicted(text.as_bytes()[16])?;
    let rotation = predicted(text.as_bytes()[57])?;
    let field = |s: &str, min: f64, max: f64| -> Result<f64> {
        let field = s.trim();
        ensure!(
            field
                .bytes()
                .all(|b| b.is_ascii_digit() || b".-+".contains(&b)),
            "Invalid value"
        );
        let v: f64 = field.parse()?;
        ensure!((min..=max).contains(&v), "Value outside range");
        Ok(v)
    };
    let value = EarthSample {
        x_arcsec: field(&text[18..27], -1., 1.)?,
        y_arcsec: field(&text[37..46], -1., 1.)?,
        dut1_seconds: field(&text[58..68], -1., 1.)?,
    };
    for error in [&text[27..36], &text[46..55], &text[68..78]] {
        field(error, 0., 1.)?;
    }
    Ok(Row {
        at_ms: (mjd - MJD_EPOCH) * DAY,
        day,
        predicted: poles || rotation,
        value,
    })
}

#[derive(Debug)]
pub struct Bulletin {
    rows: Vec<Row>,
    digest: String,
    measured: u64,
}

impl Bulletin {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= LIMIT, "Use finals2000A.daily");
        let mut rows: Vec<Row> = Vec::new();
        for (i, text) in std::str::from_utf8(bytes)?.lines().enumerate() {
            let b = row(text).with_context(|| format!("Check daily record {}", i + 1))?;
            if let Some(a) = rows.last() {
                ensure!(b.at_ms == a.at_ms + DAY, "Missing or repeated UTC day");
                ensure!(!a.predicted || b.predicted, "Measurement after predictions");
                let delta = b.value.dut1_seconds - a.value.dut1_seconds;
                let leap = delta.round();
                ensure!(
                    (leap == 0. || (leap.abs() == 1. && b.day == 1))
                        && (delta - leap).abs() < 0.05
                        && (a.value.x_arcsec - b.value.x_arcsec).abs() < 0.1
                        && (a.value.y_arcsec - b.value.y_arcsec).abs() < 0.1,
                    "Inconsistent Earth orientation on record {}",
                    i + 1
                );
            }
            rows.push(b);
        }
        ensure!(rows.len() >= 2, "Need two consecutive days");
        let measured = rows
            .iter()
            .rev()
            .find(|r| !r.predicted)
            .context("No measured days")?
            .at_ms;
        Ok(Self {
            rows,
            digest: Sha256::digest(bytes)
                .iter()
                .fold(String::with_capacity(64), |mut out, b| {
                    write!(out, "{b:02x}").expect("write to string");
                    out
                }),
            measured,
        })
    }

    fn first(&self) -> u64 {
        self.rows[0].at_ms
    }
    fn last(&self) -> u64 {
        self.rows[self.rows.len() - 1].at_ms
    }

    fn at(&self, ms: u64) -> Option<(EarthQuality, EarthSample)> {
        if !(self.first()..=self.last()).contains(&ms) {
            return None;
        }
        let index = ((ms - self.first()) / DAY) as usize;
        let a = &self.rows[index];
        let quality = if ms <= self.measured {
            EarthQuality::Measured
        } else {
            EarthQuality::Predicted
        };
        if ms == a.at_ms {
            return Some((quality, a.value));
        }
        let b = self.rows[index + 1].value;
        let t = (ms - a.at_ms) as f64 / DAY as f64;
        let a = a.value;
        // UTC can jump at midnight. Interpolate the continuous component
        // only. The new whole second belongs to the next UTC date.
        let delta = b.dut1_seconds - a.dut1_seconds;
        Some((
            quality,
            EarthSample {
                dut1_seconds: a.dut1_seconds + t * (delta - delta.round()),
                x_arcsec: a.x_arcsec + t * (b.x_arcsec - a.x_arcsec),
                y_arcsec: a.y_arcsec + t * (b.y_arcsec - a.y_arcsec),
            },
        ))
    }

    pub fn report(&self, at_ms: u64) -> EarthReport {
        let result = self.at(at_ms);
        EarthReport {
            at_ms,
            quality: result.map_or(EarthQuality::Outside, |s| s.0),
            sample: result.map(|s| s.1),
            first_ms: Some(self.first()),
            last_ms: Some(self.last()),
            measured_ms: Some(self.measured),
            sha256: Some(self.digest.clone()),
        }
    }
}

enum Source {
    Empty,
    Invalid,
    Bulletin(Bulletin),
}

pub fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    ensure!(file.metadata()?.is_file(), "Expected a data file");
    let mut data = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut data)?;
    ensure!(data.len() <= LIMIT, "Use finals2000A.daily");
    Ok(data)
}

fn read(folder: &Path) -> Result<Option<Bulletin>> {
    let path = folder.join(FILE);
    if !path.try_exists()? {
        return Ok(None);
    }
    Bulletin::parse(&read_bytes(&path)?).map(Some)
}

/// Load once before any device opens. No network, no file creation, no
/// mid-run change of reference even if the next bulletin is installed.
pub fn activate(folder: &Path) -> Result<()> {
    let source = read(folder);
    let (active, status) = match source {
        Ok(Some(b)) => (Source::Bulletin(b), Ok(())),
        Ok(None) => (Source::Empty, Ok(())),
        Err(e) => (Source::Invalid, Err(e)),
    };
    ensure!(ACTIVE.set(active).is_ok(), "Earth data already loaded");
    status
}

pub fn report(at_ms: u64) -> EarthReport {
    let quality = match ACTIVE.get() {
        Some(Source::Bulletin(b)) => return b.report(at_ms),
        Some(Source::Invalid) => EarthQuality::Invalid,
        _ => EarthQuality::Missing,
    };
    EarthReport {
        at_ms,
        quality,
        sample: None,
        first_ms: None,
        last_ms: None,
        measured_ms: None,
        sha256: None,
    }
}

pub(crate) fn sample(at_ms: u64) -> Option<EarthSample> {
    let Source::Bulletin(table) = ACTIVE.get()? else {
        return None;
    };
    table.at(at_ms).map(|s| s.1)
}

/// Keep a known-good bulletin on a failed download, incomplete update
/// or regression to older predictions.
pub fn install(folder: &Path, bytes: &[u8], now: u64) -> Result<EarthReport> {
    let next = Bulletin::parse(bytes)?;
    ensure!(
        next.at(now).is_some() && next.last() > now,
        "No coverage for the rig clock"
    );
    ensure!(next.measured <= now, "Check computer clock");
    let _lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(folder.join("earth.lock"))?;
    _lock
        .try_lock()
        .context("Another Earth data update is running")?;
    let path = folder.join(FILE);
    if let Ok(metadata) = path.symlink_metadata() {
        ensure!(metadata.is_file(), "Check the Earth data path");
        let old = read_bytes(&path)?;
        if let Ok(current) = Bulletin::parse(&old) {
            ensure!(
                next.measured >= current.measured && next.last() >= current.last(),
                "The installed bulletin is newer"
            );
            if current.digest == next.digest {
                return Ok(current.report(now));
            }
        }
    }
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    File::open(folder)?.sync_all()?;
    Ok(next.report(now))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Inputs from USNO finals2000A.daily, 2026-12-29 through 31. Only
    // Bulletin A polar motion and rotation fields are used.
    const A: &str =
        "261229 61403.00 I  0.073115 0.000041  0.359439 0.000041  I-0.1209200 0.0000193";
    const B: &str =
        "261230 61404.00 P  0.072761 0.000603  0.361137 0.000413  P-0.1226282 0.0000307";
    const C: &str =
        "261231 61405.00 P  0.072334 0.000895  0.362886 0.000681  P-0.1242515 0.0000381";
    const TODAY: u64 = (61_404 - MJD_EPOCH) * DAY;

    #[test]
    fn apparent_field_and_pole_motion_match_erfa() {
        let table = Bulletin::parse(format!("{A}\r\n{B}\r\n{C}\r\n").as_bytes()).unwrap();
        let now = TODAY + DAY / 2;
        let (quality, data) = table.at(now).unwrap();
        assert_eq!(quality, EarthQuality::Predicted);
        assert!((data.dut1_seconds + 0.12343985).abs() < 1e-10);
        assert!((data.x_arcsec - 0.0725475).abs() < 1e-10);
        assert!((data.y_arcsec - 0.3620115).abs() < 1e-10);
        // Independent ERFA gst06a + apio / atioq reference. Input
        // apparent RA plus eo06a, no refraction or diurnal aberration.
        let gst = crate::greenwich(now, data.dut1_seconds).to_degrees();
        assert!((gst - 278.9458492787991).abs() < 1e-8, "{gst}");
        for (ra, az, alt) in [
            (5.5, 263.0319596079546, -0.1780332065639243),
            (9.0, 226.56343309759563, 40.110629447443515),
            (12., 162.529983425593, 50.56643387304313),
        ] {
            let (x, y) = crate::geometric((32., -110.), ra, -6., now, Some(data));
            assert!((x - az).abs() < 1e-8 && (y - alt).abs() < 1e-8, "{x}, {y}");
        }
        assert_eq!(table.at(TODAY - DAY).unwrap().0, EarthQuality::Measured);
        assert_eq!(
            table.at(TODAY - DAY + 1).unwrap().0,
            EarthQuality::Predicted
        );
        assert_eq!(table.report(TODAY - DAY - 1).quality, EarthQuality::Outside);
        assert_eq!(
            table.report(TODAY + DAY).sample.unwrap().dut1_seconds,
            -0.1242515
        );
        assert!(table.at(TODAY + DAY + 1).is_none());
    }

    #[test]
    fn leap_at_midnight_is_not_spread_across_the_previous_day() {
        // Synthetic DUT1 step at the end of 2016.
        let left = A
            .replace("261229 61403", "161231 57753")
            .replace("-0.1209200", "-0.4000000");
        let right = B
            .replace("261230 61404", "17 1 1 57754")
            .replace("-0.1226282", " 0.5980000");
        let table = Bulletin::parse(format!("{left}\n{right}").as_bytes()).unwrap();
        let when = table.first() + DAY / 2;
        assert!((table.at(when).unwrap().1.dut1_seconds + 0.401).abs() < 1e-9);
        assert_eq!(table.at(when + DAY / 2).unwrap().1.dut1_seconds, 0.598);
    }

    #[test]
    fn invalid_or_older_updates_leave_the_installed_copy_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let good = format!("{A}\n{B}\n{C}");
        let report = install(root, good.as_bytes(), TODAY - 1).unwrap();
        assert_eq!(report.sha256.as_deref().unwrap().len(), 64);
        for bad in [
            format!("{A}\n{B}"),
            format!("{A}\n{C}"),
            format!("{A}\n{A}"),
            good.replace("61404", "61405"),
            good.replace("I-", "X-"),
            good.replace("P-", "P+"),
            good.replace("0.361137", "9.361137"),
            good.replace("0.073115", "       +"),
            good.replace(" P ", " 雪 "),
            good.replace("0.072761", "0.872761"),
            "<html>wait</html>".into(),
        ] {
            assert!(install(root, bad.as_bytes(), TODAY - 1).is_err(), "{bad}");
            assert_eq!(read(root).unwrap().unwrap().report(TODAY - 1), report);
        }
        assert!(install(root, good.as_bytes(), TODAY + DAY + 1).is_err());
        assert!(install(root, good.as_bytes(), TODAY - DAY - 1).is_err());
        let locked = File::open(root.join("earth.lock")).unwrap();
        locked.try_lock().unwrap();
        assert!(install(root, good.as_bytes(), TODAY).is_err());
    }
}
