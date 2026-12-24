//! A simulated rig, and a stand-in for the Alpaca server that watches the
//! weather and the roof.

mod fake;

use capture_device::{DeviceError, Driver, DriverInfo, Interrupt, OwnerConfig, Rig, not_for};
use capture_driver_sim::SimCamera;
use capture_safety::{Pace, Safety};
use capture_store::Journal;
use capture_types::*;
use fake::{Mood, Server, quick, settings};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

/// What the mount does, and what it was told.
struct Mount {
    now: MountState,
    until: Option<Instant>,
    told: Arc<Mutex<Vec<DeviceCommand>>>,
    /// It takes a park, and never arrives.
    stuck: bool,
}

const PARKS: Duration = Duration::from_millis(400);

fn standing() -> MountState {
    MountState {
        model: None,
        ra_hours: 5.0,
        dec_degrees: 20.0,
        position_state: PositionState::Assumed,
        pier_side: None,
        tracking: true,
        slewing: false,
        parked: false,
        at_home: false,
        homing: capture_types::Homing::Search,
        can_set_home: true,
        can_guide: true,
        guide_rate: None,
        sidereal_zero_ms: None,
        fault: None,
    }
}

impl Driver for Mount {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Mount,
            name: "The mount".into(),
            backend: Backend::Simulator,
        }
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        if !self.stuck && self.until.take_if(|at| at.elapsed() >= PARKS).is_some() {
            (self.now.parked, self.now.slewing) = (true, false);
        }
        Ok(DeviceState::Mount(self.now.clone()))
    }
    fn command(&mut self, command: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        self.told.lock().unwrap().push(command.clone());
        match command {
            DeviceCommand::Park {} => {
                (self.now.slewing, self.now.tracking) = (true, false);
                self.until = Some(Instant::now());
            }
            DeviceCommand::Abort {} => (self.now.slewing, self.until) = (false, None),
            DeviceCommand::Tracking { enabled } => self.now.tracking = *enabled,
            DeviceCommand::Unpark {} => self.now.parked = false,
            DeviceCommand::PulseGuide { .. } | DeviceCommand::Slew { .. } => {}
            _ => return Err(not_for(DeviceClass::Mount, command)),
        }
        Ok(())
    }
}

struct Bench {
    server: Server,
    rig: Arc<Rig>,
    safety: Safety,
    told: Arc<Mutex<Vec<DeviceCommand>>>,
}

impl Bench {
    async fn new(watched: impl FnOnce(&Server) -> SafetySettings) -> Self {
        Self::with(standing(), false, watched).await
    }

    async fn with(
        now: MountState,
        stuck: bool,
        watched: impl FnOnce(&Server) -> SafetySettings,
    ) -> Self {
        let server = Server::start().await;
        let told = Arc::new(Mutex::new(Vec::new()));
        let mount = Mount {
            now,
            until: None,
            told: told.clone(),
            stuck,
        };
        let mut rig = Rig::new(Arc::new(Journal::in_memory().unwrap()));
        let camera = SimCamera::new(320, 240).in_real_time();
        let devices: [(&str, Box<dyn Driver>); 2] =
            [("mount", Box::new(mount)), ("camera", Box::new(camera))];
        for (id, driver) in devices {
            let config = OwnerConfig {
                poll_interval: Duration::from_millis(50),
                command_deadline: Duration::from_secs(60),
            };
            rig.add(DeviceId::new(id), driver, config).unwrap();
        }
        for device in rig.devices() {
            assert!(device.settled(Duration::from_secs(20)).await);
        }
        let rig = Arc::new(rig);
        let pace = Pace {
            first_wait: Duration::from_millis(20),
            longest_wait: Duration::from_millis(100),
            parks: Duration::from_secs(3),
            stops: Duration::from_secs(5),
        };
        let safety = Safety::with_pace(rig.clone(), pace);
        safety.begin();
        safety.set(watched(&server)).unwrap();
        Self {
            server,
            rig,
            safety,
            told,
        }
    }

