//! When a German equatorial mount has to change to the other side of its
//! pier.
//!
//! On the west side it follows a target from the east up to the meridian,
//! and on the east side from there on. Further on, its counterweight comes
//! up above the telescope, which may then meet the pier.

use capture_types::PierSide;

/// Minutes of the clock in a sidereal hour.
const MINUTES: f64 = 60.0 / 1.002_737_909;

fn within(hours: f64, from: f64) -> f64 {
    (hours - from).rem_euclid(24.0) + from
}

/// How many minutes ago a mount on `side` should have changed to the other
/// one, for a target at `hour_angle`. It is negative before that. On the
/// east side that is half a day after the meridian, below the pole.
///
/// A mount may well be on the side it will need up to two hours early.
pub(crate) fn past(hour_angle: f64, side: PierSide) -> f64 {
    let due = match side {
        PierSide::West => 0.0,
        PierSide::East => 12.0,
    };
    within(hour_angle - due, -14.0) * MINUTES
}

/// The side a mount is on once it is sent to a target at `hour_angle`, if
/// it changes `at` minutes after the meridian.
pub(crate) fn usual_side(hour_angle: f64, at: f64) -> PierSide {
    match within(hour_angle - at / MINUTES, -12.0) < 0.0 {
        true => PierSide::West,
        false => PierSide::East,
    }
}

pub(crate) fn name(side: PierSide) -> &'static str {
    match side {
        PierSide::East => "east",
        PierSide::West => "west",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PierSide::{East, West};

    #[test]
    fn a_side_lasts_half_a_day() {
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1.0, "{a} is not {b}");
        near(past(-1.0, West), -60.0);
        near(past(0.5, West), 30.0);
        // it has just flipped, or was there early
        near(past(0.5, East), -688.0);
        near(past(-1.0, East), -778.0);
        // below the pole
        near(past(11.5, East), -30.0);
        near(past(-11.5, East), 30.0);
        near(past(-11.5, West), -688.0);
    }

    #[test]
    fn a_mount_changes_sides_a_little_after_the_meridian() {
        let sides = [-11.5, -11.99, -0.1, 0.05, 0.1, 11.9].map(|h| usual_side(h, 5.0));
        assert_eq!(sides, [West, East, West, West, East, East]);
        assert_eq!(usual_side(0.0, 0.0), East);
        // where that is, it need not change soon
        for tenth in -120..120 {
            let hour_angle = f64::from(tenth) / 10.0;
            assert!(past(hour_angle, usual_side(hour_angle, 5.0)) < 5.0);
        }
    }
}
