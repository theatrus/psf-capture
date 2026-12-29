//! Targets by name, from Seiza's object catalog.

use capture_types::Target;
use seiza::data_paths;
use seiza::objects::{ObjectCatalog, ObjectKind, SkyObject};
use std::collections::HashSet;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

/// The most targets one search gives.
const MOST: usize = 10;
/// How many names to look through for them. An object may match by several.
const LOOKED_AT: usize = 200;

/// Names people use that the catalog lacks, and what it calls them. Only for
/// single objects: a group's name would frame one of its members.
const NICKNAMES: [(&str, &str); 43] = [
    ("47 Tucanae", "NGC 104"),
    ("Angel Nebula", "Sh2-106"),
    ("Barnard's Loop", "Sh2-276"),
    ("Cat's Paw Nebula", "NGC 6334"),
    ("Cone Nebula", "NGC 2264"),
    ("Dark Shark Nebula", "LDN 1235"),
    ("Dolphin Head Nebula", "Sh2-308"),
    ("Elephant's Trunk Nebula", "IC 1396A"),
    ("Embryo Nebula", "NGC 1333"),
    ("Fighting Dragons of Ara", "NGC 6188"),
    ("Flying Bat Nebula", "Sh2-129"),
    ("Fossil Footprint Nebula", "NGC 1491"),
    ("Ghost of Cassiopeia", "IC 63"),
    ("Hamburger Galaxy", "NGC 3628"),
    ("Heart Nebula", "IC 1805"),
    ("Hockey Stick Galaxy", "NGC 4656"),
    ("Jellyfish Nebula", "IC 443"),
    ("Lion Nebula", "Sh2-132"),
    ("Little Dumbbell Nebula", "M 76"),
    ("Lobster Nebula", "NGC 6357"),
    ("Omega Nebula", "M 17"),
    ("Pacman Nebula", "NGC 281"),
    ("Pickering's Triangle", "NGC 6979"),
    ("Pinwheel Galaxy", "M 101"),
    ("Pipe Nebula", "B 78"),
    ("Rho Ophiuchi Nebula", "IC 4604"),
    ("Running Chicken Nebula", "IC 2944"),
    ("Sculptor Galaxy", "NGC 253"),
    ("Seagull Nebula", "IC 2177"),
    ("Simeis 147", "Sh2-240"),
    ("Soul Nebula", "IC 1848"),
    ("Spaghetti Nebula", "Sh2-240"),
    ("Splinter Galaxy", "NGC 5907"),
    ("Statue of Liberty Nebula", "NGC 3576"),
    ("Swan Nebula", "M 17"),
    ("Tadpole Nebula", "IC 410"),
    ("Tarantula Nebula", "NGC 2070"),
    ("Thor's Helmet", "NGC 2359"),
    ("Tulip Nebula", "Sh2-101"),
    ("Western Veil", "NGC 6960"),
    ("Wild Duck Cluster", "M 11"),
    ("Wizard Nebula", "NGC 7380"),
    ("Wolf's Cave Nebula", "B 175"),
];

/// Catalogs by the names people give them, and how the catalog writes them.
const CATALOGS: [(&str, &str); 7] = [
    ("messier", "M"),
    ("barnard", "B"),
    ("caldwell", "C"),
    ("sharpless", "Sh2-"),
    ("collinder", "Cl"),
    ("cr", "Cl"),
    ("melotte", "Mel"),
];

/// Finds targets by name. The catalog is opened at the first search.
pub struct Names {
    folder: Option<PathBuf>,
    open: Mutex<Option<Arc<Open>>>,
}

struct Open {
    catalog: ObjectCatalog,
    /// The names that are words, and what they name, largest first.
    worded: Vec<(Vec<String>, Target)>,
}

impl Names {
    /// Names from the catalog in `folder`, or else the one installed.
    pub fn new(folder: Option<PathBuf>) -> Self {
        Self {
            folder,
            open: Mutex::default(),
        }
    }

    /// The targets a name may mean, the likeliest first. Reads files, so it
    /// must not run on an async thread.
    pub fn search(&self, name: &str) -> Result<Vec<Target>, String> {
        let open = self.open()?;
        open.search(name)
            .map_err(|e| format!("The object catalog could not be read: {e}"))
    }

