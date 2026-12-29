//! Pairing with a PSF Guard, and what each then knows of the other.

use capture_device::{Driver, OwnerConfig, Rig};
use capture_director::Director;
use capture_driver_sim::{FocusLink, SimCamera, SimFilterWheel, SimFocuser};
use capture_focus::Autofocus;
use capture_guide::Guider;
use capture_pointing::Pointing;
use capture_safety::Safety;
use capture_session::ExposureRuns;
use capture_types::*;
use std::sync::Arc;
use std::time::Duration;

mod fake;

use fake::Guard;

fn id(id: &str) -> DeviceId {
    DeviceId::new(id)
}

/// A guide camera, and a main camera with a focuser and a wheel.
async fn rig() -> Arc<Rig> {
    let mut rig = Rig::in_memory().unwrap();
    let filters = ["L", "", "Ha"].map(String::from).to_vec();
    let devices: [(&str, Box<dyn Driver>); 4] = [
        ("guide", Box::new(SimCamera::new(320, 240))),
        ("main", Box::new(SimCamera::new(320, 240))),
        (
            "focuser",
            Box::new(SimFocuser::new(100, 200, 0, FocusLink::default())),
        ),
        ("wheel", Box::new(SimFilterWheel::new(filters))),
    ];
    for (name, driver) in devices {
        rig.add(id(name), driver, OwnerConfig::default()).unwrap();
    }
    rig.set_light_path(id("main"), vec![id("focuser"), id("wheel")]);
    for device in rig.devices() {
        assert!(device.settled(Duration::from_secs(10)).await);
    }
    Arc::new(rig)
}

fn tied(rig: Arc<Rig>) -> Director {
    let focus = Arc::new(Autofocus::new(rig.clone()));
    let pointing = Arc::new(Pointing::new(rig.clone()));
    let guider = Arc::new(Guider::new(rig.clone()));
    let safety = Safety::new(rig.clone());
    let runs = ExposureRuns::new(rig.clone(), focus, pointing, guider, safety);
    Director::new(rig, Arc::new(runs))
}

fn with(guard: &Guard) -> DirectorPairing {
    DirectorPairing {
        address: guard.address.clone(),
        code: guard.code.clone(),
    }
}

#[tokio::test]
async fn a_paired_rig_says_what_it_has_and_gets_a_plan() {
    let guard = Guard::start().await;
    let rig = rig().await;
    let folder = tempfile::tempdir().unwrap();
    let director = tied(rig.clone());
    director.keep_in(folder.path().into());
    let before = director.state();
    assert_eq!((before.link, before.plan), (None, None));
    assert_eq!(before.camera, Some(id("main")), "it looks through the most");
    assert!(director.refresh().await.is_err());

    let state = director.pair(with(&guard)).await.unwrap();
    let link = state.link.unwrap();
    assert_eq!(link.address, guard.address);
    assert_eq!(link.problem, None);
    assert!(!link.in_the_open && link.reached_at_ms.is_some());
    assert_eq!(link.report, EquipmentReport::Taken {});

    let report = guard.said().reports[0].clone();
    assert_eq!(report["configuration"]["camera_id"], "main");
    assert_eq!(report["configuration"]["filter_wheel_id"], "wheel");
    assert_eq!(
        report["configuration"]["binning_modes"],
        serde_json::json!([{"x":1,"y":1},{"x":2,"y":2},{"x":4,"y":4}])
    );
    assert_eq!(
        report["configuration"]["readout_modes"],
        serde_json::json!([0, 1])
    );
    assert_eq!(report["filter_names"]["filter-0"], "L");
    assert_eq!(
        report["filter_names"]["filter-1"], "Filter 2",
        "it has no name"
    );
    assert_eq!(guard.said().statuses[0]["phase"], "Idle");

    let plan = state.plan.unwrap();
    let seen: Vec<_> = plan
        .goals
        .iter()
        .map(|g| (&*g.target, &*g.filter))
        .collect();
    assert_eq!(
        seen,
        [("M42", "Filter 2"), ("M45", "Filter 2")],
        "the most wanted first"
    );
    let first = &plan.goals[0];
    assert_eq!((first.wanted, first.accepted, first.pending), (10, 2, 1));
    assert_eq!((&*first.project, first.seconds), ("Winter", 120.0));
    assert!((first.ra_hours - 5.583).abs() < 0.001, "{}", first.ra_hours);
    assert!(first.problem.as_ref().unwrap().contains("no mount"));
    assert_eq!(plan.left_out, ["Winter: template 'Ha' has no filter"]);

    assert_eq!((state.settings.gain, state.settings.offset), (None, None));

    // the same plan is not sent twice, nor the same report
    director.refresh().await.unwrap();
    assert_eq!(guard.said().sent, 1);
    assert_eq!(guard.said().reports.len(), 1);
    guard.said().revision = 2;
    let plan = director.refresh().await.unwrap().plan.unwrap();
    assert_eq!(plan.revision, "2");

    // the credential is on the disk, and nowhere it could be read
    let kept = std::fs::read_to_string(folder.path().join("director.json")).unwrap();
    assert!(kept.contains("psfdrc_"));
    let told = serde_json::to_string(&director.state()).unwrap();
    let journal = format!("{:?}", rig.journal().recent(None, 100).unwrap());
    assert!(!told.contains("psfd") && !journal.contains("psfd"));
    assert!(journal.contains("DirectorPaired"));

    // another run of the daemon goes on with it
    let again = tied(rig.clone());
    again.keep_in(folder.path().into());
    assert!(again.refresh().await.unwrap().plan.is_some());

    let state = director.unpair().await.unwrap();
    assert_eq!((state.link, state.plan), (None, None));
    let kept = std::fs::read_to_string(folder.path().join("director.json")).unwrap();
    assert!(!kept.contains("psfdrc_"));
    assert!(director.unpair().await.is_err());
}

