//! The real sky for simulated cameras, from Seiza's star catalog, so that
//! what a simulated rig sees can be solved.

use capture_astro::j2000;
use capture_types::MountState;
use seiza::Wcs;
use seiza::catalog::{StarCatalog, TileCatalog};
use std::path::Path;

/// The most stars drawn, brightest first.
const MAX_STARS: usize = 400;

/// A star catalog to look at.
pub struct Sky(TileCatalog);

/// A star in a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkyStar {
    pub x: f64,
    pub y: f64,
    pub magnitude: f64,
}

impl Sky {
    /// The catalog in `folder`, or else the one installed.
    pub fn open(folder: Option<&Path>) -> Result<Self, String> {
        let path = seiza::data_paths::star_data(folder).map_err(|e| e.to_string())?;
        TileCatalog::open(&path)
            .map(Self)
            .map_err(|e| e.to_string())
    }

    /// The stars in a frame of `width` × `height` pixels, `scale_arcsec`
    /// each, with north up. Its middle is `off_arcsec` east and north of
    /// where the mount says it points at `at_ms`.
    pub fn stars(
        &self,
        mount: &MountState,
        at_ms: u64,
        off_arcsec: (f64, f64),
        scale_arcsec: f64,
        (width, height): (u32, u32),
    ) -> Vec<SkyStar> {
        let (ra, dec) = j2000(mount.ra_hours, mount.dec_degrees, at_ms);
        // a tangent plane's own centre, so that it works at a pole too
        let (x, y) = seiza::image_center(width, height);
        // west is to the right, and south further down
        let (east, north) = off_arcsec;
        let crpix = (x + east / scale_arcsec, y + north / scale_arcsec);
        let wcs = Wcs::from_center_scale_rotation((ra, dec), crpix, scale_arcsec, 0.0, false);
        let (x, y) = (f64::from(width), f64::from(height));
        let radius = (x.hypot(y) / 2.0 * scale_arcsec + east.hypot(north)) / 3600.0;
        self.0
            .cone_search(ra, dec, radius, MAX_STARS)
            .iter()
            .filter_map(|star| {
                let (px, py) = wcs.world_to_pixel(star.ra, star.dec)?;
                (px > 0.0 && py > 0.0 && px < x && py < y).then(|| SkyStar {
                    x: px,
                    y: py,
                    magnitude: f64::from(star.mag),
                })
            })
            .collect()
    }
}
