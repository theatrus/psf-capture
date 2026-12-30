//! [ASCOM ITelescope](https://ascom-standards.org/newdocs/telescope.html).
//! Slews are asynchronous. The owner polls reported motion, so the caller
//! can abort and the clearance monitor can intervene while a slew runs.
use super::{Connection, Result, uncertain};
use capture_device::{
    DeviceError, Driver, DriverInfo, Interrupt, frame::now_ms, not_for, telescope,
};
use capture_types::{
    DeviceClass, DeviceCommand, DeviceState, GuideDirection, Homing, MountControls, MountState,
    PierSide, PositionState,
};
use serde::{Deserialize, de::DeserializeOwned};
use std::time::{Duration, Instant};

pub struct Telescope<T> {
    api: T,
    capabilities: Option<Capabilities>,
}
const TICK: Duration = Duration::from_millis(50);
const ACK: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Entry {
    name: String,
    value: serde_json::Value,
}

#[derive(Clone)]
struct Capabilities {
    name: String,
    modern: bool,
    j2000: bool,
    controls: MountControls,
    home: bool,
    guide: bool,
}
fn failed(key: &str) -> DeviceError {
    DeviceError::Failed(format!("Check mount {key}"))
}

impl Capabilities {
    fn read(api: &mut impl Connection) -> Result<Self> {
        let modern = api.get::<u32>("interfaceversion")? >= 4;
        let name = api.get("name")?;
        let j2000 = match api.get::<i32>("equatorialsystem")? {
            1 => false,
            2 => true,
            _ => return Err(failed("coordinate system. Choose topocentric or J2000")),
        };
        let slew = api.get("canslewasync")?;
        let park = api.get("canpark")?;
        let home = api.get("canfindhome")?;
        let controls = MountControls {
            slew,
            track_before_slew: true,
            track: api.get("cansettracking")?,
            park,
            unpark: api.get("canunpark")?,
            abort: slew || park || home,
        };
        Ok(Self {
            name,
            modern,
            j2000,
            controls,
            home,
            guide: api.get("canpulseguide")?,
        })
    }
}

/// V4 permits a snapshot to omit properties. Fall back to the individual
/// reads for missing fields or older drivers, never for a failed transport.
struct Snapshot<'a, T> {
    api: &'a mut T,
    fields: Vec<Entry>,
}
impl<T: Connection> Snapshot<'_, T> {
    fn optional<R: DeserializeOwned>(&mut self, key: &str) -> Result<Option<R>> {
        if let Some(entry) = self
            .fields
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(key) && !e.value.is_null())
        {
            return serde_json::from_value(entry.value.clone())
                .map(Some)
                .map_err(|_| failed(key));
        }
        self.api.optional(key)
    }
    fn get<R: DeserializeOwned>(&mut self, key: &str) -> Result<R> {
        self.optional(key)?.ok_or_else(|| failed(key))
    }
    fn rate(&mut self) -> Result<Option<f64>> {
        let Some(ra) = self.optional::<f64>("guideraterightascension")? else {
            return Ok(None);
        };
        let Some(dec) = self.optional::<f64>("guideratedeclination")? else {
            return Ok(None);
        };
        // ASCOM uses degrees per second. Capture uses a fraction of sidereal.
        Ok((ra > 0. && (ra - dec).abs() < 1e-8).then_some(ra * 240. / 1.002_737_909))
    }
}

