//! Only run against a fresh loopback indiserver with the simulator drivers.
//! See docs/indi.md for setup. This test changes simulator device state.
use capture_device::{DeviceError, Driver, Interrupt};
use capture_driver_indi::{Indi, discover};
use capture_types::{DeviceClass, DeviceCommand, DeviceState, ExposureSettings, ImageType, Region};
use std::time::Duration;

fn expose(seconds: f64, settings: Option<ExposureSettings>) -> DeviceCommand {
    DeviceCommand::Expose {
        seconds,
        settings,
        save: true,
        object: Some("Test".into()),
        image_type: ImageType::Light,
    }
}

#[test]
#[ignore = "requires an isolated INDI simulator server"]
fn capture_abort_recover() {
    use DeviceClass::*;
    let port = std::env::var("INDI_SIMULATOR_PORT")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let host = format!("127.0.0.1:{port}");
    let devices = discover(&host).unwrap();
    let open = |name: &str, class| {
        assert!(
            devices.iter().any(|d| d.class == class && d.name == name),
            "{devices:?}"
        );
        let mut driver = Indi::new(&host, name, class, vec![]).unwrap();
        eprintln!("{:?}", driver.state().unwrap());
        driver
    };
    let mut mount = open("Telescope Simulator", Mount);
    check_mount(&mut mount);
    let mut camera = open("CCD Simulator", Camera);
    let mut focuser = open("Focuser Simulator", Focuser);
    let mut wheel = open("Filter Simulator", FilterWheel);
    let stop = Interrupt::default();
    camera.command(&expose(0.2, None), &stop).unwrap();
    let full = camera.frame().unwrap();
    verify_fits(&full);
    let interrupt = Interrupt::default();
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(650));
            interrupt.raise();
        });
        let e = camera.command(&expose(30., None), &interrupt).unwrap_err();
        assert!(matches!(e, DeviceError::Aborted(_)), "{e:?}");
    });
    assert_eq!(
        camera.frame().unwrap().summary.sequence,
        full.summary.sequence
    );

    let DeviceState::Focuser(f) = focuser.state().unwrap() else {
        panic!()
    };
    let position = if f.position > 50000 { 49900 } else { 50100 };
    focuser
        .command(&DeviceCommand::MoveFocuser { position }, &stop)
        .unwrap();
    let DeviceState::FilterWheel(w) = wheel.state().unwrap() else {
        panic!()
    };
    let slot = if w.current == Some(1) { 0 } else { 1 };
    wheel
        .command(&DeviceCommand::SelectFilter { slot }, &stop)
        .unwrap();
    let settings = ExposureSettings {
        bin: Some(2),
        region: Some(Region {
            x: 8,
            y: 16,
            width: 320,
            height: 240,
        }),
        ..Default::default()
    };
    camera.command(&expose(0.2, Some(settings)), &stop).unwrap();
    let crop = camera.frame().unwrap();
    assert_eq!(
        (crop.width, crop.height, crop.summary.sequence),
        (320, 240, 2)
    );
    verify_fits(&crop);
    camera.command(&expose(0.15, None), &stop).unwrap();
    let next = camera.frame().unwrap();
    assert_eq!(
        (next.width, next.height, next.summary.sequence),
        (full.width, full.height, 3)
    );
    verify_fits(&next);
    let DeviceState::Camera(state) = camera.state().unwrap() else {
        panic!()
    };
    if state.cooler.is_some() {
        camera
            .command(&DeviceCommand::Cool { target_c: 15 }, &stop)
            .unwrap();
        let DeviceState::Camera(cooling) = camera.state().unwrap() else {
            panic!()
        };
        assert_eq!(cooling.cooler.unwrap().target_c, Some(15));
        camera.command(&DeviceCommand::CoolerOff {}, &stop).unwrap();
        let DeviceState::Camera(warming) = camera.state().unwrap() else {
            panic!()
        };
        assert_eq!(warming.cooler.unwrap().target_c, None);
    }
}

fn check_mount(mount: &mut Indi) {
    use DeviceCommand::*;
    use capture_types::{GuideDirection, MountState};
    let state = |driver: &mut Indi| -> MountState {
        let DeviceState::Mount(result) = driver.state().unwrap() else {
            panic!()
        };
        result
    };
    let still = |driver: &mut Indi| {
        let until = std::time::Instant::now() + Duration::from_secs(50);
        loop {
            let now = state(driver);
            if !now.slewing {
                return now;
            }
            assert!(std::time::Instant::now() < until, "{now:?}");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    let stop = Interrupt::default();
    let mut now = state(mount);
    if now.parked {
        mount.command(&Unpark {}, &stop).unwrap();
        now = still(mount);
    }
    let dec = (now.dec_degrees - 1.).clamp(-89., 89.);
    let target = Slew {
        ra_hours: now.ra_hours,
        dec_degrees: dec,
    };
    mount.command(&target, &stop).unwrap();
    let now = still(mount);
    assert!((now.dec_degrees - dec).abs() < 0.01, "{now:?}");
    assert!(now.tracking);
    if now.can_guide {
        mount
            .command(
                &PulseGuide {
                    direction: GuideDirection::South,
                    milliseconds: 100,
                },
                &stop,
            )
            .unwrap();
    }
    mount
        .command(
            &Slew {
                ra_hours: (now.ra_hours + 3.) % 24.,
                dec_degrees: 0.,
            },
            &stop,
        )
        .unwrap();
    mount.command(&Abort {}, &stop).unwrap();
    assert!(!state(mount).slewing);
    mount.command(&Tracking { enabled: false }, &stop).unwrap();
    assert!(!state(mount).tracking);
    mount.command(&Park {}, &stop).unwrap();
    let parked = still(mount);
    assert!(parked.parked && !parked.tracking, "{parked:?}");
    assert!(matches!(
        mount.command(&target, &stop),
        Err(DeviceError::Rejected(_))
    ));
    mount.command(&Unpark {}, &stop).unwrap();
    assert!(!still(mount).parked);
}

fn verify_fits(frame: &capture_device::Frame) {
    use capture_device::images::{Exposure, Images};
    use capture_imaging::ImageFolder;
    let dir = tempfile::tempdir().unwrap();
    let folder = ImageFolder::open(dir.path(), 0).unwrap();
    let saved = folder
        .save(&Exposure {
            camera: &capture_types::DeviceId::new("main-camera"),
            frame,
            before: &[],
            after: &[],
            folder: None,
            object: None,
        })
        .unwrap();
    let image = seiza_image_io::read_astronomy(&dir.path().join(&saved.file))
        .unwrap()
        .image;
    assert_eq!(
        image.header_f64("GAIN"),
        frame.sensor.gain.map(|x| x as f64)
    );
    assert_eq!(
        image.header_f64("XBINNING"),
        Some(f64::from(frame.sensor.readout.unwrap().bin))
    );
    assert_eq!(
        image.header_str("BAYERPAT").map(str::trim),
        frame.sensor.bayer
    );
    let seiza_fits::Pixels::U16(pixels) = image.pixels else {
        panic!("lost ADU precision")
    };
    assert_eq!(&pixels[..], &*frame.pixels);
    let loaded = folder.load(&saved, 42).unwrap();
    assert_eq!(loaded.pixels, frame.pixels);
    assert_eq!(loaded.sensor.readout, frame.sensor.readout);
}
