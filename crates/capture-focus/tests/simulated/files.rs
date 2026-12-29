//! File changes are exercised only in a fresh simulator directory.
use super::*;
use FocusFileCommand::*;
use std::path::Path;

async fn archive(b: &Bench) -> FocusFiles {
    b.focus.start(saving(5.)).unwrap();
    let run = b.ended().await;
    assert!(
        matches!(run.stage, AutofocusStage::Focused { .. }),
        "{:?}",
        run.stage
    );
    let head = b.focus.focus_files(None).unwrap().runs.remove(0);
    assert_eq!(head.folder, run.folder.unwrap());
    assert!(head.frames > 5 && head.bytes > 10000, "{head:?}");
    assert!(head.blocked.is_none(), "{head:?}");
    head
}

fn preview(focus: &Autofocus, run: u64) -> FocusCleanup {
    focus.manage_files(Preview { runs: vec![run] }).unwrap()
}

fn first(dir: &Path) -> std::path::PathBuf {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "fits"))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn cleanup_is_scoped_to_checked_frames_and_preserves_evidence_across_restart() {
    let (b, temp) = saving_bench(false).await;
    let older = archive(&b).await;
    b.light().await;
    let light = temp
        .path()
        .join(b.camera().last_frame.unwrap().file.unwrap());
    let next = archive(&b).await;
    let folder = temp.path().join(&older.folder);
    let report = std::fs::read(folder.join("run.json")).unwrap();
    let extra = folder.join("manual.fits");
    std::fs::write(&extra, b"another program").unwrap();
    let new_frame = first(&temp.path().join(&next.folder));
    let journal = b.rig.journal().last_seq().unwrap();
    let show = preview(&b.focus, older.id);
    assert_eq!(show.frames, older.frames);
    assert_eq!(show.bytes, older.bytes);
    assert_eq!(journal, b.rig.journal().last_seq().unwrap());
    let remove = Remove {
        preview: show.preview.unwrap(),
    };
    assert!(
        Autofocus::new(b.rig.clone())
            .manage_files(remove.clone())
            .is_err()
    );
    b.focus
        .manage_files(Protect {
            run: older.id,
            protected: true,
        })
        .unwrap();
    assert!(b.focus.manage_files(remove).is_err());
    let focus = Autofocus::new(b.rig.clone());
    assert!(focus.focus_files(None).unwrap().runs[1].protected);
    assert!(
        focus
            .manage_files(Preview {
                runs: vec![next.id, older.id]
            })
            .is_err()
    );
    focus
        .manage_files(Protect {
            run: older.id,
            protected: false,
        })
        .unwrap();
    let show = preview(&focus, older.id);
    let action = Remove {
        preview: show.preview.unwrap(),
    };
    let done = focus.manage_files(action.clone()).unwrap();
    assert_eq!((done.bytes, done.frames), (older.bytes, older.frames));
    assert!(focus.manage_files(action).is_err());
    assert_eq!(std::fs::read(folder.join("run.json")).unwrap(), report);
    assert!(light.exists() && new_frame.exists());
    assert_eq!(std::fs::read(extra).unwrap(), b"another program");
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 2);
    let focus = Autofocus::new(b.rig.clone());
    let rows = focus.focus_files(None).unwrap().runs;
    assert_eq!(rows[0], next);
    assert_eq!(rows[1].bytes, 0);
    let history = b.rig.journal().captures(None, None, 200).unwrap();
    assert_eq!(history.len(), next.frames as usize + 1);
    let report: Report = serde_json::from_slice(&report).unwrap();
    let retired = report.frames[0].frame.as_ref().unwrap().capture_id.unwrap();
    assert!(b.rig.journal().capture(retired).unwrap().is_some());
    assert_eq!(rows[1].removed, older.frames);
    assert_eq!(rows[1].blocked.as_deref(), Some("Removed"));
    assert_eq!(focus.focus_files(Some(next.id)).unwrap().runs.len(), 1);
    assert!(
        focus
            .manage_files(Preview {
                runs: vec![older.id]
            })
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn changed_file_or_report_invalidates_the_entire_batch() {
    let (b, temp) = saving_bench(false).await;
    let a = archive(&b).await;
    let dir = temp.path().join(&a.folder);
    let image = first(&dir);
    let original = std::fs::read(&image).unwrap();
    let c = archive(&b).await;
    let intact = temp.path().join(&c.folder);
    let show = b
        .focus
        .manage_files(Preview {
            runs: vec![c.id, a.id],
        })
        .unwrap();
    let mut changed = original.clone();
    changed[3000] ^= 1;
    std::fs::write(&image, &changed).unwrap();
    assert!(
        b.focus
            .manage_files(Remove {
                preview: show.preview.unwrap()
            })
            .is_err()
    );
    assert_eq!(std::fs::read(&image).unwrap(), changed);
    assert_eq!(
        std::fs::read_dir(&intact).unwrap().count(),
        c.frames as usize + 1
    );
    std::fs::write(&image, &original).unwrap();
    let show = preview(&b.focus, a.id);
    let file = dir.join("run.json");
    let report = std::fs::read(&file).unwrap();
    let mut changed = report.clone();
    changed.push(b' ');
    std::fs::write(&file, changed).unwrap();
    assert!(
        b.focus
            .manage_files(Remove {
                preview: show.preview.unwrap()
            })
            .is_err()
    );
    std::fs::write(&file, report).unwrap();
    assert_eq!(std::fs::read(&image).unwrap(), original);
    std::fs::rename(&dir, temp.path().join("elsewhere")).unwrap();
    assert!(b.focus.manage_files(Preview { runs: vec![a.id] }).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn active_interrupted_or_unconfirmed_runs_are_never_cleanup_candidates() {
    let (b, temp) = saving_bench(false).await;
    let active = b.focus.start(saving(5.)).unwrap();
    assert!(b.focus.focus_files(None).unwrap().runs.is_empty());
    b.focus.cancel();
    let run = b.ended().await;
    assert_eq!(run.started_at_ms, active.started_at_ms);
    if let Some(incomplete) = b.focus.focus_files(None).unwrap().runs.first() {
        assert_eq!(incomplete.blocked.as_deref(), Some("Incomplete run"));
        assert!(
            b.focus
                .manage_files(Preview {
                    runs: vec![incomplete.id]
                })
                .is_err()
        );
    }
    let done = archive(&b).await;
    let file = first(&temp.path().join(&done.folder));
    b.rig
        .record(JournalRecord::FocusFiles {
            change: FocusFileChange {
                camera: done.camera,
                run: done.id,
                protected: false,
                removed: vec![],
                removed_bytes: 0,
                pending: true,
                problem: None,
            },
        })
        .unwrap();
    let after = Autofocus::new(b.rig.clone());
    assert_eq!(
        after.focus_files(None).unwrap().runs[0].blocked.as_deref(),
        Some("Check files")
    );
    assert!(
        after
            .manage_files(Preview {
                runs: vec![done.id]
            })
            .is_err()
    );
    assert!(file.exists());
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn a_locked_file_stops_the_batch_and_only_remaining_receipts_can_be_retried() {
    use std::os::windows::fs::OpenOptionsExt;
    let (b, temp) = saving_bench(false).await;
    let run = archive(&b).await;
    let dir = temp.path().join(&run.folder);
    let report: Report =
        serde_json::from_slice(&std::fs::read(dir.join("run.json")).unwrap()).unwrap();
    let file = dir.join(report.frames[1].file.as_ref().unwrap());
    let preview_id = preview(&b.focus, run.id).preview.unwrap();
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&file)
        .unwrap();
    let partial = b
        .focus
        .manage_files(Remove {
            preview: preview_id,
        })
        .unwrap();
    assert_eq!(partial.frames, 1);
    assert!(
        partial.runs[0]
            .problem
            .as_ref()
            .is_some_and(|msg| msg.contains("Close"))
    );
    assert!(file.exists());
    drop(locked);
    let focus = Autofocus::new(b.rig.clone());
    let again = preview(&focus, run.id);
    assert_eq!(again.frames, run.frames - 1);
    assert_eq!(again.bytes + partial.bytes, run.bytes);
    let done = focus
        .manage_files(Remove {
            preview: again.preview.unwrap(),
        })
        .unwrap();
    assert_eq!(done.runs[0].removed, run.frames);
    assert!(done.runs[0].problem.is_none());
    assert!(!file.exists());
    assert!(dir.join("run.json").exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn refuse_linked_files_and_folders_even_with_matching_bytes() {
    use std::os::unix::fs::symlink;
    let (b, temp) = saving_bench(false).await;
    let run = archive(&b).await;
    let dir = temp.path().join(&run.folder);
    let path = first(&dir);
    let other = tempfile::tempdir().unwrap();
    let external = other.path().join("foreign.fits");
    std::fs::rename(&path, &external).unwrap();
    symlink(&external, &path).unwrap();
    assert!(
        b.focus
            .manage_files(Preview { runs: vec![run.id] })
            .is_err()
    );
    std::fs::remove_file(&path).unwrap();
    std::fs::rename(&external, &path).unwrap();
    let show = preview(&b.focus, run.id);
    let outside = other.path().join("outside");
    std::fs::rename(&dir, &outside).unwrap();
    symlink(&outside, &dir).unwrap();
    assert!(
        b.focus
            .manage_files(Remove {
                preview: show.preview.unwrap()
            })
            .is_err()
    );
    assert!(path.is_file());
}