impl<T: Connection> Telescope<T> {
    pub fn new(api: T) -> Self {
        Self {
            api,
            capabilities: None,
        }
    }
    fn read(&mut self) -> Result<MountState> {
        if self.capabilities.is_none() {
            self.api.connect()?;
            self.capabilities = Some(Capabilities::read(&mut self.api)?);
        } else if !self.api.get::<bool>("connected")? {
            // A successful automatic reconnect in this same read would
            // hide a possible controller restart from the mount owner.
            return Err(DeviceError::Lost("Telescope disconnected".into()));
        }
        let c = self.capabilities.as_ref().unwrap();
        let fields = if c.modern {
            self.api.optional("devicestate")?.unwrap_or_default()
        } else {
            vec![]
        };
        let mut data = Snapshot {
            api: &mut self.api,
            fields,
        };
        let ra: f64 = data.get("rightascension")?;
        let dec: f64 = data.get("declination")?;
        if !telescope::valid(ra, dec) {
            return Err(failed("coordinates"));
        }
        let at = now_ms();
        let (ra_hours, dec_degrees) = if c.j2000 {
            capture_astro::apparent((ra * 15., dec), at)
        } else {
            (ra, dec)
        };
        let pier_side = match data.optional::<i32>("sideofpier")? {
            Some(0) => Some(PierSide::East),
            Some(1) => Some(PierSide::West),
            _ => None,
        };
        let sidereal_zero_ms = data
            .optional::<f64>("siderealtime")?
            .filter(|v| (0.0..24.).contains(v))
            .map(|hours| capture_astro::sidereal_zero(hours, at));
        Ok(MountState {
            model: Some(c.name.clone()),
            controls: Some(c.controls),
            ra_hours,
            dec_degrees,
            pier_side,
            position_state: PositionState::Assumed,
            slewing: data.get("slewing")?,
            tracking: data.get("tracking")?,
            parked: data.get("atpark")?,
            at_home: data.optional("athome")?.unwrap_or(false),
            homing: if c.home { Homing::GoTo } else { Homing::None },
            can_set_home: false,
            can_guide: c.guide,
            guide_rate: if c.guide { data.rate()? } else { None },
            sidereal_zero_ms,
            fault: None,
        })
    }
    fn confirm(&mut self, key: &str, want: bool) -> Result<()> {
        let until = Instant::now() + ACK;
        while self.api.get::<bool>(key).map_err(uncertain)? != want {
            if Instant::now() >= until {
                return Err(uncertain(format!("Check mount {key}")));
            }
            std::thread::sleep(TICK);
        }
        Ok(())
    }
    fn halt(&mut self) -> Result<()> {
        if !self.api.get::<bool>("slewing").map_err(uncertain)? {
            return Ok(());
        }
        self.api.put("abortslew", &[])?;
        self.confirm("slewing", false)
    }
    fn track(&mut self, enabled: bool) -> Result<()> {
        self.api
            .put("tracking", &[("Tracking", enabled.to_string())])?;
        self.confirm("tracking", enabled)
    }
    fn pulse(&mut self, direction: GuideDirection, milliseconds: u32) -> Result<()> {
        let code = match direction {
            GuideDirection::North => "0",
            GuideDirection::South => "1",
            GuideDirection::East => "2",
            GuideDirection::West => "3",
        };
        if self.api.optional::<bool>("ispulseguiding")? == Some(true) {
            return Err(DeviceError::Rejected("Guide pulse in progress".into()));
        }
        let span = Duration::from_millis(milliseconds.into());
        let begin = Instant::now();
        self.api.put(
            "pulseguide",
            &[
                ("Direction", code.into()),
                ("Duration", milliseconds.to_string()),
            ],
        )?;
        std::thread::sleep(span.saturating_sub(begin.elapsed()));
        while self
            .api
            .optional::<bool>("ispulseguiding")
            .map_err(uncertain)?
            == Some(true)
        {
            if begin.elapsed() >= span + ACK {
                return Err(uncertain("Guide pulse still active"));
            }
            std::thread::sleep(TICK);
        }
        Ok(())
    }
    fn apply(&mut self, command: &DeviceCommand, stop: &Interrupt) -> Result<()> {
        use DeviceCommand::*;
        if matches!(command, Abort {}) {
            return self.halt();
        }
        stop.check()?;
        if matches!(command, Tracking { enabled: false }) {
            if !self.api.get::<bool>("tracking")? {
                return Ok(());
            }
            return self.track(false);
        }
        let now = self.read()?;
        telescope::check(&now, command)?;
        stop.check()?;
        match *command {
            Slew {
                ra_hours,
                dec_degrees,
            } => {
                if !now.tracking {
                    return Err(DeviceError::Rejected("Start tracking first".into()));
                }
                let (ra, dec) = if self.capabilities.as_ref().unwrap().j2000 {
                    let (ra, dec) = capture_astro::j2000(ra_hours, dec_degrees, now_ms());
                    (ra / 15., dec)
                } else {
                    (ra_hours, dec_degrees)
                };
                self.api.put(
                    "slewtocoordinatesasync",
                    &[
                        ("RightAscension", ra.to_string()),
                        ("Declination", dec.to_string()),
                    ],
                )?;
            }
            Park {} if now.parked => return Ok(()),
            Unpark {} if !now.parked => return Ok(()),
            Park {} => self.api.put("park", &[])?,
            Unpark {} => {
                self.api.put("unpark", &[])?;
                return self.confirm("atpark", false);
            }
            FindHome {} => self.api.put("findhome", &[])?,
            Tracking { enabled } => {
                return if now.tracking == enabled {
                    Ok(())
                } else {
                    self.track(enabled)
                };
            }
            PulseGuide {
                direction,
                milliseconds,
            } => return self.pulse(direction, milliseconds),
            _ => return Err(not_for(DeviceClass::Mount, command)),
        }
        if stop.is_raised() {
            self.halt().map_err(uncertain)?;
            return Err(DeviceError::Aborted("Mount stopped".into()));
        }
        // A move can finish before the first poll.
        if !self.api.get::<bool>("slewing").map_err(uncertain)? {
            let after = self.read().map_err(uncertain)?;
            let reached = match *command {
                Slew {
                    ra_hours,
                    dec_degrees,
                } => {
                    let delta = (after.ra_hours - ra_hours + 12.).rem_euclid(24.) - 12.;
                    delta.abs() * 15. * dec_degrees.to_radians().cos() < 0.05
                        && (after.dec_degrees - dec_degrees).abs() < 0.05
                }
                Park {} => after.parked && !after.tracking,
                FindHome {} => after.at_home,
                _ => false,
            };
            if !after.slewing && !reached {
                return Err(uncertain("Check mount position"));
            }
        }
        Ok(())
    }
}

