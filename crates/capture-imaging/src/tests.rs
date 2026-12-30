use super::*;
use capture_device::{Frame, Sensor, Shot};
use capture_types::{
    Backend, Connection, DeviceClass, DeviceId, DeviceState, DeviceSummary, FilterWheelState,
    FocuserState, MountState, PierSide, PositionState,
};
use seiza_fits::{FitsImage, Pixels};

/// 2026-12-21T07:15:02.123Z
const STARTED: u64 = 1_797_837_302_123;

fn frame(image_type: ImageType) -> Frame {
    // every kind of value, the ends of the range among them
    let mut pixels: Vec<u16> = (0..64 * 48).map(|i| (i * 21) as u16).collect();
    (pixels[0], pixels[1], pixels[2]) = (0, 65_535, 32_768);
    let shot = Shot {
        sequence: 7,
        seconds: 300.0,
        image_type,
        started_at_ms: STARTED,
        sensor: Sensor {
            readout: None,
            model: "ZWO ASI2600MC Pro".into(),
            gain: Some(100),
            offset: Some(50),
            pixel_um: Some(3.76),
            bayer: Some("RGGB"),
            temperature_c: Some(-9.8),
            target_c: Some(-10.0),
        },
    };
    Frame::new(64, 48, pixels, shot).unwrap()
}

fn device(id: &str, class: DeviceClass, state: DeviceState) -> DeviceSummary {
    DeviceSummary {
        network: None,
        id: DeviceId::new(id),
        class,
        name: format!("The {id}"),
        backend: Backend::Simulator,
        connection: Connection::Connected,
        running: None,
        home: None,
        position_check: None,
        running_since_ms: None,
        state: Some(state),
        age_ms: Some(0),
        held_by: None,
        reservation: None,
        looks_through: Vec::new(),
    }
}

fn mount(position_state: PositionState) -> DeviceSummary {
    let state = MountState {
        model: None,
        ra_hours: 5.6,
        dec_degrees: -5.4,
        position_state,
        pier_side: Some(PierSide::West),
        tracking: true,
        slewing: false,
        parked: false,
        at_home: false,
        homing: capture_types::Homing::Search,
        controls: None,
        can_set_home: true,
        can_guide: true,
        guide_rate: None,
        sidereal_zero_ms: None,
        fault: None,
    };
    device("mount", DeviceClass::Mount, DeviceState::Mount(state))
}

fn focuser(position: i32) -> DeviceSummary {
    let state = FocuserState {
        temperature_compensation: Some(false),
        can_abort: None,
        position,
        max_position: 50_000,
        moving: false,
        temperature_c: Some(4.5),
        last_direction: None,
        approach: None,
        overshoot: 0,
        uncompensated: false,
    };
    device("focuser", DeviceClass::Focuser, DeviceState::Focuser(state))
}

fn wheel(current: Option<u32>) -> DeviceSummary {
    let state = FilterWheelState {
        slots: vec!["L".into(), "Hα/OIII".into()],
        current,
        moving: false,
    };
    let state = DeviceState::FilterWheel(state);
    device("wheel", DeviceClass::FilterWheel, state)
}

fn rig() -> Vec<DeviceSummary> {
    vec![
        mount(PositionState::Assumed),
        focuser(25_300),
        wheel(Some(1)),
    ]
}

struct Folder {
    images: ImageFolder,
    dir: tempfile::TempDir,
}

fn folder() -> Folder {
    let dir = tempfile::tempdir().unwrap();
    let images = ImageFolder::open(dir.path().join("images"), 0).unwrap();
    Folder { images, dir }
}

impl Folder {
    fn save(&self, frame: &Frame, before: &[DeviceSummary], after: &[DeviceSummary]) -> Saved {
        self.images
            .save(&Exposure {
                camera: &DeviceId::new("main-camera"),
                frame,
                before,
                after,
                folder: None,
                object: Some("M 31"),
            })
            .unwrap()
    }

