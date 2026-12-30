//! Read-only restart evidence. Never open the rig or take its daemon lock.
use super::inspect::Query;
use anyhow::{Context, Result};
use capture_store::Journal;
use capture_types::{
    InterruptedTask, RecoveryEvent, RecoveryReport, RecoveryTask, RestartKind, RigCheckpoint,
    Unfinished,
};
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct Inspect {
    #[command(flatten)]
    query: Query,
    /// Inspect journal.sqlite here instead of contacting a daemon.
    #[arg(long,conflicts_with_all=["url","token_file"])]
    data_dir: Option<PathBuf>,
}

pub(super) fn time(ms: u64) -> String {
    if ms == 0 {
        return "unknown time".into();
    }
    i64::try_from(ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| "unknown time".into())
}

fn work(label: &str, mark: Option<&capture_types::WorkMark>) {
    let Some(mark) = mark else { return };
    if let Some(frame) = &mark.frame {
        let duration = frame
            .seconds
            .map_or_else(|| "Auto".into(), |s| format!("{s} s"));
        let filter = frame.filter.as_deref().unwrap_or_default();
        println!("    {label}  {:?}  {duration}  {filter}", frame.image_type);
    }
    let mut queue = Vec::new();
    if mark.focus {
        queue.push("AF".to_owned());
    }
    if let Some(action) = mark.action {
        queue.push(format!("{action:?}"));
    }
    if !queue.is_empty() {
        println!("    queued  {}", queue.join("  "));
    }
}

fn run_work(run: &capture_types::RunMark, label: &str) {
    if let Some(name) = &run.target {
        println!("    target  {name}");
    }
    if let Some(total) = run.total
        && run.saved < total
        && run.next_step.is_some()
    {
        println!("    frame  {} of {total}", run.saved + 1);
    }
    if let Some(until) = run.follow_until_ms {
        println!(
            "    {label}  follow target  positions until {}",
            time(until)
        );
    }
    work(label, run.work.as_ref());
}

fn restart(kind: Option<RestartKind>) {
    let evidence = match kind {
        Some(RestartKind::SameBoot) => "Capture restart",
        Some(RestartKind::LikelyReboot) => "Reboot likely",
        Some(RestartKind::ClockMismatch) => "Clock mismatch",
        None => return,
    };
    println!("  {evidence}  (from computer uptime)");
}

fn sample(title: &str, p: &RigCheckpoint) {
    let state = if p.clean {
        "clean shutdown"
    } else {
        "last active"
    };
    println!("{title}  {}  {state}  #{}", time(p.at_ms), p.through);
    println!("  session {}  started {}", p.session, time(p.started_ms));
    if let Some(seconds) = p.uptime_seconds {
        println!("  computer uptime  {seconds} s");
    }
    for r in &p.runs {
        let step = r
            .next_step
            .map_or_else(|| "end".into(), |n| format!("step {n}"));
        println!("  {}  {} saved  next {step}", r.camera.0, r.saved);
        run_work(r, "at checkpoint");
    }
    if let Some(plan) = &p.plan {
        println!(
            "  plan  {}  {} saved",
            plan.target.as_deref().unwrap_or("no target"),
            plan.saved
        );
        work("at checkpoint", plan.work.as_ref());
    }
    for d in &p.devices {
        let state = if !d.connected {
            "offline".into()
        } else if let Some(a) = d.operation {
            format!("{a:?}")
        } else {
            "connected".into()
        };
        println!(
            "  {}  {state}  read {}",
            d.id.0,
            time(d.observed_ms.unwrap_or_default())
        );
    }
    for shutter in &p.shutters {
        let state = shutter.state.map_or("unknown".into(), |s| format!("{s:?}"));
        println!(
            "  {}  {state}  read {}",
            shutter.name,
            time(shutter.observed_ms.unwrap_or_default())
        );
    }
}

fn last_write(entry: Option<&RecoveryEvent>) {
    if let Some(e) = entry {
        println!("  last event #{}  {}", e.seq, time(e.at_ms));
        if e.latest_ms > e.at_ms {
            println!("  latest clock reading  {}", time(e.latest_ms));
        }
    }
}

