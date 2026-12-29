//! Saved configurations share no state with accounts, pairing, or the journal.
use super::{RigSetup, needs_workers, write};
use capture_server::Equipment;
use capture_types::{
    DeviceClass, Discovery, DriverChoice, FoundDriver, ProfileEdit, ProfileSwitch, Setup,
    SetupProfiles, SetupState,
};
use std::path::PathBuf;

const FILE: &str = "setups.json";

impl RigSetup {
    fn profiles_file(&self) -> Result<PathBuf, String> {
        self.file
            .as_ref()
            .map(|f| f.with_file_name(FILE))
            .ok_or_else(|| "Setup locked by command line".into())
    }

    pub(super) fn read_profiles(&self) -> Result<SetupProfiles, String> {
        let bytes = match std::fs::read(self.profiles_file()?) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(SetupProfiles::default());
            }
            Err(e) => return Err(format!("Cannot open {FILE}. {e}")),
        };
        let book: SetupProfiles =
            serde_json::from_slice(&bytes).map_err(|e| format!("Check {FILE}. {e}"))?;
        book.check()?;
        Ok(book)
    }

    pub(super) fn keep_profile(&self, edit: ProfileEdit) -> Result<SetupProfiles, String> {
        let _editing = self.editing()?;
        let book = self.read_profiles()?.edit(edit)?;
        write(&self.profiles_file()?, &book).map_err(|e| format!("Cannot save {FILE}. {e:#}"))?;
        Ok(book)
    }

    pub(super) fn activate(&self, choice: ProfileSwitch) -> Result<SetupState, String> {
        let _editing = self.editing()?;
        let current = self.state().setup;
        let wanted = self.read_profiles()?.select(&choice, &current)?;
        if needs_workers(&wanted) {
            // Locate the workers. A USB search would disconnect the old rig.
            self.parts
                .workers()
                .map_err(|e| format!("Check regain workers. {e:#}"))?;
        }
        check_endpoints(&wanted, |request| self.discover(request))?;
        self.apply_setup(wanted)
    }
}

/// Only query the selected servers. Do not connect to devices, scan the
/// subnet, or interrupt cooling. Local ASCOM checks run in apply_setup.
fn check_endpoints(
    setup: &Setup,
    mut discover: impl FnMut(Discovery) -> Result<Vec<FoundDriver>, String>,
) -> Result<(), String> {
    let mut hosts: Vec<(Discovery, Vec<FoundDriver>)> = vec![];
    let rotator = setup
        .rotator
        .as_ref()
        .and_then(|r| r.alpaca.clone())
        .map(|device| DriverChoice::Alpaca { device });
    let power = setup.power.as_ref().and_then(|power| match &power.driver {
        capture_types::PowerDriver::Alpaca { device } => Some(DriverChoice::Alpaca {
            device: device.clone(),
        }),
        _ => None,
    });
    let panel = setup.panel.as_ref().and_then(|panel| match panel {
        capture_types::PanelSetup::Alpaca { device } => Some(DriverChoice::Alpaca {
            device: device.clone(),
        }),
        _ => None,
    });
    for (class, driver) in setup
        .bridge_drivers()
        .chain(power.as_ref().map(|p| (DeviceClass::Switch, p)))
        .chain(panel.as_ref().map(|p| (DeviceClass::CoverCalibrator, p)))
        .chain(rotator.as_ref().map(|r| (DeviceClass::Rotator, r)))
    {
        let request = match driver {
            DriverChoice::Indi { address, .. } => Discovery::Indi {
                address: address.clone(),
            },
            DriverChoice::Alpaca { device } => Discovery::Alpaca {
                address: Some(device.address.clone()),
            },
            DriverChoice::Ascom { .. } => continue,
        };
        if !hosts.iter().any(|(key, _)| key == &request) {
            let found = discover(request.clone()).map_err(|e| format!("Check {class:?}. {e}"))?;
            hosts.push((request.clone(), found));
        }
        if !hosts.iter().any(|(key, found)| {
            key == &request
                && found
                    .iter()
                    .any(|d| d.class == class && d.driver == *driver)
        }) {
            return Err(format!("{class:?} unavailable. Check the saved driver"));
        }
    }
    Ok(())
}