    fn path(&self, saved: &Saved) -> PathBuf {
        self.images.folder().join(&saved.file)
    }

    fn open(&self, saved: &Saved) -> FitsImage {
        FitsImage::open(&self.path(saved)).unwrap()
    }
}

#[test]
fn provenance_and_scientific_units_are_bound_to_the_light() {
    let folder = folder();
    let mut light = frame(ImageType::Light);
    light.metadata.site = Some((45.25, -120.005));
    light.metadata.target = Some((359.999_999, -2.125));
    light.metadata.optics = capture_types::Optics {
        telescope: Some("Scope".into()),
        star_profile: Some(capture_types::StarProfile::WideField),
        focal_length_mm: Some(600.),
        aperture_mm: Some(100.),
        bandpass_nm: [("Hα/OIII".into(), 3.5)].into(),
    };
    let plan = "38204d00-fdd3-40a5-8711-e712ed869fe7";
    light.metadata.plan_capture_id = Some(plan.into());
    light.metadata.hfr_pixels = Some(2.35);
    light.summary.guide_rms_arcsec = Some(0.72);
    let saved = folder.save(&light, &rig(), &rig());
    let image = folder.open(&saved);
    let text = |key| image.header_str(key).map(str::trim_end);
    assert_eq!(text("OBJCTRA"), Some("00 00 00.00"));
    assert_eq!(text("OBJCTDEC"), Some("-02 07 30.00"));
    assert_eq!(text("TELESCOP"), Some("Scope"));
    assert_eq!(text("PSFSTAR"), Some("widefield"));
    assert_eq!(text("PGCAPID"), Some(plan));
    assert!(image.header("PGCALID").is_none());
    for (name, value) in [
        ("SITELAT", 45.25),
        ("SITELONG", -120.005),
        ("FOCALLEN", 600.),
        ("APTDIA", 100.),
        ("FOCRATIO", 6.),
        ("PGBAND", 3.5),
        ("PGHFR", 2.35),
        ("PGGRMS", 0.72),
    ] {
        assert_eq!(image.header_f64(name), Some(value), "{name}");
    }
    let loaded = folder.images.load(&saved, 12).unwrap();
    assert_eq!(loaded.summary.plan_capture_id.as_deref(), Some(plan));
    assert_eq!(loaded.summary.guide_rms_arcsec, Some(0.72));
    light.summary.image_type = ImageType::Flat;
    light.metadata.calibration_id = Some("flat-red".into());
    let flat = folder.open(&folder.save(&light, &rig(), &[]));
    assert_eq!(
        flat.header_str("PGCALID").map(str::trim_end),
        Some("flat-red")
    );
    for key in [
        "PGGRMS", "PGCAPID", "OBJCTRA", "OBJCTDEC", "PGBAND", "PGHFR",
    ] {
        assert!(flat.header(key).is_none(), "{key}");
    }
}

#[test]
fn a_review_verifies_the_recorded_file_and_restores_its_metadata() {
    let folder = folder();
    let frame = frame(ImageType::Light);
    let saved = folder.save(&frame, &rig(), &rig());
    let loaded = folder.images.load(&saved, 42).unwrap();
    assert_eq!(loaded.pixels, frame.pixels);
    assert_eq!(loaded.summary.started_at_ms, STARTED);
    assert_eq!(loaded.summary.capture_id, Some(42));
    assert_eq!(loaded.summary.filter.as_deref(), Some("Ha/OIII"));
    assert_eq!(loaded.sensor.bayer, Some("RGGB"));
    let mut bad = saved.clone();
    bad.file = "../outside.fits".into();
    assert!(folder.images.load(&bad, 42).is_err());
    let path = folder.path(&saved);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[500] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    assert!(
        folder
            .images
            .load(&saved, 42)
            .unwrap_err()
            .contains("changed")
    );
    std::fs::remove_file(&path).unwrap();
    assert!(
        folder
            .images
            .load(&saved, 42)
            .unwrap_err()
            .contains("missing")
    );
}

