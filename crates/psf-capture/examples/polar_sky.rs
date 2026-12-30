//! Small deterministic fields for the simulated polar alignment and Guard tests.
//! Write to a new directory only. Never replace a user's real star catalogue.
use seiza::blind::{BlindIndex, BlindParams};
use seiza::catalog::{TileCatalog, TileSetBuilder};
use std::path::PathBuf;

#[path = "../../capture-astro/tests/support/mod.rs"]
mod support;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let folder = PathBuf::from(args.next().expect("Supply a new folder"));
    let mode = match args.next() {
        None => "",
        Some(flag) if flag == "--survey" => "survey",
        Some(flag) if flag == "--plan" => "plan",
        Some(flag) if flag == "--moving" => "moving",
        Some(_) => anyhow::bail!("Expected --plan, --survey, --moving or just the folder"),
    };
    anyhow::ensure!(args.next().is_none(), "Too many arguments");
    std::fs::create_dir(&folder)?;
    let mut seed = 0x504f_4c41_5200_0001_u64;
    let mut number = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 11) as f64 / (1_u64 << 53) as f64
    };
    let mut stars = TileSetBuilder::new(180, 2025.5, "Polar test fields");
    // At latitude 40 N the +77 field stays above the 20° horizon in
    // every season. Keep the polar test's three +40 fields unchanged.
    let mut fields = vec![];
    match mode {
        "survey" => {
            // The Regain mount simulators start at LST 6h. Cover the reviewed
            // eastern half of the sky at 40 N, including the 3' Dec offset.
            for dec in [8_f64, 40., 72.] {
                for ra in [105., 126., 147., 165.] {
                    fields.push((ra, dec, 8. / dec.to_radians().cos()));
                }
            }
        }
        "plan" | "moving" => fields.push((160., 77., 26.)),
        _ => {
            for ra in [120., 140., 160.] {
                fields.push((ra, 40., 8.));
            }
        }
    }
    for (ra, dec, width) in fields {
        for _ in 0..12000 {
            let (x, y, m) = (number() - 0.5, number() - 0.5, number());
            stars.add(ra + width * x, dec + 8. * y, (7. + m * 6.) as f32);
        }
    }
    if mode == "moving" {
        moving(&folder)?;
    }
    let catalog = folder.join("stars-gaia.bin");
    stars.write_to(&catalog)?;
    let catalog = TileCatalog::open(&catalog)?;
    BlindIndex::build(&catalog, &BlindParams::default())
        .write_to(&folder.join("blind-gaia16.idx"))?;
    Ok(())
}

/// A fictitious minor planet in the circumpolar field for the browser
/// fixture only. Keep it inside the newly created test directory.
fn moving(folder: &std::path::Path) -> anyhow::Result<()> {
    let first = capture_device::frame::now_ms() / 60_000 * 60_000 - 120_000;
    let bytes = support::moving(first);
    capture_astro::ephemeris::install(&folder.join("ephemerides"), &bytes)?;
    Ok(())
}