impl<T: Connection> Driver for Telescope<T> {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Mount,
            name: "Telescope".into(),
            backend: self.api.backend(),
        }
    }
    fn state(&mut self) -> Result<DeviceState> {
        let result = self.read();
        if result.is_err() {
            self.capabilities = None;
        }
        result.map(DeviceState::Mount)
    }
    fn command(&mut self, cmd: &DeviceCommand, stop: &Interrupt) -> Result<()> {
        let result = self.apply(cmd, stop);
        if matches!(
            result,
            Err(DeviceError::Lost(_) | DeviceError::Uncertain(_))
        ) {
            self.capabilities = None;
        }
        result
    }
    fn close(&mut self) {
        if self.capabilities.is_some() {
            let _ = self.halt();
        }
        self.api.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::Backend;
    use serde_json::{Value, json};
    use std::sync::Arc;

    struct Mock {
        reads: Value,
        sent: Vec<(String, Vec<String>)>,
        lose_slew: bool,
    }
    impl Connection for Mock {
        fn backend(&self) -> Backend {
            Backend::Alpaca
        }
        fn connect(&mut self) -> Result<()> {
            Ok(())
        }
        fn get<R: DeserializeOwned>(&mut self, k: &str) -> Result<R> {
            let value = self
                .reads
                .get(k)
                .ok_or_else(|| DeviceError::Rejected(k.into()))?;
            Ok(serde_json::from_value(value.clone()).unwrap())
        }
        fn put(&mut self, k: &str, pairs: &[(&str, String)]) -> Result<()> {
            self.sent.push((
                k.into(),
                pairs.iter().map(|(_, value)| value.clone()).collect(),
            ));
            match k {
                "tracking" => self.reads["tracking"] = json!(pairs[0].1 == "true"),
                "slewtocoordinatesasync" => {
                    self.reads["slewing"] = json!(true);
                    if self.lose_slew {
                        return Err(uncertain("Lost mount response"));
                    }
                }
                "abortslew" => self.reads["slewing"] = json!(false),
                "pulseguide" => {}
                _ => panic!("Unexpected {k}"),
            }
            Ok(())
        }
        fn image(&mut self, _: usize, _: usize, _: &Interrupt) -> Result<Arc<[u16]>> {
            panic!("Not a camera")
        }
        fn close(&mut self) {}
    }
    fn mock() -> Telescope<Mock> {
        Telescope::new(Mock {
            reads: json!({
                "name":"Simulator","connected":true,"interfaceversion":3,"equatorialsystem":2,
                "canslewasync":true,"canpark":false,"canunpark":false,"canfindhome":false,
                "cansettracking":true,"canpulseguide":true,"slewing":false,"tracking":false,
                "rightascension":5.5,"declination":-5.,"sideofpier":1,"atpark":false,
                "guideratedeclination":0.002089,"guideraterightascension":0.002089
            }),
            sent: vec![],
            lose_slew: false,
        })
    }

    #[test]
    fn expose_the_disconnect_before_reconnecting_the_telescope() {
        let mut mount = mock();
        mount.state().unwrap();
        mount.api.reads["connected"] = json!(false);
        assert!(matches!(mount.state(), Err(DeviceError::Lost(_))));
        assert!(mount.capabilities.is_none());
        mount.api.reads["connected"] = json!(true);
        mount.state().unwrap();
        mount.api.reads["connected"] = json!(false);
        assert!(matches!(
            mount.command(
                &DeviceCommand::Tracking { enabled: true },
                &Interrupt::default()
            ),
            Err(DeviceError::Lost(_))
        ));
        assert!(mount.api.sent.is_empty());
    }

    #[test]
    fn converts_j2000_and_never_retries_a_lost_slew() {
        let mut mount = mock();
        let stop = Interrupt::default();
        let state = mount.read().unwrap();
        assert_eq!(state.pier_side, Some(PierSide::West));
        assert!((state.ra_hours - 5.5).abs() > 0.001);
        assert!((state.guide_rate.unwrap() - 0.5).abs() < 0.001);
        assert!(!state.controls.unwrap().park);
        let slew = DeviceCommand::Slew {
            ra_hours: state.ra_hours,
            dec_degrees: state.dec_degrees,
        };
        assert!(matches!(
            mount.command(&slew, &stop),
            Err(DeviceError::Rejected(_))
        ));
        assert!(mount.command(&DeviceCommand::Park {}, &stop).is_err());
        assert!(mount.api.sent.is_empty());
        mount
            .command(&DeviceCommand::Tracking { enabled: true }, &stop)
            .unwrap();
        mount
            .command(
                &DeviceCommand::PulseGuide {
                    direction: GuideDirection::West,
                    milliseconds: 1,
                },
                &stop,
            )
            .unwrap();
        assert_eq!(mount.api.sent[1].1, ["3", "1"]);
        mount.api.lose_slew = true;
        assert!(matches!(
            mount.command(&slew, &stop),
            Err(DeviceError::Uncertain(_))
        ));
        let sent = &mount.api.sent[2];
        assert_eq!(sent.0, "slewtocoordinatesasync");
        assert!((sent.1[0].parse::<f64>().unwrap() - 5.5).abs() < 1e-6);
        assert!((sent.1[1].parse::<f64>().unwrap() + 5.).abs() < 1e-6);
        assert!(mount.read().unwrap().slewing);
        assert!(mount.command(&slew, &stop).is_err());
        assert_eq!(mount.api.sent.len(), 3);
        mount.command(&DeviceCommand::Abort {}, &stop).unwrap();
        assert!(!mount.read().unwrap().slewing);
    }

    #[test]
    fn a_partial_v4_snapshot_reads_missing_fields_and_rejects_bad_coordinates() {
        let mut mount = mock();
        let p = &mut mount.api.reads;
        p["interfaceversion"] = json!(4);
        p["equatorialsystem"] = json!(1);
        p["devicestate"] = json!([
            {"Name":"Declination","Value":14.2},
            {"Name":"SideOfPier","Value":-1},
            {"Name":"Tracking","Value":true}
        ]);
        let state = mount.read().unwrap();
        assert_eq!(
            (state.ra_hours, state.dec_degrees, state.pier_side),
            (5.5, 14.2, None)
        );
        assert!(state.tracking);
        mount.api.reads["devicestate"][0]["Value"] = json!(100.);
        assert!(mount.state().is_err());
        assert!(mount.api.sent.is_empty());
    }
}