#[test]
fn a_saved_frame_reads_back_the_same() {
    let folder = folder();
    let frame = frame(ImageType::Light);
    let saved = folder.save(&frame, &rig(), &rig());
    let bytes = std::fs::read(folder.path(&saved)).unwrap();
    assert_eq!(bytes.len() as u64, saved.bytes);
    assert_eq!(bytes.len() % 2880, 0);
    assert_eq!(hex(&Sha256::digest(&bytes)), saved.sha256);

    let image = folder.open(&saved);
    let Pixels::U16(pixels) = &image.pixels else {
        panic!("not 16-bit")
    };
    assert_eq!(pixels[..], frame.pixels[..]);

    let text = |key| image.header_str(key).map(str::trim_end);
    assert_eq!(text("IMAGETYP"), Some("LIGHT"));
    assert_eq!(text("OBJECT"), Some("M 31"));
    assert_eq!(text("DATE-OBS"), Some("2026-12-21T07:15:02.123"));
    assert_eq!(text("DATE-AVG"), Some("2026-12-21T07:17:32.123"));
    assert_eq!(text("INSTRUME"), Some("ZWO ASI2600MC Pro"));
    assert_eq!(text("ROWORDER"), Some("TOP-DOWN"));
    assert_eq!(text("BAYERPAT"), Some("RGGB"));
    assert_eq!(text("FILTER"), Some("Ha/OIII"), "FITS text is ASCII");
    assert_eq!(text("PIERSIDE"), Some("West"));
    let number = |key| image.header_f64(key);
    assert_eq!(number("EXPTIME"), Some(300.0));
    assert_eq!(number("GAIN"), Some(100.0));
    assert_eq!(number("OFFSET"), Some(50.0));
    assert_eq!(number("CCD-TEMP"), Some(-9.8));
    assert_eq!(number("SET-TEMP"), Some(-10.0));
    assert_eq!(number("XPIXSZ"), Some(3.76));
    assert_eq!(number("FOCPOS"), Some(25_300.0));
    assert_eq!(number("FOCTEMP"), Some(4.5));
    // 5.6 h is 84°, less a third of a degree of precession
    let ra = number("RA").unwrap();
    assert!((83.6..83.75).contains(&ra), "{ra}");
    assert_eq!(number("EQUINOX"), Some(2000.0));
}

#[test]
fn what_changed_or_is_unknown_is_left_out() {
    let folder = folder();
    let frame = frame(ImageType::Light);
    let cards = |before: &[DeviceSummary], after: &[DeviceSummary]| {
        let image = folder.open(&folder.save(&frame, before, after));
        ["FILTER", "FOCPOS", "RA"].map(|key| image.header(key).is_some())
    };
    assert_eq!(cards(&rig(), &rig()), [true; 3]);
    assert_eq!(cards(&[], &[]), [false; 3], "a guide camera, say");

    // moved while the shutter was open
    let moved = [
        mount(PositionState::Assumed),
        focuser(25_400),
        wheel(Some(0)),
    ];
    assert_eq!(cards(&rig(), &moved), [false, false, true]);

    let unknown = [mount(PositionState::Unknown), focuser(25_300), wheel(None)];
    assert_eq!(cards(&unknown, &unknown), [false, true, false]);
    assert!(
        !cards(&rig(), &unknown)[2],
        "lost while the shutter was open"
    );

    let mut busy = rig();
    for device in &mut busy {
        device.running = Some(capture_types::DeviceCommand::Park {});
    }
    assert_eq!(cards(&busy, &rig()), [false; 3]);
}

