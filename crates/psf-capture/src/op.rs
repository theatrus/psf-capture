//! Local run commands. The daemon owns all scheduling and validation.
use crate::inspect::{Daemon, Query};
use anyhow::{Context, Result, bail, ensure};
use capture_types::{
    AutofocusRequest, DeviceId, ExposureRequest, ExposureRun, ExposureStage, ExposureStep,
    RunAction, RunCheck, SavedSequence,
};
use clap::{Args, Subcommand, ValueEnum};
use reqwest::Method;
use std::{io::Read, path::PathBuf};

#[derive(Args)]
pub struct Operations {
    #[command(flatten)]
    query: Query,
    #[command(subcommand)]
    action: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// Check for a rig-wide equipment hold.
    Automation,
    /// Hold all automatic work for equipment changes.
    Hold {
        /// Interrupt scheduled exposures. By default each finishes.
        #[arg(long)]
        interrupt: bool,
    },
    /// Release the equipment hold. Each run stays paused.
    Release,
    /// List saved sequences.
    List,
    /// Preview a saved sequence or file without using equipment.
    Check(Source),
    /// Start a saved sequence or file.
    Run(Source),
    /// Read a camera's current or last local run.
    Show(Camera),
    /// Pause after the current frame.
    Pause(Camera),
    /// Resume a run or retry a failed frame.
    Resume(Camera),
    /// Take one frame from pause.
    Step(Camera),
    /// End after the current frame.
    End(Camera),
    /// Focus once before the next light, after changing filters.
    FocusNext {
        #[command(flatten)]
        target: Camera,
        /// Seconds per focus frame.
        #[arg(long)]
        seconds: f64,
        /// Focuser steps between samples.
        #[arg(long)]
        step: u32,
        /// Samples on each side of focus.
        #[arg(long, default_value_t = 4)]
        side: u32,
        /// Skip saving focus images.
        #[arg(long)]
        no_save: bool,
    },
    /// Cancel a queued focus sweep.
    RemoveFocus(Camera),
    /// Recenter, dither or flip before the next light.
    Queue {
        #[command(flatten)]
        target: Camera,
        #[arg(value_enum)]
        action: Intervention,
    },
    /// Cancel a queued recenter, dither or flip.
    RemoveAction(Camera),
}

#[derive(Clone, Copy, ValueEnum)]
enum Intervention {
    Recenter,
    Dither,
    Flip,
}

#[derive(Args)]
struct Camera {
    /// Camera ID from devices --running.
    camera: String,
}

#[derive(Args)]
#[group(required = true, multiple = false)]
struct Source {
    /// Exact saved sequence name from op list.
    name: Option<String>,
    /// Read an ExposureRequest JSON file. Use - for standard input.
    #[arg(long, short)]
    file: Option<PathBuf>,
}

const MAX_REQUEST: u64 = 1024 * 1024;

fn parse_sequence(reader: impl Read) -> Result<ExposureRequest> {
    let mut bytes = Vec::new();
    reader.take(MAX_REQUEST + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_REQUEST, "Sequence exceeds 1 MiB");
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let sequence: ExposureRequest =
        serde_json::from_slice(bytes).context("Check the sequence JSON")?;
    Ok(sequence)
}

impl Source {
    async fn read(self, daemon: &Daemon) -> Result<ExposureRequest> {
        if let Some(path) = self.file {
            if path.as_os_str() == "-" {
                return parse_sequence(std::io::stdin().lock());
            }
            let file = std::fs::File::open(&path)
                .with_context(|| format!("Cannot open {}", path.display()))?;
            return parse_sequence(file);
        }
        let name = self.name.context("Choose a saved sequence or --file")?;
        let list: Vec<SavedSequence> = daemon.get(&["sequences"]).await?;
        list.into_iter()
            .find(|s| s.name == name)
            .map(|s| s.request)
            .context("Sequence not found. Use psf-capture op list")
    }
}

impl Operations {
    pub fn execute(self) -> Result<()> {
        let daemon = self.query.connect()?;
        let json = self.query.json;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(execute(&daemon, self.action, json))
    }
}