    /// A failure is not kept, so a catalog installed later is found.
    fn open(&self) -> Result<Arc<Open>, String> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(open) = &*open {
            return Ok(open.clone());
        }
        let path = data_paths::objects(self.folder.as_deref())
            .map_err(|e| format!("There is no object catalog to find names in: {e}"))?;
        let opened =
            Open::new(&path).map_err(|e| format!("The object catalog could not be read: {e}"))?;
        Ok(open.insert(Arc::new(opened)).clone())
    }
}

impl Open {
    fn new(path: &std::path::Path) -> io::Result<Self> {
        let catalog = ObjectCatalog::open(path)?;
        let mut worded = Vec::new();
        for object in catalog.read_all()? {
            if !object.common_name.is_empty() {
                worded.push(target(&object, &object.common_name));
            }
        }
        for (nickname, name) in NICKNAMES {
            if let Some(found) = catalog.lookup_name(name)?.first() {
                let mut target = target(&found.object, nickname);
                target.also = Some(name.into());
                worded.push(target);
            }
        }
        // a wide one is likelier meant than its small namesakes
        worded.sort_by(|a, b| {
            let size = |t: &Target| t.size_arcmin.unwrap_or(0.0);
            size(b).total_cmp(&size(a))
        });
        let worded = worded.into_iter().map(|t| (words(&t.name), t)).collect();
        Ok(Self { catalog, worded })
    }

    fn search(&self, name: &str) -> io::Result<Vec<Target>> {
        let asked = words(name);
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        let designation = designation(name);
        let same = self.catalog.lookup_name(&designation)?;
        let longer = self.catalog.search_names(&designation, LOOKED_AT)?;
        let known = |matches: Vec<seiza::objects::ObjectNameMatch>| {
            // the catalog's own record numbers are nobody's names
            let named = matches
                .into_iter()
                .filter(|m| !m.matched_name.contains(':'));
            named.map(|m| target(&m.object, &m.matched_name))
        };
        let begun = |(name, _): &&(Vec<String>, Target)| {
            asked
                .iter()
                .all(|word| name.iter().any(|w| w.starts_with(word)))
        };
        let worded = self.worded.iter().filter(begun).map(|(_, t)| t.clone());
        let mut seen = HashSet::new();
        Ok(known(same)
            .chain(worded)
            .chain(known(longer))
            // one object, whatever it matched by
            .filter(|t| seen.insert((t.ra_hours.to_bits(), t.dec_degrees.to_bits())))
            .take(MOST)
            .collect())
    }
}

/// The words of a name, as they are compared.
fn words(name: &str) -> Vec<String> {
    let plain = |word: &str| -> String {
        let kept = word.chars().filter(|c| c.is_alphanumeric());
        kept.flat_map(char::to_lowercase).collect()
    };
    name.split(|c: char| c.is_whitespace() || c == '-')
        .map(plain)
        .filter(|word| !word.is_empty())
        .collect()
}

/// A name as the catalog writes it: "Messier 42" is "M 42" there.
fn designation(name: &str) -> String {
    let name = name.trim();
    let end = name
        .find(|c: char| !c.is_alphabetic())
        .unwrap_or(name.len());
    let (catalog, number) = name.split_at(end);
    let numbered = number
        .trim_start()
        .starts_with(|c: char| c.is_ascii_digit());
    match CATALOGS
        .iter()
        .find(|(long, _)| numbered && long.eq_ignore_ascii_case(catalog))
    {
        Some((_, short)) => format!("{short}{}", number.trim_start()),
        None => name.into(),
    }
}

fn target(object: &SkyObject, name: &str) -> Target {
    let other = [&object.common_name, &object.name]
        .into_iter()
        .find(|other| !other.is_empty() && words(other).concat() != words(name).concat());
    let rounded = |value: Option<f32>| value.map(|v| (f64::from(v) * 100.0).round() / 100.0);
    Target {
        motion: None,
        name: name.into(),
        also: other.cloned(),
        kind: kind(object.kind).into(),
        ra_hours: object.ra / 15.0,
        dec_degrees: object.dec,
        magnitude: rounded(object.mag),
        size_arcmin: rounded(object.major_arcmin),
    }
}