#[tokio::test]
async fn frames_that_leave_the_gain_to_the_camera_have_the_one_it_was_set_to() {
    let guard = Guard::start().await;
    let mut rig = Rig::in_memory().unwrap();
    let camera = SimCamera::new(320, 240).with_settings();
    rig.add(id("main"), Box::new(camera), OwnerConfig::default())
        .unwrap();
    let rig = Arc::new(rig);
    let main = rig.get("main").unwrap();
    assert!(main.settled(Duration::from_secs(10)).await);
    let director = tied(rig.clone());
    // left empty, they are filled in; a chosen one stays
    let chosen = DirectorSettings {
        offset: Some(12),
        ..DirectorSettings::default()
    };
    director.set(chosen).unwrap();
    let settings = director.pair(with(&guard)).await.unwrap().settings;
    assert_eq!((settings.gain, settings.offset), (Some(100), Some(12)));
    let defaults = guard.said().reports[0]["camera_defaults"].clone();
    assert_eq!(defaults, serde_json::json!({"gain": 100, "offset": 12}));

    // setting the camera by hand does not change what plans use
    let by_hand = DeviceCommand::SetCamera {
        gain: Some(200),
        offset: None,
    };
    main.command(by_hand).await.unwrap();
    let settings = director.refresh().await.unwrap().settings;
    assert_eq!(settings.gain, Some(100));
    assert_eq!(guard.said().reports.len(), 1);
}

#[tokio::test]
async fn a_code_that_does_not_work_changes_nothing() {
    let guard = Guard::start().await;
    let director = tied(rig().await);
    let refused = |code: &str| {
        let wanted = DirectorPairing {
            code: code.into(),
            ..with(&guard)
        };
        let director = director.clone();
        async move { director.pair(wanted).await.unwrap_err().to_string() }
    };
    assert!(refused("1234").await.contains("not a pairing code"));
    let other = format!("psfdpt_{}", "00".repeat(32));
    let why = refused(&other).await;
    assert!(why.contains("did not take the code"), "{why}");
    let away = DirectorPairing {
        address: "http://127.0.0.1:9".into(),
        ..with(&guard)
    };
    let why = director.pair(away).await.unwrap_err().to_string();
    assert!(why.contains("cannot be reached"), "{why}");
    assert_eq!(director.state().link, None);

    // the pairing that stands goes on standing
    director.pair(with(&guard)).await.unwrap();
    refused(&guard.code).await;
    assert!(director.refresh().await.unwrap().link.is_some());
}

#[tokio::test]
async fn trouble_keeps_the_plan_and_says_what_is_wrong() {
    let guard = Guard::start().await;
    let director = tied(rig().await);
    director.pair(with(&guard)).await.unwrap();
    guard.said().down = true;
    let why = director.refresh().await.unwrap_err().to_string();
    assert!(why.contains("busy"), "{why}");
    let state = director.state();
    assert!(state.plan.is_some());
    assert!(state.link.unwrap().problem.unwrap().contains("busy"));

    guard.said().down = false;
    guard.said().nothing = Some("Every project has what it wants".into());
    let state = director.refresh().await.unwrap();
    assert_eq!(state.plan, None);
    assert_eq!(state.no_plan.unwrap(), "Every project has what it wants");
    assert_eq!(state.link.unwrap().problem, None);
}

#[tokio::test]
async fn a_change_of_what_the_rig_is_goes_to_psf_guard() {
    let guard = Guard::start().await;
    guard.said().anothers = true;
    let director = tied(rig().await);
    let state = director.pair(with(&guard)).await.unwrap();
    assert_eq!(state.link.unwrap().report, EquipmentReport::Offered {});
    assert!(state.no_plan.is_some());

    guard.said().anothers = false;
    let settings = |camera: &str, filter: &str| DirectorSettings {
        camera: Some(id(camera)),
        filter: Some(filter.into()),
        ..DirectorSettings::default()
    };
    assert!(director.set(settings("wheel", "")).is_err());
    assert!(director.set(settings("nothing", "")).is_err());
    let state = director.set(settings("guide", " UV/IR cut ")).unwrap();
    assert_eq!(state.settings.filter.as_deref(), Some("UV/IR cut"));
    let state = director.refresh().await.unwrap();
    assert_eq!(state.link.unwrap().report, EquipmentReport::Taken {});
    assert_eq!(state.plan.unwrap().goals[0].filter, "UV/IR cut");
    let said = guard.said();
    let [first, second] = &said.reports[..] else {
        panic!("{:?}", said.reports)
    };
    assert_ne!(first["configuration"]["id"], second["configuration"]["id"]);
    assert_eq!(
        second["configuration"]["filter_wheel_id"],
        serde_json::Value::Null
    );
}
