//! Where a frame points: plate solving, with Seiza.
//!
//! Seiza looks first around where the mount says it points, at the image
//! scale of the camera's last solution, and then over the whole sky. On a
//! 61-megapixel frame either takes well under a second. A hint that is
//! wrong costs a few seconds and not the solution, so nothing has to be
//! configured: the first solve finds the scale. If it cannot, a range of
//! scales is tried around the mount's position.
//!
//! This runs in the analysis worker. The star catalog and blind index are
//! Seiza's, found where its other programs find them.

use capture_types::PlateSolution;
use seiza::Wcs;
use seiza::blind::{BlindIndex, BlindParams};
use seiza::catalog::TileCatalog;
use seiza::data_paths;
use seiza::detect::DetectConfig;
use seiza::image_solve::detect_on_stretch;
use seiza::prior::{SolvePrior, solve_with_prior};
use seiza::solve::{SURE_FALSE_MATCH_PROBABILITY, SolveHint, SolveLimits, solve_with_limits};
use seiza_fits::{FitsImage, HeaderValue, Pixels};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long a solve may look before it gives up. One that is going to
/// succeed takes a second or so, and a few with a wrong hint.
pub const LIMIT: Duration = Duration::from_secs(10);

/// The same while the scale is not known but the mount's position is, when
/// there is more to try.
const FIRST_LIMIT: Duration = Duration::from_secs(20);

/// How much of the limit a search of the whole sky may use while there is a
/// mount's position to fall back on. One that succeeds takes a tenth of it.
const BLIND_LIMIT: Duration = Duration::from_secs(3);

/// The scales tried around the mount's position when nothing else worked,
/// in arcseconds for each pixel. The solver takes each as good to 25%.
/// Common ones come first.
const SCALES: [f64; 9] = [1.5, 1.0, 2.4, 0.65, 3.8, 0.42, 6.0, 0.27, 9.5];

/// The most stars a solve uses, brightest first.
const MAX_STARS: usize = 600;

/// What is known of a frame before it is solved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Hint {
    /// Right ascension and declination, J2000, in degrees.
    pub center: Option<(f64, f64)>,
    pub scale_arcsec: Option<f64>,
    /// A colour sensor's filter pattern.
    pub bayer: Option<String>,
}

impl Hint {
    /// How long a solve with this hint may look.
    pub fn limit(&self) -> Duration {
        match (self.center, self.scale_arcsec) {
            (Some(_), None) => FIRST_LIMIT,
            _ => LIMIT,
        }
    }
}

/// The catalogs, opened at the first solve.
pub struct Solver {
    folder: Option<PathBuf>,
    open: Option<Catalogs>,
}

struct Catalogs {
    stars: TileCatalog,
    /// Without it, only a solve with a hint can succeed.
    index: Option<BlindIndex>,
}

impl Solver {
    /// A solver with the catalogs in `folder`, or else the ones installed.
    pub fn new(folder: Option<PathBuf>) -> Self {
        Self { folder, open: None }
    }

    /// Opens the catalogs, unless they are open. A failure is not kept, so
    /// a catalog installed later is found.
    fn catalogs(&mut self) -> Result<&Catalogs, String> {
        let open = match self.open.take() {
            Some(open) => open,
            None => {
                let folder = self.folder.as_deref();
                let path = data_paths::star_data(folder)
                    .map_err(|e| format!("There is no star catalog to solve with: {e}"))?;
                let stars = TileCatalog::open(&path)
                    .map_err(|e| format!("The star catalog could not be read: {e}"))?;
                let index = data_paths::blind_index_beside(folder, &path)
                    .ok()
                    .flatten()
                    .and_then(|path| BlindIndex::open(&path).ok());
                Catalogs { stars, index }
            }
        };
        Ok(self.open.insert(open))
    }

