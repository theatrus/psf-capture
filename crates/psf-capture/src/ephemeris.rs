//! The only network path for moving targets. No user-supplied URL, API
//! commands, redirects, automatic retries or requests on name searches.
use crate::{Site, data_folder, site};
use anyhow::{Context, Result, ensure};
use capture_astro::ephemeris::{Body, Ephemeris, MAX_BYTES, MAX_HOURS, install};
use chrono::{DateTime, TimeDelta, Utc};
use std::path::PathBuf;
use std::time::Duration;

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Planet name, minor planet name or number, or comet designation.
    name: String,
    /// Use comet for 1P or C/2023 A3. Use designation for 1999 AN10.
    #[arg(long, value_enum, default_value = "name")]
    kind: Kind,
    /// Sent to NASA/JPL. Use north and east positive degrees.
    #[arg(long, value_name = "LAT,LON", value_parser = site, allow_hyphen_values = true)]
    site: Site,
    /// Site height in metres, also sent to NASA/JPL.
    #[arg(long, default_value_t = 0., allow_negative_numbers = true)]
    elevation_m: f64,
    /// First minute, in RFC 3339. Defaults to the current UTC minute.
    #[arg(long)]
    at: Option<DateTime<Utc>>,
    /// Hours to keep on hand, up to 48.
    #[arg(long, default_value_t = 24, value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_HOURS)))]
    hours: u32,
    /// The same data folder as the daemon.
    #[arg(long)]
    data_dir: Option<PathBuf>,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Kind {
    Name,
    Comet,
    Designation,
    Asteroid,
}

fn command(name: &str, kind: Kind) -> Result<String> {
    let name = name.trim();
    ensure!(
        !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" -./".contains(&b)),
        "Check the target name"
    );
    Ok(match kind {
        Kind::Name if name.bytes().any(|b| b.is_ascii_alphabetic()) => Body::planet(name)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{name};")),
        Kind::Name | Kind::Asteroid => format!("{name};"),
        Kind::Designation => format!("DES={name};"),
        Kind::Comet => format!("DES={name};CAP;NOFRAG"),
    })
}

fn request(args: &Args, start: DateTime<Utc>, stop: DateTime<Utc>) -> Result<reqwest::Url> {
    let mut url = reqwest::Url::parse("https://ssd.jpl.nasa.gov/api/horizons.api?format=json")?;
    ensure!(
        (-600.0..=10_000.).contains(&args.elevation_m),
        "Check the site height"
    );
    let site = format!(
        "{},{},{}",
        args.site.longitude,
        args.site.latitude,
        args.elevation_m / 1000.
    );
    let date = |t: DateTime<Utc>| t.format("%Y-%m-%d %H:%M").to_string();
    for (name, value) in [
        ("COMMAND", command(&args.name, args.kind)?.as_str()),
        ("OBJ_DATA", "NO"),
        ("MAKE_EPHEM", "YES"),
        ("EPHEM_TYPE", "OBSERVER"),
        ("CENTER", "coord@399"),
        ("COORD_TYPE", "GEODETIC"),
        ("SITE_COORD", &site),
        ("START_TIME", &date(start)),
        ("STOP_TIME", &date(stop)),
        ("STEP_SIZE", "1m"),
        ("QUANTITIES", "1,2"),
        ("TIME_TYPE", "UT"),
        ("CAL_FORMAT", "JD"),
        ("TIME_DIGITS", "SECONDS"),
        ("ANG_FORMAT", "DEG"),
        ("REF_SYSTEM", "ICRF"),
        ("CSV_FORMAT", "YES"),
        ("EXTRA_PREC", "YES"),
    ] {
        url.query_pairs_mut()
            .append_pair(name, &format!("'{value}'"));
    }
    Ok(url)
}

async fn download(url: reqwest::Url) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("PSF-Capture/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(45))
        .build()?;
    let mut reply = client
        .get(url)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("Cannot reach NASA/JPL Horizons")?;
    ensure!(
        reply.status().is_success(),
        "Horizons returned {}. Try later",
        reply.status()
    );
    let mut bytes = Vec::new();
    while let Some(part) = reply.chunk().await.map_err(reqwest::Error::without_url)? {
        ensure!(
            bytes.len() + part.len() <= MAX_BYTES,
            "Horizons reply too large"
        );
        bytes.extend_from_slice(&part);
    }
    Ok(bytes)
}

pub(crate) async fn fetch(args: Args) -> Result<()> {
    let minute = args.at.unwrap_or_else(Utc::now).timestamp().div_euclid(60) * 60;
    let start = DateTime::from_timestamp(minute, 0).context("Check the start time")?;
    let stop = start
        .checked_add_signed(TimeDelta::hours(args.hours.into()))
        .context("Check the end time")?;
    ensure!(
        minute >= 1_483_228_800 && stop.timestamp() < 4_102_444_800,
        "Choose a date from 2017 to 2099"
    );
    let url = request(&args, start, stop)?;
    let folder = data_folder(args.data_dir)?.join("ephemerides");
    std::fs::create_dir_all(&folder)?;
    let lock = std::fs::File::create(folder.join(".fetch"))?;
    lock.try_lock()
        .context("A Horizons request is already running")?;
    let bytes = download(url).await?;
    let table = Ephemeris::parse(&bytes)?;
    ensure!(
        table.for_site((args.site.latitude, args.site.longitude))
            && (table.elevation_m() - args.elevation_m).abs() < 0.1
            && table.start() == start.timestamp_millis() as u64
            && table.end() == stop.timestamp_millis() as u64,
        "Horizons returned a different site or time window"
    );
    install(&folder, &bytes)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&table.target(table.start())?)?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_major_bodies_and_minor_planets_unambiguously() {
        assert_eq!(command("mars", Kind::Name).unwrap(), "499");
        assert_eq!(command("499", Kind::Name).unwrap(), "499;");
        assert_eq!(command("1", Kind::Asteroid).unwrap(), "1;");
        assert_eq!(command("Ceres", Kind::Name).unwrap(), "Ceres;");
        assert_eq!(
            command("1999 AN10", Kind::Designation).unwrap(),
            "DES=1999 AN10;"
        );
        assert_eq!(command("1P", Kind::Comet).unwrap(), "DES=1P;CAP;NOFRAG");
        for s in ["", ";", "Mars&DEBUG=1", "499'", "\n;CAP", "Ceres;"] {
            assert!(command(s, Kind::Name).is_err());
        }
    }
}
