//! Small deterministic fields for the simulated polar alignment browser test.
//! Write to a new directory only. Never replace a user's real star catalogue.
use seiza::blind::{BlindIndex, BlindParams};
use seiza::catalog::{TileCatalog, TileSetBuilder};
use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let folder = PathBuf::from(std::env::args_os().nth(1).expect("Supply a new folder"));
    std::fs::create_dir(&folder)?;
    let mut seed = 0x504f_4c41_5200_0001_u64;
    let mut number = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 11) as f64 / (1_u64 << 53) as f64
    };
    let mut stars = TileSetBuilder::new(180, 2025.5, "Polar test fields");
    // From RA 8h, 20 degrees east for each solve, declination +40.
    for ra in [120., 140., 160.] {
        for _ in 0..12000 {
            let (x, y, m) = (number() - 0.5, number() - 0.5, number());
            stars.add(ra + 8. * x, 40. + 8. * y, (7. + m * 6.) as f32);
        }
    }
    let catalog = folder.join("stars-gaia.bin");
    stars.write_to(&catalog)?;
    let catalog = TileCatalog::open(&catalog)?;
    BlindIndex::build(&catalog, &BlindParams::default())
        .write_to(&folder.join("blind-gaia16.idx"))?;
    Ok(())
}
