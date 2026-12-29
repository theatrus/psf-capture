use capture_focus::replay::replay;
mod corpus;

#[test]
fn compare_recorded_frames_and_rejections() {
    let temp = tempfile::tempdir().unwrap();
    let mut same = true;
    for name in ["sweep", "sparse", "uneven"] {
        let folder = temp.path().join(name);
        corpus::record(&folder, name);
        let result = replay(&folder.join("reference.json"), 2., 0.05).unwrap();
        let sweep = &result.sweeps[0];
        if !result.matches() {
            let value = serde_json::to_value(&sweep.frames).unwrap();
            eprintln!("{name} {:?} {:?}", sweep.measured, sweep.differences);
            eprintln!(
                "{:?}",
                value
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| f["hfr"]["median"]
                        .as_f64()
                        .map(|h| (h * 1000.).round() / 1000.))
                    .collect::<Vec<_>>()
            );
            same = false;
        }
    }
    assert!(same);
}

#[test]
fn replay_verifies_original_bytes_even_when_the_pixels_are_identical() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("sparse");
    corpus::record(&folder, "sparse");
    let path = folder.join("4600.fits");
    let input = folder.join("reference.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&input).unwrap()).unwrap();
    let change = |value: &serde_json::Value| {
        std::fs::write(&input, serde_json::to_vec(value).unwrap()).unwrap();
        replay(&input, 2., 0.05)
    };
    let mut bytes = std::fs::read(&path).unwrap();
    let receipt =
        serde_json::json!({"bytes":bytes.len(),"sha256":capture_imaging::receipt_sha256(&bytes)});
    manifest["frames"][0]["receipt"] = receipt.clone();
    let result = change(&manifest).unwrap();
    assert!(result.matches());
    assert_eq!(result.sweeps[0].receipts_verified, 1);
    assert!(result.sweeps[0].frames[0].receipt_verified);
    assert!(!result.sweeps[0].frames[1].receipt_verified);
    // Change one padding byte, beyond the pixels.
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&path, &bytes).unwrap();
    assert!(
        change(&manifest)
            .unwrap_err()
            .contains("4600.fits: Frame differs from receipt")
    );
    manifest["frames"][0]["receipt"]["sha256"] = "short".into();
    assert!(
        change(&manifest)
            .unwrap_err()
            .contains("Invalid frame receipt")
    );
    manifest["frames"][0]["receipt"] = serde_json::Value::Null;
    let legacy = change(&manifest).unwrap();
    assert!(legacy.matches());
    assert_eq!(legacy.sweeps[0].receipts_verified, 0);
    manifest["frames"][1]["receipt"] = receipt;
    assert!(
        change(&manifest)
            .unwrap_err()
            .contains("4700.fits: Frame differs from receipt")
    );
}

#[test]
fn reject_a_change_of_dimensions_even_without_receipts() {
    use seiza_fits::{HeaderValue, ImagePart, ImageSamples, WriteHeaderCard, write_images};
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("sparse");
    corpus::record(&folder, "sparse");
    let extra = folder.join("smaller.fits");
    write_images(
        &extra,
        &[ImagePart {
            name: None,
            width: 80,
            height: 64,
            samples: ImageSamples::U16 {
                samples: &[100; 80 * 64],
                planes: 1,
            },
            headers: &[WriteHeaderCard::new("EXPTIME", HeaderValue::Float(3.0))],
        }],
    )
    .unwrap();
    let input = folder.join("reference.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&input).unwrap()).unwrap();
    manifest["frames"][1]["file"] = "smaller.fits".into();
    std::fs::write(&input, serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert!(
        replay(&input, 2., 0.05)
            .unwrap_err()
            .contains("Frame dimensions differ")
    );
}

#[test]
fn bad_inputs_never_count_as_rejected_curves() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("sparse");
    corpus::record(&folder, "sparse");
    let input = folder.join("reference.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&input).unwrap()).unwrap();
    let change = |value: &serde_json::Value| {
        std::fs::write(&input, serde_json::to_vec(value).unwrap()).unwrap();
        replay(&input, 2., 0.05)
    };
    manifest["frames"][0]["position"] = 5000.into();
    assert!(change(&manifest).unwrap_err().contains("position"));
    manifest["frames"][0]["position"] = 4600.into();
    manifest["frames"][0]["file"] = "../other.fits".into();
    assert!(change(&manifest).unwrap_err().contains("beside"));
    manifest["frames"][0]["file"] = "missing.fits".into();
    assert!(change(&manifest).is_err());
    manifest["frames"][0]["file"] = "4600.fits".into();
    manifest["seconds"] = 9.into();
    assert!(change(&manifest).unwrap_err().contains("Expected 9 s"));
    manifest["seconds"] = 3.into();
    manifest["frames"][0]["hfr"] = 2.1.into();
    assert!(!change(&manifest).unwrap().matches());
    assert!(replay(&input, f64::INFINITY, 0.05).is_err());
}

#[test]
fn per_star_surface_from_nine_seiza_fits_files() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("surface");
    corpus::record(&folder, "surface");
    let result =
        capture_focus::replay::replay_with_field(&folder.join("reference.json"), 2., 0.05).unwrap();
    assert!(result.matches(), "{:?}", result.sweeps[0].differences);
    let sweep = &result.sweeps[0];
    assert_eq!(sweep.receipts_verified, 9);
    let surface = sweep.surface.as_ref().unwrap();
    assert_eq!(surface.problem, None);
    assert_eq!(surface.registered_frames, 9);
    let plane = surface.plane.as_ref().unwrap();
    assert_eq!(plane.stars, 20);
    assert!((plane.centre_position - 5000.).abs() < 2.);
    assert!((plane.right_minus_left_steps - 96.).abs() < 2.);
    assert!((plane.bottom_minus_top_steps + 75.).abs() < 2.);
    assert!(plane.rms_steps < 1.);
}

#[test]
fn field_replay_requires_consistent_point_frames() {
    use seiza_fits::{HeaderValue, ImagePart, ImageSamples, WriteHeaderCard, write_images};
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("sweep");
    corpus::record(&folder, "sweep");
    let input = folder.join("reference.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&input).unwrap()).unwrap();
    for (key, value) in [
        ("FILTER", HeaderValue::String("Red".into())),
        ("XORGSUBF", HeaderValue::Integer(12)),
        ("YBINNING", HeaderValue::Integer(2)),
        ("CAMERAID", HeaderValue::String("alternate".into())),
        ("BAYERPAT", HeaderValue::String("RGGB".into())),
    ] {
        let other = format!("changed-{key}.fits");
        write_images(
            folder.join(&other),
            &[ImagePart {
                name: None,
                width: 160,
                height: 128,
                samples: ImageSamples::U16 {
                    samples: &[100; 160 * 128],
                    planes: 1,
                },
                headers: &[
                    WriteHeaderCard::new("EXPTIME", HeaderValue::Float(3.0)),
                    WriteHeaderCard::new(key, value),
                ],
            }],
        )
        .unwrap();
        manifest["frames"][1]["file"] = other.into();
        std::fs::write(&input, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let error = capture_focus::replay::replay_with_field(&input, 2., 0.05).unwrap_err();
        assert!(error.contains("changed in one sweep"), "{key}: {error}");
    }
}
