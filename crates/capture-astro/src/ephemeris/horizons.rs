//! The supported Horizons observer format is deliberately narrow.
//! See docs/moving-targets.md for the query and sample provenance.
use super::*;

pub const MAX_HOURS: u32 = 48;
pub const MAX_BYTES: usize = 512 * 1024;
const PLANETS: [(&str, &str); 9] = [
    ("Mercury", "199"),
    ("Venus", "299"),
    ("Moon", "301"),
    ("Mars", "499"),
    ("Jupiter", "599"),
    ("Saturn", "699"),
    ("Uranus", "799"),
    ("Neptune", "899"),
    ("Pluto", "999"),
];

#[derive(Deserialize)]
struct Response {
    signature: Signature,
    result: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Signature {
    source: String,
    version: String,
}

/// Names assigned by the source, including the number of a minor planet.
#[derive(Debug)]
pub struct Body {
    pub name: String,
    pub kind: &'static str,
    pub designation: Option<String>,
}

impl Body {
    /// Never let a major body name select a system barycentre.
    pub fn planet(name: &str) -> Option<&'static str> {
        PLANETS
            .iter()
            .find(|(label, id)| name.eq_ignore_ascii_case(label) || name == *id)
            .map(|(_, id)| *id)
    }

    fn parse(label: &str, header: &str) -> Result<Self> {
        ensure!(
            !label.is_empty()
                && label.len() <= 120
                && label.is_ascii()
                && !label.chars().any(char::is_control),
            "Check the target name"
        );
        let (name, designation) = label
            .strip_suffix(')')
            .and_then(|s| s.rsplit_once(" ("))
            .map(|(name, id)| (name, Some(id.to_string())))
            .unwrap_or((label, None));
        let kind = if header
            .lines()
            .any(|line| line.starts_with("Comet physical"))
        {
            "Comet"
        } else if header
            .lines()
            .any(|line| line.starts_with("Asteroid physical"))
        {
            "Minor planet"
        } else if Self::planet(name).is_some_and(|id| designation.as_deref() == Some(id)) {
            match name {
                "Moon" => "Moon",
                "Pluto" => "Dwarf planet",
                _ => "Planet",
            }
        } else {
            bail!("Choose a planet, Moon, comet or minor planet")
        };
        ensure!(!name.is_empty(), "Missing target name");
        Ok(Self {
            name: name.into(),
            kind,
            designation,
        })
    }

    pub fn matches(&self, name: &str) -> bool {
        let words = format!(
            "{} {}",
            self.name,
            self.designation.as_deref().unwrap_or("")
        )
        .to_ascii_lowercase();
        !name.trim().is_empty()
            && name
                .split_whitespace()
                .all(|word| words.contains(&word.to_ascii_lowercase()))
    }
}

fn field<'a>(header: &'a str, key: &str) -> Result<&'a str> {
    let mut fields = header
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(label, _)| label.trim_end() == key);
    let value = fields
        .next()
        .with_context(|| format!("Missing Horizons field {key}"))?
        .1
        .trim();
    ensure!(fields.next().is_none(), "Duplicate Horizons field {key}");
    Ok(value)
}

fn sample(row: &str) -> Result<Sample> {
    let fields: Vec<_> = row.split(',').map(str::trim).collect();
    ensure!(
        fields.len() == 8 && fields[7].is_empty(),
        "Incomplete position"
    );
    let seconds = (fields[0].parse::<f64>()? - 2_440_587.5) * 86_400.;
    ensure!(
        (1_483_228_800.0..4_102_444_800.0).contains(&seconds)
            && (seconds - seconds.round()).abs() < 0.001,
        "Check UTC sample times"
    );
    let coords = |i: usize| -> Result<Place> {
        let place = (fields[i].parse()?, fields[i + 1].parse()?);
        ensure!(
            (0.0..360.).contains(&place.0) && (-90.0..=90.).contains(&place.1),
            "Check coordinates"
        );
        Ok(place)
    };
    Ok(Sample {
        at: seconds.round() as u64 * 1000,
        icrf: coords(3)?,
        apparent: coords(5)?,
    })
}

impl Ephemeris {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_BYTES, "Horizons table too large");
        let reply: Response = serde_json::from_slice(bytes).context("Invalid Horizons reply")?;
        ensure!(
            reply.signature.source == "NASA/JPL Horizons API" && reply.signature.version == "1.2",
            "Check Horizons source and API version"
        );
        ensure!(
            reply.error.is_none(),
            "Horizons lookup failed. Check the designation"
        );
        let data = reply.result.context("Missing Horizons positions")?;
        let (header, rest) = data
            .split_once("$$SOE")
            .context("No unique target. Check the designation")?;
        let (table, footer) = rest
            .split_once("$$EOE")
            .context("Incomplete Horizons table")?;
        ensure!(!footer.contains("$$SOE"), "Multiple targets");
        let (label, source) = field(header, "Target body name")?
            .split_once("{source: ")
            .context("Missing orbit source")?;
        let source = source
            .strip_suffix('}')
            .filter(|s| !s.is_empty() && s.len() <= 80)
            .context("Missing orbit source")?;
        let body = Body::parse(label.trim(), header)?;
        ensure!(field(header,"Center body name")?.starts_with("Earth (399) ")
            && field(header,"Center-site name")? == "(user defined site below)"
            && field(header,"Atmos refraction")? == "NO (AIRLESS)"
            && field(header,"RA format")? == "DEG"
            && field(header,"Time format")? == "JD"
            && field(header,"Step-size")? == "1 minutes"
            && header.lines().any(|l| l.trim_end() == "Date_________JDUT, , , R.A.___(ICRF), DEC____(ICRF),  R.A.__(a-app), DEC___(a-app),"),
            "Expected topocentric ICRF and airless apparent positions in degrees at one-minute UTC intervals");
        let site = field(header, "Center geodetic")?
            .strip_suffix("{E-lon(deg),Lat(deg),Alt(km)}")
            .context("Check the site units")?
            .split(',')
            .map(|s| s.trim().parse::<f64>())
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(
            site.len() == 3
                && (0.0..=360.).contains(&site[0])
                && (-90.0..=90.).contains(&site[1])
                && (-0.6..=10.).contains(&site[2]),
            "Check the observer site"
        );
        let samples = table
            .trim()
            .lines()
            .map(sample)
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            (2..=1 + MAX_HOURS as usize * 60).contains(&samples.len()),
            "Check ephemeris length"
        );
        for pair in samples.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            ensure!(b.at == a.at + 60_000, "Missing or unordered positions");
            ensure!(
                separation_arcsec(a.icrf, b.icrf) <= 120.
                    && separation_arcsec(a.apparent, b.apparent) <= 120.,
                "Target moves too fast for minute samples"
            );
        }
        let mut id = String::with_capacity(64);
        for byte in Sha256::digest(bytes) {
            use std::fmt::Write;
            write!(id, "{byte:02x}")?;
        }
        let result = Self {
            id,
            source: format!("JPL Horizons · {source}"),
            body,
            lat: site[1],
            lon: site[0],
            height_km: site[2],
            samples,
        };
        for at in [
            result.start(),
            (result.start() + result.end()) / 2,
            result.end(),
        ] {
            result.position(at)?;
        }
        Ok(result)
    }
}
