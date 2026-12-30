//! Centring with a simulated mount that does not point where it says.

use capture_astro::{Place, j2000, separation_arcsec};
use capture_device::images::Exposure;
use capture_device::{
    Analyst, DeviceError, Driver, DriverInfo, Frame, Interrupt, OwnerConfig, Rig, not_for,
};
use capture_driver_sim::{SimCamera, SimFilterWheel};
use capture_pointing::{Patience, Pointing};
use capture_types::*;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn id(id: &str) -> DeviceId {
    DeviceId::new(id)
}

const M42: Place = (83.8221, -5.3911);

/// What the mount was told, and how it behaves.
struct Told {
    clock: Option<(u64, PierSide)>,
    slews: Vec<(f64, f64)>,
    aborts: usize,
    stall_slew_reply: bool,
    ignore_first_abort: bool,
    /// How long a slew takes.
    slew_time: Duration,
    /// It goes this part of the way, and says so.
    part: f64,
    /// It tracks once it is there.
    tracks: bool,
}

struct Mount {
    told: Arc<Mutex<Told>>,
    state: MountState,
    slew: Option<((f64, f64), Instant)>,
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
        if let Some((to, until)) = self.slew
            && Instant::now() >= until
        {
            let told = self.told.lock().unwrap();
            self.slew = None;
            self.state.slewing = false;
            self.state.ra_hours += told.part * (to.0 - self.state.ra_hours);
            self.state.dec_degrees += told.part * (to.1 - self.state.dec_degrees);
            self.state.tracking = told.tracks;
        }
        if let Some((zero, side)) = self.told.lock().unwrap().clock {
            self.state.sidereal_zero_ms = Some(zero);
            self.state.pier_side = Some(side);
        }
        Ok(DeviceState::Mount(self.state.clone()))
    }
    fn command(&mut self, command: &DeviceCommand, stop: &Interrupt) -> Result<(), DeviceError> {
        let mut told = self.told.lock().unwrap();
        match *command {
            DeviceCommand::Slew {
                ra_hours,
                dec_degrees,
            } => {
                told.slews.push((ra_hours, dec_degrees));
                self.slew = Some(((ra_hours, dec_degrees), Instant::now() + told.slew_time));
                self.state.slewing = true;
                if told.stall_slew_reply {
                    drop(told);
                    let limit = Instant::now() + Duration::from_secs(5);
                    while !stop.is_raised() {
                        if Instant::now() > limit {
                            return Err(DeviceError::Failed("No cancellation".into()));
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            }
            DeviceCommand::Abort {} => {
                told.aborts += 1;
                if told.aborts == 1 && told.ignore_first_abort {
                    return Ok(());
                }
                self.slew = None;
                self.state.slewing = false;
            }
            DeviceCommand::Tracking { enabled } => self.state.tracking = enabled,
            DeviceCommand::Park {} => self.state.parked = true,
            DeviceCommand::Unpark {} => self.state.parked = false,
            _ => return Err(not_for(DeviceClass::Mount, command)),
        }
        Ok(())
    }
}

/// Where the camera really points when the mount says it points somewhere.
/// The number counts the frames, from 1.
type Truth = Arc<dyn Fn(Place, u64) -> Result<Place, String> + Send + Sync>;

struct Solves(Truth, Arc<Mutex<f64>>);

impl Analyst for Solves {
    fn analyse(&mut self, _: &Frame) -> Result<FrameStats, String> {
        Ok(FrameStats::default())
    }
    fn solve(&mut self, exposure: &Exposure) -> Result<PlateSolution, String> {
        let mount = exposure.after.iter().find_map(|d| match &d.state {
            Some(DeviceState::Mount(m)) => Some(m),
            _ => None,
        });
        let mount = mount.ok_or("There is no mount")?;
        assert!(!mount.slewing && mount.tracking, "{mount:?}");
        let summary = &exposure.frame.summary;
        let says = j2000(mount.ra_hours, mount.dec_degrees, summary.started_at_ms);
        let (ra, dec) = (self.0)(says, summary.sequence)?;
        Ok(PlateSolution {
            ra_hours: ra / 15.0,
            dec_degrees: dec,
            scale_arcsec: 1.0,
            rotation_degrees: exposure
                .after
                .iter()
                .find_map(|d| match d.state {
                    Some(DeviceState::Rotator(r)) => Some(if r.travel.reversed {
                        (-r.degrees).rem_euclid(360.)
                    } else {
                        r.degrees
                    }),
                    _ => None,
                })
                .unwrap_or_else(|| *self.1.lock().unwrap()),
            mirrored: false,
            matched_stars: 50,
            rms_arcsec: 0.5,
            mount_offset_arcsec: None,
        })
    }
}

struct Bench {
    hand: Arc<Mutex<f64>>,
    rig: Arc<Rig>,
    pointing: Pointing,
    told: Arc<Mutex<Told>>,
}

const PATIENCE: Patience = Patience {
    settle: Duration::from_millis(30),
    start: Duration::from_millis(200),
    slew: Duration::from_secs(5),
};

async fn bench(
    truth: impl Fn(Place, u64) -> Result<Place, String> + Send + Sync + 'static,
) -> Bench {
    with_motor(truth, None).await
}
async fn with_motor(
    truth: impl Fn(Place, u64) -> Result<Place, String> + Send + Sync + 'static,
    travel: Option<RotatorTravel>,
) -> Bench {
    with_camera(truth, travel, SimCamera::new(64, 48)).await
}
async fn with_camera(
    truth: impl Fn(Place, u64) -> Result<Place, String> + Send + Sync + 'static,
    travel: Option<RotatorTravel>,
    camera: SimCamera,
) -> Bench {
    let truth: Truth = Arc::new(truth);
    let told = Arc::new(Mutex::new(Told {
        clock: None,
        slews: Vec::new(),
        aborts: 0,
        stall_slew_reply: false,
        ignore_first_abort: false,
        slew_time: Duration::from_millis(40),
        part: 1.0,
        tracks: true,
    }));
    let mount = Mount {
        told: told.clone(),
        state: MountState {
            model: None,
            ra_hours: 1.0,
            dec_degrees: 60.0,
            position_state: PositionState::Assumed,
            pier_side: None,
            tracking: false,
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
        },
        slew: None,
    };
    let mut rig = Rig::in_memory().unwrap();
    let hand = Arc::new(Mutex::new(0.));
    let reading = hand.clone();
    rig.set_analysts(Arc::new(move || {
        Box::new(Solves(truth.clone(), reading.clone()))
    }));
    let wheel = SimFilterWheel::new(["L", "Ha"]).with_slot_time(Duration::from_millis(1));
    let devices: [(&str, Box<dyn Driver>); 4] = [
        ("camera", Box::new(camera)),
        ("wheel", Box::new(wheel)),
        ("mount", Box::new(mount)),
        ("other", Box::new(SimCamera::new(64, 48))),
    ];
    for (name, driver) in devices {
        let config = OwnerConfig {
            poll_interval: Duration::from_millis(5),
            ..OwnerConfig::default()
        };
        rig.add(id(name), driver, config).unwrap();
    }
    if let Some(travel) = travel {
        rig.add(
            id("rotator"),
            Box::new(capture_driver_sim::SimRotator::new(travel)),
            OwnerConfig::default(),
        )
        .unwrap();
    }
    rig.set_light_path(id("camera"), vec![id("mount"), id("wheel"), id("rotator")]);
    for device in rig.devices() {
        assert!(device.settled(Duration::from_secs(5)).await);
    }
    let rig = Arc::new(rig);
    Bench {
        hand,
        pointing: Pointing::with_patience(rig.clone(), PATIENCE),
        rig,
        told,
    }
}

fn oriented(angle: f64) -> CenteringRequest {
    let mut request = on(30.);
    request.on.angle = Some(SkyAngle {
        degrees: angle,
        tolerance: 0.2,
    });
    request
}

#[tokio::test]
async fn rotation_rechecks_the_field_after_a_motor_turn() {
    let travel = RotatorTravel {
        min_degrees: 0.,
        max_degrees: 360.,
        reversed: true,
    };
    let bench = with_motor(
        |(ra, dec), n| Ok((ra + if n > 1 { 0.05 } else { 0. }, dec)),
        Some(travel),
    )
    .await;
    let done = bench.center(oriented(90.)).await;
    assert!(
        matches!(done.stage, CenteringStage::Centered { .. }),
        "{done:?}"
    );
    assert!(done.looks.len() >= 3, "{done:?}");
    assert_eq!(bench.slews(), 2);
    let Some(DeviceState::Rotator(r)) = bench.rig.get("rotator").unwrap().snapshot().state else {
        panic!()
    };
    assert_eq!(r.degrees, 270.);
    assert_eq!(
        bench
            .rig
            .journal()
            .recent_of("camera_turned", 5)
            .unwrap()
            .len(),
        1
    );
    bench.rig.shutdown(Duration::from_secs(3));
}

#[tokio::test]
async fn rotation_never_commands_a_blocked_turn_or_an_unsolved_field() {
    for clouds in [false, true] {
        let travel = RotatorTravel {
            min_degrees: 0.,
            max_degrees: 90.,
            reversed: false,
        };
        let bench = with_motor(
            move |p, _| if clouds { Err("Clouds".into()) } else { Ok(p) },
            Some(travel),
        )
        .await;
        let done = bench.center(oriented(120.)).await;
        let CenteringStage::Failed { reason } = done.stage else {
            panic!("{done:?}")
        };
        assert!(
            reason.contains(if clouds { "Clouds" } else { "Rotator limit" }),
            "{reason}"
        );
        assert!(
            bench
                .rig
                .journal()
                .last_of("camera_turned")
                .unwrap()
                .is_none()
        );
        bench.rig.shutdown(Duration::from_secs(3));
    }
}

#[tokio::test]
async fn rotation_instructions_wait_for_the_exact_look_and_verify_again() {
    let bench = bench(|p, _| Ok(p)).await;
    *bench.hand.lock().unwrap() = 359.;
    let adjust = async {
        loop {
            if let Some(c) = bench.pointing.latest()
                && let CenteringStage::Rotating {
                    measured,
                    by,
                    manual,
                } = c.stage
            {
                assert!(manual);
                assert_eq!((measured, by), (359., 2.));
                assert!(bench.pointing.verify(c.started_at_ms, 0).is_err());
                *bench.hand.lock().unwrap() = 1.;
                bench.pointing.verify(c.started_at_ms, 1).unwrap();
                assert!(bench.pointing.verify(c.started_at_ms, 1).is_err());
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    let (done, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(bench.center(oriented(1.)), adjust)
    })
    .await
    .unwrap();
    assert!(
        matches!(done.stage, CenteringStage::Centered { .. }),
        "{done:?}"
    );
    assert_eq!((done.looks.len(), bench.slews()), (2, 1));
    bench.rig.shutdown(Duration::from_secs(3));
}

fn on(tolerance_arcsec: f64) -> CenteringRequest {
    CenteringRequest {
        camera: id("camera"),
        on: CenterOn {
            motion: None,
            angle: None,
            name: Some("M 42".into()),
            ra_hours: M42.0 / 15.0,
            dec_degrees: M42.1,
            seconds: 2.0,
            filter: None,
            tolerance_arcsec,
        },
    }
}

impl Bench {
    async fn center(&self, request: CenteringRequest) -> Centering {
        let stops = self.rig.get("camera").unwrap().stops();
        let ended = self.pointing.center(request, stops).await.unwrap();
        assert_eq!(self.pointing.latest(), Some(ended.clone()));
        // everyone may use the equipment again
        for device in self.rig.devices() {
            assert_eq!(device.snapshot().held_by, None);
        }
        ended
    }

    /// Centres, and does something once `is` holds.
    async fn center_but(&self, is: impl Fn(&Bench) -> bool, then: impl AsyncFn()) -> Centering {
        let meanwhile = async {
            while !is(self) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            then().await;
        };
        tokio::join!(self.center(on(30.0)), meanwhile).0
    }

    fn slews(&self) -> usize {
        self.told.lock().unwrap().slews.len()
    }

    fn mount(&self) -> MountState {
        match self.rig.get("mount").unwrap().snapshot().state {
            Some(DeviceState::Mount(m)) => m,
            other => panic!("{other:?}"),
        }
    }
}

/// How far off each solved frame was.
fn offs(centering: &Centering) -> Vec<f64> {
    let looks = centering.looks.iter();
    looks
        .filter_map(|look| match look.result {
            CenteringResult::Solved { off_arcsec, .. } => Some(off_arcsec),
            CenteringResult::Unsolved { .. } => None,
        })
        .collect()
}

fn failed(centering: &Centering, why: &str) {
    match &centering.stage {
        CenteringStage::Failed { reason } => assert!(reason.contains(why), "{reason}"),
        other => panic!("{other:?}"),
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T, DeviceError>, why: &str) {
    match result {
        Err(DeviceError::Rejected(e)) => assert!(e.contains(why), "{e}"),
        other => panic!("{other:?}"),
    }
}

/// A mount 1.5° out in right ascension and half a degree in declination.
fn out((ra, dec): Place, _: u64) -> Result<Place, String> {
    Ok((ra + 1.5, dec - 0.5))
}

#[tokio::test(flavor = "multi_thread")]
async fn it_corrects_until_the_target_is_in_the_middle() {
    let bench = bench(out).await;
    // a mount that does not track once it has slewed is told to
    bench.told.lock().unwrap().tracks = false;
    let mut request = on(5.0);
    request.on.filter = Some("Ha".into());
    let ended = bench.center(request).await;
    let CenteringStage::Centered { off_arcsec } = ended.stage else {
        panic!("{ended:?}");
    };
    assert!(off_arcsec <= 5.0, "{off_arcsec}");
    let offs = offs(&ended);
    assert!((5000.0..6000.0).contains(&offs[0]), "{offs:?}");
    assert_eq!(offs.last(), Some(&off_arcsec));
    assert_eq!(bench.slews(), offs.len());
    assert!(offs.len() <= 3, "{offs:?}");

    // the mount says it is elsewhere, and that is right
    let mount = bench.mount();
    assert!(mount.tracking);
    let says = j2000(mount.ra_hours, mount.dec_degrees, ended.started_at_ms);
    let off = separation_arcsec(out(says, 0).unwrap(), M42);
    assert!(off < 6.0, "{off}");
    match bench.rig.get("wheel").unwrap().snapshot().state {
        Some(DeviceState::FilterWheel(wheel)) => assert_eq!(wheel.current, Some(1)),
        other => panic!("{other:?}"),
    }
    // nothing was synced or stopped, and the journal has the report
    assert_eq!(bench.told.lock().unwrap().aborts, 0);
    assert_eq!(Pointing::new(bench.rig.clone()).latest(), Some(ended));
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_work_is_refused_before_anything_moves() {
    let bench = bench(out).await;
    let start = |change: &dyn Fn(&mut CenteringRequest)| {
        let mut request = on(30.0);
        change(&mut request);
        bench.pointing.start(request)
    };
    refused(start(&|r| r.camera = id("wheel")), "no camera");
    refused(start(&|r| r.camera = id("other")), "no mount");
    refused(start(&|r| r.on.ra_hours = 24.0), "Right ascension");
    refused(start(&|r| r.on.ra_hours = f64::NAN), "Right ascension");
    refused(start(&|r| r.on.dec_degrees = -90.1), "Declination");
    refused(start(&|r| r.on.seconds = 0.0), "exposure");
    refused(start(&|r| r.on.seconds = 61.0), "exposure");
    refused(start(&|r| r.on.tolerance_arcsec = 0.0), "tolerance");
    refused(start(&|r| r.on.filter = Some("X".into())), "no filter X");

    let mount = bench.rig.get("mount").unwrap();
    mount.command(DeviceCommand::Park {}).await.unwrap();
    refused(start(&|_| {}), "parked");
    mount.command(DeviceCommand::Unpark {}).await.unwrap();
    // someone stopped it between asking and starting
    let stopped = bench.pointing.center(on(30.0), 7).await;
    assert!(
        matches!(stopped, Err(DeviceError::Aborted(_))),
        "{stopped:?}"
    );
    assert!(!bench.pointing.cancel());
    assert_eq!((bench.slews(), bench.pointing.latest()), (0, None));

    // two at once would fight over the mount
    start(&|_| {}).unwrap();
    refused(start(&|_| {}), "already");
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_during_slew_dispatch_checks_the_first_abort_before_stopping_again() {
    for ignored in [false, true] {
        let bench = bench(out).await;
        {
            let mut told = bench.told.lock().unwrap();
            told.slew_time = Duration::from_secs(60);
            told.stall_slew_reply = true;
            told.ignore_first_abort = ignored;
        }
        let ended = bench
            .center_but(
                |b| b.slews() != 0,
                async || assert!(bench.pointing.cancel()),
            )
            .await;
        assert_eq!(ended.stage, CenteringStage::Cancelled {});
        assert_eq!(
            bench.told.lock().unwrap().aborts,
            if ignored { 2 } else { 1 }
        );
        assert!(!bench.mount().slewing);
        bench.rig.shutdown(Duration::from_secs(5));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_or_an_abort_of_any_device_stops_the_mount() {
    let bench = bench(out).await;
    bench.told.lock().unwrap().slew_time = Duration::from_secs(60);
    let slewing = |bench: &Bench| bench.mount().slewing;

    let ended = bench
        .center_but(slewing, async || assert!(bench.pointing.cancel()))
        .await;
    assert_eq!(ended.stage, CenteringStage::Cancelled {});
    assert!(!bench.mount().slewing);
    assert_eq!(bench.told.lock().unwrap().aborts, 1);

    let camera = bench.rig.get("camera").unwrap();
    let abort = async || camera.command(DeviceCommand::Abort {}).await.unwrap();
    let ended = bench.center_but(slewing, abort).await;
    assert_eq!(ended.stage, CenteringStage::Stopped {});
    assert!(!bench.mount().slewing);
    assert_eq!((bench.slews(), ended.looks.len()), (2, 0));
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_frame_without_a_solution_is_taken_once_more_for_longer() {
    // clouds, for the first frame and then for good
    let bench = bench(|place, frame| match frame {
        1 | 3.. => Err("Too few stars".into()),
        _ => out(place, frame),
    })
    .await;
    let ended = bench.center(on(30.0)).await;
    failed(&ended, "Too few stars");
    let seconds: Vec<_> = ended.looks.iter().map(|l| l.seconds).collect();
    assert_eq!(seconds, [2.0, 4.0, 2.0, 4.0]);
    assert_eq!((bench.slews(), offs(&ended).len()), (2, 1));
    // it was at rest, so there was nothing to stop
    assert_eq!(bench.told.lock().unwrap().aborts, 0);
    assert!(bench.mount().tracking);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mount_that_is_lost_is_not_corrected() {
    let bench = bench(|(ra, dec), _| Ok((ra, dec + 20.0))).await;
    let ended = bench.center(on(30.0)).await;
    failed(&ended, "20.0° from where the mount was sent");
    assert_eq!(bench.slews(), 1);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mount_that_does_not_do_as_told_is_given_up_on() {
    // it stays where it is, whatever it says
    let stuck = bench(|_, _| Ok((M42.0, M42.1 + 0.2))).await;
    let ended = stuck.center(on(30.0)).await;
    failed(&ended, "after 5 tries");
    assert_eq!((stuck.slews(), ended.looks.len()), (5, 5));
    stuck.rig.shutdown(Duration::from_secs(5));

    // it goes the other way, and too far
    let worse = bench(|(ra, dec), _| Ok((ra, M42.1 + 0.2 + 5.0 * (M42.1 - dec)))).await;
    let ended = worse.center(on(30.0)).await;
    failed(&ended, "does not go where it is sent");
    worse.rig.shutdown(Duration::from_secs(5));

    let short = bench(out).await;
    short.told.lock().unwrap().part = 0.5;
    let ended = short.center(on(30.0)).await;
    failed(&ended, "short of the target");
    assert_eq!((short.slews(), ended.looks.len()), (1, 0));
    short.rig.shutdown(Duration::from_secs(5));
}

async fn ready_for_alignment(b: &Bench) {
    let now = capture_device::frame::now_ms();
    let longitude = (180. - capture_astro::local_sidereal(0., now)).rem_euclid(360.) - 180.;
    b.rig.set_site(45., longitude);
    b.rig
        .get("mount")
        .unwrap()
        .command(DeviceCommand::Tracking { enabled: true })
        .await
        .unwrap();
}

fn alignment(step: f64) -> PolarCommand {
    PolarCommand::Start {
        request: PolarRequest {
            camera: id("camera"),
            seconds: 0.1,
            step_degrees: step,
        },
    }
}

async fn polar_until(b: &Bench, check: impl Fn(&PolarAlignment) -> bool) -> PolarAlignment {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let state = b.pointing.polar().unwrap();
            if check(&state) {
                return state;
            }
            assert!(!state.stage.ended(), "{state:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn polar_fit_and_live_solve_keep_the_two_ra_moves_and_journal_the_correction() {
    let b = bench(|says, sequence| {
        if sequence > 3 {
            return Ok(says);
        }
        // The simulated pole leans 0.5 degrees towards the third field.
        // Apply that same rigid rotation to all three apparent rays.
        let now = capture_device::frame::now_ms();
        let (ra, dec) = capture_astro::apparent(says, now);
        let (s, c) = (ra * 15. - 55.).to_radians().sin_cos();
        let (z, r) = dec.to_radians().sin_cos();
        let (x, y) = (r * c, r * s);
        let (sn, cs) = 0.5_f64.to_radians().sin_cos();
        let (tilted, height) = (cs * x + sn * z, cs * z - sn * x);
        Ok(j2000(
            (55. + y.atan2(tilted).to_degrees()).rem_euclid(360.) / 15.,
            height.atan2(tilted.hypot(y)).to_degrees(),
            now,
        ))
    })
    .await;
    ready_for_alignment(&b).await;
    let start = b.pointing.polar_command(alignment(20.)).unwrap();
    let stamp = start.started_at_ms;
    assert!(
        b.pointing
            .polar_command(PolarCommand::Finish {
                started_at_ms: stamp
            })
            .is_err()
    );
    assert!(
        b.pointing
            .polar_command(PolarCommand::Stop {
                started_at_ms: stamp + 1
            })
            .is_err()
    );
    let live = polar_until(&b, |r| r.solves >= 4).await;
    assert!(matches!(live.stage, PolarStage::Adjusting {}));
    let before = live.before.unwrap();
    assert!((before.error_arcmin - 30.).abs() < 0.25, "{before:?}");
    assert!(before.east_arcmin < 0. && before.raise_arcmin < 0.);
    assert!(
        live.current.as_ref().unwrap().error_arcmin < 0.2,
        "{:?}",
        live.current
    );
    assert_eq!(b.slews(), 2);
    assert!(b.rig.get("camera").unwrap().summary().held_by.is_some());
    b.pointing
        .polar_command(PolarCommand::Finish {
            started_at_ms: stamp,
        })
        .unwrap();
    let done = polar_until(&b, |r| r.stage.ended()).await;
    assert_eq!(done.stage, PolarStage::Done {});
    assert!(
        b.rig
            .devices()
            .iter()
            .all(|d| d.summary().held_by.is_none())
    );
    assert!(b.rig.journal().captures(None, None, 5).unwrap().is_empty());
    let restored = Pointing::new(b.rig.clone()).polar().unwrap();
    assert_eq!(restored.stage, PolarStage::Done {});
    assert_eq!(restored.solves, done.solves);
    assert!(restored.before.unwrap().error_arcmin > 29.);
    assert!(restored.current.unwrap().error_arcmin < 0.2);
    b.rig.shutdown(Duration::from_secs(2));
}

#[tokio::test]
async fn polar_alignment_refuses_crossings_and_failed_solves_before_moving() {
    let b = bench(|_, _| Err("No stars".into())).await;
    assert!(b.pointing.polar_command(alignment(20.)).is_err());
    ready_for_alignment(&b).await;
    let refused = b.pointing.polar_command(alignment(-20.)).unwrap_err();
    assert!(refused.to_string().contains("meridian"));
    b.pointing.polar_command(alignment(20.)).unwrap();
    let end = polar_until(&b, |r| r.stage.ended()).await;
    assert!(
        matches!(&end.stage,PolarStage::Failed{reason} if reason.contains("No stars")),
        "{end:?}"
    );
    assert_eq!(b.slews(), 0);
    b.rig.shutdown(Duration::from_secs(2));
}

#[tokio::test]
async fn stopping_polar_alignment_aborts_an_incomplete_slew() {
    let b = bench(|says, _| Ok(says)).await;
    ready_for_alignment(&b).await;
    b.told.lock().unwrap().slew_time = Duration::from_secs(60);
    let start = b.pointing.polar_command(alignment(20.)).unwrap();
    polar_until(&b, |_| b.mount().slewing).await;
    b.pointing
        .polar_command(PolarCommand::Stop {
            started_at_ms: start.started_at_ms,
        })
        .unwrap();
    let end = polar_until(&b, |r| r.stage.ended()).await;
    assert_eq!(end.stage, PolarStage::Stopped {});
    assert_eq!(b.slews(), 1);
    assert!(!b.mount().slewing && b.told.lock().unwrap().aborts >= 1);
    assert!(
        b.rig
            .devices()
            .iter()
            .all(|d| d.summary().held_by.is_none())
    );
    b.rig.shutdown(Duration::from_secs(2));
}

async fn survey_ready(b: &Bench, daylight: bool, lst: f64, side: PierSide) {
    let now = capture_device::frame::now_ms();
    let noon = if daylight { 180. } else { 0. };
    let lon = (180. + noon - now as f64 / 240_000.).rem_euclid(360.) - 180.;
    b.rig.set_site(30., lon);
    b.told.lock().unwrap().clock = Some((capture_astro::sidereal_zero(lst, now), side));
    b.rig
        .get("mount")
        .unwrap()
        .command(DeviceCommand::Tracking { enabled: true })
        .await
        .unwrap();
}

fn preview(b: &Bench) -> Result<PointingSurvey, DeviceError> {
    b.pointing.preview_survey(SurveyRequest {
        camera: id("camera"),
        seconds: 0.1,
    })
}

fn begin_survey(b: &Bench, p: &PointingSurvey) -> Result<PointingSurvey, DeviceError> {
    b.pointing
        .survey_command(SurveyCommand::Start { id: p.id.clone() })
}

async fn survey_until(b: &Bench, check: impl Fn(&PointingSurvey) -> bool) -> PointingSurvey {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let state = b.pointing.survey().unwrap();
            if check(&state) {
                return state;
            }
            assert!(state.stage.active(), "{state:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn survey_visits_only_previewed_fields_and_reports_usable_solves_after_restart() {
    let b = with_camera(
        |says, seq| {
            if seq == 2 {
                return Err("Cloud".into());
            }
            let now = capture_device::frame::now_ms();
            let (ra, dec) = capture_astro::apparent(says, now);
            Ok(j2000(ra, dec + 45. / 3600., now))
        },
        None,
        SimCamera::new(64, 48).in_real_time(),
    )
    .await;
    survey_ready(&b, false, 23., PierSide::West).await;
    let stale = preview(&b).unwrap();
    let p = preview(&b).unwrap();
    assert!(begin_survey(&b, &stale).is_err());
    assert!(b.pointing.survey().is_none());
    assert_eq!(b.slews(), 0);
    assert!(
        p.points
            .iter()
            .any(|p| p.blocked.is_some() && p.altitude < 15.)
    );
    let allowed: Vec<_> = p
        .points
        .iter()
        .filter(|p| p.blocked.is_none())
        .map(|p| (p.ra_hours, p.dec_degrees))
        .collect();
    assert!(allowed.len() >= 9);
    begin_survey(&b, &p).unwrap();
    assert!(begin_survey(&b, &p).is_err());
    let done = survey_until(&b, |s| !s.stage.active()).await;
    assert_eq!(done.stage, SurveyStage::Done {});
    assert_eq!(done.points[1].problem.as_deref(), Some("Cloud"));
    assert!(done.equipment.is_some());
    let review = done.review.as_ref().unwrap();
    assert!(!review.used.contains(&2));
    let checked = review
        .candidate
        .as_ref()
        .unwrap_or_else(|| panic!("{review:?}"));
    assert!((checked.raw_rms_arcsec - 45.).abs() < 0.1);
    assert!(checked.test_rms_arcsec < 0.1);
    assert_eq!(checked.predictions.len(), allowed.len() - 1);
    assert_eq!(b.told.lock().unwrap().slews, allowed);
    let stats = done.stats.as_ref().unwrap();
    assert_eq!(stats.used as usize, allowed.len() - 1);
    for v in [
        stats.mean_north_arcsec,
        stats.rms_arcsec,
        stats.median_arcsec,
        stats.worst_arcsec,
    ] {
        assert!((v - 45.).abs() < 0.01, "{stats:?}");
    }
    assert!(stats.mean_west_arcsec.abs() < 0.01);
    assert!(stats.fit.as_ref().unwrap().polar_arcsec < 0.01);
    assert!(begin_survey(&b, &p).is_err());
    assert!(b.rig.get("camera").unwrap().summary().held_by.is_none());
    let read = Pointing::new(b.rig.clone()).survey().unwrap();
    assert_eq!(read.id, done.id);
    assert_eq!(read.stats.as_ref().unwrap().used, stats.used);
    verify_model_review(&read);
    assert_eq!(b.slews(), allowed.len());
    b.rig.shutdown(Duration::from_secs(5));
}

fn verify_model_review(done: &PointingSurvey) {
    use capture_pointing::check_model;
    let review = check_model(done, &[]);
    assert!(review.issues.is_empty(), "{review:?}");
    let baseline = review.candidate.unwrap();
    let saved = done.review.as_ref().unwrap().candidate.as_ref().unwrap();
    assert!((baseline.test_rms_arcsec - saved.test_rms_arcsec).abs() < 1e-5);
    for invalid in [vec![0], vec![13], vec![1, 1], vec![2], vec![1, 3, 5, 6, 7]] {
        assert!(check_model(done, &invalid).candidate.is_none());
    }
    let mut bad = done.clone();
    bad.points[0].sample.as_mut().unwrap().reference = None;
    assert!(check_model(&bad, &[]).candidate.is_none());
    bad = done.clone();
    bad.points[0].path.as_mut().unwrap().lowest_deg = 0.;
    assert!(check_model(&bad, &[]).candidate.is_none());
    bad = done.clone();
    bad.points[0].sample.as_mut().unwrap().midpoint_ms += 2;
    assert!(check_model(&bad, &[]).candidate.is_none());
    bad = done.clone();
    let sample = bad.points[0].sample.as_mut().unwrap();
    sample.reference.as_mut().unwrap().pier_side = Some(PierSide::East);
    assert!(check_model(&bad, &[]).candidate.is_none());
    // Cached residuals can be edited. Rebuild them from mount readings
    // and solves. Here the apparent position changes by 80 arcseconds.
    bad = done.clone();
    let sample = bad.points[5].sample.as_mut().unwrap();
    let r = sample.reference.as_mut().unwrap();
    r.apparent_dec_degrees += 80. / 3600.;
    let (ra, dec) = capture_astro::j2000(
        r.apparent_ra_hours,
        r.apparent_dec_degrees,
        sample.midpoint_ms,
    );
    sample.solution.ra_hours = ra / 15.;
    sample.solution.dec_degrees = dec;
    let review = check_model(&bad, &[]);
    let error = review.candidate.unwrap();
    let prediction = error.predictions.iter().find(|p| p.field == 6).unwrap();
    assert!((prediction.residual_arcsec - 80.).abs() < 0.1);
    assert!(prediction.outlier, "{error:?}");
    assert!(review.used.contains(&6));
    let refit = check_model(&bad, &[6]);
    assert!(!refit.used.contains(&6));
    assert!(refit.candidate.unwrap().test_rms_arcsec < 0.1);
    assert_eq!(done.points.len(), bad.points.len());
    // Offset the reported mount position, keeping the original requested
    // position and solved coordinates. The check must change accordingly.
    let mut shifted = done.clone();
    for p in &mut shifted.points {
        if let Some(r) = p.sample.as_mut().and_then(|s| s.reference.as_mut()) {
            r.mount_dec_degrees += 15. / 3600.;
        }
    }
    let measured = check_model(&shifted, &[]).candidate.unwrap();
    assert!((measured.raw_rms_arcsec - 30.).abs() < 0.1);
}

#[tokio::test]
async fn survey_refuses_daylight_meridian_and_inconsistent_pier_before_motion() {
    for (day, lst, side, why) in [
        (true, 23., PierSide::West, "Sun"),
        (false, 1., PierSide::West, "meridian"),
        (false, 23., PierSide::East, "pier"),
    ] {
        let b = bench(|s, _| Ok(s)).await;
        survey_ready(&b, day, lst, side).await;
        let e = preview(&b).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
        assert_eq!(b.slews(), 0);
        b.rig.shutdown(Duration::from_secs(5));
    }
}

#[tokio::test]
async fn survey_stop_aborts_motion_and_releases_claims_without_returning() {
    let b = bench(|s, _| Ok(s)).await;
    survey_ready(&b, false, 3., PierSide::East).await;
    b.told.lock().unwrap().slew_time = Duration::from_secs(20);
    let p = preview(&b).unwrap();
    begin_survey(&b, &p).unwrap();
    survey_until(&b, |_| b.slews() == 1).await;
    assert!(
        b.pointing
            .survey_command(SurveyCommand::Stop { id: "stale".into() })
            .is_err()
    );
    b.pointing
        .survey_command(SurveyCommand::Stop { id: p.id })
        .unwrap();
    let stopped = survey_until(&b, |s| !s.stage.active()).await;
    assert_eq!(stopped.stage, SurveyStage::Stopped {});
    assert!(b.told.lock().unwrap().aborts >= 1);
    assert_eq!(b.slews(), 1);
    for device in b.rig.devices() {
        assert!(device.summary().held_by.is_none());
    }
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn survey_gives_up_after_two_misses_and_never_replays_an_incomplete_journal() {
    let b = bench(|_, _| Err("Cloud".into())).await;
    survey_ready(&b, false, 3., PierSide::East).await;
    let preview = preview(&b).unwrap();
    let start = begin_survey(&b, &preview).unwrap();
    let done = survey_until(&b, |s| !s.stage.active()).await;
    assert!(matches!(done.stage, SurveyStage::Failed { .. }));
    assert!(done.stats.is_none());
    assert_eq!(b.slews(), 2);
    b.rig
        .record(JournalRecord::PointingSurvey {
            survey: Box::new(start),
        })
        .unwrap();
    let last = b.rig.journal().last_of("pointing_survey").unwrap().unwrap();
    let restored = Pointing::new(b.rig.clone()).survey().unwrap();
    let lost = restored.interrupted.as_ref().unwrap();
    assert_eq!(lost.at_ms, last.at_ms);
    assert!(matches!(lost.stage, SurveyStage::Slewing { .. }));
    assert!(matches!(restored.stage,SurveyStage::Failed{reason} if reason.contains("restart")));
    assert_eq!(b.slews(), 2);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn survey_rechecks_the_approved_route_before_claimed_motion() {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Horizon(AtomicBool);
    impl capture_device::Guard for Horizon {
        fn may(&self, _: &DeviceId, _: DeviceClass, command: &DeviceCommand) -> Result<(), String> {
            if let DeviceCommand::Slew { dec_degrees, .. } = command {
                if self.0.load(Ordering::SeqCst) {
                    return Err("Roof closed".into());
                }
                if *dec_degrees < 0. {
                    return Err("Local horizon".into());
                }
            }
            Ok(())
        }
    }
    let b = bench(|s, _| Ok(s)).await;
    survey_ready(&b, false, 3., PierSide::East).await;
    let guard = Arc::new(Horizon(AtomicBool::new(false)));
    b.rig.set_guard(guard.clone());
    let report = preview(&b).unwrap();
    // The fourth field hits the 15° altitude floor before the stricter
    // local limit. All four on this row are excluded.
    assert!(
        report.points[..3]
            .iter()
            .all(|p| p.blocked.as_deref() == Some("Local horizon"))
    );
    assert!(
        report.points[3]
            .blocked
            .as_ref()
            .unwrap()
            .contains("altitude")
    );
    assert!(report.points[4..].iter().all(|p| p.blocked.is_none()));
    guard.0.store(true, Ordering::SeqCst);
    let e = begin_survey(&b, &report).unwrap_err();
    assert!(e.to_string().contains("Roof closed"), "{e}");
    assert_eq!(b.slews(), 0);
    assert!(
        b.rig
            .devices()
            .iter()
            .all(|d| d.summary().held_by.is_none())
    );
    b.rig.shutdown(Duration::from_secs(5));
}
