//! Which equipment the rig has: what the setup page of the console edits,
//! and what the daemon keeps in its `setup.json`.

use crate::FocusDirection;
use serde::{Deserialize, Serialize};

/// A Windows driver registered with ASCOM for the selected device class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct AscomAddress {
    pub prog_id: String,
    pub bits: u8,
}

impl AscomAddress {
    pub fn check(&self) -> Result<(), String> {
        if !matches!(self.bits, 32 | 64)
            || self.prog_id.is_empty()
            || self.prog_id.len() > 160
            || self.prog_id.bytes().enumerate().any(|(i, c)| {
                !(c.is_ascii_alphanumeric() || c == b'_' || (i != 0 && matches!(c, b'.' | b'-')))
            })
        {
            return Err("Choose a registered 32-bit or 64-bit ASCOM driver".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct DriverDialog {
    pub class: crate::DeviceClass,
    pub device: AscomAddress,
}

/// None on a part selects its native regain driver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "via", rename_all = "snake_case", deny_unknown_fields)]
pub enum DriverChoice {
    Ascom { device: AscomAddress },
    Alpaca { device: crate::AlpacaAddress },
    Indi { address: String, device: String },
}

impl DriverChoice {
    pub fn network(&self) -> Option<crate::NetworkLink> {
        let bridge = crate::NetworkLink::Bridge;
        match self {
            Self::Ascom { .. } => None,
            Self::Alpaca { device } => bridge.for_address(&device.address),
            Self::Indi { address, .. } => bridge.for_address(address),
        }
    }

    pub fn check(&self) -> Result<(), String> {
        match self {
            Self::Ascom { device } => device.check(),
            Self::Alpaca { device } => device.check(),
            Self::Indi { address, device } => {
                check_indi_address(address)?;
                text("the INDI device name", device)
            }
        }
    }
    fn same_device(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Ascom { device: a }, Self::Ascom { device: b }) => {
                a.prog_id.eq_ignore_ascii_case(&b.prog_id)
            }
            (Self::Alpaca { device: a }, Self::Alpaca { device: b }) => {
                a.number == b.number && a.address.eq_ignore_ascii_case(&b.address)
            }
            (
                Self::Indi {
                    address: a,
                    device: d,
                },
                Self::Indi {
                    address: b,
                    device: e,
                },
            ) => d == e && a.eq_ignore_ascii_case(b),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "via", rename_all = "snake_case", deny_unknown_fields)]
pub enum Discovery {
    Ascom {},
    /// No address means an explicit local subnet discovery request.
    Alpaca {
        address: Option<String>,
    },
    Indi {
        address: String,
    },
}

pub fn check_indi_address(address: &str) -> Result<(), String> {
    crate::AlpacaAddress {
        address: address.into(),
        number: 0,
    }
    .check()
    .map_err(|_| "Enter the INDI host and port".into())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FoundDriver {
    pub class: crate::DeviceClass,
    pub name: String,
    pub driver: DriverChoice,
}

/// Lossless on-disk format for local camera frames. Managed captures
/// always use the format expected by Guard.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    #[default]
    Fits,
    Xisf,
}

impl ImageFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Fits => "fits",
            Self::Xisf => "xisf",
        }
    }

    /// Only the extensions written by Capture are journal paths.
    pub fn of_capture(name: &str) -> Option<Self> {
        match name.rsplit_once('.')?.1 {
            "fits" => Some(Self::Fits),
            "xisf" => Some(Self::Xisf),
            _ => None,
        }
    }
}

impl std::str::FromStr for ImageFormat {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "fits" => Ok(Self::Fits),
            "xisf" => Ok(Self::Xisf),
            _ => Err("Choose fits or xisf".into()),
        }
    }
}

