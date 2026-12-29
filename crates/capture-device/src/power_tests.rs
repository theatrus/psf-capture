use super::*;
use capture_types::{
    CameraState, CommandActor, CommandSource, DeviceId, JournalRecord, PowerState,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

struct BlockingSwitch(Arc<AtomicBool>, Arc<AtomicBool>);
impl Driver for BlockingSwitch {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Switch,
            name: "Power".into(),
            backend: Backend::Simulator,
        }
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        Ok(DeviceState::Switch(PowerState {
            name: "Box".into(),
            channels: vec![],
        }))
    }
    fn command(&mut self, _: &DeviceCommand, stop: &Interrupt) -> Result<(), DeviceError> {
        while !self.0.load(Ordering::SeqCst) && stop.sleep(Duration::from_millis(5)) {}
        stop.check()?;
        self.1.store(true, Ordering::SeqCst);
        Ok(())
    }
}

struct Camera;
impl Driver for Camera {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Camera,
            name: "Main".into(),
            backend: Backend::Simulator,
        }
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        Ok(DeviceState::Camera(CameraState::default()))
    }
    fn command(&mut self, _: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        Ok(())
    }
}

fn change() -> DeviceCommand {
    DeviceCommand::Power {
        id: 1,
        name: "Fan".into(),
        enabled: true,
        revision: "before".into(),
    }
}

#[tokio::test]
async fn switch_admission_survives_a_dropped_request_and_yields_to_stop() {
    let release = Arc::new(AtomicBool::new(false));
    let written = Arc::new(AtomicBool::new(false));
    let mut rig = Rig::in_memory().unwrap();
    let id = DeviceId::new("power");
    let main = DeviceId::new("main");
    rig.add(
        id.clone(),
        Box::new(BlockingSwitch(release.clone(), written.clone())),
        OwnerConfig::default(),
    )
    .unwrap();
    rig.add(main.clone(), Box::new(Camera), OwnerConfig::default())
        .unwrap();
    let rig = Arc::new(rig);
    let power = rig.get("power").unwrap();
    let camera = rig.get("main").unwrap();
    for d in rig.devices() {
        assert!(d.settled(Duration::from_secs(3)).await);
    }
    for source in [
        CommandSource::Automatic,
        CommandSource::Mcp,
        CommandSource::Live,
        CommandSource::Api,
    ] {
        operator::run(
            CommandActor {
                source,
                ..Default::default()
            },
            async {
                assert!(rig.change_power(&id, change()).is_err());
            },
        )
        .await;
    }
    let actor = CommandActor {
        source: CommandSource::Console,
        account: Some("Robin".into()),
        token_label: None,
    };
    operator::run(actor.clone(), async {
        assert!(power.command(change()).await.is_err());
        let claim = Claim::take(rig.clone(), vec![main.clone()], "Camera test").unwrap();
        assert!(rig.change_power(&id, change()).is_err());
        drop(claim);
        drop(rig.change_power(&id, change()).unwrap());
        assert!(rig.available_path(&main).is_err());
        assert!(Claim::take(rig.clone(), vec![main.clone()], "Focus").is_err());
        assert!(camera.command(DeviceCommand::look(1.)).await.is_err());
        assert!(rig.begin_setup().is_err());
        assert!(rig.change_power(&id, change()).is_err());
        camera.command(DeviceCommand::Abort {}).await.unwrap();
        camera
            .protect(DeviceCommand::CoolerOff {}, None)
            .await
            .unwrap();
        rig.cancel_power_change();
        power.idle().await;
        assert!(!written.load(Ordering::SeqCst));
        rig.available_path(&main).unwrap();
        release.store(true, Ordering::SeqCst);
        rig.change_power(&id, change())
            .unwrap()
            .wait()
            .await
            .unwrap();
        assert!(written.load(Ordering::SeqCst));
    })
    .await;
    let entries = rig.journal().recent(None, 100).unwrap();
    let issued = entries.iter().filter(|e| matches!(&e.record,JournalRecord::CommandIssued {command,actor:Some(by)} if *command == change() && *by == actor)).count();
    assert_eq!(issued, 2);
    rig.shutdown(Duration::from_secs(2));
}
