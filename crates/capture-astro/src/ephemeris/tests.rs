use super::*;

const MARS: &[u8] = include_bytes!("mars.json");
const CERES: &[u8] = include_bytes!("ceres.json");
const HALLEY: &[u8] = include_bytes!("halley.json");
const START: u64 = 1_794_096_000_000;

#[test]
fn horizons_at_three_sites_and_epochs() {
    for (bytes, name, kind, site, time, expected) in [
        (
            MARS,
            "Mars",
            "Planet",
            (35., 0.),
            START,
            (144.648805096, 15.930574217),
        ),
        (
            CERES,
            "Ceres",
            "Minor planet",
            (32., -105.),
            1_796_101_200_000,
            (116.004095599, 26.028519503),
        ),
        (
            HALLEY,
            "Halley",
            "Comet",
            (41., -65.),
            1_799_150_400_000,
            (123.998503914, 2.558868942),
        ),
    ] {
        let table = Ephemeris::parse(bytes).unwrap();
        assert!(table.for_site(site));
        assert!(table.body().matches(name));
        assert_eq!(table.body().kind, kind);
        assert_eq!((table.start(), table.end()), (time, time + 360_000));
        let at = time + 180_000;
        let target = table.target(at).unwrap();
        assert!(separation_arcsec((target.ra_hours * 15., target.dec_degrees), expected) < 1e-5);
        let either_side = (
            table.position(at - 60_000).unwrap(),
            table.position(at + 60_000).unwrap(),
        );
        assert!(
            separation_arcsec(interpolate(either_side.0, either_side.1, 0.5), expected) < 0.001
        );
        assert!(table.position(time - 1).is_err());
        assert!(table.position(time + 360_001).is_err());
    }
}

#[test]
fn interpolation_at_zero_hours_and_a_pole() {
    assert!(separation_arcsec(interpolate((359.999, 0.), (0.001, 0.), 0.5), (0., 0.)) < 1e-6);
    assert!(separation_arcsec(interpolate((45., 89.998), (225., 89.998), 0.5), (0., 90.)) < 1e-6);
}

#[test]
fn refuse_unverified_or_incomplete_coordinates() {
    let text = std::str::from_utf8(MARS).unwrap();
    for (from, to) in [
        ("NASA/JPL Horizons API", "Unknown"),
        ("1.2\"", "2.0\""),
        ("Mars (499)", "Sun (10)"),
        ("AIRLESS", "REFRACTED"),
        ("JDUT", "JDTDB"),
        ("(ICRF)", "(B1950)"),
        ("145.018318629", "145.020318629"),
        ("15.930849271", "NaN"),
        ("2461352.501388889", "2461352.500694444"),
        ("$$EOE", ""),
    ] {
        let changed = text.replace(from, to);
        assert_ne!(text, changed);
        assert!(Ephemeris::parse(changed.as_bytes()).is_err(), "{from}");
    }
}

#[test]
fn require_the_same_target_site_and_source_before_refreshing() {
    let table = Ephemeris::parse(MARS).unwrap();
    let t = table.target(START).unwrap();
    let mut on = CenterOn {
        name: Some(t.name),
        ra_hours: t.ra_hours,
        dec_degrees: t.dec_degrees,
        motion: t.motion,
        filter: Some("L".into()),
        angle: None,
        seconds: 2.,
        tolerance_arcsec: 15.,
    };
    let site = (35., 0.);
    let now = START + 356_789;
    let fresh = table.resolve(&on, site, now).unwrap();
    assert_ne!(fresh.ra_hours, on.ra_hours);
    assert_eq!(fresh.filter, on.filter);
    assert_eq!(fresh.motion.as_ref().unwrap().sampled_at_ms, now);
    assert_eq!(table.resolve(&fresh, site, now).unwrap(), fresh);
    assert!(table.resolve(&on, (35., -1.), now).is_err());
    assert!(table.resolve(&on, site, table.end() + 1).is_err());
    on.dec_degrees += 0.001;
    assert!(table.resolve(&on, site, now).is_err());
    on.dec_degrees = t.dec_degrees;
    on.name = Some("Jupiter".into());
    assert!(table.resolve(&on, site, now).is_err());
    on.name = Some("Mars".into());
    on.motion.as_mut().unwrap().valid_until_ms += 60_000;
    assert!(table.resolve(&on, site, now).is_err());
}

#[test]
fn search_live_tables_only_and_detect_replaced_files() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("positions");
    let book = Ephemerides::new(folder.clone());
    let search = |now| book.search("MaRs", (35., 0.), now).unwrap();
    assert!(search(START).is_empty());
    let saved = install(&folder, MARS).unwrap();
    assert_eq!(install(&folder, MARS).unwrap().id(), saved.id());
    assert!(search(START - 1).is_empty());
    assert_eq!(search(START).len(), 1);
    assert!(book.search("Mars", (35., 4.), START).unwrap().is_empty());
    assert!(book.search("Ceres", (35., 0.), START).unwrap().is_empty());
    assert!(search(saved.end() + 1).is_empty());
    assert!(book.get(saved.id()).is_none());
    std::fs::write(
        folder.join(format!("{}-{}.json", saved.end(), saved.id())),
        CERES,
    )
    .unwrap();
    assert!(search(START).is_empty());
    assert!(book.get(saved.id()).is_none());
}
