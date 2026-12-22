//! Autofocus on a simulated rig, whose focuser's drive has slack and whose
//! camera blurs with it.

use capture_device::{BacklashConfig, Compensated, DeviceError, OwnerConfig, Rig};
use capture_driver_sim::{Defocus, FocusLink, SimCamera, SimFilterWheel, SimFocuser};
use capture_focus::Autofocus;
use capture_types::*;
use std::sync::Arc;
use std::time::Duration;

const BEST: i32 = 5_000;

struct Setup {
    start: i32,
    max: i32,
    approach: FocusDirection,
    real_time: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            start: 4_700,
            max: 10_000,
            approach: FocusDirection::Outward,
            real_time: false,
        }
    }
}

struct Bench {
    rig: Arc<Rig>,
    focus: Arc<Autofocus>,
    link: FocusLink,
}

fn id(id: &str) -> DeviceId {
    DeviceId::new(id)
}

impl Setup {
    async fn build(self) -> Bench {
        let link = FocusLink::default();
        let defocus = Defocus {
            link: link.clone(),
            best: BEST,
            sigma_per_step: 0.01,
        };
        let mut camera = SimCamera::new(400, 300).with_defocus("camera", defocus);
        if self.real_time {
            camera = camera.in_real_time();
        }
        let focuser = SimFocuser::new(self.start, self.max, 40, link.clone())
            .with_step_time(Duration::from_nanos(100));
        let backlash = BacklashConfig {
            approach: self.approach,
            overshoot: 100,
        };
        let mut rig = Rig::in_memory().unwrap();
        let wheel = SimFilterWheel::new(["L", "R"]);
        for (name, driver) in [
            (
                "camera",
                Box::new(camera) as Box<dyn capture_device::Driver>,
            ),
            (
                "focuser",
                Box::new(Compensated::new(Box::new(focuser), backlash)),
            ),
            ("wheel", Box::new(wheel)),
            ("other", Box::new(SimCamera::new(320, 240))),
        ] {
            rig.add(id(name), driver, OwnerConfig::default()).unwrap();
        }
        rig.set_light_path(id("camera"), vec![id("focuser"), id("wheel")]);
        for device in rig.devices() {
            assert!(device.settled(Duration::from_secs(5)).await);
        }
        let rig = Arc::new(rig);
        Bench {
            focus: Arc::new(Autofocus::new(rig.clone())),
            rig,
            link,
        }
    }
}

