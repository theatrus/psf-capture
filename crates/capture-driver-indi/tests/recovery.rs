//! A dropped TCP connection must retire its pending commands and images.
use capture_device::{DeviceError, Driver, Interrupt};
use capture_driver_indi::Indi;
use capture_types::{DeviceClass, DeviceCommand, DeviceState, ImageType};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};

const CONNECTED: &str = "<defSwitchVector device='Test' name='CONNECTION' perm='rw' state='Ok'><defSwitch name='CONNECT'>On</defSwitch><defSwitch name='DISCONNECT'>Off</defSwitch></defSwitchVector>";
fn command(link: &mut BufReader<TcpStream>, prefix: &str) -> String {
    let mut data = String::new();
    link.read_line(&mut data).unwrap();
    assert!(data.starts_with(prefix), "expected {prefix}, got {data}");
    data
}
fn opened(server: &TcpListener, props: &str) -> BufReader<TcpStream> {
    let stream = server.accept().unwrap().0;
    stream
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    let mut link = BufReader::new(stream);
    assert!(command(&mut link, "<getProperties").contains("device='Test'"));
    write!(link.get_mut(), "{CONNECTED}{props}").unwrap();
    link
}

#[test]
fn a_lost_move_is_uncertain_and_never_sent_again() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut driver = Indi::new(
        &server.local_addr().unwrap().to_string(),
        "Test",
        DeviceClass::Focuser,
        vec![],
    )
    .unwrap();
    let worker = std::thread::spawn(move || {
        let pos = |v| {
            format!(
                "<defNumberVector device='Test' name='ABS_FOCUS_POSITION' perm='rw' state='Ok'><defNumber name='FOCUS_ABSOLUTE_POSITION' min='10' max='200'>{v}</defNumber></defNumberVector>"
            )
        };
        let mut socket = opened(&server, &pos(45));
        assert!(command(&mut socket, "<newNumberVector").contains(">90<"));
        // Dropped after the motor finished but before acknowledging it.
        drop(socket);
        let mut socket = opened(&server, &pos(90));
        // No move is replayed. The next instruction is an explicit new target.
        assert!(command(&mut socket, "<newNumberVector").contains(">110<"));
        for (state, n) in [("Busy", 100), ("Ok", 110)] {
            write!(socket.get_mut(),"<setNumberVector device='Test' name='ABS_FOCUS_POSITION' state='{state}'><oneNumber name='FOCUS_ABSOLUTE_POSITION'>{n}</oneNumber></setNumberVector>").unwrap();
        }
        command(&mut socket, "<newNumberVector");
        write!(socket.get_mut(),"<setSwitchVector device='Test' name='CONNECTION' state='Ok'><oneSwitch name='CONNECT'>Off</oneSwitch></setSwitchVector>").unwrap();
        // No more output, even though this TCP connection stayed open.
        let mut tail = String::new();
        assert_eq!(socket.read_line(&mut tail).unwrap(), 0);
    });
    let stop = Interrupt::default();
    let go = |position| DeviceCommand::MoveFocuser { position };
    let DeviceState::Focuser(before) = driver.state().unwrap() else {
        panic!()
    };
    assert_eq!(before.can_abort, Some(false));
    assert!(matches!(
        driver.command(&go(0), &stop),
        Err(DeviceError::Rejected(_))
    ));
    assert!(matches!(
        driver.command(&go(90), &stop),
        Err(DeviceError::Uncertain(_))
    ));
    assert!(matches!(
        driver.command(&go(90), &stop),
        Err(DeviceError::Lost(_))
    ));
    let DeviceState::Focuser(after) = driver.state().unwrap() else {
        panic!()
    };
    assert_eq!(after.position, 90);
    driver.command(&go(110), &stop).unwrap();
    assert!(matches!(
        driver.command(&go(100), &stop),
        Err(DeviceError::Uncertain(_))
    ));
    worker.join().unwrap();
}

const CAMERA:&str="
<defNumberVector device='Test' name='CCD_EXPOSURE' perm='rw' state='Idle'><defNumber name='CCD_EXPOSURE_VALUE' min='0.001' max='60'>0</defNumber></defNumberVector>
<defNumberVector device='Test' name='CCD_INFO' perm='ro' state='Ok'><defNumber name='CCD_MAX_X'>32</defNumber><defNumber name='CCD_MAX_Y'>24</defNumber></defNumberVector>
<defBLOBVector device='Test' name='CCD1' perm='ro' state='Idle'><defBLOB name='CCD1'/></defBLOBVector>";
#[test]
fn no_false_frame_after_a_driver_alert_or_a_lost_shutter_reply() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut driver = Indi::new(
        &server.local_addr().unwrap().to_string(),
        "Test",
        DeviceClass::Camera,
        vec![],
    )
    .unwrap();
    let worker = std::thread::spawn(move || {
        let mut socket = opened(&server, CAMERA);
        let start = |socket: &mut BufReader<TcpStream>| {
            assert!(command(socket, "<enableBLOB").contains("Also"));
            assert!(command(socket, "<newNumberVector").contains("CCD_EXPOSURE"));
        };
        start(&mut socket);
        write!(socket.get_mut(),"<message device='Test' message='Connect telescope'/><setNumberVector device='Test' name='CCD_EXPOSURE' state='Alert'/>").unwrap();
        assert!(command(&mut socket, "<enableBLOB").contains("Never"));
        start(&mut socket);
        drop(socket);
        let mut socket = opened(&server, &CAMERA.replace("state='Idle'", "state='Busy'"));
        let mut tail = String::new();
        assert_eq!(socket.read_line(&mut tail).unwrap(), 0);
    });
    let stop = Interrupt::default();
    let shot = DeviceCommand::Expose {
        settings: None,
        seconds: 1.,
        image_type: ImageType::Light,
        save: true,
        object: None,
    };
    let DeviceState::Camera(state) = driver.state().unwrap() else {
        panic!()
    };
    assert_eq!(state.can_abort, Some(false));
    assert!(state.cooler.is_none() && state.modes.region.is_none() && state.gain.is_none());
    let err = driver.command(&shot, &stop).unwrap_err();
    assert!(
        matches!(err,DeviceError::Failed(ref s) if s.contains("Connect telescope")),
        "{err:?}"
    );
    assert!(matches!(
        driver.command(&shot, &stop),
        Err(DeviceError::Uncertain(_))
    ));
    assert!(driver.frame().is_none());
    driver.state().unwrap();
    assert!(matches!(
        driver.command(&shot, &stop),
        Err(DeviceError::Rejected(_))
    ));
    driver.close();
    worker.join().unwrap();
}