/// The rig's equipment. A part that is not given is not in the rig.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields)]
pub struct Setup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub image_format: Option<ImageFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rotator: Option<crate::RotatorSetup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub panel: Option<crate::PanelSetup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub power: Option<crate::PowerSetup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub clearance: Option<crate::MountLimits>,
    /// Simulated equipment of every kind, to try things out. Nothing else
    /// may be given with it.
    pub simulate: bool,
    /// Main telescope, independent of which driver supplies the camera.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub optics: Option<Optics>,
    pub mount: Option<MountSetup>,
    pub main_camera: Option<CameraSetup>,
    pub guide_camera: Option<CameraSetup>,
    /// An absolute focuser.
    pub focuser: Option<FocuserSetup>,
    /// A filter wheel.
    pub filter_wheel: Option<FilterWheelSetup>,
}

/// Seiza's Hocus Focus 4 telescope class. The operator fixes it for the
/// optical train so a solution or a change of binning never switches it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum StarProfile {
    WideField,
    #[default]
    Standard,
    LongFocal,
}

impl StarProfile {
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Standard, Self::WideField, Self::LongFocal]
            .into_iter()
            .find(|p| p.as_str() == name)
    }

    /// Seiza preset name, also recorded in PSFSTAR in the image.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WideField => "widefield",
            Self::Standard => "standard",
            Self::LongFocal => "longfocal",
        }
    }
}

/// Optics and star measurements for the main camera. Filter names match the wheel exactly.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields)]
pub struct Optics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub star_profile: Option<StarProfile>,
    pub telescope: Option<String>,
    pub focal_length_mm: Option<f64>,
    pub aperture_mm: Option<f64>,
    pub bandpass_nm: std::collections::BTreeMap<String, f64>,
}

impl Optics {
    fn check(&self) -> Result<(), String> {
        let dimension = |amount: f64| amount.is_finite() && amount > 0. && amount <= 1_000_000.;
        if self.telescope.as_ref().is_some_and(|s| {
            s.trim().is_empty() || s.chars().count() > 60 || s.chars().any(char::is_control)
        }) {
            return Err("Give the telescope a name up to 60 characters".into());
        }
        if self
            .focal_length_mm
            .into_iter()
            .chain(self.aperture_mm)
            .any(|n| !dimension(n))
        {
            return Err("Check the telescope dimensions in millimetres".into());
        }
        for (name, width) in &self.bandpass_nm {
            if name.trim().is_empty() || !dimension(*width) {
                return Err("Give each filter a name and a positive bandwidth in nm".into());
            }
        }
        Ok(())
    }
}

/// Whose mount it is, which decides the language it speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MountMake {
    /// ZWO's AM mounts.
    Zwo,
    /// The CEM, GEM and HEM mounts.
    Ioptron,
    /// The motor controllers of a Sky-Watcher, without SynScan.
    Skywatcher,
    TenMicron,
    /// The selected INDI or ASCOM driver handles the mount protocol.
    Other,
}

