//! One test binary owns the simulated UTC clock. Real I/O deadlines,
//! HTTP services, FITS publication and the ledger remain in the loop.
#[path = "../../capture-safety/tests/fake/mod.rs"]
mod alpaca;
#[allow(dead_code)]
mod bench;
mod fake;

use bench::{Bench, MOUNT};
use capture_director::Timing;
use capture_store::{advance_to, now_ms};
use capture_types::*;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;
const START: u64 = 1_793_534_400_000; // 2026-11-01 12:00 UTC
const FIELDS: [&str; 6] = ["one", "two", "three", "four", "five", "six"];

#[derive(Debug, Clone, Copy)]
enum Fault {
    Disconnect,
    Disk,
    Storm,
    Network,
    Restart,
    Solve,
}

fn schedule(seed: &mut u64) -> [Fault; 6] {
    use Fault::*;
    let mut faults = [Disconnect, Disk, Storm, Network, Restart, Solve];
    for i in (1..faults.len()).rev() {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let j = ((*seed >> 32) as usize) % (i + 1);
        faults.swap(i, j);
    }
    faults
}

fn timing(noon: u64) -> Timing {
    Timing {
        night: Some((noon + 6 * HOUR, noon + 18 * HOUR)),
        look: Duration::from_millis(150),
        waits: vec![Duration::from_millis(350)],
        ..bench::all_night()
    }
}

fn goals(count: u32) -> Vec<fake::Goal> {
    FIELDS
        .iter()
        .enumerate()
        .map(|(i, id)| fake::Goal {
            id,
            requested: count,
            seconds: 0.7,
            priority: 90 - i as u32,
            filter: 1 + i % 2,
            ..bench::goals().remove(0)
        })
        .collect()
}

fn waiting(r: &PlanRun) -> bool {
    matches!(r.stage, PlanStage::Waiting { .. })
}
fn exposing(r: &PlanRun) -> bool {
    matches!(
        r.stage,
        PlanStage::Working {
            step: PlanStep::Exposing
        }
    )
}

struct Exercise {
    b: Bench,
    seed: u64,
    trace: Vec<Value>,
    monitor: alpaca::Server,
    passed: bool,
}

impl Exercise {
    fn record(&mut self, event: &str) {
        let b = &self.b;
        self.trace.push(json!({
            "at_ms":now_ms(), "event":event, "plan":b.run(),
            "rig":b.rig.devices().iter().map(|d|d.summary()).collect::<Vec<_>>(),
            "safety":b.safety.verdict(), "network_down":b.guard.said().down,
        }));
    }
}

impl Drop for Exercise {
    fn drop(&mut self) {
        let b = &self.b;
        b.director.close();
        b.runs.close();
        b.safety.close();
        if let Some(dir) = std::env::var_os("PSF_NIGHT_OUT").map(std::path::PathBuf::from) {
            let said = b.guard.said();
            let results = json!({
                "seed":self.seed,"passed":self.passed,"trace":self.trace,
                "journal":b.rig.journal().recent(None,50000).ok().map(|r|r.into_iter().rev().collect::<Vec<_>>()),
                "decisions":said.statuses,"events":said.events,"preparation":said.operations,
                "handoff":said.back,
                "uploads":said.images.iter().map(|(f,bytes)|json!({"file":f,"bytes":bytes.len()})).collect::<Vec<_>>(),
                "weather":self.monitor.times("GET issafe"),
                "devices":b.rig.devices().iter().map(|d|d.summary()).collect::<Vec<_>>(),
                "elapsed_ms":now_ms().saturating_sub(START),
            });
            if let Err(e) = std::fs::create_dir_all(&dir)
                .and_then(|_| std::fs::write(dir.join("night.json"), results.to_string()))
            {
                if self.passed {
                    panic!("Could not write soak evidence: {e}");
                }
                eprintln!("Missing soak evidence: {e}");
            }
        }
        b.rig.shutdown(Duration::from_secs(5));
    }
}

