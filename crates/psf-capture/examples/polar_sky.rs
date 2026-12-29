//! Small deterministic fields for the simulated polar alignment and Guard tests.
//! Write to a new directory only. Never replace a user's real star catalogue.
use seiza::blind::{BlindIndex, BlindParams};
use seiza::catalog::{TileCatalog, TileSetBuilder};
use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let folder = PathBuf::from(args.next().expect("Supply a new folder"));
    let plan = match args.next() {
        None => false,
        Some(flag) if flag == "--plan" => true,
        Some(_) => anyhow::bail!("Expected --plan or just the folder"),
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
    let fields: &[f64] = if plan { &[160.] } else { &[120., 140., 160.] };
    let (width, dec) = if plan { (26., 77.) } else { (8., 40.) };
    for &ra in fields {
        for _ in 0..12000 {
            let (x, y, m) = (number() - 0.5, number() - 0.5, number());
            stars.add(ra + width * x, dec + 8. * y, (7. + m * 6.) as f32);
        }
    }
    let catalog = folder.join("stars-gaia.bin");
    stars.write_to(&catalog)?;
    let catalog = TileCatalog::open(&catalog)?;
    BlindIndex::build(&catalog, &BlindParams::default())
        .write_to(&folder.join("blind-gaia16.idx"))?;
    Ok(())
}
