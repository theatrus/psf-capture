use super::*;
use crate::{Claim, Ending, OwnerConfig, Rig};
use capture_types::{Backend, CameraState, DeviceClass, DeviceId, FlatSource, ImageType};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn initial() -> PanelState {
    PanelState {
        cover: CoverPosition::Closed,
        lamp: LampState::Off,
        brightness: Some(0),
        max_brightness: Some(20),
    }
}

#[test]
fn light_path_depends_on_the_exposure() {
    let mut at = initial();
    let check = |s: PanelState, kind: ImageType, source| s.permits(kind, source).is_ok();
    assert!(check(at, ImageType::Dark, None));
    assert!(!check(at, ImageType::Light, None));
    assert!(!check(at, ImageType::Flat, Some(FlatSource::Panel)));
    at.lamp = LampState::Changing;
    assert!(!check(at, ImageType::Bias, None));
    at.lamp = LampState::Ready;
    at.brightness = Some(12);
    assert!(check(at, ImageType::Flat, Some(FlatSource::Panel)));
    assert!(!check(at, ImageType::Flat, Some(FlatSource::Twilight)));
    assert!(!check(at, ImageType::Dark, None));
    at.cover = CoverPosition::Open;
    assert!(!check(at, ImageType::Flat, None));
    at.lamp = LampState::Off;
    // A driver reporting that it's off while still reporting light is inconsistent.
    assert!(!check(at, ImageType::Light, None));
    at.brightness = Some(0);
    assert!(check(at, ImageType::Focus, None));
    assert!(check(at, ImageType::Flat, Some(FlatSource::Twilight)));
    at.cover = CoverPosition::Unknown;
    assert!(!check(at, ImageType::Guide, None));
}

struct Link(PanelState, Arc<AtomicBool>);
impl Control for Link {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::CoverCalibrator,
            name: "Panel".into(),
            backend: Backend::Simulator,
        }
    }
    fn read(&mut self) -> Result<PanelState> {
        if self.1.load(Ordering::SeqCst) {
            return Err(DeviceError::Lost("Test disconnect".into()));
        }
        Ok(self.0)
    }
    fn apply(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Cover(_) => self.0.cover = CoverPosition::Moving,
            Action::Halt => self.0.cover = CoverPosition::Closed,
            Action::Lamp(n) => {
                self.0.brightness = Some(n);
                self.0.lamp = if n == 0 {
                    LampState::Off
                } else {
                    LampState::Ready
                };
            }
        }
        Ok(())
    }
}

struct Camera(Arc<AtomicBool>);
impl Driver for Camera {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Camera,
            name: "Main".into(),
            backend: Backend::Simulator,
        }
    }
    fn state(&mut self) -> Result<DeviceState> {
        Ok(DeviceState::Camera(CameraState::default()))
    }
    fn command(&mut self, _: &DeviceCommand, stop: &Interrupt) -> Result<()> {
        while !self.0.load(Ordering::SeqCst) && stop.sleep(Duration::from_millis(10)) {}
        stop.check()
    }
}

#[tokio::test]
async fn panel_excludes_shutter_and_stays_held_when_the_caller_leaves() {
    let release = Arc::new(AtomicBool::new(false));
    let lost = Arc::new(AtomicBool::new(false));
    let mut rig = Rig::in_memory().unwrap();
    let panel_id = DeviceId::new("panel");
    let camera_id = DeviceId::new("main");
    let config = OwnerConfig {
        poll_interval: Duration::from_millis(30),
        ..OwnerConfig::default()
    };
    rig.add(
        panel_id.clone(),
        Box::new(Panel::new(Link(initial(), lost.clone()))),
        config,
    )
    .unwrap();
    rig.add(camera_id.clone(), Box::new(Camera(release.clone())), config)
        .unwrap();
    rig.set_light_path(camera_id, vec![panel_id.clone()]);
    let rig = Arc::new(rig);
    let camera = rig.get("main").unwrap();
    let panel = rig.get("panel").unwrap();
    let limit = Duration::from_secs(4);
    assert!(panel.settled(limit).await && camera.settled(limit).await);
    let dark = DeviceCommand::Expose {
        seconds: 1.,
        settings: None,
        image_type: ImageType::Dark,
        save: false,
        object: None,
    };
    let on = DeviceCommand::Lamp { brightness: 10 };
    let off = DeviceCommand::Lamp { brightness: 0 };
    let open = DeviceCommand::Cover { open: true };

    let running = panel.command(open.clone());
    tokio::pin!(running);
    tokio::select! {
        result=&mut running => panic!("Move unexpectedly ended {result:?}"),
        ready=tokio::time::timeout(limit,async {while panel.snapshot().running.is_none(){tokio::task::yield_now().await;}})=>ready.unwrap(),
    }
    assert!(camera.command(dark.clone()).await.is_err());
    panel.command(DeviceCommand::Abort {}).await.unwrap();
    assert!(matches!(running.await, Err(DeviceError::Aborted(_))));

    {
        let exposing = camera.command(dark.clone());
        tokio::pin!(exposing);
        tokio::select! {
            result=&mut exposing => panic!("Exposure unexpectedly ended {result:?}"),
            ready=tokio::time::timeout(limit,async {while camera.snapshot().running.is_none(){tokio::task::yield_now().await;}})=>ready.unwrap(),
        }
    }
    assert!(panel.command(on.clone()).await.is_err());
    assert!(panel.command(open).await.is_err());
    release.store(true, Ordering::SeqCst);
    camera.idle().await;
    panel.command(on).await.unwrap();
    assert!(camera.may(&dark).is_err());
    let hold = Claim::take(rig.clone(), vec![panel_id], "test").unwrap();
    // Same pre-dispatch stop counter as the HTTP/automation command path.
    let before = panel.stops();
    panel.command_unless_stopped(off, before).await.unwrap();
    assert_eq!(panel.stops(), before + 1);
    assert_eq!(hold.ending(), Ending::Stopped);
    drop(hold);
    assert!(camera.may(&dark).is_ok());
    lost.store(true, Ordering::SeqCst);
    tokio::time::timeout(limit, async {
        while camera.may(&dark).is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(panel.command(DeviceCommand::Abort {}).await.is_err());
    assert!(rig.shutdown(limit).is_empty());
}
