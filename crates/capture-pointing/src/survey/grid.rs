//! Previewed slews on one half of the sky. No device commands here.
use super::{Result, Site, rejected};
use capture_astro::{
    horizontal_at_angle, hour_angle, local_sidereal, night::sun_altitude, sidereal_zero,
};
use capture_device::{DeviceError, DeviceHandle};
use capture_types::{DeviceCommand, MountState, PierSide, SurveyPath, SurveyPoint};

pub(super) type Position = (f64, f64);

pub(super) fn slew((ra_hours, dec_degrees): Position) -> DeviceCommand {
    DeviceCommand::Slew {
        ra_hours,
        dec_degrees,
    }
}

pub(super) fn location(m: &MountState) -> Position {
    (m.ra_hours, m.dec_degrees)
}

pub(super) fn target(p: &SurveyPoint) -> Position {
    (p.ra_hours, p.dec_degrees)
}

pub(super) fn dark(site: Site, from: u64, through: u64) -> Result<()> {
    let mut t = from;
    loop {
        if sun_altitude(site, t).is_none_or(|alt| alt > -6.) {
            return rejected("Wait for the Sun to stay below −6°");
        }
        if t >= through {
            return Ok(());
        }
        t = (t + 60_000).min(through);
    }
}

#[derive(Clone, Copy)]
pub(super) struct Grid {
    pub site: Site,
    pub zero: u64,
    side: f64,
    pier: Option<PierSide>,
}

impl Grid {
    pub fn new(site: Site, m: &MountState, now: u64) -> Result<Self> {
        let zero = m
            .sidereal_zero_ms
            .unwrap_or_else(|| sidereal_zero(local_sidereal(site.1, now) / 15., now));
        let ha = hour_angle(m.ra_hours, zero, now);
        let side = ha.signum();
        if !(0.35..=10.).contains(&ha.abs()) || m.dec_degrees.abs() > 80. {
            return rejected("Track a field away from the pole and meridian");
        }
        if m.pier_side
            .is_some_and(|p| (p == PierSide::East) != (side > 0.))
        {
            return rejected("Check pier side before slewing");
        }
        Ok(Self {
            site,
            zero,
            side,
            pier: m.pier_side,
        })
    }

    pub fn same_side(&self, m: &MountState, now: u64) -> Result<()> {
        if m.pier_side != self.pier || self.side * hour_angle(m.ra_hours, self.zero, now) < 0.35 {
            return rejected("Check the meridian and pier side");
        }
        if m.sidereal_zero_ms.is_some_and(|z| {
            let ha = hour_angle(m.ra_hours, z, now);
            (ha - hour_angle(m.ra_hours, self.zero, now)).abs() > 0.01
        }) {
            return rejected("Mount clock changed");
        }
        Ok(())
    }

    /// Sample the nominal short route once per degree on the faster axis.
    /// The mount chooses the actual motor path. Driver interlocks still apply.
    pub fn path(
        &self,
        mount: &DeviceHandle,
        from: Position,
        to: Position,
        now: u64,
    ) -> Result<SurveyPath> {
        let h1 = hour_angle(from.0, self.zero, now);
        let h2 = hour_angle(to.0, self.zero, now);
        if self.side * h1 < 0.35 || self.side * h2 < 0.35 || (h2 - h1).abs() >= 12. {
            return rejected("Too close to the meridian");
        }
        let steps = ((h1 - h2).abs() * 15.)
            .max((to.1 - from.1).abs())
            .ceil()
            .max(1.) as u32;
        let mut path = SurveyPath {
            checked_ms: now,
            from_ra_hours: from.0,
            from_dec_degrees: from.1,
            samples: (steps + 1) as u16,
            lowest_deg: 90.,
            highest_deg: -90.,
        };
        for i in 0..=steps {
            let t = f64::from(i) / f64::from(steps);
            let ha = h1 + (h2 - h1) * t;
            let dec = from.1 + (to.1 - from.1) * t;
            let alt = horizontal_at_angle(self.site.0, ha, dec).1;
            if !(15.0..=88.).contains(&alt) {
                return rejected(format!("Path altitude {alt:.1}° outside 15–88°"));
            }
            path.lowest_deg = path.lowest_deg.min(alt);
            path.highest_deg = path.highest_deg.max(alt);
            let ra = (from.0 + h1 - ha).rem_euclid(24.) % 24.;
            mount.may(&slew((ra, dec)))?;
        }
        mount.may(&slew(to))?;
        Ok(path)
    }

    pub fn preview(&self, mount: &DeviceHandle, mut from: Position, now: u64) -> Vec<SurveyPoint> {
        let mut points = Vec::with_capacity(12);
        let lst = hour_angle(0., self.zero, now);
        let lat = self.site.0;
        let mid = lat.clamp(-40., 40.);
        for row in [0., 1., 2.] {
            let dec = mid + (row - 1.) * 32.;
            let mut hours = [1., 2.4, 3.8, 5.];
            if row == 1. {
                hours.reverse();
            }
            for angle in hours {
                let ha = angle * self.side;
                let ra = (lst - ha).rem_euclid(24.) % 24.;
                let (azimuth, altitude) = horizontal_at_angle(lat, ha, dec);
                let blocked = self.path(mount, from, (ra, dec), now).err().map(reason);
                if blocked.is_none() {
                    from = (ra, dec);
                }
                points.push(SurveyPoint {
                    path: None,
                    ra_hours: ra,
                    dec_degrees: dec,
                    azimuth,
                    altitude,
                    blocked,
                    problem: None,
                    sample: None,
                });
            }
        }
        points
    }
}

fn reason(e: DeviceError) -> String {
    match e {
        DeviceError::Rejected(why) => why,
        _ => e.to_string(),
    }
}
