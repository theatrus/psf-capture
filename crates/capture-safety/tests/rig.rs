//! A simulated rig, and a stand-in for the Alpaca server that watches the
//! weather and the roof.

#[path = "attended/mod.rs"]
mod attended;
#[path = "attended/dome.rs"]
mod dome;
mod fake;

use capture_device::{DeviceError, Driver, DriverInfo, Interrupt, OwnerConfig, Rig, not_for};
use capture_driver_sim::SimCamera;
use capture_safety::{Pace, RoofPace, Safety};
use capture_store::Journal;
use capture_types::*;
use fake::{Mood, Server, quick, settings};
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// Someone moves it with its hand controller.
    pushed: Arc<AtomicBool>,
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
        controls: None,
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
        if self.pushed.swap(false, Ordering::SeqCst) {
            (self.now.parked, self.now.slewing) = (false, true);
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
    pushed: Arc<AtomicBool>,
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
        Self::with_panel(now, stuck, watched, None).await
    }

    async fn with_panel(
        now: MountState,
        stuck: bool,
        watched: impl FnOnce(&Server) -> SafetySettings,
        panel: Option<Box<dyn Driver>>,
    ) -> Self {
        let server = Server::start().await;
        let told = Arc::new(Mutex::new(Vec::new()));
        let pushed = Arc::new(AtomicBool::new(false));
        let mount = Mount {
            pushed: pushed.clone(),
            now,
            until: None,
            told: told.clone(),
            stuck,
        };
        let mut rig = Rig::new(Arc::new(Journal::in_memory().unwrap()));
        let camera = SimCamera::new(320, 240).with_cooler(80.).in_real_time();
        let devices: [(&str, Box<dyn Driver>); 2] =
            [("mount", Box::new(mount)), ("camera", Box::new(camera))];
        for (id, driver) in devices.into_iter().chain(panel.map(|p| ("panel", p))) {
            let config = OwnerConfig {
                poll_interval: Duration::from_millis(50),
                command_deadline: Duration::from_secs(60),
            };
            rig.add(DeviceId::new(id), driver, config).unwrap();
        }
        for device in rig.devices() {
            assert!(device.settled(Duration::from_secs(20)).await);
        }
        rig.set_light_path(DeviceId::new("camera"), vec![DeviceId::new("mount")]);
        let rig = Arc::new(rig);
        let pace = Pace {
            first_wait: Duration::from_millis(20),
            longest_wait: Duration::from_millis(100),
            parks: Duration::from_secs(3),
            stops: Duration::from_secs(5),
            roof: RoofPace {
                closes: Duration::from_secs(20),
                begins: Duration::from_secs(1),
                answers: Duration::from_secs(5),
            },
        };
        let safety = Safety::with_pace(rig.clone(), pace);
        safety.set_real_mount(true);
        safety.begin();
        safety.set(watched(&server)).unwrap();
        Self {
            server,
            rig,
            safety,
            told,
            pushed,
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
            JournalRecord::SafetyActed {
                action, problem, ..
            } => Some((action, problem)),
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

fn reading(server: &Server, metric: SafetyMetric, threshold: f64) -> SafetySource {
    let mut source = server.source(SafetyKind::Limit, SafetyResponse::Hold);
    source.limit = Some(SafetyLimit { metric, threshold });
    source.name = format!("{metric:?}");
    if source.local() {
        source.address.clear();
    }
    source
}

#[tokio::test(flavor = "multi_thread")]
async fn numeric_crossing_age_loss_and_recovery_use_the_individual_sensor() {
    let bench = Bench::new(|s| {
        settings([
            reading(s, SafetyMetric::WindSpeed, 6.),
            reading(s, SafetyMetric::Humidity, 85.),
        ])
    })
    .await;
    bench.until_safe().await;
    let weather = bench.safety.state().sources;
    assert_eq!(weather[0].reading.unwrap().sample.unwrap().value, 2.5);
    assert_eq!(weather[1].reading.unwrap().sample.unwrap().value, 45.);
    bench.server.sky().wind = 6.1;
    let state = bench
        .until("wind hold", |s| s.sources[0].phase == SafetyPhase::Unsafe)
        .await;
    assert!(state.sources[0].reason.contains("max 6 m/s"));
    assert!(bench.safety.forbids().is_some());
    assert!(state.sources[1].permits);
    let manual = bench
        .expose(DeviceCommand::look(0.1))
        .await
        .unwrap()
        .unwrap_err();
    assert!(manual.to_string().contains("WindSpeed"));
    bench.server.sky().wind = 6.;
    bench.until_safe().await;
    // A new HTTP response with an old reading cannot renew the evidence.
    bench.server.sky().age = 99.;
    let state = bench
        .until("stale sensor", |s| s.sources[0].phase == SafetyPhase::Stale)
        .await;
    assert!(!state.sources[0].permits);
    bench.server.sky().age = 0.;
    bench.until_safe().await;
    bench.server.sky().mood = Mood::Status(500);
    bench
        .until("missing sensor", |s| {
            s.sources[0].phase == SafetyPhase::Faulted && !s.sources[0].permits
        })
        .await;
    bench.server.sky().mood = Mood::Well;
    bench.until_safe().await;
    let changed = bench
        .safety
        .set(settings([reading(
            &bench.server,
            SafetyMetric::WindSpeed,
            2.,
        )]))
        .unwrap();
    assert!(!changed.sources[0].permits);
    bench
        .until("new threshold", |s| {
            s.sources[0].phase == SafetyPhase::Unsafe
        })
        .await;
    bench.server.sky().wind = -1.;
    bench
        .until("invalid sensor", |s| {
            s.sources[0].phase == SafetyPhase::Faulted
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn local_limits_are_required_but_cannot_replace_a_weather_watch() {
    let bench = Bench::new(|s| settings([reading(s, SafetyMetric::SunAltitude, 90.)])).await;
    let state = bench
        .until("missing site", |s| {
            s.sources[0].phase == SafetyPhase::Faulted
        })
        .await;
    assert!(state.sources[0].reason.contains("site"));
    assert!(bench.safety.forbids().is_some());
    bench.rig.set_site(48., 7.);
    let state = bench
        .until("sun below maximum", |s| s.sources[0].permits)
        .await;
    assert!(
        state.sources[0]
            .reading
            .unwrap()
            .sample
            .unwrap()
            .value
            .abs()
            <= 90.
    );
    assert_eq!(state.verdict, SafetyVerdict::Unwatched {});
    assert!(bench.safety.refuses(false).is_some());
    let mut new = reading(&bench.server, SafetyMetric::SunAltitude, -90.);
    new.response = SafetyResponse::Stop;
    bench.safety.set(settings([new])).unwrap();
    bench
        .until("sun hold", |s| s.sources[0].phase == SafetyPhase::Unsafe)
        .await;
    let disk = reading(&bench.server, SafetyMetric::DiskFree, 2.);
    let sample = bench.safety.test_here(disk).await.unwrap();
    assert!(sample.problem.is_some() && sample.reading.is_none());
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
        settings: None,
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
    // Manual overrides never authorize automated temperature moves.
    assert!(bench.rig.get("camera").unwrap().may_adjust_focus().is_err());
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
        sample: None,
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

/// Settings by which the roof closes when the weather turns.
fn closing(server: &Server) -> SafetySettings {
    settings([
        server.source(SafetyKind::Monitor, SafetyResponse::Close),
        server.roof(),
    ])
}

const CLOSE: &str = "PUT closeshutter";

impl Bench {
    async fn until_shut(&self) {
        let shut = |s: &SafetyState| {
            let roof = s.sources.iter().find(|s| s.name == "Roof").unwrap();
            roof.reading
                .is_some_and(|r| r.roof == Some(RoofState::Closed))
                && !s.acting
        };
        self.until("shut", shut).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_roof_closes_over_a_parked_mount() {
    let bench = Bench::new(closing).await;
    bench.until_safe().await;
    let watch = bench.server.times("GET cansetshutter");
    assert_eq!(watch, 0, "nobody thinks of closing it");
    bench.server.sky().closes = Some(Duration::from_millis(1500));
    bench.server.sky().safe = false;
    bench
        .until("parking", |s| s.step == Some(SafetyStep::Parking))
        .await;
    assert_eq!(bench.server.times(CLOSE), 0);
    let state = bench
        .until("closing", |s| s.step == Some(SafetyStep::Closing))
        .await;
    assert!(state.blocked.is_some(), "{state:?}");
    let mount = bench.mount(|_| true).await;
    assert!(mount.parked && !mount.tracking);
    // and it stays there
    let unpark = bench.tell(DeviceCommand::Unpark {}).await;
    assert!(
        matches!(unpark, Err(DeviceError::Rejected(_))),
        "{unpark:?}"
    );
    bench.until_shut().await;
    assert_eq!(bench.acted(), [(SafetyAction::Closed, None)]);
    assert_eq!(bench.server.times(CLOSE), 1);
    let state = bench.safety.state();
    assert_eq!((state.step, state.trouble), (None, None));
    assert!(state.blocked.unwrap().contains("closed"));

    // it was told before, not after
    let story = bench.story();
    let at = |is: fn(&JournalRecord) -> bool| story.iter().position(is).unwrap();
    let told = at(|r| matches!(r, JournalRecord::RoofClosing { .. }));
    assert!(told < at(|r| matches!(r, JournalRecord::SafetyActed { .. })));

    // nothing opens it, and nothing is done again while it rains
    tokio::time::sleep(Duration::from_millis(500)).await;
    bench.server.sky().safe = true;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(bench.safety.refuses(true).is_some());
    let puts = |s: &Server| {
        s.sky()
            .asked
            .iter()
            .filter(|a| a.starts_with("PUT"))
            .count()
    };
    assert_eq!(puts(&bench.server), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_roof_waits_for_a_mount_that_does_not_park() {
    let bench = Bench::with(standing(), true, closing).await;
    bench.until_safe().await;
    bench.server.sky().safe = false;
    let state = bench.until("in trouble", |s| s.trouble.is_some()).await;
    let trouble = state.trouble.unwrap();
    assert!(
        trouble.contains("did not park") && trouble.contains("Roof was not closed"),
        "{trouble}"
    );
    assert_eq!(bench.server.times(CLOSE), 0);
    // it is safe again before it could be
    bench.server.sky().safe = true;
    bench
        .until("left alone", |s| !s.acting && s.trouble.is_none())
        .await;
    assert_eq!(bench.server.times(CLOSE), 0);
    bench.mount(|m| !m.slewing && !m.tracking).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mount_that_lost_its_place_keeps_the_roof_open() {
    let lost = MountState {
        position_state: PositionState::Unknown,
        parked: true,
        tracking: false,
        ..standing()
    };
    let bench = Bench::with(lost, false, closing).await;
    bench.until_safe().await;
    bench.safety.close_roof().unwrap();
    let state = bench.until("done", |s| !s.acting).await;
    assert!(state.trouble.unwrap().contains("where it points"));
    assert_eq!(bench.server.times(CLOSE), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_simulated_roof_believes_a_simulated_mount() {
    let bench = Bench::new(closing).await;
    bench.safety.set_real_mount(false);
    bench.until_safe().await;
    bench.safety.close_roof().unwrap();
    let state = bench.until("done", |s| !s.acting).await;
    assert!(state.trouble.unwrap().contains("simulated"));
    assert_eq!(bench.server.times(CLOSE), 0);

    let mut now = bench.safety.settings();
    now.sources[1].simulated = true;
    bench.safety.set(now).unwrap();
    bench.safety.close_roof().unwrap();
    bench.until_shut().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dome_does_not_wait_for_the_mount() {
    let bench = Bench::with(standing(), true, |s| {
        let mut both = closing(s);
        both.sources[1].clears = true;
        both
    })
    .await;
    bench.until_safe().await;
    bench.server.sky().safe = false;
    let shut = |s: &SafetyState| s.sources[1].reason == "It is closed";
    bench.until("shut", shut).await;
    // A concurrent park can replace the short-lived Closing display.
    // The dome must start before the first completed safety response,
    // even though this simulated mount cannot park.
    let story = bench.story();
    let closing = story
        .iter()
        .position(|r| matches!(r, JournalRecord::RoofClosing { .. }))
        .unwrap();
    assert!(
        !story[..closing]
            .iter()
            .any(|r| matches!(r, JournalRecord::SafetyActed { .. }))
    );
    assert_eq!(bench.server.times(CLOSE), 1);
    assert!(!bench.mount(|_| true).await.parked);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_roof_closes_over_a_rig_that_stands_still() {
    let still = MountState {
        tracking: false,
        ..standing()
    };
    let bench = Bench::with(still, false, closing).await;
    bench.until_safe().await;
    bench.server.sky().safe = false;
    bench.until_shut().await;
    assert_eq!(bench.acted(), [(SafetyAction::Closed, None)]);

    // but a shut one is no reason to do anything
    bench.server.sky().safe = true;
    let dry = |s: &SafetyState| s.sources[0].permits;
    bench.until("dry", dry).await;
    bench.server.sky().safe = false;
    bench.until("wet", |s| !dry(s) && !s.acting).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(bench.acted().len(), 1);
    assert_eq!(bench.server.times(CLOSE), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_roof_that_does_not_close_is_told_again() {
    let bench = Bench::new(closing).await;
    bench.until_safe().await;
    bench.server.sky().closes = None;
    bench.server.sky().safe = false;
    let state = bench.until("in trouble", |s| s.trouble.is_some()).await;
    assert!(state.trouble.unwrap().contains("does not"));
    assert!(matches!(state.verdict, SafetyVerdict::Unsafe { .. }));
    bench.server.sky().closes = Some(Duration::from_millis(100));
    bench.until_shut().await;
    assert!(bench.server.times(CLOSE) > 1);
    assert_eq!(bench.told(&DeviceCommand::Park {}), 1, "it was parked");
    assert_eq!(bench.acted().last(), Some(&(SafetyAction::Closed, None)));
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_stops_the_roof_too() {
    let bench = Bench::new(closing).await;
    bench.until_safe().await;
    bench.server.sky().closes = Some(Duration::from_secs(600));
    bench.server.sky().safe = false;
    bench
        .until("closing", |s| s.step == Some(SafetyStep::Closing))
        .await;
    while bench.server.times(CLOSE) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    bench.safety.stop();
    let state = bench.until("stopped", |s| !s.acting).await;
    assert!(state.trouble.unwrap().contains("Someone stopped it"));
    assert_eq!(bench.server.times("PUT abortslew"), 1);
    // it is left to that person, though it still rains
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(bench.server.times(CLOSE), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drill_does_all_of_it() {
    let bench = Bench::new(closing).await;
    let wanted = |source: &str| SafetyDrill {
        source: source.into(),
    };
    bench.until_safe().await;
    assert!(bench.safety.drill(&wanted("Rain")).is_err());
    let state = bench.safety.drill(&wanted("Weather")).unwrap();
    assert!(state.sources[0].drill && state.acting);
    assert!(
        bench.safety.drill(&wanted("Weather")).is_err(),
        "one at a time"
    );
    assert!(bench.safety.emergency().at_once || !bench.safety.emergency().roofs.is_empty());
    bench.until_shut().await;
    let last = bench.story().into_iter().rev().find_map(|r| match r {
        JournalRecord::SafetyActed {
            action,
            problem,
            cause,
            seconds,
        } => Some((action, problem, cause, seconds.is_some())),
        _ => None,
    });
    let good = (SafetyAction::Closed, None, SafetyCause::Drill, true);
    assert_eq!(last, Some(good));
    let state = bench.until("over", |s| !s.sources[0].drill).await;
    assert!(state.sources[0].reading.is_none_or(|r| r.safe));
    assert!(!bench.safety.emergency().at_once);
}

fn hour_at(hours: f64) -> u64 {
    capture_astro::sidereal_zero(hours, capture_device::frame::now_ms())
}

#[test]
fn clearance_interpolates_across_north_and_rejects_bad_profiles() {
    let mut limits = MountLimits {
        min_altitude: 8.,
        horizon: vec![
            HorizonPoint {
                azimuth: 10.,
                altitude: 10.,
            },
            HorizonPoint {
                azimuth: 350.,
                altitude: 30.,
            },
        ],
        ..Default::default()
    };
    limits.check().unwrap();
    assert_eq!(limits.floor(0.), 20.);
    assert_eq!(limits.floor(360.), 20.);
    assert_eq!(limits.floor(-10.), 30.);
    assert_eq!(limits.floor(10.), 10.);
    limits.horizon[1].azimuth = 10.;
    assert!(limits.check().is_err());
    limits.horizon.truncate(1);
    assert_eq!(limits.floor(43.), 10.);
    limits.max_altitude = 8.;
    assert!(limits.check().is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn clearance_blocks_slews_and_blind_homing_but_allows_stopping_and_parking() {
    let m = MountState {
        position_state: PositionState::Known,
        sidereal_zero_ms: Some(hour_at(5.)),
        ..standing()
    };
    let b = Bench::with(m, false, |_| SafetySettings::default()).await;
    b.safety
        .set_clearance(
            MountLimits {
                min_altitude: 10.,
                max_declination: 75.,
                ..Default::default()
            },
            (0., 0.),
        )
        .unwrap();
    let slew = |ra_hours, dec_degrees| DeviceCommand::Slew {
        ra_hours,
        dec_degrees,
    };
    for (cmd, why) in [
        (slew(17., 0.), "Horizon"),
        (slew(6., 80.), "Declination"),
        (DeviceCommand::FindHome {}, "home clearance"),
    ] {
        let error = b.tell(cmd.clone()).await.unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
        assert_eq!(b.told(&cmd), 0);
    }
    b.tell(slew(4., 40.)).await.unwrap();
    b.tell(DeviceCommand::Abort {}).await.unwrap();
    b.tell(DeviceCommand::Tracking { enabled: false })
        .await
        .unwrap();
    b.tell(DeviceCommand::Park {}).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn clearance_respects_position_trust_and_home_procedures() {
    for (position_state, homing, can_home) in [
        (PositionState::Unknown, Homing::GoTo, false),
        (PositionState::Assumed, Homing::GoTo, false),
        (PositionState::Unknown, Homing::Search, true),
    ] {
        let m = MountState {
            position_state,
            homing,
            tracking: false,
            ..standing()
        };
        let b = Bench::with(m, false, |_| SafetySettings::default()).await;
        b.safety
            .set_clearance(
                MountLimits {
                    home_clear: true,
                    min_altitude: -90.,
                    ..Default::default()
                },
                (0., 0.),
            )
            .unwrap();
        let mount = b.rig.get("mount").unwrap();
        assert_eq!(mount.may(&DeviceCommand::FindHome {}).is_ok(), can_home);
        let error = b
            .tell(DeviceCommand::Slew {
                ra_hours: 0.,
                dec_degrees: 0.,
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("position"), "{error}");
        assert!(mount.may(&DeviceCommand::ConfirmPosition {}).is_ok());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn clearance_checks_actual_pier_sides_stops_tracking_and_reports_the_cause() {
    let pier = PierLimits {
        east_min: 0.,
        east_max: 11.,
        west_min: -11.,
        west_max: 0.,
    };
    for (side, lst, why) in [
        (Some(PierSide::East), 4., "East pier"),
        (Some(PierSide::West), 6., "West pier"),
        (None, 5., "Pier side unknown"),
    ] {
        let m = MountState {
            position_state: PositionState::Known,
            pier_side: side,
            sidereal_zero_ms: Some(hour_at(lst)),
            ..standing()
        };
        let b = Bench::with(m, false, |_| SafetySettings::default()).await;
        b.safety
            .set_clearance(
                MountLimits {
                    pier: Some(pier),
                    ..Default::default()
                },
                (0., 0.),
            )
            .unwrap();
        let camera = b.rig.get("camera").unwrap();
        let err = camera.command(DeviceCommand::look(0.01)).await.unwrap_err();
        assert!(err.to_string().contains(why), "{err}");
        b.until("limit", |s| {
            s.mount_limit.as_deref().is_some_and(|r| r.contains(why))
        })
        .await;
        b.mount(|m| !m.tracking).await;
        assert!(
            b.story()
                .iter()
                .any(|r| matches!(r,JournalRecord::MountLimit{reason} if reason.contains(why)))
        );
        assert!(
            b.tell(DeviceCommand::Tracking { enabled: true })
                .await
                .is_err()
        );
        b.tell(DeviceCommand::Park {}).await.unwrap();
    }
}

async fn warming(seconds: u32) -> Bench {
    let bench = Bench::new(|s| SafetySettings {
        warm_up: Some(WarmUp { seconds, to_c: 4 }),
        ..s.weather(SafetyResponse::Park)
    })
    .await;
    bench.until_safe().await;
    let camera = bench.rig.get("camera").unwrap();
    camera
        .command(DeviceCommand::Cool { target_c: 0 })
        .await
        .unwrap();
    bench.until("cold",|_|matches!(camera.snapshot().state,Some(DeviceState::Camera(c)) if c.temperature_c==Some(0.))).await;
    bench.safety.shut_down().unwrap();
    bench
        .until("ramp", |s| s.step == Some(SafetyStep::Warming))
        .await;
    bench.mount(|m| m.parked).await;
    bench
}

#[tokio::test(flavor = "multi_thread")]
async fn warm_up_starts_after_parking_and_finishes_with_the_cooler_off() {
    let bench = warming(2).await;
    bench.until("done", |s| !s.acting).await;
    let targets: Vec<_> = bench
        .story()
        .into_iter()
        .filter_map(|r| match r {
            JournalRecord::CommandIssued {
                command: DeviceCommand::Cool { target_c },
                ..
            } => Some(Some(target_c)),
            JournalRecord::CommandIssued {
                command: DeviceCommand::CoolerOff {},
                ..
            } => Some(None),
            _ => None,
        })
        .collect();
    assert_eq!(
        targets,
        vec![Some(0), Some(1), Some(2), Some(3), Some(4), None]
    );
    assert_eq!(bench.acted(), [(SafetyAction::Parked, None)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn warm_up_yields_to_stop_and_to_a_new_weather_alarm() {
    for emergency in [false, true] {
        let bench = warming(60).await;
        let _use = bench.safety.enlist();
        if emergency {
            bench.server.sky().safe = false;
        } else {
            bench.safety.stop();
        }
        tokio::time::timeout(Duration::from_secs(12),async{
            if emergency {bench.until_done().await;} else {bench.until("stop",|s|!s.acting).await;}
            let camera=bench.rig.get("camera").unwrap();
            bench.until("cooler off",|_|matches!(camera.snapshot().state,Some(DeviceState::Camera(c)) if c.cooler.unwrap().target_c.is_none())).await;
        }).await.unwrap();
        assert!(!bench.story().iter().any(|r|matches!(r,JournalRecord::CommandIssued{command:DeviceCommand::Cool{target_c},..} if *target_c>0)));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rig_is_shut_down() {
    // without a roof too
    let bench = Bench::new(|s| s.weather(SafetyResponse::Park)).await;
    bench.until_safe().await;
    assert!(bench.safety.close_roof().is_err());
    assert_eq!(bench.safety.emergency(), Default::default());
    bench.safety.shut_down().unwrap();
    assert!(bench.safety.shut_down().is_err(), "it is at it");
    bench.mount(|m| m.parked).await;
    bench.until("done", |s| !s.acting).await;
    assert_eq!(bench.acted(), [(SafetyAction::Parked, None)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mount_that_moves_all_the_same_stops_the_roof() {
    let bench = Bench::new(closing).await;
    bench.until_safe().await;
    bench.server.sky().closes = Some(Duration::from_secs(600));
    bench.safety.close_roof().unwrap();
    while bench.server.times(CLOSE) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    bench.pushed.store(true, Ordering::SeqCst);
    let state = bench.until("stopped", |s| !s.acting).await;
    assert!(state.trouble.unwrap().contains("left its park position"));
    assert_eq!(bench.server.times("PUT abortslew"), 1);
    bench.mount(|m| !m.slewing).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reservation_cannot_block_safety_parking_or_warming() {
    let bench = Bench::new(|s| SafetySettings {
        warm_up: Some(WarmUp {
            seconds: 1,
            to_c: 4,
        }),
        ..s.weather(SafetyResponse::Park)
    })
    .await;
    bench.until_safe().await;
    let camera = bench.rig.get("camera").unwrap();
    camera
        .command(DeviceCommand::Cool { target_c: 0 })
        .await
        .unwrap();
    bench.until("cold",|_|matches!(camera.snapshot().state,Some(DeviceState::Camera(c)) if c.temperature_c==Some(0.))).await;
    let actor = CommandActor {
        source: CommandSource::Console,
        account: Some("Rowan".into()),
        token_label: None,
    };
    capture_device::operator::run(actor, async {
        for name in ["mount", "camera"] {
            bench
                .rig
                .reserve_device(ReserveDevice {
                    device: DeviceId::new(name),
                    seconds: 300,
                    reason: None,
                })
                .unwrap();
        }
    })
    .await;
    bench.safety.shut_down().unwrap();
    bench.mount(|m| m.parked).await;
    bench.until("done", |s| !s.acting).await;
    assert_eq!(bench.acted(), [(SafetyAction::Parked, None)]);
    assert!(bench.story().iter().any(|e| matches!(
        e,
        JournalRecord::CommandIssued {
            command: DeviceCommand::CoolerOff {},
            ..
        }
    )));
    assert!(camera.summary().reservation.is_some());
}

#[tokio::test]
async fn parking_does_not_wait_for_a_slow_lamp() {
    struct SlowLamp(Arc<AtomicBool>);
    impl Driver for SlowLamp {
        fn info(&self) -> DriverInfo {
            DriverInfo {
                class: DeviceClass::CoverCalibrator,
                name: "Slow lamp".into(),
                backend: Backend::Simulator,
            }
        }
        fn state(&mut self) -> Result<DeviceState, DeviceError> {
            Ok(DeviceState::CoverCalibrator(PanelState {
                cover: CoverPosition::Absent,
                lamp: LampState::Off,
                brightness: Some(0),
                max_brightness: Some(100),
            }))
        }
        fn command(&mut self, cmd: &DeviceCommand, stop: &Interrupt) -> Result<(), DeviceError> {
            if matches!(cmd, DeviceCommand::Lamp { brightness: 1.. }) {
                let start = Instant::now();
                // A transport call waiting on the lamp cannot poll the interrupt yet.
                while !self.0.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(10) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                return stop.check();
            }
            Ok(())
        }
    }
    let release = Arc::new(AtomicBool::new(false));
    let bench = Bench::with_panel(
        standing(),
        false,
        |s| s.weather(SafetyResponse::Park),
        Some(Box::new(SlowLamp(release.clone()))),
    )
    .await;
    bench.until_safe().await;
    let lamp = bench.rig.get("panel").unwrap();
    let working = lamp.command(DeviceCommand::Lamp { brightness: 25 });
    tokio::pin!(working);
    tokio::select! {
        done=&mut working => panic!("lamp never held the command: {done:?}"),
        _=async {while lamp.snapshot().running.is_none() {tokio::time::sleep(Duration::from_millis(10)).await;}} => {}
    }
    bench.server.sky().safe = false;
    let parked = tokio::time::timeout(Duration::from_secs(4), bench.mount(|m| m.parked)).await;
    release.store(true, Ordering::SeqCst);
    let result = working.await;
    parked.expect("Park must start even when the lamp has not replied");
    assert!(matches!(result, Err(DeviceError::Aborted(_))));
    bench.until_done().await;
    assert_eq!(bench.acted(), [(SafetyAction::Parked, None)]);
}
