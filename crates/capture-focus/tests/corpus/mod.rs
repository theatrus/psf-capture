//! Rebuild the same 16-bit frames from a fixed source count, scene and seed.
//! Keep reference measurements as data. No calls to the detector or fitter.
use seiza_fits::{HeaderValue, ImagePart, ImageSamples, WriteHeaderCard, write_images};
use serde_json::json;
use std::path::Path;

// Twenty stars at a fixed spacing. The position of the smallest spot
// changes by +96 steps across the width and -75 down the height. The
// image drifts through the sweep. Coordinates here are sensor pixels.
fn surface(x: f64, y: f64, position: i32) -> f64 {
    let u = (x / 96.).floor() * 96. + 48.;
    let v = (y / 96.).floor() * 96. + 48.;
    let best = 5000. + 96. * (u / 480. - 0.5) - 75. * (v / 384. - 0.5);
    let sigma = 1.55 * ((f64::from(position) - best) / 205.).hypot(1.);
    let drift = f64::from(position - 5000) / 100.;
    let distance = (x - u - 0.7 * drift).powi(2) + (y - v + 0.4 * drift).powi(2);
    25000. * (-0.5 * distance / sigma.powi(2)).exp()
}

pub fn record(out: &Path, scene: &str) {
    std::fs::create_dir(out).unwrap();
    let references: serde_json::Value =
        serde_json::from_str(include_str!("references.json")).unwrap();
    let reference = &references[scene];
    let mut frames = Vec::new();
    for i in 0..9 {
        let position = 4600i32 + i * 100;
        let file = format!("{position}.fits");
        let sigma = match scene {
            "uneven" => [3., 1.55, 3.3, 2.2, 3.1, 1.6, 3.15, 1.85, 2.35][i as usize],
            _ => 1.55 * (1. + ((i - 4) as f64 * 0.49).powi(2)).sqrt(),
        };
        let stars = [
            (47.2, 43.1),
            (111.6, 87.3),
            (31.2, 99.4),
            (117.9, 28.9),
            (77.3, 63.8),
        ];
        let sources = if scene == "sparse" {
            &stars[..1]
        } else {
            stars.as_slice()
        };
        let (width, height) = if scene == "surface" {
            (480, 384)
        } else {
            (160, 128)
        };
        let mut seed = 151u32;
        let samples = (0..width * height)
            .map(|n| {
                let (x, y) = ((n % width) as f64, (n / width) as f64);
                let light = if scene == "surface" {
                    surface(x, y, position)
                } else {
                    sources
                        .iter()
                        .enumerate()
                        .map(|(j, (cx, cy))| {
                            let sigma = sigma * (1.0 + j as f64 * 0.005);
                            let r2 = (x - cx).powi(2) + (y - cy).powi(2);
                            (25000. - 2800. * j as f64) * (-0.5 * r2 / sigma.powi(2)).exp()
                        })
                        .sum::<f64>()
                };
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (800. + light + (seed >> 27) as f64).round() as u16
            })
            .collect::<Vec<_>>();
        let headers = [
            WriteHeaderCard::new("EXPTIME", HeaderValue::Float(3.0)),
            WriteHeaderCard::new("FOCPOS", HeaderValue::Integer(i64::from(position))),
        ];
        write_images(
            out.join(&file),
            &[ImagePart {
                name: None,
                width,
                height,
                samples: ImageSamples::U16 {
                    samples: &samples,
                    planes: 1,
                },
                headers: &headers,
            }],
        )
        .unwrap();
        let mut sample = json!({"file":file,"purpose":"point","position":position,"temperature_c":5.0,"hfr":reference["hfr"][i as usize]});
        if scene == "surface" {
            let bytes = std::fs::read(out.join(file)).unwrap();
            sample["receipt"] =
                json!({"bytes":bytes.len(),"sha256":capture_imaging::receipt_sha256(&bytes)});
        }
        frames.push(sample);
    }
    let data = json!({
        "version":1, "source":format!("Synthetic • {scene}"), "step":100,"side":4,"seconds":3.,
        "expected":reference["expected"],"frames":frames,
    });
    std::fs::write(
        out.join("reference.json"),
        serde_json::to_vec_pretty(&data).unwrap(),
    )
    .unwrap();
}