async fn execute(daemon: &Daemon, action: Operation, json: bool) -> Result<()> {
    let run: ExposureRun = match action {
        Operation::Automation | Operation::Hold { .. } | Operation::Release => {
            use capture_types::AutomationState;
            let state: AutomationState = match action {
                Operation::Hold { interrupt } => {
                    daemon
                        .call(
                            Method::POST,
                            &["automation", "hold"],
                            Some(serde_json::json!({"interrupt": interrupt})),
                        )
                        .await?
                }
                Operation::Release => {
                    let current: AutomationState = daemon.get(&["automation"]).await?;
                    let held = current.hold.context("No equipment hold")?;
                    daemon
                        .call(
                            Method::POST,
                            &["automation", "release"],
                            Some(serde_json::json!({"since_ms": held.since_ms})),
                        )
                        .await?
                }
                _ => daemon.get(&["automation"]).await?,
            };
            if json {
                print_json(&state)?;
            } else if let Some(held) = state.hold {
                println!(
                    "Hold active · {}",
                    if held.interrupt {
                        "Stop frames"
                    } else {
                        "Finish frames"
                    }
                );
                println!("Wait for runs and the plan to pause");
            } else {
                println!("Hold off · Resume paused runs separately");
            }
            return Ok(());
        }
        Operation::List => {
            let list: Vec<SavedSequence> = daemon.get(&["sequences"]).await?;
            if json {
                print_json(&list)?;
            } else if list.is_empty() {
                println!("No saved sequences");
            } else {
                for s in list {
                    println!(
                        "{} · {} · {} frames",
                        s.name,
                        s.request.camera,
                        s.request.frames()
                    );
                }
            }
            return Ok(());
        }
        Operation::Check(source) => {
            let sequence = source.read(daemon).await?;
            let check: RunCheck = daemon
                .call(
                    Method::POST,
                    &["exposures", "check"],
                    Some(serde_json::to_value(sequence)?),
                )
                .await?;
            if json {
                print_json(&check)?;
            } else {
                print_check(&check);
            }
            if !check.blockers.is_empty() {
                bail!("Run blocked");
            }
            return Ok(());
        }
        Operation::Run(source) => {
            let sequence = source.read(daemon).await?;
            daemon
                .call(
                    Method::POST,
                    &["exposures"],
                    Some(serde_json::to_value(sequence)?),
                )
                .await?
        }
        Operation::Show(target) => {
            let runs: Vec<ExposureRun> = daemon.get(&["exposures"]).await?;
            runs.into_iter()
                .find(|r| r.request.camera.0 == target.camera)
                .context("No run for this camera. Use psf-capture status")?
        }
        other => {
            let (camera, method, path, body) = match other {
                Operation::Pause(t) => (t.camera, Method::POST, "pause", None),
                Operation::Resume(t) => (t.camera, Method::POST, "resume", None),
                Operation::Step(t) => (t.camera, Method::POST, "step", None),
                Operation::End(t) => (t.camera, Method::POST, "end", None),
                Operation::FocusNext {
                    target,
                    seconds,
                    step,
                    side,
                    no_save,
                } => {
                    let focus = AutofocusRequest {
                        camera: DeviceId::new(&target.camera),
                        seconds,
                        step,
                        side,
                        save: !no_save,
                    };
                    (
                        target.camera,
                        Method::POST,
                        "focus",
                        Some(serde_json::to_value(focus)?),
                    )
                }
                Operation::RemoveFocus(t) => (t.camera, Method::DELETE, "focus", None),
                Operation::Queue { target, action } => {
                    let queued = match action {
                        Intervention::Recenter => RunAction::Recenter,
                        Intervention::Dither => RunAction::Dither,
                        Intervention::Flip => RunAction::Flip,
                    };
                    (
                        target.camera,
                        Method::POST,
                        "action",
                        Some(serde_json::to_value(queued)?),
                    )
                }
                Operation::RemoveAction(t) => (t.camera, Method::DELETE, "action", None),
                _ => unreachable!(),
            };
            daemon
                .call(method, &["exposures", &camera, path], body)
                .await?
        }
    };
    if json {
        print_json(&run)
    } else {
        print_run(&run);
        Ok(())
    }
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn seconds(value: f64) -> String {
    if value > 0. && value < 0.001 {
        return format!("{} µs", (value * 1e6).round());
    }
    let text = format!("{value:.3}");
    format!("{} s", text.trim_end_matches('0').trim_end_matches('.'))
}

fn timing(low: f64, high: f64) -> String {
    if low == high {
        seconds(low)
    } else {
        format!("{}–{}", seconds(low), seconds(high))
    }
}

fn step_name(step: &ExposureStep) -> String {
    let elapsed = step.auto_flat.map_or_else(
        || seconds(step.seconds),
        |f| timing(f.min_seconds, f.max_seconds),
    );
    let filter = step
        .filter
        .as_deref()
        .map(|f| format!(" · {}", f.escape_debug()))
        .unwrap_or_default();
    format!("{:?} · {elapsed}{filter}", step.image_type)
}

fn deadline(limit: &capture_types::RunDeadline) {
    if let Ok(ms) = i64::try_from(limit.at_ms)
        && let Some(utc) = chrono::DateTime::from_timestamp_millis(ms)
    {
        println!(
            "{} · {}",
            limit.reason.escape_debug(),
            utc.format("%Y-%m-%d %H:%M:%S UTC")
        );
    }
}

fn print_check(check: &RunCheck) {
    let r = &check.request;
    println!(
        "{} · {} frame{} · {} round{}",
        r.camera.0.escape_debug(),
        check.frames,
        if check.frames == 1 { "" } else { "s" },
        r.rounds,
        if r.rounds == 1 { "" } else { "s" }
    );
    println!("Exposure {}", timing(check.min_seconds, check.max_seconds));
    for (index, step) in r.steps.iter().enumerate() {
        println!("{}. {} × {}", index + 1, step.count, step_name(step));
    }
    for c in &check.claims {
        let state = if !c.connected {
            " · Offline"
        } else if c.busy {
            " · Busy"
        } else {
            ""
        };
        let uses = c
            .uses
            .iter()
            .map(|u| format!("{u:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        println!("{} · {uses}{state}", c.device.0.escape_debug());
    }
    if let Some(limit) = &check.deadline {
        deadline(limit);
    }
    for warning in &check.warnings {
        println!("Review · {}", warning.escape_debug());
    }
    if check.blockers.is_empty() {
        if check.warnings.is_empty() && check.claims.iter().all(|d| !d.busy) {
            println!("Ready");
        }
    } else {
        for reason in &check.blockers {
            println!("Blocked · {}", reason.escape_debug());
        }
    }
}

fn print_run(run: &ExposureRun) {
    use ExposureStage::*;
    let stage = match &run.stage {
        FindingFlat { .. } => "Finding flat",
        Cooling { .. } => "Cooling",
        Running {} if run.single => "Stepping",
        Running {} => "Running",
        Pausing {} => "Pausing",
        Ending {} => "Ending",
        Retrying { .. } => "Retrying",
        AwaitingFlip { .. } => "Waiting for flip",
        Paused { .. } => "Paused",
        Limited { .. } => "Limit",
        Done {} => "Complete",
        Dithering {} => "Dithering",
        Ended {} => "Ended",
    };
    println!(
        "{} · {stage} · {} of {} saved",
        run.request.camera.0.escape_debug(),
        run.taken.iter().copied().map(u64::from).sum::<u64>(),
        run.request.frames()
    );
    match &run.stage {
        Paused {
            reason: Some(reason),
        }
        | Retrying { reason, .. }
        | Limited { reason } => println!("{}", reason.escape_debug()),
        _ => {}
    }
    if !run.stage.ended() && !matches!(run.stage, Ending {}) {
        if let Some(i) = run.next_step() {
            let number = run.taken.iter().map(|&n| u64::from(n)).sum::<u64>() + 1;
            println!("Pending · #{number} · {}", step_name(&run.request.steps[i]));
        }
        if let Some(limit) = &run.deadline {
            deadline(limit);
        }
    }
    if let Some(action) = run.action_next {
        println!("{action:?} queued");
    }
    if run.focus_next.is_some() {
        println!("AF queued");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn choose_exactly_one_source_and_require_the_camera() {
        let cli = |args: &[&str]| {
            crate::Cli::try_parse_from(
                ["psf-capture", "op"]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
        };
        for args in [
            &["run"][..],
            &["check", "--json"],
            &["run", "Named", "--file", "run.json"],
            &["step"],
            &["pause"],
            &["focus-next", "main-camera", "--step", "100"],
        ] {
            assert!(cli(args).is_err(), "{args:?}");
        }
        for args in [
            &["run", "--file", "-"][..],
            &["check", "My sequence", "--json"],
            &["queue", "main-camera", "flip"],
            &["--json", "remove-action", "main-camera"],
        ] {
            assert!(cli(args).is_ok(), "{args:?}");
        }
    }

    #[test]
    fn reject_invalid_or_oversized_input_before_an_operation() {
        let invalid = br#"{"camera":"main","steps":[{"seconds":0.25,"count":1,"unknown":true}]}"#;
        assert!(parse_sequence(invalid.as_slice()).is_err());
        assert!(
            parse_sequence(std::io::repeat(b' '))
                .unwrap_err()
                .to_string()
                .contains("1 MiB")
        );
        assert_eq!(seconds(1. / 10000.), "100 µs");
        assert_eq!(seconds(10. * 0.3), "3 s");
        assert_eq!(timing(0.25, 3.5), "0.25 s–3.5 s");
    }
}