/// Where a mount is connected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
pub enum MountConnection {
    Driver {
        driver: DriverChoice,
    },
    Serial {
        /// Such as COM4 or /dev/ttyUSB0.
        port: String,
        /// Its rate, if it is not the make's usual one.
        #[serde(default)]
        baud: Option<u32>,
    },
    Network {
        /// Such as 192.168.1.40:8899.
        address: String,
    },
    /// A simulated mount of the make.
    Simulated {},
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct MountSetup {
    pub make: MountMake,
    pub connection: MountConnection,
    /// Where it stands, in degrees, north positive.
    pub latitude: f64,
    /// In degrees, east positive.
    pub longitude: f64,
    /// If the daemon dies and is not back after so many minutes, the mount
    /// stops tracking. A slew is stopped at once. 5, if not given.
    #[serde(default = "five")]
    pub stop_after_minutes: u32,
}

fn five() -> u32 {
    5
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct CameraSetup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub driver: Option<DriverChoice>,
    /// Its name as the search lists it, such as "ZWO ASI2600MM Pro".
    pub model: String,
    /// Needed only to tell two cameras of one model apart.
    #[serde(default)]
    pub serial: Option<String>,
    /// Speaks to it over USB directly, without the maker's library.
    #[serde(default)]
    pub direct_usb: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct FocuserSetup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub driver: Option<DriverChoice>,
    /// Needed only when more than one is connected.
    #[serde(default)]
    pub serial: Option<String>,
    /// The way its moves end, to take up backlash.
    pub approach: FocusDirection,
    /// How far past the target, in steps, a move against the approach goes
    /// before it comes back. 0 leaves backlash to the focuser itself.
    #[serde(default)]
    pub overshoot: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct FilterWheelSetup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub driver: Option<DriverChoice>,
    /// Needed only when more than one is connected.
    #[serde(default)]
    pub serial: Option<String>,
    /// The filters' names, by slot.
    #[serde(default)]
    pub filters: Vec<String>,
}

/// The longest name or address in a setup, in bytes.
const LONGEST: usize = 200;
/// The longest time a mount may track after the daemon died: a day.
const LONGEST_WAIT_MINUTES: u32 = 24 * 60;

fn text(what: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("Give {what}"));
    }
    if value.len() > LONGEST || value.chars().any(char::is_control) {
        return Err(format!("That cannot be {what}"));
    }
    // it becomes an argument of a program
    if value.starts_with('-') {
        return Err(format!("{what} cannot start with a dash"));
    }
    Ok(())
}

impl Setup {
    pub fn bridge_drivers(&self) -> impl Iterator<Item = (crate::DeviceClass, &DriverChoice)> {
        use crate::DeviceClass::*;
        [
            (
                Camera,
                self.main_camera.as_ref().and_then(|v| v.driver.as_ref()),
            ),
            (
                Camera,
                self.guide_camera.as_ref().and_then(|v| v.driver.as_ref()),
            ),
            (
                Focuser,
                self.focuser.as_ref().and_then(|v| v.driver.as_ref()),
            ),
            (
                FilterWheel,
                self.filter_wheel.as_ref().and_then(|v| v.driver.as_ref()),
            ),
            (
                Mount,
                self.mount.as_ref().and_then(|v| match &v.connection {
                    MountConnection::Driver { driver } => Some(driver),
                    _ => None,
                }),
            ),
        ]
        .into_iter()
        .filter_map(|(class, choice)| Some((class, choice?)))
    }

