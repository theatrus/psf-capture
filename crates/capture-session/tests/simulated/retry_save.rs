use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn retry_after_manual_changes_keeps_the_original_pixels_and_receipt() {
    let b = bench(false, 3, &SOON).await;
    let camera = id("camera");
    let mut req = target(vec![ExposureStep {
        settings: Some(ExposureSettings {
            gain: Some(155),
            offset: Some(17),
            ..Default::default()
        }),
        ..step(Some("Ha"), 0.25, 2)
    }]);
    req.center_on.as_mut().unwrap().name = Some("M 42".into());
    b.runs.start(req).unwrap();
    let (run, reason) = b.paused().await;
    assert_eq!(run.taken, [0], "{reason:?}");
    let device = b.rig.get("camera").unwrap();
    let first = device.frame().unwrap();
    let issued = first.summary.retry_save.expect("retry available");
    assert!(first.summary.file.is_none());
    assert_eq!(first.summary.run_frame, Some((run.started_at_ms, 1)));
    assert!(b.runs.retry_save(&camera, issued + 1).await.is_err());
    assert!(b.runs.retry_save(&id("other"), issued).await.is_err());
    assert!(b.files().is_empty());

    b.command("wheel", DeviceCommand::SelectFilter { slot: 0 })
        .await;
    b.command(
        "camera",
        DeviceCommand::SetCamera {
            gain: Some(42),
            offset: Some(11),
        },
    )
    .await;
    let (one, two) = tokio::join!(
        b.runs.retry_save(&camera, issued),
        b.runs.retry_save(&camera, issued),
    );
    assert_ne!(one.is_ok(), two.is_ok(), "{one:?} {two:?}");
    assert!(b.runs.retry_save(&camera, issued).await.is_err());
    assert_eq!(b.files().len(), 1);
    let now = device.frame().unwrap();
    assert_eq!(now.summary.sequence, first.summary.sequence);
    assert_eq!(now.summary.started_at_ms, first.summary.started_at_ms);
    assert_eq!(now.summary.retry_save, None);
    assert_eq!(now.summary.capture_id, Some(issued));
    let journal = b.rig.journal();
    let saved = journal.capture(issued).unwrap().unwrap();
    let JournalRecord::FrameSaved {
        file,
        frame: Some(frame),
        ..
    } = saved.record
    else {
        panic!()
    };
    assert_eq!(*frame, now.summary);
    let image = seiza_fits::FitsImage::open(&b.dir.path().join(file)).unwrap();
    assert_eq!(image.header_str("FILTER"), Some("Ha"));
    assert_eq!(image.header_str("OBJECT"), Some("M 42"));
    assert_eq!(image.header_f64("GAIN"), Some(155.));
    assert_eq!(image.header_f64("OFFSET"), Some(17.));
    assert_eq!(image.header_f64("EXPTIME"), Some(0.25));
    let seiza_fits::Pixels::U16(pixels) = image.pixels else {
        panic!()
    };
    assert_eq!(pixels.as_slice(), first.pixels.as_ref());
    let (run, reason) = b.paused().await;
    assert_eq!(run.taken, [1]);
    assert_eq!(reason.as_deref(), Some("Frame saved"));
    b.runs.resume(&camera).unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.taken, [2]);
    assert_eq!(
        journal
            .saved_positions(&camera, run.started_at_ms, 0)
            .unwrap(),
        [1, 2]
    );
    assert_eq!(b.files().len(), 2);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_preview_invalidates_the_previous_retry() {
    let b = bench(false, 1, &[]).await;
    let camera = id("camera");
    b.runs.start(request(vec![step(None, 0.25, 1)], 1)).unwrap();
    b.paused().await;
    let frame = || b.rig.get("camera").unwrap().frame().unwrap().summary;
    let old = frame().retry_save.unwrap();
    b.command("camera", DeviceCommand::look(0.1)).await;
    assert_eq!(frame().retry_save, None);
    assert!(b.runs.retry_save(&camera, old).await.is_err());
    assert!(b.files().is_empty());
    b.runs.resume(&camera).unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.taken, [1]);
    assert_ne!(frame().capture_id, Some(old));
    assert_eq!(b.files().len(), 1);
    b.rig.shutdown(Duration::from_secs(5));
}