fn tasks(items: &[InterruptedTask]) {
    for i in items {
        let title = match &i.task {
            RecoveryTask::Autofocus { start_position } => {
                format!("Autofocus from {start_position}")
            }
            RecoveryTask::Centering {} => "Centering".to_owned(),
            RecoveryTask::Guiding {} => "Guiding".to_owned(),
            RecoveryTask::Polar { stage } => format!("Polar alignment {stage:?}"),
            RecoveryTask::Survey { stage } => format!("Survey {stage:?}"),
            RecoveryTask::Flip { stage } => format!("Flip rehearsal {stage:?}"),
        };
        println!(
            "  #{}  {}  {title}  {}  {}  started {}  unfinished",
            i.seq,
            time(i.at_ms),
            i.camera.0,
            i.device.0,
            time(i.started_at_ms)
        );
    }
}

fn unsettled(items: &[Unfinished]) {
    for i in items {
        println!(
            "  #{}  {}  {}  {:?}  no confirmed outcome",
            i.issued,
            time(i.at_ms),
            i.device,
            i.action
        );
    }
}

fn removed_light(pending: Option<&capture_types::CopyMark>) {
    if let Some(copy) = pending {
        println!(
            "Check local copy  #{}  {}  Plan > Local copies > Recheck",
            copy.issued,
            time(copy.at_ms)
        );
    }
}

impl Inspect {
    pub fn show(self) -> Result<()> {
        if let Some(dir) = self.data_dir {
            let path = dir.join(super::JOURNAL);
            let file = Journal::inspect_checkpoint(&path)
                .with_context(|| format!("Cannot inspect {}", path.display()))?
                .context("No prior session in the journal")?;
            // The CLI may be inspecting another computer's backup.
            // Compare only observations saved by the daemon.
            let kind = file
                .pending
                .as_ref()
                .and_then(|p| p.previous.compared_with(&file.current));
            if self.query.json {
                let value = serde_json::json!({
                    "restart":kind,
                    "current":file.current,"pending":file.pending,"last_write":file.last_write,
                    "interrupted_copy":file.interrupted_copy,
                    "starts_without_sample":file.starts_without_sample,"last_start":file.last_start,
                    "through":file.through,"unfinished":file.unfinished,"tasks":file.tasks,"truncated":file.truncated,
                });
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                if let Some(e) = &file.last_start {
                    println!(
                        "Startup incomplete  {}  #{}  ({} since last sample)",
                        time(e.at_ms),
                        e.seq,
                        file.starts_without_sample
                    );
                }
                removed_light(file.interrupted_copy.as_ref());
                sample("Checkpoint", &file.current);
                restart(kind);
                if let Some(pending) = &file.pending {
                    sample("Pending review", &pending.previous);
                    println!("  {} restarts", pending.restarts);
                }
                println!("Journal through #{}", file.through);
                last_write(file.last_write.as_ref());
                tasks(&file.tasks);
                unsettled(&file.unfinished);
                if file.truncated {
                    println!("Earlier commands omitted");
                }
            }
            return Ok(());
        }
        let report: RecoveryReport = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async { self.query.connect()?.get(&["recovery"]).await })?;
        if self.query.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(());
        }
        println!(
            "{:?}  started {}  checkpoint {}",
            report.phase,
            time(report.started_ms),
            time(report.checkpoint_at_ms.unwrap_or_default())
        );
        removed_light(report.interrupted_copy.as_ref());
        if let Some(fault) = &report.fault {
            println!("  {fault}");
        }
        if let Some(origin) = &report.origin {
            sample("Previous", &origin.previous);
            restart(report.restart);
            last_write(origin.last_write.as_ref());
            if let Some(e) = &origin.interrupted_start {
                println!("Incomplete start  {}  #{}", time(e.at_ms), e.seq);
            }
            tasks(&origin.tasks);
            unsettled(&origin.interrupted);
        }
        for run in report.runs {
            let next = run
                .next_step
                .map_or_else(|| "end".into(), |n| format!("step {n}"));
            println!(
                "  recovered {}  {} saved  next {next}",
                run.camera.0, run.saved
            );
            run_work(&run, "next");
        }
        if let Some(plan) = &report.plan {
            println!(
                "  recovered plan  {}  {} saved",
                plan.target.as_deref().unwrap_or("no target"),
                plan.saved
            );
            work("next", plan.work.as_ref());
        }
        for r in report.receipts {
            println!("  {}  saved #{}  {}", r.camera.0, r.issued, time(r.at_ms));
        }
        for note in report.notes {
            println!("  {note}");
        }
        for check in report.devices {
            let result = if check.notes.is_empty() {
                "checked".into()
            } else {
                check.notes.join(", ")
            };
            println!("  {}  {result}", check.current.id.0);
        }
        Ok(())
    }
}