async fn verify_within(duration: Duration, ready: impl Fn() -> bool) {
    tokio::time::timeout(duration, async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("operation outlived its deadline");
}

fn idle(b: &Bench) -> bool {
    b.rig
        .devices()
        .iter()
        .all(|d| !d.busy() && d.summary().held_by.is_none() && d.summary().running.is_none())
}

impl Exercise {
    async fn window(&mut self, noon: u64, index: usize, fault: Fault, count: u32, total: usize) {
        let before = index as u32 * count;
        let expected = before + count;
        let opens = noon + (6 + index as u64 * 2) * HOUR;
        let closes = opens + 2 * HOUR;
        let started = Instant::now();
        let mut disk = None;
        eprintln!("Window {}. {fault:?}", index + 1);
        let b = &self.b;
        match fault {
            Fault::Disconnect => {
                b.unplugged.store(true, Ordering::SeqCst);
                verify_within(Duration::from_secs(6), || {
                    b.rig.get("mount").unwrap().summary().connection != Connection::Connected
                })
                .await;
            }
            Fault::Disk => disk = Some(b.disk.stall()),
            Fault::Solve => b.clouds.store(true, Ordering::SeqCst),
            Fault::Network => b.guard.said().down = true,
            _ => {}
        }
        advance_to(opens + 60_000);
        self.record(&format!("Inject {fault:?}"));
        let b = &mut self.b;
        match fault {
            Fault::Disconnect | Fault::Solve => {
                b.until(|r| {
                    matches!(
                        r.stage,
                        PlanStage::Retrying { .. } | PlanStage::Paused { .. }
                    ) || r.taken > before
                })
                .await;
                assert_eq!(b.run().unwrap().taken, before);
                b.clouds.store(false, Ordering::SeqCst);
                b.unplugged.store(false, Ordering::SeqCst);
                verify_within(Duration::from_secs(10), || {
                    b.rig.get("mount").unwrap().summary().connection == Connection::Connected
                })
                .await;
                if matches!(b.run().unwrap().stage, PlanStage::Paused { .. }) {
                    b.director.resume().unwrap();
                }
            }
            Fault::Disk => {
                let state=b.until(|r|matches!(&r.stage,PlanStage::Paused{reason:Some(reason)} if reason.contains("timed out"))).await;
                assert_eq!(state.taken, before);
                assert!(b.director.resume().is_err());
                assert_eq!(b.rig.journal().pending_frames().unwrap().len(), 1);
                disk.take().unwrap().send(()).unwrap();
                b.until(|r| matches!(r.stage, PlanStage::Paused { .. }) && r.taken == before + 1)
                    .await;
                b.director.resume().unwrap();
            }
            Fault::Storm => {
                b.until(exposing).await;
                self.monitor.sky().safe = false;
                let held = b.until(waiting).await;
                alpaca::at_rest(&b.safety).await;
                assert_eq!(held.taken, before);
                assert!(b.mount().parked && !b.mount().tracking);
                self.monitor.sky().safe = true;
            }
            Fault::Network => {
                b.until(|r| r.taken == expected).await;
                assert_eq!(b.guard.said().images.len(), total);
                assert!(b.director.state().uploads.waiting >= count);
                b.guard.said().down = false;
                b.director.refresh().await.unwrap();
            }
            Fault::Restart => {
                b.until(|r| {
                    exposing(r)
                        && matches!(
                            b.rig.get("camera").unwrap().summary().running,
                            Some(DeviceCommand::Expose { .. })
                        )
                })
                .await;
                b.restart(timing(noon)).await;
            }
        }
        let done = b
            .until(|r| waiting(r) && r.taken == expected || r.stage.ended())
            .await;
        assert_eq!(done.taken, expected, "{done:?}");
        b.heard(|s| s.images.len() == total + count as usize).await;
        // A restart reports Waiting during the reconnect grace period.
        // Check both the device state and the absence of active commands.
        verify_within(Duration::from_secs(8), || {
            idle(b) && !b.mount().tracking && !b.mount().slewing
        })
        .await;
        assert!(!b.mount().tracking && !b.mount().slewing);
        assert!(b.rig.journal().pending_frames().unwrap().is_empty());
        assert!(started.elapsed() < Duration::from_secs(35));
        assert!(now_ms() < closes);
        self.record(&format!("Recover {fault:?}"));
    }
}

fn audit(b: &Bench, total: usize) {
    let saved = capture_store::Journal::open(&b.data.path().join("journal.sqlite")).unwrap();
    let frames = saved.recent_of("plan_frame", 50000).unwrap();
    assert_eq!(frames.len(), total);
    assert_eq!(
        saved
            .captures(Some(&bench::id("camera")), None, 50000)
            .unwrap()
            .len(),
        total
    );
    let said = b.guard.said();
    let mut ids = BTreeSet::new();
    for entry in frames {
        let JournalRecord::PlanFrame {
            capture_id,
            file,
            goal_id,
            ..
        } = entry.record
        else {
            unreachable!()
        };
        assert!(ids.insert(capture_id.clone()));
        let receipts = said
            .events
            .iter()
            .filter(|e| {
                e["attempt"]["capture_id"] == capture_id
                    && e["attempt"]["goal_id"] == goal_id
                    && e["attempt"]["evidence"]["state"] == "saved"
            })
            .count();
        assert_eq!(receipts, 1, "{capture_id}");
        let bytes = std::fs::read(b.rig.images().unwrap().path(&file).unwrap()).unwrap();
        assert_eq!(
            said.images
                .iter()
                .filter(|(name, image)| file.ends_with(name) && image == &bytes)
                .count(),
            1
        );
    }
    assert_eq!(said.images.len(), total);
    assert_eq!(
        FIELDS.iter().map(|field| said.saved(field)).sum::<usize>(),
        total
    );
    assert!(said.work.is_none() && said.ledger.is_none());
    assert!(b.mount().parked && !b.mount().tracking && !b.mount().slewing);
    assert!(idle(b));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn simulated_nights() {
    let long = std::env::var_os("PSF_SOAK").is_some();
    let days = if long { 3 } else { 1 };
    let count = if long { 12 } else { 1 };
    let mut seed = std::env::var("PSF_NIGHT_SEED").map_or(38777, |v| v.parse().unwrap());
    eprintln!("Seed {seed}, {days} days, {count} lights per field");
    advance_to(START);
    let b = Bench::build(MOUNT, timing(START), goals(count), false, true).await;
    let monitor = alpaca::Server::start().await;
    b.safety.set(monitor.weather(SafetyResponse::Park)).unwrap();
    let mut ex = Exercise {
        b,
        monitor,
        seed,
        trace: Vec::new(),
        passed: false,
    };
    let mut total = 0;
    for day in 0..days {
        let noon = START + day * DAY;
        let b = &mut ex.b;
        let faults = schedule(&mut seed);
        {
            let mut said = b.guard.said();
            said.plan_anew(|g| {
                *g = goals(count);
                // Leave room for the simulated HTTP monitor to poll after
                // observing Exposing, even under parallel CI load. The
                // safety response must still interrupt the first light.
                for (goal, fault) in g.iter_mut().zip(faults) {
                    if matches!(fault, Fault::Storm) {
                        goal.seconds = 1.75;
                    }
                }
            });
            said.windows = FIELDS
                .iter()
                .enumerate()
                .map(|(i, id)| {
                    let start = noon + (6 + 2 * i as u64) * HOUR;
                    (*id, (start, start + 2 * HOUR))
                })
                .collect();
        }
        if day > 0 {
            b.restart(timing(noon)).await;
        }
        b.director.refresh().await.unwrap();
        b.director.start(PlanStart { attended: false }).unwrap();
        b.until(|r| matches!(&r.stage,PlanStage::Waiting{reason,..} if reason.contains("dark")))
            .await;
        assert!(b.mount().parked);
        ex.record("Before dusk");
        for (i, fault) in faults.into_iter().enumerate() {
            ex.window(noon, i, fault, count, total).await;
            total += count as usize;
        }
        ex.b.guard.said().down = true;
        advance_to(noon + 18 * HOUR);
        let result = ex.b.until(|r| r.stage.ended()).await;
        assert!(matches!(result.stage, PlanStage::Done { .. }), "{result:?}");
        assert_eq!(result.taken, 6 * count);
        assert!(ex.b.mount().parked);
        ex.record("Dawn offline");
        ex.b.guard.said().down = false;
        ex.b.director.refresh().await.unwrap();
        ex.b.heard(|s| s.work.is_none()).await;
        ex.b.emptied().await;
        verify_within(Duration::from_secs(8), || idle(&ex.b)).await;
        audit(&ex.b, total);
        advance_to(noon + DAY);
        ex.record("Handoff complete");
    }
    assert_eq!(
        ex.b.guard
            .said()
            .back
            .iter()
            .filter(|s| **s == "released")
            .count(),
        days as usize
    );
    ex.passed = true;
}