    pub fn ascom_drivers(&self) -> impl Iterator<Item = (crate::DeviceClass, &AscomAddress)> {
        use crate::DeviceClass::Rotator;
        self.bridge_drivers()
            .filter_map(|(class, choice)| match choice {
                DriverChoice::Ascom { device } => Some((class, device)),
                _ => None,
            })
            .chain(
                self.rotator
                    .as_ref()
                    .and_then(|v| v.ascom.as_ref())
                    .map(|d| (Rotator, d)),
            )
            .chain(self.power.as_ref().and_then(|p| match &p.driver {
                crate::PowerDriver::Ascom { device } => Some((crate::DeviceClass::Switch, device)),
                _ => None,
            }))
            .chain(self.panel.as_ref().and_then(|p| match p {
                crate::PanelSetup::Ascom { device } => {
                    Some((crate::DeviceClass::CoverCalibrator, device))
                }
                _ => None,
            }))
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether this can be a rig, or what is wrong with it.
    pub fn check(&self) -> Result<(), String> {
        if let Some(power) = &self.power {
            power.check(self.simulate)?;
        }
        if let Some(panel) = &self.panel {
            if !self.simulate && self.main_camera.is_none() {
                return Err("Add a main camera before the panel".into());
            }
            panel.check(self.simulate)?;
        }
        if let Some(r) = &self.rotator {
            r.travel.check()?;
            if self.simulate {
                if r.alpaca.is_some() || r.ascom.is_some() {
                    return Err("Use a simulated rotator".into());
                }
            } else {
                if self.main_camera.is_none() {
                    return Err("Add a main camera before the rotator".into());
                }
                match (&r.alpaca, &r.ascom) {
                    (Some(device), None) => device.check()?,
                    (None, Some(device)) => device.check()?,
                    _ => return Err("Choose one rotator driver".into()),
                }
            }
        }
        if let Some(limits) = &self.clearance {
            if self.mount.is_none() && !self.simulate {
                return Err("Add a mount before setting travel limits".into());
            }
            limits.check()?;
        }
        if let Some(optics) = &self.optics {
            optics.check()?;
            if !self.simulate && self.main_camera.is_none() {
                return Err("Add a main camera to use these optics".into());
            }
        }
        let alone = Self {
            simulate: true,
            image_format: self.image_format,
            optics: self.optics.clone(),
            clearance: self.clearance.clone(),
            rotator: self.rotator.clone(),
            panel: self.panel.clone(),
            power: self.power.clone(),
            ..Self::default()
        };
        if self.simulate && *self != alone {
            return Err("Simulated equipment takes the place of all the rest".into());
        }
        if let Some(mount) = &self.mount {
            mount.check()?;
        }
        for (camera, what) in [
            (&self.main_camera, "the main camera's"),
            (&self.guide_camera, "the guide camera's"),
        ] {
            let Some(camera) = camera else { continue };
            text(&format!("{what} model"), &camera.model)?;
            if let Some(driver) = &camera.driver {
                driver.check()?;
                if camera.serial.is_some() || camera.direct_usb {
                    return Err("Serial and USB settings require a native camera".into());
                }
            }
            if let Some(serial) = &camera.serial {
                text(&format!("{what} serial"), serial)?;
            }
        }
        if let (Some(main), Some(guide)) = (&self.main_camera, &self.guide_camera)
            && let (Some(a), Some(b)) = (&main.driver, &guide.driver)
            && a.same_device(b)
        {
            return Err("Use different main and guide cameras".into());
        }
        if let (Some(main), Some(guide)) = (&self.main_camera, &self.guide_camera)
            && main.driver.is_none()
            && guide.driver.is_none()
            && main.model == guide.model
        {
            if main.serial.is_none() || guide.serial.is_none() {
                return Err("Both cameras are the same model, so give the serial of each".into());
            }
            if main.serial == guide.serial {
                return Err("The main camera and the guide camera have the same serial".into());
            }
        }
        if let Some(f) = &self.focuser
            && let Some(driver) = &f.driver
        {
            driver.check()?;
            if f.serial.is_some() {
                return Err("Serial requires a native focuser".into());
            }
        }
        if let Some(serial) = self.focuser.as_ref().and_then(|f| f.serial.as_ref()) {
            text("the focuser's serial", serial)?;
        }
        if let Some(wheel) = &self.filter_wheel {
            if let Some(driver) = &wheel.driver {
                driver.check()?;
                if wheel.serial.is_some() {
                    return Err("Serial requires a native wheel".into());
                }
            }
            if let Some(serial) = &wheel.serial {
                text("the filter wheel's serial", serial)?;
            }
            for (slot, name) in wheel.filters.iter().enumerate() {
                text("each filter's name", name)?;
                if wheel.filters[..slot].contains(name) {
                    return Err(format!("Two filters are called {name}"));
                }
            }
        }
        Ok(())
    }
}

impl MountSetup {
    fn check(&self) -> Result<(), String> {
        if (self.make == MountMake::Other)
            != matches!(self.connection, MountConnection::Driver { .. })
        {
            return Err("Choose a mount driver or a native mount make".into());
        }
        match &self.connection {
            MountConnection::Driver { driver } => driver.check()?,
            MountConnection::Serial { port, baud } => {
                text("the mount's port", port)?;
                if *baud == Some(0) {
                    return Err("The port's rate cannot be 0".into());
                }
            }
            MountConnection::Network { address } => {
                text("the mount's address", address)?;
                let port = address
                    .rsplit_once(':')
                    .map(|(_, port)| port.parse::<u16>());
                if !matches!(port, Some(Ok(1..))) || address.contains(['@', '/', '\\', '?', '#']) {
                    return Err("The mount's address is HOST:PORT".into());
                }
            }
            MountConnection::Simulated {} => {}
        }
        // also false for a number that is none
        if !(-90.0..=90.0).contains(&self.latitude) {
            return Err("A latitude is -90 to 90 degrees".into());
        }
        if !(-180.0..=180.0).contains(&self.longitude) {
            return Err("A longitude is -180 to 180 degrees".into());
        }
        if self.stop_after_minutes > LONGEST_WAIT_MINUTES {
            return Err("The mount can be left tracking for a day at most".into());
        }
        Ok(())
    }
}

/// The setup as it stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SetupState {
    /// The daemon can start a local Windows driver host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub ascom: Option<bool>,
    pub setup: Setup,
    /// Why it cannot be changed here. None if it can.
    pub fixed: Option<String>,
    /// What is wrong with it, so that the rig has none of it.
    pub problem: Option<String>,
}