impl Bench {
    /// Waits for the run to be as `is` says.
    async fn until(&self, is: impl Fn(&AutofocusRun) -> bool) -> AutofocusRun {
        for _ in 0..12_000 {
            if let Some(run) = self.focus.latest().filter(&is) {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("never: {:?}", self.focus.latest());
    }

    async fn ended(&self) -> AutofocusRun {
        self.until(|run| run.stage.ended()).await
    }

    fn position(&self) -> i32 {
        match self.rig.get("focuser").unwrap().snapshot().state {
            Some(DeviceState::Focuser(f)) => f.position,
            other => panic!("{other:?}"),
        }
    }

    fn free(&self) -> bool {
        self.rig.summaries().iter().all(|d| d.held_by.is_none())
    }
}

fn request(seconds: f64, step: u32) -> AutofocusRequest {
    AutofocusRequest {
        camera: id("camera"),
        seconds,
        step,
        side: 4,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn it_finds_focus_whichever_way_moves_end() {
    for approach in [FocusDirection::Outward, FocusDirection::Inward] {
        for start in [4_700, 5_600] {
            let setup = Setup {
                start,
                approach,
                ..Setup::default()
            };
            let bench = setup.build().await;
            bench.focus.start(request(5.0, 100)).unwrap();
            let run = bench.ended().await;
            let AutofocusStage::Focused { position, hfr } = run.stage else {
                panic!("{run:?}")
            };
            // where the optics are is what counts: slack hides from the
            // position
            let off = (bench.link.optics() - BEST).abs();
            assert!(off < 25, "{off} steps off: {run:?}");
            assert_eq!(bench.position(), position);
            let start_hfr = run.start_hfr.unwrap();
            assert!(hfr < start_hfr, "{hfr} {start_hfr}");
            let curve = run.curve.unwrap();
            assert!(curve.r_squared > 0.95, "{curve:?}");
            assert!((curve.hfr - hfr).abs() < 0.3, "{curve:?} {hfr}");
            assert_eq!(run.filter.as_deref(), Some("L"));
            assert!(run.points.len() >= 8, "{}", run.points.len());
            assert!(bench.free());

            // the journal has the report, and that no frame was kept
            let entries = bench.rig.journal().recent(None, 1).unwrap();
            let JournalRecord::AutofocusFinished { run: reported } = &entries[0].record else {
                panic!("{entries:?}")
            };
            assert_eq!(Some((**reported).clone()), bench.focus.latest());
            // which a restart reads back
            let again = Autofocus::new(bench.rig.clone());
            assert_eq!(again.latest(), bench.focus.latest());
            bench.rig.shutdown(Duration::from_secs(5));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn others_may_not_command_its_devices() {
    let setup = Setup {
        real_time: true,
        ..Setup::default()
    };
    let bench = setup.build().await;
    bench.focus.start(request(0.3, 100)).unwrap();
    let refused = |result: Result<(), DeviceError>| match result {
        Err(DeviceError::Rejected(why)) => assert!(why.contains("Autofocus is using"), "{why}"),
        other => panic!("{other:?}"),
    };
    let command = |device: &'static str, command| bench.rig.get(device).unwrap().command(command);
    refused(command("focuser", DeviceCommand::MoveFocuser { position: 0 }).await);
    refused(command("camera", DeviceCommand::look(0.1)).await);
    refused(command("wheel", DeviceCommand::SelectFilter { slot: 1 }).await);
    command("other", DeviceCommand::look(0.1)).await.unwrap();
    assert!(matches!(
        bench.focus.start(request(0.3, 100)),
        Err(DeviceError::Rejected(_))
    ));
    let held = bench.rig.get("focuser").unwrap().summary().held_by;
    assert_eq!(held.as_deref(), Some("Autofocus"));

    // cancelled, it goes back and lets go
    bench.until(|run| run.points.len() >= 2).await;
    assert!(bench.focus.cancel());
    let run = bench.ended().await;
    assert_eq!(
        run.stage,
        AutofocusStage::Cancelled {
            position: Some(4_700)
        }
    );
    assert_eq!(bench.position(), 4_700);
    assert!(bench.free());
    assert!(!bench.focus.cancel(), "it is over");
    command("focuser", DeviceCommand::MoveFocuser { position: 4_800 })
        .await
        .unwrap();
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_abort_ends_the_run_and_moves_nothing() {
    // each of the two, whichever the run is using at the time
    for device in ["camera", "focuser"] {
        let setup = Setup {
            real_time: true,
            ..Setup::default()
        };
        let bench = setup.build().await;
        // an exposure too long to wait for
        bench.focus.start(request(60.0, 100)).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let started = std::time::Instant::now();
        let abort = DeviceCommand::Abort {};
        bench.rig.get(device).unwrap().command(abort).await.unwrap();
        let run = bench.ended().await;
        assert!(started.elapsed() < Duration::from_secs(5));
        let position = Some(bench.position());
        assert_eq!(run.stage, AutofocusStage::Stopped { position }, "{device}");
        assert!(bench.free());
        // the camera takes commands again
        let look = DeviceCommand::look(0.05);
        bench
            .rig
            .get("camera")
            .unwrap()
            .command(look)
            .await
            .unwrap();
        bench.rig.shutdown(Duration::from_secs(5));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_fails_puts_the_focuser_back() {
    // focus is past the end of travel
    let setup = Setup {
        start: 4_650,
        max: 4_800,
        ..Setup::default()
    };
    let bench = setup.build().await;
    bench.focus.start(request(5.0, 100)).unwrap();
    let run = bench.ended().await;
    let AutofocusStage::Failed { reason, position } = &run.stage else {
        panic!("{run:?}")
    };
    assert!(reason.contains("past the end"), "{reason}");
    assert_eq!(*position, Some(4_650));
    assert_eq!(bench.position(), 4_650);
    assert!(run.points.iter().all(|p| (0..=4_800).contains(&p.position)));
    assert!(bench.free());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_stars_is_said_so() {
    let bench = Setup::default().build().await;
    bench.focus.start(request(0.000_1, 100)).unwrap();
    let run = bench.ended().await;
    let AutofocusStage::Failed { reason, .. } = &run.stage else {
        panic!("{run:?}")
    };
    assert!(reason.contains("Too few stars"), "{reason}");
    assert_eq!(run.start_hfr, None);
    assert!(run.points.iter().all(|p| p.problem.is_some()));
    assert_eq!(bench.position(), 4_700);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_the_daemon_did_not_finish_has_failed() {
    let bench = Setup::default().build().await;
    let record = JournalRecord::AutofocusStarted {
        request: request(2.0, 100),
        focuser: id("focuser"),
        position: 4_700,
    };
    bench.rig.record(record).unwrap();
    let run = Autofocus::new(bench.rig.clone()).latest().unwrap();
    let AutofocusStage::Failed { reason, .. } = run.stage else {
        panic!("{run:?}")
    };
    assert!(reason.contains("started from 4700"), "{reason}");
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_that_make_no_sense_are_refused() {
    let bench = Setup::default().build().await;
    let good = request(1.0, 100);
    let bad = [
        AutofocusRequest {
            seconds: 0.0,
            ..good.clone()
        },
        AutofocusRequest {
            seconds: f64::NAN,
            ..good.clone()
        },
        AutofocusRequest {
            step: 0,
            ..good.clone()
        },
        AutofocusRequest {
            step: 20_000,
            ..good.clone()
        },
        AutofocusRequest {
            side: 1,
            ..good.clone()
        },
        AutofocusRequest {
            camera: id("nope"),
            ..good.clone()
        },
        AutofocusRequest {
            camera: id("focuser"),
            ..good.clone()
        },
        // a camera without a focuser
        AutofocusRequest {
            camera: id("other"),
            ..good
        },
    ];
    for request in bad {
        let result = bench.focus.start(request.clone());
        assert!(
            matches!(result, Err(DeviceError::Rejected(_))),
            "{request:?}"
        );
        assert!(bench.free(), "{request:?}");
    }
    assert!(bench.focus.latest().is_none());
    bench.rig.shutdown(Duration::from_secs(5));
}
