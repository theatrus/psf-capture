use super::{stack::Stack, *};
use capture_device::{OwnerConfig, Sensor, Shot};
use capture_driver_sim::SimCamera;
use capture_types::{Readout, Region};
use std::time::Duration;
use tomoshibi::GuideFrame;

const WIDTH: usize = 96;
const HEIGHT: usize = 80;
const HOT: usize = WIDTH * 42 + 25;
fn id() -> DeviceId {
    DeviceId::new("guide")
}

fn rig(which: &[u8]) -> Arc<Rig> {
    let mut rig = Rig::in_memory().unwrap();
    rig.add(
        id(),
        Box::new(SimCamera::new(WIDTH, HEIGHT)),
        OwnerConfig::default(),
    )
    .unwrap();
    rig.set_camera_profile(id(), which.to_vec());
    Arc::new(rig)
}

fn pixels(sequence: u64, value: u16) -> Frame {
    let mut pixels = vec![value; WIDTH * HEIGHT];
    pixels[HOT] = 60000;
    Frame::new(
        WIDTH,
        HEIGHT,
        pixels,
        Shot {
            sequence,
            seconds: 0.5,
            started_at_ms: sequence * 1000,
            image_type: ImageType::Dark,
            sensor: Sensor {
                model: "Synthetic".into(),
                gain: Some(42),
                offset: Some(12),
                temperature_c: Some(4.0),
                readout: Some(Readout {
                    bin: 2,
                    readout_mode: 2,
                    region: Region {
                        x: 24,
                        y: 12,
                        width: WIDTH as u32,
                        height: HEIGHT as u32,
                    },
                }),
                ..Default::default()
            },
        },
    )
    .unwrap()
}

fn built(dir: &Path, rig: &Rig) -> Entry {
    let job = GuideDarkJob {
        id: 1234567890123,
        camera: id(),
        total: 2,
        done: 0,
        active: true,
        stopping: false,
        problem: None,
        exposure_ms: 500,
    };
    let mut stack = Stack::default();
    stack.add(rig, &job, &pixels(1, 400)).unwrap();
    let mut bad = pixels(2, 450);
    bad.sensor.gain = Some(7);
    assert!(stack.add(rig, &job, &bad).is_err());
    stack.add(rig, &job, &pixels(3, 600)).unwrap();
    let (mut item, master) = stack.finish(&job).unwrap();
    assert_eq!(item.dark.median, 500);
    assert!(item.dark.hot >= 1);
    assert_eq!(item.dark.mode, GuideDarkMode::Off);
    file::save(dir, &mut item, &master).unwrap();
    file::index(dir, std::slice::from_ref(&item)).unwrap();
    item
}

#[test]
fn dark_and_defect_map_fix_the_hot_pixel_only_on_matching_copies() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path().join("darks");
    let rig1 = rig(b"private serial number");
    let entry = built(&dir, &rig1);
    let lib = Library::default();
    lib.keep_in(folder.path());
    let mut raw = pixels(4, 500);
    raw.summary.image_type = ImageType::Guide;
    assert!(lib.prepare(&rig1, &id(), &raw, Arc::default()).is_none());
    let other = rig(b"different serial number");
    for mode in [GuideDarkMode::Dark, GuideDarkMode::Defects] {
        lib.edit(&rig1, entry.dark.id, Some(mode)).unwrap();
        let reopened = Library::default();
        reopened.keep_in(folder.path());
        let report = Arc::default();
        let master = reopened
            .prepare(&rig1, &id(), &raw, Arc::clone(&report))
            .unwrap();
        assert_eq!(report.lock().unwrap().as_ref().unwrap().mode, mode);
        let fresh = || GuideFrame::new(WIDTH, HEIGHT, raw.pixels.to_vec()).unwrap();
        let mut copy = fresh();
        master.apply(&rig1, &raw, &mut copy);
        assert_eq!(copy.data()[HOT], 500);
        assert_eq!(raw.pixels[HOT], 60000);
        let mut copy = fresh();
        let mut warm = raw.clone();
        warm.sensor.temperature_c = Some(10.);
        master.apply(&rig1, &warm, &mut copy);
        assert_eq!(copy.data()[HOT], 60000);
        assert_eq!(
            report.lock().unwrap().as_ref().unwrap().mode,
            GuideDarkMode::Off
        );
        let mut missing = raw.clone();
        missing.sensor.temperature_c = None;
        let mut gain = raw.clone();
        gain.sensor.gain = Some(43);
        let mut offset = raw.clone();
        offset.sensor.offset = Some(32);
        let mut longer = raw.clone();
        longer.summary.exposure_seconds = 0.6;
        let mut roi = raw.clone();
        roi.summary
            .settings
            .as_mut()
            .unwrap()
            .region
            .as_mut()
            .unwrap()
            .x += 1;
        for test in [warm, missing, gain, offset, longer, roi] {
            let used = reopened.prepare(&rig1, &id(), &test, Arc::clone(&report));
            assert!(used.is_none());
            assert!(report.lock().unwrap().as_ref().unwrap().problem.is_some());
        }
        assert!(
            reopened
                .prepare(&other, &id(), &raw, Arc::default())
                .is_none()
        );
    }
    let index = std::fs::read_to_string(dir.join("library.json")).unwrap();
    assert!(!index.contains("private serial"));
    lib.edit(&rig1, entry.dark.id, None).unwrap();
    assert!(file::open(&dir).unwrap().is_empty());
    assert!(!dir.join(format!("dark-{}.fits", entry.dark.id)).exists());
    rig1.shutdown(Duration::from_secs(5));
    other.shutdown(Duration::from_secs(5));
}

#[test]
fn corrupt_dark_is_visible_never_used_and_never_unlinked_as_a_replacement() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path().join("darks");
    let rig = rig(b"same camera");
    let item = built(&dir, &rig);
    let lib = Library::default();
    lib.keep_in(folder.path());
    lib.edit(&rig, item.dark.id, Some(GuideDarkMode::Dark))
        .unwrap();
    let path = dir.join(format!("dark-{}.fits", item.dark.id));
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[10] ^= 1;
    std::fs::write(&path, &bytes).unwrap();
    let used = lib.prepare(&rig, &id(), &pixels(4, 550), Arc::default());
    assert!(used.is_none());
    assert!(lib.state().entries[0].dark.problem.is_some());
    assert!(
        lib.edit(&rig, item.dark.id, Some(GuideDarkMode::Defects))
            .is_err()
    );
    lib.edit(&rig, item.dark.id, None).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    rig.shutdown(Duration::from_secs(5));
}