    async fn until(&self, what: &str, is: impl Fn(&SafetyState) -> bool) -> SafetyState {
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(30) {
            let state = self.safety.state();
            if is(&state) {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never {what}: {:#?}", self.safety.state());
    }

    async fn until_safe(&self) {
        self.until("safe", |s| s.verdict == SafetyVerdict::Safe {})
            .await;
    }

    /// Waits until it is not safe, and all is done about it.
    async fn until_done(&self) -> SafetyState {
        let done = |s: &SafetyState| matches!(s.verdict, SafetyVerdict::Unsafe { .. }) && !s.acting;
        self.until("done", done).await
    }

    fn story(&self) -> Vec<JournalRecord> {
        let entries = self.rig.journal().recent(None, 1000).unwrap();
        entries.into_iter().rev().map(|e| e.record).collect()
    }

    fn acted(&self) -> Vec<(SafetyAction, Option<String>)> {
        let acts = self.story().into_iter().filter_map(|r| match r {
            JournalRecord::SafetyActed { action, problem } => Some((action, problem)),
            _ => None,
        });
        acts.collect()
    }

    async fn mount(&self, is: impl Fn(&MountState) -> bool) -> MountState {
        let begun = Instant::now();
        loop {
            match self.rig.get("mount").unwrap().summary().state {
                Some(DeviceState::Mount(m)) if is(&m) => return m,
                other if begun.elapsed() > Duration::from_secs(20) => panic!("{other:?}"),
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    }

    async fn tell(&self, command: DeviceCommand) -> Result<(), DeviceError> {
        self.rig.get("mount").unwrap().command(command).await
    }

    fn expose(&self, frame: DeviceCommand) -> JoinHandle<Result<(), DeviceError>> {
        let rig = self.rig.clone();
        tokio::spawn(async move { rig.get("camera").unwrap().command(frame).await })
    }

    fn told(&self, what: &DeviceCommand) -> usize {
        self.told
            .lock()
            .unwrap()
            .iter()
            .filter(|c| *c == what)
            .count()
    }
}

const SLEW: DeviceCommand = DeviceCommand::Slew {
    ra_hours: 6.0,
    dec_degrees: 10.0,
};

fn both(server: &Server) -> SafetySettings {
    settings([
        server.source(SafetyKind::Monitor, SafetyResponse::Park),
        server.source(SafetyKind::Roof, SafetyResponse::Stop),
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn it_parks_when_the_weather_turns() {
    let bench = Bench::new(|s| s.weather(SafetyResponse::Park)).await;
    // not known yet is not safe, but no reason to stop anyone
    assert!(bench.safety.refuses(true).is_some());
    bench.until_safe().await;
    assert_eq!(bench.safety.refuses(false), None);
    assert_eq!(bench.acted(), []);

    let frame = bench.expose(DeviceCommand::look(30.0));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let stops = bench.rig.get("mount").unwrap().stops_by_people();
    bench.server.sky().safe = false;
    bench.mount(|m| m.parked).await;
    let frame = frame.await.unwrap();
    assert!(matches!(frame, Err(DeviceError::Aborted(_))), "{frame:?}");
    let state = bench.until_done().await;
    assert_eq!(state.sources[0].phase, SafetyPhase::Unsafe);
    assert_eq!(bench.acted(), [(SafetyAction::Parked, None)]);
    assert_eq!(bench.safety.acts(), 1);
    let mount = bench.rig.get("mount").unwrap();
    assert_eq!(mount.stops_by_people(), stops, "nobody stopped it");
    assert!(mount.stops() > stops);

    // whoever goes on after that may
    bench.tell(DeviceCommand::Unpark {}).await.unwrap();
    bench
        .tell(DeviceCommand::Tracking { enabled: true })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(bench.acted().len(), 1);

    // and the next time it does it again
    bench.server.sky().safe = true;
    bench.until_safe().await;
    bench.server.sky().safe = false;
    bench.mount(|m| m.parked).await;
    bench.until_done().await;
    assert_eq!(bench.acted().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rig_that_stands_still_is_left_alone() {
    let still = MountState {
        tracking: false,
        ..standing()
    };
    let bench = Bench::with(still, false, |s| s.weather(SafetyResponse::Park)).await;
    bench.until_safe().await;
    let dark = DeviceCommand::Expose {
        seconds: 1.5,
        image_type: ImageType::Dark,
        save: false,
        object: None,
    };
    let dark = bench.expose(dark);
    bench.server.sky().safe = false;
    bench.until_done().await;
    // darks need no sky
    dark.await.unwrap().unwrap();
    assert_eq!(
        (bench.acted(), bench.told(&DeviceCommand::Park {})),
        (vec![], 0)
    );

    // but someone who only waits for the next frame counts
    bench.server.sky().safe = true;
    bench.until_safe().await;
    let _enlisted = bench.safety.enlist();
    bench.server.sky().safe = false;
    bench.mount(|m| m.parked).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_moves_under_a_roof_that_is_not_open() {
    let bench = Bench::new(both).await;
    bench.until_safe().await;
    bench.tell(SLEW).await.unwrap();

    bench.server.sky().shutter = 3;
    let state = bench.until_done().await;
    assert!(state.blocked.is_some_and(|why| why.contains("closing")));
    bench.mount(|m| !m.tracking && !m.parked).await;
    assert_eq!(bench.acted(), [(SafetyAction::Stopped, None)]);
    let pulse = DeviceCommand::PulseGuide {
        direction: GuideDirection::West,
        milliseconds: 100,
    };
    let moves = [
        SLEW,
        DeviceCommand::Park {},
        DeviceCommand::Unpark {},
        DeviceCommand::Tracking { enabled: true },
        pulse,
    ];
    for command in moves {
        let refused = bench.tell(command.clone()).await;
        let why = matches!(&refused, Err(DeviceError::Rejected(why)) if why.contains("Roof"));
        assert!(why, "{command:?}: {refused:?}");
    }
    // what stops it always may
    bench.tell(DeviceCommand::Abort {}).await.unwrap();
    bench
        .tell(DeviceCommand::Tracking { enabled: false })
        .await
        .unwrap();

    // rain under a shut roof stops it, and it parks once the roof is open
    bench.server.sky().safe = false;
    bench.until_done().await;
    assert_eq!(bench.told(&DeviceCommand::Park {}), 0);
    bench.server.sky().shutter = 0;
    bench.mount(|m| m.parked).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_roof_the_telescope_fits_under_does_not_hold_it() {
    let bench = Bench::new(|s| {
        let mut both = both(s);
        both.sources[1].clears = true;
        both.sources[1].response = SafetyResponse::Park;
        both
    })
    .await;
    bench.until_safe().await;
    bench.server.sky().shutter = 1;
    bench.mount(|m| m.parked).await;
    assert_eq!(bench.until_done().await.blocked, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mount_that_does_not_park_is_stopped() {
    let bench = Bench::with(standing(), true, |s| s.weather(SafetyResponse::Park)).await;
    bench.until_safe().await;
    bench.server.sky().safe = false;
    // slewing as far as it says, until it is told that it need not
    let state = bench.until("acting", |s| s.acting).await;
    assert!(state.acting);
    bench.until_done().await;
    let acted = bench.acted();
    let [(SafetyAction::Stopped, Some(problem))] = acted.as_slice() else {
        panic!("{acted:?}");
    };
    assert!(problem.contains("did not park"), "{problem}");
    assert!(!problem.contains("still be moving"), "{problem}");
    bench.mount(|m| !m.slewing && !m.tracking).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_in_trouble_is_borne_for_a_while() {
    let bench = Bench::new(|s| {
        let mut one = s.weather(SafetyResponse::Hold);
        one.sources[0].timing.as_mut().unwrap().failed_checks = 5;
        one
    })
    .await;
    bench.until_safe().await;
    bench.server.sky().mood = Mood::Status(502);
    let grace = |s: &SafetyState| s.sources[0].phase == SafetyPhase::Grace;
    let state = bench.until("in grace", grace).await;
    // it goes on, but does not count as good news
    assert!(state.sources[0].permits);
    assert_eq!(state.verdict, SafetyVerdict::Safe {});
    let state = bench.until_done().await;
    assert_eq!(state.sources[0].phase, SafetyPhase::Unsafe);
    assert!(state.sources[0].reason.contains("502"));
    // it only holds
    assert_eq!(bench.acted(), []);
    bench.server.sky().mood = Mood::Well;
    bench.until_safe().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_makes_no_sense_counts_at_once() {
    let bench = Bench::new(|s| s.weather(SafetyResponse::Hold)).await;
    let nonsense = [
        Mood::Says(r#"{"Value":true}"#),
        Mood::Says("<html>Welcome</html>"),
        Mood::Status(404),
        // which is followed nowhere, not even to where it is safe
        Mood::Elsewhere,
    ];
    for mood in nonsense {
        bench.server.sky().mood = Mood::Well;
        bench.until_safe().await;
        bench.server.sky().mood = mood;
        let state = bench.until_done().await;
        assert_eq!(state.sources[0].phase, SafetyPhase::Faulted, "{mood:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_comes_too_late_is_none() {
    let bench = Bench::new(|s| {
        let mut one = s.weather(SafetyResponse::Hold);
        one.sources[0].timing.as_mut().unwrap().timeout_seconds = 0.3;
        one
    })
    .await;
    bench.until_safe().await;
    bench.server.sky().mood = Mood::Slow(Duration::from_millis(900));
    let state = bench.until_done().await;
    assert!(state.sources[0].reason.contains("in time"), "{state:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_connects_only_what_it_was_told_to() {
    let bench = Bench::new(|s| {
        s.sky().connected = false;
        s.weather(SafetyResponse::Hold)
    })
    .await;
    let given_up = |s: &SafetyState| s.sources[0].phase == SafetyPhase::Unsafe;
    let state = bench.until("given up", given_up).await;
    assert!(state.sources[0].reason.contains("not connected"));
    let puts = || {
        bench
            .server
            .sky()
            .asked
            .iter()
            .filter(|a| a.starts_with("PUT"))
            .count()
    };
    assert_eq!(puts(), 0);

    let mut now = bench.safety.settings();
    now.sources[0].connect = true;
    bench.safety.set(now).unwrap();
    bench.until_safe().await;
    assert_eq!(puts(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn someone_can_answer_for_a_source() {
    let bench = Bench::new(|s| s.weather(SafetyResponse::Park)).await;
    bench.until_safe().await;
    bench.server.sky().safe = false;
    bench.until_done().await;
    let over = |minutes| SafetyOverride {
        source: "Weather".into(),
        minutes,
    };
    assert!(bench.safety.answer_for(&over(1000.0)).is_err());
    assert!(bench.safety.answer_for(&over(0.0)).is_err());
    let state = bench.safety.answer_for(&over(0.02)).unwrap();
    assert_eq!(state.verdict, SafetyVerdict::Safe {});
    // it still says what the source says
    assert_eq!(state.sources[0].phase, SafetyPhase::Unsafe);
    // which counts again after that, for the mount too
    bench.tell(DeviceCommand::Unpark {}).await.unwrap();
    bench
        .tell(DeviceCommand::Tracking { enabled: true })
        .await
        .unwrap();
    bench.until_done().await;
    bench.mount(|m| m.parked).await;
    let story = bench.story();
    let ended = |r: &JournalRecord| matches!(r, JournalRecord::SafetyOverrideEnded { .. });
    assert_eq!(story.iter().filter(|r| ended(r)).count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn plans_wait_until_it_has_been_safe_for_a_while() {
    let bench = Bench::new(|s| SafetySettings {
        resume_minutes: 0.02,
        ..s.weather(SafetyResponse::Hold)
    })
    .await;
    // not at the start, when nothing was wrong
    bench
        .until("safe or settling", |s| {
            !matches!(s.verdict, SafetyVerdict::Unsafe { .. })
        })
        .await;
    assert_eq!(bench.safety.refuses(false), None);
    bench.server.sky().safe = false;
    bench.until_done().await;
    bench.server.sky().safe = true;
    let settling = |s: &SafetyState| matches!(s.verdict, SafetyVerdict::Settling { .. });
    bench.until("settling", settling).await;
    assert!(bench.safety.refuses(false).unwrap().until_ms.is_some());
    bench.until_safe().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_one_source_leaves_the_others_known() {
    let bench = Bench::new(both).await;
    bench.until_safe().await;
    let mut now = bench.safety.settings();
    now.sources[0].response = SafetyResponse::Hold;
    let state = bench.safety.set(now.clone()).unwrap();
    assert_eq!(state.verdict, SafetyVerdict::Safe {});
    now.sources[1].timing.as_mut().unwrap().safe_readings = 3;
    let state = bench.safety.set(now.clone()).unwrap();
    let phases: Vec<_> = state.sources.iter().map(|s| s.phase).collect();
    assert_eq!(phases, [SafetyPhase::Safe, SafetyPhase::Unknown]);
    // the roof is not known to be open, so the mount waits
    assert!(bench.tell(SLEW).await.is_err());
    bench.until_safe().await;
    now.sources.clear();
    let state = bench.safety.set(now).unwrap();
    assert_eq!(state.verdict, SafetyVerdict::Unwatched {});
    assert_eq!(bench.safety.refuses(true), None);
    assert!(bench.safety.refuses(false).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn it_is_kept_and_what_cannot_be_read_is_not_safe() {
    let folder = tempfile::tempdir().unwrap();
    let server = Server::start().await;
    let new = || {
        let rig = Rig::new(Arc::new(Journal::in_memory().unwrap()));
        let safety = Safety::new(Arc::new(rig));
        safety.keep_in(folder.path().into());
        safety
    };
    let safety = new();
    assert_eq!(safety.state().verdict, SafetyVerdict::Unwatched {});
    let wanted = both(&server);
    safety.set(wanted.clone()).unwrap();
    let again = new();
    assert_eq!(again.settings(), wanted);
    assert!(matches!(
        again.state().verdict,
        SafetyVerdict::Unsafe { .. }
    ));

    let mut twice = wanted.clone();
    twice.sources[0].name = "Rain".into();
    twice.sources.push(wanted.sources[0].clone());
    let why = safety.set(twice).unwrap_err().to_string();
    assert!(why.contains("same device"), "{why}");

    std::fs::write(folder.path().join(capture_safety::FILE), "{").unwrap();
    let broken = new();
    assert!(broken.refuses(true).is_some());
    assert!(broken.state().blocked.is_some());
    broken.set(SafetySettings::default()).unwrap();
    assert_eq!(broken.refuses(true), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_counts_for_nothing() {
    let server = Server::start().await;
    let source = server.source(SafetyKind::Roof, SafetyResponse::Stop);
    let read = Safety::test(source.clone()).await.unwrap();
    let open = SafetyReading {
        safe: true,
        roof: Some(RoofState::Open),
    };
    assert_eq!((read.reading, read.problem), (Some(open), None));
    server.sky().shutter = 9;
    let read = Safety::test(source.clone()).await.unwrap();
    assert!(read.reading.is_none() && read.problem.is_some());
    let nowhere = SafetySource {
        address: "not one".into(),
        timing: Some(quick()),
        ..source
    };
    assert!(Safety::test(nowhere).await.is_err());
}
