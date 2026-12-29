//! Named local equipment configurations. No credentials or account settings.
use crate::Setup;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct NamedSetup {
    pub name: String,
    pub setup: Setup,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SetupProfiles {
    pub revision: u32,
    pub profiles: Vec<NamedSetup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProfileAction {
    Create { setup: Setup },
    Update { setup: Setup },
    Remove {},
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ProfileEdit {
    pub revision: u32,
    pub name: String,
    pub action: ProfileAction,
}

/// Both halves of the comparison that the operator approved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ProfileSwitch {
    pub revision: u32,
    pub name: String,
    pub current: Setup,
    pub saved: Setup,
}

const STALE: &str = "Setups changed. Reload and compare again";

fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name != name.trim()
        || name.chars().count() > 60
        || name.chars().any(char::is_control)
    {
        return Err("Enter a setup name up to 60 characters".into());
    }
    Ok(())
}

impl SetupProfiles {
    pub fn check(&self) -> Result<(), String> {
        if self.profiles.len() > 64 {
            return Err("Keep up to 64 setups".into());
        }
        let mut names = std::collections::HashSet::new();
        for p in &self.profiles {
            check_name(&p.name)?;
            if !names.insert(p.name.to_lowercase()) {
                return Err("Choose another setup name".into());
            }
            p.setup.check()?;
        }
        Ok(())
    }

    pub fn edit(mut self, edit: ProfileEdit) -> Result<Self, String> {
        if edit.revision != self.revision {
            return Err(STALE.into());
        }
        check_name(&edit.name)?;
        let pos = self.profiles.iter().position(|p| p.name == edit.name);
        match (edit.action, pos) {
            (ProfileAction::Create { setup }, None) => {
                self.profiles.push(NamedSetup {
                    name: edit.name,
                    setup,
                });
                self.profiles.sort_by_cached_key(|p| p.name.to_lowercase());
            }
            (ProfileAction::Create { .. }, Some(_)) => {
                return Err("Choose another setup name".into());
            }
            (ProfileAction::Update { setup }, Some(i)) => self.profiles[i].setup = setup,
            (ProfileAction::Remove {}, Some(i)) => {
                self.profiles.remove(i);
            }
            (_, None) => return Err(STALE.into()),
        }
        self.check()?;
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or("Setup revision limit reached")?;
        Ok(self)
    }

    pub fn select(&self, choice: &ProfileSwitch, current: &Setup) -> Result<Setup, String> {
        if choice.revision != self.revision || current != &choice.current {
            return Err(STALE.into());
        }
        let profile = self
            .profiles
            .iter()
            .find(|p| p.name == choice.name && p.setup == choice.saved)
            .ok_or(STALE)?;
        Ok(profile.setup.clone())
    }
}