#[test]
fn a_night_is_one_folder_and_names_are_plain() {
    let rig = rig();
    let named = |image_type, time: &str| {
        let exposure = Exposure {
            camera: &DeviceId::new("main camera"),
            frame: &frame(image_type),
            before: &rig,
            after: &rig,
            folder: None,
            object: None,
        };
        let time = time.parse().unwrap();
        format!(
            "{}/{}",
            night_folder(image_type, time),
            name(&exposure, time)
        )
    };
    assert_eq!(
        named(ImageType::Light, "2026-12-21T23:15:02"),
        "2026-12-21/LIGHT/2026-12-21_23-15-02_main-camera_LIGHT_Hα-OIII_300s_0007"
    );
    assert_eq!(
        named(ImageType::Dark, "2026-12-22T05:00:00"),
        "2026-12-21/DARK/2026-12-22_05-00-00_main-camera_DARK_300s_0007",
        "still the same night, and a dark has no filter to name"
    );
}

#[test]
fn no_file_is_replaced_and_no_part_is_left() {
    let folder = folder();
    let frame = frame(ImageType::Bias);
    let first = folder.save(&frame, &[], &[]);
    let second = folder.save(&frame, &[], &[]);
    assert_ne!(first.file, second.file);
    assert!(second.file.ends_with("_0007_2.fits"), "{}", second.file);
    let held = folder.path(&first);
    let files = std::fs::read_dir(held.parent().unwrap()).unwrap();
    assert_eq!(files.count(), 2);
}

#[test]
fn an_operation_has_a_folder_of_its_own() {
    let folder = folder();
    let camera = DeviceId::new("main camera");
    let new = || {
        let made = folder.images.new_folder(&camera, ImageType::Focus, STARTED);
        made.unwrap()
    };
    let (first, second) = (new(), new());
    // the day depends on where the test runs
    assert!(first.contains("/FOCUS/2026-12-2"), "{first}");
    assert!(first.ends_with("_main-camera"), "{first}");
    assert_eq!(second, format!("{first}_2"), "two in the same second");

    let frame = frame(ImageType::Focus);
    let saved = folder.images.save(&Exposure {
        camera: &camera,
        frame: &frame,
        before: &rig(),
        after: &rig(),
        folder: Some(&second),
        object: None,
    });
    let saved = saved.unwrap();
    assert!(saved.file.starts_with(&format!("{second}/")), "{saved:?}");
    assert_eq!(folder.open(&saved).header_f64("FOCPOS"), Some(25_300.0));

    let save = |text: &str| {
        let bytes = text.as_bytes();
        folder.images.save_beside(&second, "run.json", bytes)
    };
    let report = save("{}").unwrap();
    assert_eq!(report.file, format!("{second}/run.json"));
    assert_eq!(std::fs::read(folder.path(&report)).unwrap(), b"{}");
    // nothing is replaced here either
    assert_eq!(save("[]").unwrap().file, format!("{second}/run_2.json"));
}

#[test]
fn a_long_folder_still_takes_files() {
    let dir = tempfile::tempdir().unwrap();
    let deep = dir.path().join("a".repeat(120)).join("b".repeat(100));
    let images = ImageFolder::open(&deep, 0).unwrap();
    let saved = images
        .save(&Exposure {
            camera: &DeviceId::new("main-camera"),
            frame: &frame(ImageType::Flat),
            before: &rig(),
            after: &rig(),
            folder: None,
            object: None,
        })
        .unwrap();
    assert!(deep.join(&saved.file).exists());
}

#[test]
fn a_full_or_missing_disk_is_refused_before_the_exposure() {
    let folder = folder();
    assert_eq!(folder.images.ready(), Ok(()));
    let full = ImageFolder::open(folder.dir.path().join("images"), u64::MAX).unwrap();
    let why = full.ready().unwrap_err();
    assert!(why.contains("is kept free"), "{why}");

    // something else has the folder's name
    let taken = folder.dir.path().join("taken");
    std::fs::write(&taken, "").unwrap();
    assert!(ImageFolder::open(&taken, 0).is_err());
    let gone = ImageFolder {
        format: ImageFormat::Fits,
        folder: taken,
        floor: 0,
    };
    assert!(gone.ready().is_err());
}