    /// Finds where a frame points.
    pub fn solve(
        &mut self,
        width: usize,
        height: usize,
        pixels: Vec<u16>,
        hint: &Hint,
    ) -> Result<PlateSolution, String> {
        let limit = hint.limit();
        let catalogs = self.catalogs()?;
        let started = Instant::now();
        let bayer = hint.bayer.iter();
        let image = FitsImage {
            width,
            height,
            planes: 1,
            pixels: Pixels::U16(pixels),
            headers: bayer
                .map(|b| ("BAYERPAT".into(), HeaderValue::String(b.clone())))
                .collect(),
        };
        let stars = detect_on_stretch(
            &image,
            &DetectConfig {
                max_stars: MAX_STARS,
                ..DetectConfig::default()
            },
        );
        let mut params = BlindParams::default();
        if let Some(index) = &catalogs.index {
            params.index_mag_limit = index.index_mag_limit();
            params.max_pattern_deg = index.max_pattern_deg();
        }
        let size = (width as u32, height as u32);
        // blind solves of small fields fail in places, the pole among them,
        // so a mount's position is worth a try without a scale too
        let ladder = hint.center.filter(|_| hint.scale_arcsec.is_none());
        let first = match ladder {
            Some(_) => limit.min(BLIND_LIMIT),
            None => limit,
        };
        let found = solve_with_prior(
            &stars,
            &catalogs.stars,
            catalogs.index.as_ref(),
            &SolvePrior {
                wcs: None,
                center: hint.center,
                scale_arcsec_px: hint.scale_arcsec,
            },
            &params,
            size,
            &SolveLimits::within(first),
        )
        .map(|found| found.solution);
        let found = found.or_else(|e| {
            let left = SolveLimits::within(limit.saturating_sub(started.elapsed()));
            let tried = |scale_arcsec_px| {
                let hint = SolveHint {
                    center: ladder?,
                    radius_deg: 2.0,
                    scale_arcsec_px,
                    scale_tolerance: 0.25,
                    sip_order: 0,
                };
                let found = solve_with_limits(&stars, &catalogs.stars, &hint, size, &left);
                // one try of many has to be as sure as a blind solve
                found
                    .ok()
                    .filter(|s| s.false_match_probability <= SURE_FALSE_MATCH_PROBABILITY)
            };
            SCALES.into_iter().find_map(tried).ok_or(e)
        });
        let found = found.map_err(|e| {
            tracing::debug!(stars = stars.len(), error = %e, "no solution");
            unsolved(stars.len(), &e, limit)
        })?;
        let mut solution = describe(&found.wcs, size);
        solution.matched_stars = u32::try_from(found.matched_stars).unwrap_or(u32::MAX);
        solution.rms_arcsec = found.rms_arcsec;
        Ok(solution)
    }
}

/// Why there is no solution, for a person at the console. The solver's own
/// account of each stage goes to the log.
fn unsolved(stars: usize, error: &seiza::Error, limit: Duration) -> String {
    match stars {
        0 => "No stars were found".into(),
        1 => "Only 1 star was found".into(),
        // a blind solve wants 12 matches
        2..12 => format!("Only {stars} stars were found"),
        _ if matches!(error, seiza::Error::TimedOut) => {
            let limit = limit.as_secs();
            format!("No match was found for its {stars} stars within {limit} s")
        }
        _ => format!("Its {stars} stars matched no part of the sky"),
    }
}

/// A solution in the terms the console shows.
fn describe(wcs: &Wcs, (width, height): (u32, u32)) -> PlateSolution {
    let (x, y) = seiza::image_center(width, height);
    let (ra, dec) = wcs.pixel_to_world(x, y);
    let [[east_x, east_y], [north_x, north_y]] = wcs.cd;
    PlateSolution {
        ra_hours: ra / 15.0,
        dec_degrees: dec,
        scale_arcsec: wcs.scale_arcsec_per_px(),
        // rows go down, so up is -y
        rotation_degrees: (-east_y).atan2(-north_y).to_degrees().rem_euclid(360.0),
        mirrored: east_x * north_y - east_y * north_x < 0.0,
        matched_stars: 0,
        rms_arcsec: 0.0,
        mount_offset_arcsec: None,
    }
}

/// The angle between two places on the sky, in arcseconds.
pub fn separation_arcsec((ra1, dec1): (f64, f64), (ra2, dec2): (f64, f64)) -> f64 {
    seiza::catalog::angular_separation_deg(ra1, dec1, ra2, dec2) * 3600.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_solution_says_which_way_is_up() {
        // up is 30° east of north, seen as the sky is and in a mirror
        for mirrored in [false, true] {
            let wcs = Wcs::from_center_scale_rotation(
                (150.0, 40.0),
                seiza::image_center(400, 300),
                2.0,
                -30.0,
                mirrored,
            );
            let solution = describe(&wcs, (400, 300));
            assert!((solution.ra_hours - 10.0).abs() < 1e-9);
            assert!((solution.dec_degrees - 40.0).abs() < 1e-9);
            assert!((solution.scale_arcsec - 2.0).abs() < 1e-9);
            assert!((solution.rotation_degrees - 30.0).abs() < 1e-9);
            assert_eq!(solution.mirrored, mirrored);
            // and the sky agrees: up from the centre goes north and east
            let (x, y) = seiza::image_center(400, 300);
            let (ra, dec) = wcs.pixel_to_world(x, y - 100.0);
            assert!(ra > 150.0 && dec > 40.0, "{ra} {dec}");
        }
    }

    #[test]
    fn a_failure_reads_plainly() {
        let why = |stars, error| unsolved(stars, &error, LIMIT);
        let failed = || seiza::Error::Solve("blind 0.1–20".into());
        assert_eq!(why(0, failed()), "No stars were found");
        assert_eq!(why(5, failed()), "Only 5 stars were found");
        assert_eq!(why(40, failed()), "Its 40 stars matched no part of the sky");
        assert_eq!(
            why(40, seiza::Error::TimedOut),
            "No match was found for its 40 stars within 10 s"
        );
    }

    #[test]
    fn a_missing_catalog_is_named_as_the_reason() {
        let folder = tempfile::tempdir().unwrap();
        let mut solver = Solver::new(Some(folder.path().into()));
        let reason = solver
            .solve(64, 48, vec![600; 64 * 48], &Hint::default())
            .unwrap_err();
        assert!(reason.contains("no star catalog"), "{reason}");
    }
}
