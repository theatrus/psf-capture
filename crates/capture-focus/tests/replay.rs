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