fn kind(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Galaxy => "Galaxy",
        ObjectKind::OpenCluster => "Open cluster",
        ObjectKind::GlobularCluster => "Globular cluster",
        ObjectKind::Nebula => "Nebula",
        ObjectKind::PlanetaryNebula => "Planetary nebula",
        ObjectKind::HiiRegion => "H II region",
        ObjectKind::SupernovaRemnant => "Supernova remnant",
        ObjectKind::DarkNebula => "Dark nebula",
        ObjectKind::ClusterWithNebula => "Cluster with nebula",
        ObjectKind::Star => "Star",
        ObjectKind::DoubleStar => "Double star",
        ObjectKind::Association => "Star cloud",
        ObjectKind::Transient => "Transient",
        ObjectKind::Other => "Object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(name: &str, common_name: &str, ra_hours: f64, size: Option<f32>) -> SkyObject {
        SkyObject {
            kind: ObjectKind::Nebula,
            ra: ra_hours * 15.0,
            dec: 10.0,
            mag: Some(4.1),
            major_arcmin: size,
            minor_arcmin: None,
            position_angle_deg: None,
            name: name.into(),
            common_name: common_name.into(),
            metadata: Default::default(),
        }
    }

    fn catalog(folder: &std::path::Path) {
        let mut horsehead = object("B033", "Horsehead Nebula", 5.683, Some(6.0));
        horsehead.metadata.id = "openngc:B33".into();
        let mut loops = object("Ced 55r", "", 5.75, None);
        loops.metadata.aliases = vec!["Orion loop".into()];
        let mut hyades = object("C041", "Hyades", 4.45, None);
        hyades.metadata.aliases = vec!["Cl 050".into()];
        ObjectCatalog::new(vec![
            object("M 4", "", 16.4, None),
            object("M 42", "Great Orion Nebula", 5.588, Some(90.0)),
            object("M 43", "Mairan's Nebula", 5.592, Some(20.0)),
            object("NGC 1", "Little Orion Nebula", 3.0, Some(0.5)),
            object("IC 1805", "", 2.54, Some(60.0)),
            object("Sh2-155", "Cave Nebula", 22.9, None),
            horsehead,
            loops,
            hyades,
        ])
        .write_to(&folder.join("objects.bin"))
        .unwrap();
    }

    #[test]
    fn a_name_is_found_however_it_is_written() {
        let folder = tempfile::tempdir().unwrap();
        let names = Names::new(Some(folder.path().into()));
        let missing = names.search("M 42").unwrap_err();
        assert!(
            missing.starts_with("There is no object catalog"),
            "{missing}"
        );
        catalog(folder.path());
        // one installed later is found
        let found = |name: &str| -> Vec<String> {
            let targets = names.search(name).unwrap();
            targets.into_iter().map(|t| t.name).collect()
        };

        for text in ["M 42", "m42", " M42 ", "Messier 42", "messier42", "M 042"] {
            assert_eq!(found(text), ["M 42"], "{text}");
        }
        assert_eq!(found("M4"), ["M 4", "M 42", "M 43"], "the exact one first");
        assert_eq!(found("Barnard 33"), ["B033"]);
        assert_eq!(found("Sharpless 155"), ["Sh2-155"]);
        assert_eq!(found("Cr 50"), ["Cl 050"]);
        // any words of it, in any order, the largest first
        assert_eq!(
            found("orion"),
            ["Great Orion Nebula", "Little Orion Nebula", "Orion loop"]
        );
        assert_eq!(found("nebula ori")[0], "Great Orion Nebula");
        assert_eq!(found("mairans"), ["Mairan's Nebula"]);
        assert_eq!(found("heart"), ["Heart Nebula"], "a nickname");
        for none in ["", "  ", "-", "openngc", "xyzzy"] {
            assert!(found(none).is_empty(), "{none}");
        }
    }

    #[test]
    fn a_target_says_what_and_where_it_is() {
        let folder = tempfile::tempdir().unwrap();
        catalog(folder.path());
        let names = Names::new(Some(folder.path().into()));
        let m42 = names.search("m42").unwrap().remove(0);
        assert_eq!(m42.also.as_deref(), Some("Great Orion Nebula"));
        assert_eq!((m42.magnitude, m42.size_arcmin), (Some(4.1), Some(90.0)));
        assert!((m42.ra_hours - 5.588).abs() < 1e-9 && (m42.dec_degrees - 10.0).abs() < 1e-9);
        let heart = names.search("Heart Nebula").unwrap().remove(0);
        assert_eq!(heart.also.as_deref(), Some("IC 1805"));
        let hyades = names.search("Collinder 50").unwrap().remove(0);
        assert_eq!(hyades.also.as_deref(), Some("Hyades"), "the better known");
        let horse = names.search("horsehead").unwrap().remove(0);
        assert_eq!(horse.also.as_deref(), Some("B033"));
    }
}
