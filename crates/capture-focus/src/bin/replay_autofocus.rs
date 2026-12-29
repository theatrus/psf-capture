//! Replays saved autofocus runs against their recorded results.
//!
//! Each argument is a run folder (with `run.json` and its FITS frames),
//! a folder of run folders, or a corpus folder of report JSON files.
//! Frame files beside a report are measured again; corpus reports have
//! none, so only their recorded measurements are replayed. Nothing
//! moves a focuser.
//!
//! Exit status: 0 when every case replays to its reference, 1 when a
//! case differs or cannot be read, 2 on usage errors.

use capture_focus::replay::{Tolerances, format_outcome, replay_path};
use std::path::PathBuf;

const USAGE: &str = "\
Usage: replay_autofocus [options] <run-folder-or-corpus>...

Replays autofocus run reports (run.json) and compares the re-measured
frames, the refit curve, the rejected points and the outcome gates
with what was recorded.

Options:
  --fit-only                 do not re-measure frame files
  --position-tolerance <steps>   best-position slack (default 0.01)
  --hfr-tolerance <px>           HFR slack (default 0.01)
  --r2-tolerance <number>        R² slack (default 0.0001)
  -h, --help                   this text
";

fn main() {
    let mut tolerances = Tolerances::default();
    let mut fit_only = false;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut args = std::env::args_os().skip(1);
    let mut only_paths = false;
    while let Some(arg) = args.next() {
        if only_paths {
            paths.push(PathBuf::from(arg));
            continue;
        }
        let Some(text) = arg.to_str() else {
            paths.push(PathBuf::from(arg));
            continue;
        };
        match text {
            "--" => only_paths = true,
            "-h" | "--help" => {
                print!("{USAGE}");
                return;
            }
            "--fit-only" => fit_only = true,
            "--position-tolerance" | "--hfr-tolerance" | "--r2-tolerance" => {
                let Some(value) = args.next() else {
                    eprintln!("{text} needs a value\n\n{USAGE}");
                    std::process::exit(2);
                };
                let Ok(value) = value.to_str().unwrap_or("").parse::<f64>() else {
                    eprintln!("{text}: not a number\n\n{USAGE}");
                    std::process::exit(2);
                };
                if !value.is_finite() || value < 0.0 {
                    eprintln!("{text}: must be finite and at least 0\n\n{USAGE}");
                    std::process::exit(2);
                }
                match text {
                    "--position-tolerance" => tolerances.position_steps = value,
                    "--hfr-tolerance" => tolerances.hfr_px = value,
                    "--r2-tolerance" => tolerances.r_squared = value,
                    _ => unreachable!(),
                }
            }
            _ if text.starts_with('-') => {
                eprintln!("unknown option {text}\n\n{USAGE}");
                std::process::exit(2);
            }
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    if paths.is_empty() {
        eprint!("{USAGE}");
        std::process::exit(2);
    }

    let (mut passed, mut failed) = (0usize, 0usize);
    for path in &paths {
        match replay_path(path, tolerances, fit_only) {
            Ok(outcomes) => {
                for outcome in &outcomes {
                    print!("{}", format_outcome(outcome));
                    if outcome.passed() {
                        passed += 1;
                    } else {
                        failed += 1;
                    }
                }
            }
            Err(e) => {
                eprintln!("{}: {e}", path.display());
                failed += 1;
            }
        }
    }
    println!("replay: {passed} passed, {failed} failed");
    if failed > 0 {
        std::process::exit(1);
    }
}
