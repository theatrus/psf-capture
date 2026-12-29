//! Actual FITS and SQLite on disk. Simulate process loss at each boundary
//! without giving the next owner access to the previous owner's memory.

use capture_device::images::{Exposure, reconcile};
use capture_device::{Frame, Images, Sensor, Shot};
use capture_imaging::ImageFolder;
use capture_store::Journal;
use capture_types::{DeviceId, ImageType, JournalRecord};

#[derive(Clone, Copy)]
enum Crash {
    BeforeFlush,
    AfterFlush,
    AfterPublish,
    Mismatch,
}

fn interrupted(when: Crash) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("journal");
    let journal = Journal::open(&db).unwrap();
    let images = ImageFolder::open(dir.path().join("images"), 0).unwrap();
    let camera = DeviceId::new("main-camera");
    let issued = 42;
    journal.begin_frame(&camera, issued).unwrap();
    let mut frame = Frame::new(
        64,
        48,
        vec![40000; 64 * 48],
        Shot {
            sequence: 1,
            seconds: 0.5,
            image_type: ImageType::Light,
            started_at_ms: 1_769_932_800_000,
            sensor: Sensor::default(),
        },
    )
    .unwrap();
    frame.summary.run_frame = Some((1234, 1));
    let mut name = String::new();
    let saved = images
        .save_tracked(
            &Exposure {
                camera: &camera,
                frame: &frame,
                before: &[],
                after: &[],
                folder: None,
                object: None,
            },
            &mut |temporary, saved| {
                name = temporary.into();
                let prepared = saved.map(|saved| {
                    let mut frame = frame.summary.clone();
                    frame.file = Some(saved.file.clone());
                    frame.capture_id = Some(issued);
                    JournalRecord::FrameSaved {
                        issued,
                        frame: Some(Box::new(frame)),
                        file: saved.file.clone(),
                        bytes: saved.bytes,
                        sha256: saved.sha256.clone(),
                    }
                });
                if !matches!(when, Crash::BeforeFlush) || prepared.is_none() {
                    journal
                        .stage_frame(issued, temporary, prepared.as_ref())
                        .unwrap();
                }
                Ok(())
            },
        )
        .unwrap();
    let path = images.path(&saved.file).unwrap();
    let part = images.path(&name).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    if !matches!(when, Crash::AfterPublish) {
        std::fs::rename(&path, &part).unwrap();
    }
    match when {
        Crash::BeforeFlush => std::fs::write(&part, &bytes[..1337]).unwrap(),
        Crash::Mismatch => std::fs::write(&path, vec![0; bytes.len()]).unwrap(),
        _ => {}
    }
    assert!(journal.capture(issued).unwrap().is_none());
    assert!(journal.writing(&camera).unwrap());
    drop(journal);
    let journal = Journal::open(&db).unwrap();
    if matches!(when, Crash::Mismatch) {
        assert!(reconcile(&journal, &images).is_err());
        assert!(journal.writing(&camera).unwrap());
        assert!(journal.capture(issued).unwrap().is_none());
        assert_eq!(std::fs::read(&part).unwrap(), bytes);
        assert_eq!(std::fs::read(&path).unwrap(), vec![0; bytes.len()]);
        // The operator moves the unrelated file out of the way.
        std::fs::rename(&path, dir.path().join("other")).unwrap();
    }
    reconcile(&journal, &images).unwrap();
    reconcile(&journal, &images).unwrap();
    assert!(!journal.writing(&camera).unwrap());
    let files = journal.captures(Some(&camera), None, 10).unwrap();
    if matches!(when, Crash::BeforeFlush) {
        assert!(files.is_empty());
        assert_eq!(std::fs::read(part).unwrap(), bytes[..1337]);
        assert!(!path.exists());
        assert_eq!(journal.recent_of("frame_interrupted", 10).unwrap().len(), 1);
        return;
    }
    assert_eq!(files.len(), 1);
    assert_eq!(journal.saved_positions(&camera, 1234, 0).unwrap(), [1]);
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    let checked = images.load(&saved, issued).unwrap();
    assert_eq!(checked.pixels, frame.pixels);
}

#[test]
fn partial_frames_are_preserved_and_never_counted() {
    interrupted(Crash::BeforeFlush)
}
#[test]
fn a_complete_part_is_published_once() {
    interrupted(Crash::AfterFlush)
}
#[test]
fn a_published_frame_is_journaled_once() {
    interrupted(Crash::AfterPublish)
}
#[test]
fn a_different_file_blocks_recovery_without_overwriting_either() {
    interrupted(Crash::Mismatch)
}