#[test]
fn file_check_compares_receipts_and_journal_identifiers() {
    use capture_types::FileProblem;
    for format in [ImageFormat::Fits, ImageFormat::Xisf] {
        let mut folder = folder();
        folder.images = folder.images.with_format(format);
        let mut frame = frame(ImageType::Light);
        let camera = DeviceId::new("main-camera");
        let plan = Some("b6991e48-d554-431c-ab76-adfec74293c0".to_owned());
        frame.metadata.plan_capture_id = plan.clone();
        let saved = folder.save(&frame, &rig(), &rig());
        let mut want = frame.summary.clone();
        want.plan_capture_id = plan;
        want.capture_id = Some(28);
        want.file = Some(saved.file.clone());
        let check = |expected| folder.images.verify(&saved, 28, &camera, expected);
        assert_eq!(
            check(Some(&want)).unwrap().plan_capture_id,
            want.plan_capture_id
        );
        assert_eq!(check(None).unwrap().started_at_ms, STARTED);
        assert_eq!(
            folder
                .images
                .verify(&saved, 28, &DeviceId::new("other"), None)
                .unwrap_err(),
            FileProblem::Mismatch
        );
        for changed in [
            capture_types::FrameSummary {
                width: want.width + 1,
                ..want.clone()
            },
            capture_types::FrameSummary {
                capture_id: Some(29),
                ..want.clone()
            },
            capture_types::FrameSummary {
                plan_capture_id: None,
                ..want.clone()
            },
            capture_types::FrameSummary {
                exposure_seconds: want.exposure_seconds + 1.,
                ..want.clone()
            },
        ] {
            assert_eq!(
                folder
                    .images
                    .verify(&saved, 28, &camera, Some(&changed))
                    .unwrap_err(),
                FileProblem::Mismatch
            );
        }
        let path = folder.path(&saved);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[0] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(check(None).unwrap_err(), FileProblem::Changed);
        std::fs::write(&path, []).unwrap();
        assert_eq!(check(None).unwrap_err(), FileProblem::Changed);
        let invalid = Saved {
            bytes: 0,
            sha256: hex(&Sha256::digest([])),
            file: saved.file.clone(),
        };
        assert_eq!(
            folder
                .images
                .verify(&invalid, 28, &camera, None)
                .unwrap_err(),
            FileProblem::Invalid
        );
        std::fs::remove_file(path).unwrap();
        assert_eq!(check(None).unwrap_err(), FileProblem::Missing);
    }
}

#[test]
fn saved_panel_flat_reads_back_from_fits_and_xisf() {
    let mut folder = folder();
    let mut flat = frame(ImageType::Flat);
    flat.summary.panel_brightness = Some(1357);
    flat.summary.flat = Some(capture_types::FlatReading {
        source: capture_types::FlatSource::Panel,
        target_adu: 30000,
        median_adu: 29870,
        clipped_percent: 0.025,
        accepted: true,
        rotation: Some(165.5),
    });
    for format in [ImageFormat::Fits, ImageFormat::Xisf] {
        folder.images = folder.images.clone().with_format(format);
        let saved = folder.save(&flat, &rig(), &rig());
        let loaded = folder.images.load(&saved, 37).unwrap();
        assert_eq!(loaded.summary.panel_brightness, Some(1357));
        assert_eq!(loaded.summary.flat, flat.summary.flat);
        assert_eq!(loaded.pixels, flat.pixels);
    }
}