/// A camera the search found.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FoundCamera {
    pub model: String,
    /// Found over USB directly, not by the maker's library.
    pub direct_usb: bool,
}

/// A serial port of the computer, with what is known of what is on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FoundPort {
    pub port: String,
    pub what: String,
}

/// What a search found on the computer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FoundEquipment {
    pub cameras: Vec<FoundCamera>,
    /// The serials of the ZWO EAFs.
    pub focusers: Vec<String>,
    /// The serials of the ZWO EFWs.
    pub filter_wheels: Vec<String>,
    pub serial_ports: Vec<FoundPort>,
    /// What could not be looked for, and why.
    pub problems: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn check(setup: Value) -> Result<(), String> {
        let setup: Setup = serde_json::from_value(setup).map_err(|e| e.to_string())?;
        setup.check()
    }

    fn mount(connection: Value) -> Value {
        json!({"mount": {"make": "ioptron", "connection": connection,
                         "latitude": 40.0, "longitude": -75.0}})
    }

    #[test]
    fn network_cameras_are_identified_by_endpoint_and_device_number() {
        let camera = |address: &str, number: u32| json!({"model":"Same","driver":{"via":"alpaca","device":{"address":address,"number":number}}});
        let pair = |host: &str, number: u32| json!({"main_camera":camera("Scope:11111",1),"guide_camera":camera(host,number)});
        assert!(check(pair("scope:11111", 1)).is_err());
        assert!(check(pair("scope:11111", 2)).is_ok());
        assert!(check(pair("user@host:1234", 0)).is_err());
        let mut both = camera("scope:11111", 0);
        both["direct_usb"] = json!(true);
        assert!(check(json!({"main_camera":both})).is_err());
    }

    #[test]
    fn indi_cameras_require_distinct_device_names_on_the_same_server() {
        let camera = |address: &str, device: &str| json!({"model":"CCD","driver":{"via":"indi","address":address,"device":device}});
        let pair = |host: &str, name: &str| json!({"main_camera":camera("Scope:7624","CCD"),"guide_camera":camera(host,name)});
        assert!(check(pair("scope:7624", "CCD")).is_err());
        assert!(check(pair("scope:7624", "Guide")).is_ok());
        assert!(check(pair("other:7624", "CCD")).is_ok());
        assert!(check(pair("http://scope:7624", "CCD")).is_err());
        assert!(check(pair("scope:7624", " ")).is_err());
    }

    #[test]
    fn ascom_cameras_require_distinct_installed_ids_regardless_of_bitness() {
        let camera = |id: &str, bits: u8| json!({"model":"Camera","driver":{"via":"ascom","device":{"prog_id":id,"bits":bits}}});
        let pair = |id: &str, bits: u8| json!({"main_camera":camera("ASCOM.Sim.Camera",32),"guide_camera":camera(id,bits)});
        assert!(check(pair("ascom.sim.camera", 64)).is_err());
        assert!(check(pair("ASCOM.Guide.Camera", 64)).is_ok());
        for (id, bits) in [
            ("", 32),
            ("..", 64),
            ("C:/Camera", 32),
            ("a\\b", 32),
            ("Good", 16),
        ] {
            assert!(check(pair(id, bits)).is_err());
        }
        let setup: Setup = serde_json::from_value(pair("ASCOM.Guide.Camera", 64)).unwrap();
        assert_eq!(setup.ascom_drivers().count(), 2);
    }

    #[test]
    fn a_setup_is_checked() {
        for good in [
            json!({}),
            json!({"simulate": true}),
            mount(json!({"by": "serial", "port": "COM4"})),
            mount(json!({"by": "network", "address": "192.168.1.40:8899"})),
            mount(json!({"by": "simulated"})),
            json!({"main_camera": {"model": "A"}, "guide_camera": {"model": "B"}}),
            json!({"main_camera": {"model": "A", "serial": "1"},
                   "guide_camera": {"model": "A", "serial": "2"}}),
            json!({"focuser": {"approach": "outward"},
                   "filter_wheel": {"filters": ["L", "R"]}}),
        ] {
            assert_eq!(check(good.clone()), Ok(()), "{good}");
        }
        for (bad, why) in [
            (
                json!({"simulate": true, "main_camera": {"model": "A"}}),
                "place of",
            ),
            (
                mount(json!({"by": "serial", "port": " "})),
                "Give the mount's port",
            ),
            (mount(json!({"by": "serial", "port": "--tcp"})), "dash"),
            (
                mount(json!({"by": "network", "address": "a host"})),
                "HOST:PORT",
            ),
            (
                mount(json!({"by": "network", "address": "host:0"})),
                "HOST:PORT",
            ),
            (
                json!({"main_camera": {"model": "A"}, "guide_camera": {"model": "A"}}),
                "serial of",
            ),
            (
                json!({"main_camera": {"model": "A", "serial": "1"},
                    "guide_camera": {"model": "A", "serial": "1"}}),
                "same serial",
            ),
            (
                json!({"filter_wheel": {"filters": ["L", "L"]}}),
                "Two filters",
            ),
            (
                json!({"filter_wheel": {"filters": ["L", ""]}}),
                "each filter",
            ),
            (json!({"focusser": {}}), "unknown field"),
        ] {
            let error = check(bad.clone()).expect_err(&bad.to_string());
            assert!(error.contains(why), "{error}");
        }
        let mut far = mount(json!({"by": "simulated"}));
        far["mount"]["latitude"] = json!(95);
        assert!(check(far).is_err());
        let mut kept: Setup = serde_json::from_value(mount(json!({"by": "simulated"}))).unwrap();
        assert_eq!(kept.mount.as_ref().unwrap().stop_after_minutes, 5);
        kept.mount.as_mut().unwrap().longitude = f64::NAN;
        assert!(kept.check().is_err());
    }
}

#[test]
fn only_links_outside_the_host_depend_on_the_network() {
    use crate::NetworkLink::{Bridge, Direct};
    for local in [
        "localhost:7624",
        "LOCALHOST.:7624",
        "127.0.0.2:11111",
        "[::1]:7624",
        "[::ffff:127.0.0.1]:7624",
    ] {
        assert_eq!(Bridge.for_address(local), None, "{local}");
    }
    for address in [
        "observatory.lan:7624",
        "192.0.2.5:11111",
        "[2001:db8::2]:7624",
    ] {
        let driver = DriverChoice::Indi {
            address: address.into(),
            device: "Camera".into(),
        };
        assert_eq!(driver.network(), Some(Bridge));
        assert_eq!(Direct.for_address(address), Some(Direct));
    }
    let ascom = DriverChoice::Ascom {
        device: AscomAddress {
            prog_id: "ASCOM.Simulator.Camera".into(),
            bits: 64,
        },
    };
    assert_eq!(ascom.network(), None);
}
