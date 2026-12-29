//! All vectors are in the local east, north, up frame. A fixed-declination
//! turn describes a small circle. Its plane normal is the physical RA axis.
use capture_astro::{apparent, horizontal};
use capture_types::{PlateSolution, PolarAdjustment};

#[derive(Debug, Clone, Copy)]
struct Vec3(f64, f64, f64);

impl Vec3 {
    fn sky(longitude: f64, latitude: f64) -> Self {
        let (sin, cos) = longitude.to_radians().sin_cos();
        let (s, c) = latitude.to_radians().sin_cos();
        Self(c * cos, c * sin, s)
    }
    fn dot(self, v: Self) -> f64 {
        self.0 * v.0 + self.1 * v.1 + self.2 * v.2
    }
    fn plus(self, v: Self) -> Self {
        Self(self.0 + v.0, self.1 + v.1, self.2 + v.2)
    }
    fn times(self, x: f64) -> Self {
        Self(self.0 * x, self.1 * x, self.2 * x)
    }
    fn cross(self, v: Self) -> Self {
        Self(
            self.1 * v.2 - self.2 * v.1,
            self.2 * v.0 - self.0 * v.2,
            self.0 * v.1 - self.1 * v.0,
        )
    }
    fn length(self) -> f64 {
        self.dot(self).sqrt()
    }
    fn unit(self) -> Result<Self, String> {
        let length = self.length();
        if !length.is_finite() || length < 1e-7 {
            return Err("Fields too close. Increase RA step".into());
        }
        Ok(self.times(length.recip()))
    }
    fn near(self, v: Self) -> f64 {
        self.cross(v).length().atan2(self.dot(v)).to_degrees()
    }
    fn place(self) -> (f64, f64) {
        (
            self.1.atan2(self.0).to_degrees().rem_euclid(360.),
            self.2.atan2(self.0.hypot(self.1)).to_degrees(),
        )
    }
}

/// A solved centre and orthogonal image axes. The second ray comes from
/// the measured position angle in J2000, so both rays transform together.
#[derive(Debug, Clone, Copy)]
pub(super) struct Field {
    ray: Vec3,
    up: Vec3,
    side: Vec3,
    mirrored: bool,
}

impl Field {
    pub(super) fn from_solve(
        site: (f64, f64),
        ms: u64,
        solution: &PlateSolution,
    ) -> Result<Self, String> {
        let (ra, dec) = (solution.ra_hours * 15., solution.dec_degrees);
        if !(0.0..360.).contains(&ra)
            || !(-90.0..=90.).contains(&dec)
            || !solution.rotation_degrees.is_finite()
            || solution.matched_stars < 6
            || !(0.0..=15.).contains(&solution.rms_arcsec)
        {
            return Err("Poor solve. Check focus and exposure".into());
        }
        let at = |place| {
            let (ra, dec) = apparent(place, ms);
            let (az, alt) = horizontal(site, ra, dec, ms);
            Vec3::sky(90. - az, alt)
        };
        let centre = Vec3::sky(ra, dec);
        let east = Vec3::sky(ra + 90., 0.);
        let north = centre.cross(east);
        let (sin, cos) = solution.rotation_degrees.to_radians().sin_cos();
        let top = north.times(cos).plus(east.times(sin));
        let ray = at((ra, dec));
        let pointing_up = at(centre.plus(top.times(0.0001)).place());
        let side = ray.cross(pointing_up).unit()?;
        Ok(Self {
            ray,
            up: side.cross(ray).unit()?,
            side,
            mirrored: solution.mirrored,
        })
    }
}

pub(super) struct Axis {
    latitude: f64,
    // Coordinates of the axis in the third camera frame. Tracking rotates
    // around this axis, leaving these components unchanged. Moving the
    // mount base moves the camera and axis as a single rigid body.
    in_frame: Vec3,
    mirrored: bool,
}

