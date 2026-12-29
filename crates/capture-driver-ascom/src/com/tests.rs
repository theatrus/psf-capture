//! Two genuine Windows processes, separate message pumps, real pipe and
//! process termination. The default tests never activate a registered driver.
use super::*;
use crate::Camera;
use capture_device::Driver;
use capture_types::{CameraState, DeviceCommand, DeviceState, ExposureSettings, ImageType};
use std::{
    path::{Path, PathBuf},
    thread,
};

fn fixture(id: &str, bits: u8) -> (Camera<Com>, PathBuf) {
    let mut com = Com::new(
        DeviceClass::Camera,
        &AscomAddress {
            prog_id: format!("Fixture.{id}"),
            bits,
        },
    )
    .unwrap();
    com.bundle = Bundle::Fixture;
    com.limit = Duration::from_secs(2);
    com.connect().unwrap();
    let marker = com.host.as_ref().unwrap().marker();
    (Camera::new("Sim".into(), com), marker)
}

fn state(camera: &mut Camera<Com>) -> CameraState {
    let DeviceState::Camera(s) = camera.state().unwrap() else {
        panic!()
    };
    s
}

fn wait_for_start(marker: &Path) {
    let start = Instant::now();
    while !marker.is_file() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "simulator did not start"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn check_abort(camera: &mut Camera<Com>, marker: Option<PathBuf>) {
    let stop = Interrupt::default();
    let raise = stop.clone();
    let thread = thread::spawn(move || {
        if let Some(marker) = marker {
            wait_for_start(&marker);
        } else {
            thread::sleep(Duration::from_secs(1));
        }
        raise.raise();
    });
    let result = camera.command(&DeviceCommand::look(30.), &stop);
    thread.join().unwrap();
    assert_eq!(result, Err(DeviceError::Aborted("Exposure aborted".into())));
    state(camera);
}

#[test]
fn both_bitnesses_pump_messages_transfer_rows_and_abort_in_flight() {
    for bits in [32, 64] {
        let (mut camera, marker) = fixture("Good", bits);
        assert_eq!(
            state(&mut camera).model.unwrap(),
            format!("STA simulator {bits}")
        );
        assert_eq!(camera.info().backend, Backend::Ascom);
        camera
            .command(&DeviceCommand::look(0.01), &Interrupt::default())
            .unwrap();
        let frame = camera.frame().unwrap();
        assert_eq!(frame.pixels.len(), 128 * 72);
        for (i, &adu) in frame.pixels.iter().enumerate() {
            assert_eq!(adu, if i == 128 * 72 - 1 { 65535 } else { i as u16 });
        }
        check_abort(&mut camera, Some(marker));
        assert_eq!(camera.frame().unwrap().summary.sequence, 1);
        camera.close();
    }
}

#[test]
fn timeout_retires_one_host_and_restores_only_acknowledged_controls() {
    let idle = Interrupt::default();
    let (mut good, _) = fixture("Good", 32);
    let (mut stalled, marker) = fixture("Hung", 64);
    state(&mut good);
    stalled
        .command(
            &DeviceCommand::SetCamera {
                gain: Some(42),
                offset: Some(7),
            },
            &idle,
        )
        .unwrap();
    stalled
        .command(&DeviceCommand::Cool { target_c: -5 }, &idle)
        .unwrap();
    let exposure = DeviceCommand::Expose {
        seconds: 20.,
        save: false,
        image_type: ImageType::Light,
        object: None,
        settings: Some(ExposureSettings {
            gain: Some(410),
            ..Default::default()
        }),
    };
    let task = thread::spawn(move || {
        let result = stalled.command(&exposure, &Interrupt::default());
        (stalled, result)
    });
    wait_for_start(&marker);
    good.command(&DeviceCommand::look(0.03), &idle).unwrap();
    assert!(!task.is_finished());
    let (mut stalled, result) = task.join().unwrap();
    assert!(
        matches!(result, Err(DeviceError::Uncertain(_))),
        "{result:?}"
    );
    assert!(stalled.frame().is_none());
    assert!(!marker.exists());
    let s = state(&mut stalled);
    assert_eq!(s.gain.unwrap().value, 42);
    assert_eq!(s.offset.unwrap().value, 7);
    assert_eq!(s.cooler.unwrap().target_c, Some(-5));
    stalled.command(&DeviceCommand::look(0.01), &idle).unwrap();
    assert_eq!(stalled.frame().unwrap().summary.sequence, 1);
    stalled.close();
    good.close();
}

#[test]
fn process_exit_has_unknown_outcome_and_a_short_frame_is_never_published() {
    let idle = Interrupt::default();
    let (mut driver, _) = fixture("Dies", 32);
    let result = driver.command(&DeviceCommand::look(30.), &idle);
    assert!(
        matches!(result, Err(DeviceError::Uncertain(_))),
        "{result:?}"
    );
    assert!(driver.frame().is_none());
    state(&mut driver);
    driver.close();
    let (mut driver, _) = fixture("Bad", 64);
    assert!(matches!(
        driver.command(&DeviceCommand::look(0.01), &idle),
        Err(DeviceError::Lost(_))
    ));
    assert!(driver.frame().is_none());
    driver.close();
}

#[test]
fn production_host_refuses_unregistered_names_and_wrong_classes() {
    let com = Com::new(
        DeviceClass::Camera,
        &AscomAddress {
            prog_id: "Fixture.Good".into(),
            bits: 64,
        },
    )
    .unwrap();
    assert!(com.open().is_err());
    assert!(Com::new(DeviceClass::Dome, &com.address).is_err());
}

#[test]
#[ignore = "Requires the installed ASCOM Camera Simulator on an attended Windows desktop"]
fn installed_camera_simulator() {
    let found = discover().unwrap();
    for bits in [32, 64] {
        let a = AscomAddress {
            prog_id: "ASCOM.Simulator.Camera".into(),
            bits,
        };
        assert!(found.iter().any(|v| v.class == DeviceClass::Camera
            && v.driver == DriverChoice::Ascom { device: a.clone() }));
        let mut camera = Camera::new(
            "Simulator".into(),
            Com::new(DeviceClass::Camera, &a).unwrap(),
        );
        let s = state(&mut camera);
        assert_eq!(s.can_abort, Some(true));
        let start = Instant::now();
        camera
            .command(&DeviceCommand::look(0.2), &Interrupt::default())
            .unwrap();
        let frame = camera.frame().unwrap();
        assert_eq!(frame.pixels.len(), s.width as usize * s.height as usize);
        eprintln!(
            "{bits}-bit {:?} {}x{} captured in {:?}",
            s.model,
            s.width,
            s.height,
            start.elapsed()
        );
        check_abort(&mut camera, None);
        assert_eq!(camera.frame().unwrap().summary.sequence, 1);
        camera.close();
    }
}

#[test]
#[ignore = "Requires the installed ASCOM CoverCalibrator Simulator on an attended Windows desktop"]
fn installed_panel_simulator() {
    use capture_types::{CoverPosition, PanelState};
    let found = discover().unwrap();
    for bits in [32, 64] {
        let a = AscomAddress {
            prog_id: "ASCOM.Simulator.CoverCalibrator".into(),
            bits,
        };
        assert!(found.iter().any(|d| d.class == DeviceClass::CoverCalibrator
            && d.driver == DriverChoice::Ascom { device: a.clone() }));
        let mut panel = crate::panel(Com::new(DeviceClass::CoverCalibrator, &a).unwrap());
        let read = |panel: &mut dyn Driver| -> PanelState {
            let DeviceState::CoverCalibrator(state) = panel.state().unwrap() else {
                panic!("Missing panel")
            };
            state
        };
        let before = read(&mut panel);
        eprintln!("{bits}-bit {before:?}");
        assert!(before.dark());
        let interrupt = Interrupt::default();
        if before.cover != CoverPosition::Closed {
            panel
                .command(&DeviceCommand::Cover { open: false }, &interrupt)
                .unwrap();
        }
        let level = (before.max_brightness.unwrap() / 3).max(1);
        panel
            .command(&DeviceCommand::Lamp { brightness: level }, &interrupt)
            .unwrap();
        let lit = read(&mut panel);
        eprintln!("{bits}-bit {lit:?}");
        assert_eq!(lit.brightness, Some(level));
        assert!(lit.lit());
        panel.command(&DeviceCommand::Abort {}, &interrupt).unwrap();
        assert!(read(&mut panel).dark());
        panel
            .command(&DeviceCommand::Cover { open: true }, &interrupt)
            .unwrap();
        assert_eq!(read(&mut panel).cover, CoverPosition::Open);
        if before.cover == CoverPosition::Closed {
            panel
                .command(&DeviceCommand::Cover { open: false }, &interrupt)
                .unwrap();
        }
        panel.close();
    }
}

#[test]
#[ignore = "Requires the installed ASCOM Switch Simulator on an attended Windows desktop"]
fn installed_power_simulator() {
    let found = discover().unwrap();
    for bits in [32, 64] {
        let a = AscomAddress {
            prog_id: "ASCOM.Simulator.Switch".into(),
            bits,
        };
        assert!(found.iter().any(|d| d.class == DeviceClass::Switch
            && d.driver == DriverChoice::Ascom { device: a.clone() }));
        let mut power = crate::power(Com::new(DeviceClass::Switch, &a).unwrap(), vec![]);
        let DeviceState::Switch(state) = power.state().unwrap() else {
            panic!("Missing switch")
        };
        power.close();
        eprintln!("{bits}-bit {state:?}");
        assert!(!state.channels.is_empty());
        assert!(state.channels.iter().all(|c| c.revision.is_none()));
        // Only exercise the factory simulator's named synchronous switch.
        let output = capture_types::PowerOutput {
            device: "Alpaca Switch Simulator".into(),
            id: 1,
            name: "Generic Power switch".into(),
        };
        let mut power = crate::power(
            Com::new(DeviceClass::Switch, &a).unwrap(),
            vec![output.clone()],
        );
        let read = |power: &mut dyn Driver| {
            let DeviceState::Switch(state) = power.state().unwrap() else {
                panic!("Missing switch")
            };
            state.channels[1].clone()
        };
        let before = read(&mut power).enabled.unwrap();
        for enabled in [!before, before] {
            let c = read(&mut power);
            assert_eq!(c.enabled, Some(!enabled));
            power
                .command(
                    &DeviceCommand::Power {
                        id: output.id,
                        name: output.name.clone(),
                        enabled,
                        revision: c.revision.unwrap(),
                    },
                    &Interrupt::default(),
                )
                .unwrap();
            assert_eq!(read(&mut power).enabled, Some(enabled));
            eprintln!("{bits}-bit simulated output readback: {enabled}");
        }
        power.close();
    }
}
