//! Test the actual supervision path without filling a disk or starting a mount.
use capture_device::{
    Images, Rig,
    images::{Exposure, Saved},
};
use capture_safety::Safety;
use capture_store::Journal;
use capture_types::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};
use std::time::Duration;

#[derive(Default)]
struct Volume {
    free: AtomicU64,
    stalled: AtomicBool,
    checks: AtomicUsize,
}

impl Images for Volume {
    fn available_bytes(&self) -> Result<u64, String> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        if self.stalled.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1200));
        }
        Ok(self.free.load(Ordering::SeqCst))
    }
    fn ready(&self) -> Result<(), String> {
        panic!("The monitor must not start a write")
    }
    fn save(&self, _: &Exposure) -> Result<Saved, String> {
        unreachable!()
    }
    fn new_folder(&self, _: &DeviceId, _: ImageType, _: u64) -> Result<String, String> {
        unreachable!()
    }
    fn save_beside(&self, _: &str, _: &str, _: &[u8]) -> Result<Saved, String> {
        unreachable!()
    }
}

fn config() -> SafetySettings {
    serde_json::from_value(serde_json::json!({
        "resume_minutes":0,"sources":[{
            "name":"Drive","kind":"limit","limit":{"metric":"disk_free","threshold":4.5},"response":"hold",
            "timing":{"poll_seconds":0.1,"timeout_seconds":0.25,"max_age_seconds":3.,"attempts":1,
                "failed_checks":1,"unsafe_readings":1,"safe_readings":2,"hold_seconds":0.}
        }]
    })).unwrap()
}

async fn until(s: &Safety, phase: SafetyPhase) -> SafetySourceState {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let item = s.state().sources.remove(0);
            if item.phase == phase {
                return item;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("No {phase:?}: {:?}", s.state()))
}

#[tokio::test]
async fn drive_threshold_persists_but_its_evidence_expires_on_restart() {
    let folder = tempfile::tempdir().unwrap();
    let drive = Arc::new(Volume::default());
    let open = || {
        let s = Safety::new(Arc::new(Rig::saving(
            Arc::new(Journal::in_memory().unwrap()),
            drive.clone(),
        )));
        s.keep_in(folder.path().to_owned());
        s
    };
    let safety = open();
    safety.begin();
    safety.set(config()).unwrap();
    let bad = until(&safety, SafetyPhase::Unsafe).await;
    assert!(!bad.permits);
    assert!(bad.reason.contains("min 4.5 GB"));
    drive.free.store(4_500_000_000, Ordering::SeqCst);
    assert!(until(&safety, SafetyPhase::Safe).await.permits);
    safety.close();
    let restarted = open();
    assert_eq!(restarted.settings(), config());
    assert!(restarted.forbids().is_some());
    assert!(restarted.state().sources[0].reading.is_none());
    restarted.begin();
    assert!(until(&restarted, SafetyPhase::Safe).await.permits);
    drive.stalled.store(true, Ordering::SeqCst);
    let failed = until(&restarted, SafetyPhase::Faulted).await;
    assert!(!failed.permits);
    let count = drive.checks.load(Ordering::SeqCst);
    let test = restarted
        .test_here(config().sources.remove(0))
        .await
        .unwrap();
    assert!(test.problem.unwrap().contains("busy"));
    assert_eq!(count, drive.checks.load(Ordering::SeqCst));
    drive.stalled.store(false, Ordering::SeqCst);
    drive.free.store(4_499_999_999, Ordering::SeqCst);
    assert!(!until(&restarted, SafetyPhase::Unsafe).await.permits);
    restarted.close();
}