impl Axis {
    pub(super) fn fit(fields: [Field; 3], latitude: f64, step: f64) -> Result<Self, String> {
        let [a, b, c] = fields;
        if a.mirrored != b.mirrored || b.mirrored != c.mirrored {
            return Err("Image orientation changed".into());
        }
        let ab = b.ray.plus(a.ray.times(-1.));
        let bc = c.ray.plus(b.ray.times(-1.));
        let mut pole = ab.cross(bc).unit()?;
        if pole.dot(ideal(latitude)) < 0. {
            pole = pole.times(-1.)
        }
        if pole.near(ideal(latitude)) > 10. {
            return Err("Axis too far off. Check the site and mount".into());
        }
        for (u, v) in [(a.ray, b.ray), (b.ray, c.ray)] {
            let direction = pole.times(latitude.signum());
            let angle = direction
                .dot(u.cross(v))
                .atan2(u.dot(v) - u.dot(direction) * v.dot(direction))
                .to_degrees();
            if u.near(v) < 2. || (angle - step).abs() > 2. {
                return Err("Unexpected RA motion. Check tracking".into());
            }
        }
        Ok(Self {
            latitude,
            in_frame: Vec3(pole.dot(c.ray), pole.dot(c.up), pole.dot(c.side)),
            mirrored: c.mirrored,
        })
    }

    pub(super) fn adjustment(&self, field: Field) -> Result<PolarAdjustment, String> {
        if field.mirrored != self.mirrored {
            return Err("Image orientation changed".into());
        }
        let Vec3(d, u, s) = self.in_frame;
        let pole = field
            .ray
            .times(d)
            .plus(field.up.times(u))
            .plus(field.side.times(s))
            .unit()?;
        let error_arcmin = pole.near(ideal(self.latitude)) * 60.;
        if error_arcmin > 600. {
            return Err("Axis moved too far. Start again".into());
        }
        let (_, alt) = pole.place();
        let east = pole.0.atan2(pole.1 * self.latitude.signum()).to_degrees();
        Ok(PolarAdjustment {
            raise_arcmin: (self.latitude.abs() - alt) * 60.,
            east_arcmin: -east * 60.,
            error_arcmin,
        })
    }
}

fn ideal(latitude: f64) -> Vec3 {
    Vec3::sky(if latitude >= 0. { 90. } else { -90. }, latitude.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circle(axis: Vec3, angle: f64) -> Field {
        let a = axis.cross(Vec3(0., 0., 1.)).unit().unwrap();
        let b = axis.cross(a);
        let (s, c) = angle.to_radians().sin_cos();
        let ray = a.times(c).plus(b.times(s));
        Field {
            ray,
            up: axis,
            side: ray.cross(axis),
            mirrored: false,
        }
    }

    #[test]
    fn reports_knob_directions_in_both_hemispheres_and_tracks_the_correction() {
        for (latitude, az, alt, east) in [(40., 0.25, 39.5, -15.), (-30., 180.25, 29.5, 15.)] {
            let pole = Vec3::sky(90. - az, alt);
            let fields = [0., 20., 40.].map(|angle| circle(pole, angle * f64::signum(latitude)));
            let axis = Axis::fit(fields, latitude, 20.).unwrap();
            let start = axis.adjustment(fields[2]).unwrap();
            assert!((start.east_arcmin - east).abs() < 1e-6);
            assert!((start.raise_arcmin - 30.).abs() < 1e-6);
            assert!((30.0..34.).contains(&start.error_arcmin));
            let after = axis.adjustment(circle(ideal(latitude), 45.)).unwrap();
            assert!(after.error_arcmin < 1e-6);
        }
    }

    #[test]
    fn refuses_a_stationary_camera_reversed_slew_or_changed_handedness() {
        let fields = [0., 20., 40.].map(|angle| circle(ideal(40.), angle));
        assert!(Axis::fit([fields[0]; 3], 40., 20.).is_err());
        assert!(Axis::fit(fields, 40., -20.).is_err());
        let changed = Field {
            mirrored: true,
            ..fields[2]
        };
        assert!(
            Axis::fit(fields, 40., 20.)
                .unwrap()
                .adjustment(changed)
                .is_err()
        );
    }
}