#[test]
fn xisf_preserves_integer_pixels_headers_and_mixed_history() {
    let mut folder = folder();
    let mut light = frame(ImageType::Light);
    light.metadata.target = Some((359.999_999, -2.125));
    light.metadata.hfr_pixels = Some(2.35);
    light.metadata.sky_angles = Some((80., 80.1));
    light.metadata.optics.star_profile = Some(capture_types::StarProfile::LongFocal);
    light.summary.guide_rms_arcsec = Some(0.72);
    let first = folder.save(&light, &rig(), &rig());
    assert!(first.file.ends_with(".fits"));
    folder.images = folder.images.clone().with_format(ImageFormat::Xisf);
    let x = folder.save(&light, &rig(), &rig());
    assert!(x.file.ends_with(".xisf"));
    let again = folder.save(&light, &rig(), &rig());
    assert_ne!(x.file, again.file);
    let image = seiza_xisf::read_image(&folder.path(&x)).unwrap();
    assert!(matches!(
        image.info.sample_format,
        seiza_xisf::SampleFormat::UInt16
    ));
    let image = image.image;
    assert!(matches!(image.pixels,Pixels::U16(ref v) if v.as_slice()==light.pixels.as_ref()));
    let fits = folder.open(&first);
    for key in [
        "OBJECT", "OBJCTRA", "OBJCTDEC", "FILTER", "BAYERPAT", "IMAGETYP", "DATE-OBS", "INSTRUME",
        "PSFSTAR",
    ] {
        let original = fits.header_str(key).unwrap().trim_end();
        assert_eq!(
            image.header_str(key).map(str::trim_end),
            Some(original),
            "{key}"
        );
    }
    for key in [
        "GAIN", "OFFSET", "EXPTIME", "XPIXSZ", "PGHFR", "PGGRMS", "PSFREQPA", "PSFSOLPA",
    ] {
        let original = fits.header_f64(key).unwrap();
        assert_eq!(image.header_f64(key), Some(original), "{key}");
    }
    for saved in [first, x] {
        let loaded = folder.images.load(&saved, 37).unwrap();
        assert_eq!(loaded.pixels, light.pixels);
        assert_eq!(
            loaded.metadata.optics.star_profile,
            light.metadata.optics.star_profile
        );
        assert_eq!(loaded.sensor.bayer, Some("RGGB"));
        assert_eq!(loaded.summary.started_at_ms, STARTED);
        assert_eq!(loaded.summary.guide_rms_arcsec, Some(0.72));
    }

    light.metadata.plan_capture_id = Some("38204d00-fdd3-40a5-8711-e712ed869fe7".into());
    let managed = folder.save(&light, &rig(), &rig());
    assert!(managed.file.ends_with(".fits"));
    assert!(folder.open(&managed).header_str("PGCAPID").is_some());
}

#[test]
fn recover_staged_xisf_even_after_switching_back_to_fits() {
    let mut folder = folder();
    folder.images = folder.images.clone().with_format(ImageFormat::Xisf);
    let frame = frame(ImageType::Dark);
    let saved = folder.save(&frame, &[], &[]);
    let temp = Path::new(&saved.file).with_file_name(".saving-test.part");
    std::fs::rename(folder.path(&saved), folder.images.folder().join(&temp)).unwrap();
    folder.images = folder.images.clone().with_format(ImageFormat::Fits);
    let temp = temp.to_str().unwrap();
    let mut incorrect = saved.clone();
    incorrect.file = incorrect.file.replace(".xisf", ".fits");
    assert!(folder.images.recover(temp, &incorrect, 38).is_err());
    assert!(!folder.path(&incorrect).exists());
    folder.images.recover(temp, &saved, 38).unwrap();
    assert_eq!(folder.images.load(&saved, 38).unwrap().pixels, frame.pixels);
    let mut bytes = std::fs::read(folder.path(&saved)).unwrap();
    bytes[0] ^= 1;
    std::fs::write(folder.path(&saved), &bytes).unwrap();
    assert!(folder.images.load(&saved, 38).is_err());
    assert!(folder.images.recover(temp, &saved, 38).is_err());
    assert_eq!(std::fs::read(folder.path(&saved)).unwrap(), bytes);
}
