//! Who may use the rig, kept in `accounts.json` in the data folder.
//!
//! Only the `psf-capture users` commands write the file. The daemon reads
//! it again when it changes, so none of them needs a restart. The model is
//! PSF Guard's: a name, a role and an Argon2 hash of the password.

use anyhow::{Context, Result, bail, ensure};
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use capture_types::Role;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;

pub const FILE: &str = "accounts.json";
pub const MIN_PASSWORD: usize = 12;
/// Enough for any passphrase, and little enough to hash.
pub const MAX_PASSWORD: usize = 1024;
const MAX_NAME: usize = 64;

#[derive(Clone, Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    pub role: Role,
    password_hash: String,
}

impl Account {
    pub fn new(name: &str, role: Role, password: &str) -> Result<Self> {
        ensure!(
            !name.is_empty()
                && name.len() <= MAX_NAME
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.@".contains(c)),
            "A name has 1 to {MAX_NAME} letters, digits and - _ . @"
        );
        Ok(Self {
            name: name.into(),
            role,
            password_hash: hash(password)?,
        })
    }

    pub fn set_password(&mut self, password: &str) -> Result<()> {
        self.password_hash = hash(password)?;
        Ok(())
    }

    pub(crate) fn password_hash(&self) -> &str {
        &self.password_hash
    }

    /// Slow by design; keep it off the async threads.
    pub(crate) fn verify(&self, password: &str) -> bool {
        password.len() <= MAX_PASSWORD
            && PasswordHash::new(&self.password_hash).is_ok_and(|hash| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &hash)
                    .is_ok()
            })
    }
}

fn hash(password: &str) -> Result<String> {
    ensure!(
        password.chars().count() >= MIN_PASSWORD,
        "A password needs at least {MIN_PASSWORD} characters"
    );
    ensure!(
        password.len() <= MAX_PASSWORD,
        "A password has at most {MAX_PASSWORD} bytes"
    );
    Ok(Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| anyhow::anyhow!("Could not hash the password: {e}"))?
        .to_string())
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Accounts {
    pub accounts: Vec<Account>,
}

impl Accounts {
    /// The accounts at `path`; none when there is no file.
    pub fn load(path: &Path) -> Result<Self> {
        let accounts: Self = read_json(path)?;
        for account in &accounts.accounts {
            if let Err(e) = PasswordHash::new(&account.password_hash) {
                bail!(
                    "{}: the password hash of {} does not read: {e}",
                    path.display(),
                    account.name
                );
            }
        }
        Ok(accounts)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_json(path, self)
    }

    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.name == name)
    }

    pub fn get_mut(&mut self, name: &str) -> Result<&mut Account> {
        self.accounts
            .iter_mut()
            .find(|a| a.name == name)
            .with_context(|| format!("There is no account {name}"))
    }

    pub fn add(&mut self, account: Account) -> Result<()> {
        ensure!(
            self.get(&account.name).is_none(),
            "There already is an account {}",
            account.name
        );
        self.accounts.push(account);
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> Result<()> {
        self.get_mut(name)?;
        self.accounts.retain(|a| a.name != name);
        Ok(())
    }
}

/// Reads a file this module wrote; the default when there is none.
pub(crate) fn read_json<T: Default + serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e).with_context(|| format!("Could not read {}", path.display())),
    };
    serde_json::from_slice(&text).with_context(|| format!("{} does not read", path.display()))
}

/// Replaces a file in one step, so a reader sees the old one or the new
/// one. The temporary file is readable by its owner only, and stays so.
pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let folder = path.parent().context("The file has no folder")?;
    let write = || -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(&serde_json::to_vec_pretty(value)?)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    };
    write().with_context(|| format!("Could not write {}", path.display()))
}
