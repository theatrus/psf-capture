//! Operator-initiated updates only. No remote work during daemon startup.
use anyhow::{Context, Result, ensure};
use capture_astro::earth;
use capture_types::{EarthQuality, EarthReport};
use chrono::{DateTime, Utc};
use std::path::PathBuf;
use std::time::Duration;

#[derive(clap::Args)]
pub struct Args {
    /// Download USNO finals2000A.daily for the next daemon start.
    #[arg(long, conflicts_with_all = ["from", "at"])]
    update: bool,
    /// Install a local copy for the next daemon start.
    #[arg(long, value_name = "FILE", conflicts_with = "at")]
    from: Option<PathBuf>,
    /// Inspect an instant in RFC 3339, without changing the file.
    #[arg(long)]
    at: Option<DateTime<Utc>>,
    /// Use the same folder as the rig.
    #[arg(long)]
    data_dir: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

async fn download() -> Result<Vec<u8>> {
    let mut response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?
        .get(earth::URL)
        .send()
        .await
        .context("Download USNO Earth orientation")?
        .error_for_status()?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "Expected the complete USNO daily file"
    );
    let mut bytes = Vec::new();
    while let Some(data) = response.chunk().await? {
        ensure!(
            bytes.len() + data.len() <= earth::LIMIT,
            "Unexpected USNO file size"
        );
        bytes.extend_from_slice(&data);
    }
    Ok(bytes)
}

pub fn print(report: &EarthReport) {
    match report.sample {
        Some(value) => {
            println!(
                "Earth  {:?}  UT1−UTC {:+.6} s  Pole x {:+.6}″  y {:+.6}″",
                report.quality, value.dut1_seconds, value.x_arcsec, value.y_arcsec
            );
        }
        None => {
            let reason = match report.quality {
                EarthQuality::Outside => "Outside coverage",
                EarthQuality::Invalid => "Check file",
                _ => "No bulletin",
            };
            println!("Earth  UTC estimate  {reason}");
        }
    }
    if let (Some(first), Some(last), Some(measured)) =
        (report.first_ms, report.last_ms, report.measured_ms)
    {
        let day = |ms| {
            DateTime::<Utc>::from_timestamp_millis(ms as i64)
                .map(|t| t.format("%Y-%m-%d").to_string())
                .unwrap_or_default()
        };
        println!(
            "  USNO  {} through {} 00:00 UTC  Measured through {} 00:00 UTC",
            day(first),
            day(last),
            day(measured)
        );
    }
}

pub async fn run(args: Args) -> Result<()> {
    let at_ms = u64::try_from(args.at.unwrap_or_else(Utc::now).timestamp_millis())
        .context("Use a date after 1970")?;
    let folder = crate::data_location(args.data_dir)?;
    let content = if args.update {
        Some(download().await?)
    } else {
        args.from.as_deref().map(earth::read_bytes).transpose()?
    };
    let report = match content {
        Some(bytes) => {
            std::fs::create_dir_all(&folder)?;
            let report = earth::install(&folder, &bytes, at_ms)?;
            eprintln!("Saved for the next Capture start");
            report
        }
        None => {
            earth::activate(&folder)?;
            earth::report(at_ms)
        }
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print(&report);
    }
    Ok(())
}
