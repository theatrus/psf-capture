//! Observe an already guiding local PHD2 process. The recorder can ask
//! only for star pixels and, when explicitly selected, a FITS image.
//! It has no device ownership and no method for issuing guide pulses.

mod files;
mod socket;
mod stars;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, Instant};

pub use stars::replay;
const VERSION: u32 = 1;
const MAX_FRAMES: usize = 1000;
const SIDE: usize = 63;

#[derive(Serialize, Deserialize)]
struct Recording {
    version: u32,
    phd_version: String,
    requested: usize,
    full: bool,
}

#[derive(Serialize, Deserialize)]
struct Record {
    index: usize,
    event: Value,
    image: Option<Image>,
    missed: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Step {
    frame: u32,
    #[serde(rename = "dx")]
    dx: f64,
    #[serde(rename = "dy")]
    dy: f64,
    star_mass: Option<f64>,
    #[serde(rename = "SNR")]
    snr: Option<f64>,
    #[serde(rename = "HFD")]
    hfd: Option<f64>,
    #[serde(default)]
    error_code: i32,
}

#[derive(Serialize, Deserialize)]
struct Image {
    frame: u32,
    width: usize,
    height: usize,
    star: [f64; 2],
    lock: Option<[f64; 2]>,
    sha256: String,
}

struct Pixels {
    width: usize,
    height: usize,
    data: Vec<u16>,
    star: [f64; 2],
    lock: Option<[f64; 2]>,
}

#[derive(Serialize)]
pub struct Summary {
    requested: usize,
    received: usize,
    saved: usize,
    missed: usize,
    stopped: Option<String>,
}

impl Summary {
    pub fn complete(&self) -> bool {
        self.saved == self.requested
    }
}

/// Take at most `frames` GuideStep events. Commit each event independently
/// so an interrupted session still replays up to its last complete record.
pub fn record(
    folder: &Path,
    port: u16,
    frames: usize,
    seconds: u64,
    full_dir: Option<&Path>,
) -> Result<Summary> {
    ensure!(
        (1..=MAX_FRAMES).contains(&frames),
        "Choose 1 to {MAX_FRAMES} frames"
    );
    ensure!(
        (1..=3600).contains(&seconds),
        "Choose a timeout from 1 to 3600 seconds"
    );
    let full = full_dir.map(files::directory).transpose()?;
    ensure!(!folder.try_exists()?, "Choose a new recording folder");
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let (mut source, phd_version) = socket::Source::connect(port, deadline)?;
    std::fs::create_dir(folder).context("Create a new recording folder")?;
    files::start(
        folder,
        &Recording {
            version: VERSION,
            phd_version,
            requested: frames,
            full: full.is_some(),
        },
    )?;
    let mut result = Summary {
        requested: frames,
        received: 0,
        saved: 0,
        missed: 0,
        stopped: None,
    };
    for index in 1..=frames {
        let event = match source.next() {
            Ok(event) => event,
            Err(error) => {
                result.stopped = Some(error.to_string());
                break;
            }
        };
        result.received += 1;
        let mut record = Record {
            index,
            event,
            image: None,
            missed: None,
        };
        if let Some(dir) = &full {
            files::space(folder)?;
            files::space(dir)?;
        }
        let captured = step(&record.event).and_then(|step| {
            let pixels = source.image(step.frame, full.as_deref())?;
            Ok((step.frame, pixels))
        });
        match captured {
            Ok((frame, pixels)) => {
                record.image = Some(files::save(folder, index, frame, pixels)?);
                result.saved += 1;
            }
            Err(error) => {
                record.missed = Some(error.to_string());
                result.missed += 1;
            }
        }
        files::commit(folder, &record)?;
    }
    Ok(result)
}

fn step(event: &Value) -> Result<Step> {
    ensure!(event["Event"] == "GuideStep", "Expected a GuideStep");
    serde_json::from_value(event.clone()).context("Unreadable GuideStep")
}
