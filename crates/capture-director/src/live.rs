//! Live access belongs to a pairing, not to an equipment profile.
//! Re-pairing always starts with an empty guest list.
use super::{Director, client, rejected};
use capture_device::DeviceError;
use capture_types::{LiveAccess, LiveGrant, LiveStatus, Role};
use reqwest::header::HeaderValue;
use std::collections::HashSet;
use uuid::Uuid;

/// Private connection material for the daemon's outbound WebSocket.
/// Never serialized or sent to a browser.
pub struct LiveTarget {
    pub endpoint: String,
    pub client: Uuid,
    pub profile: Uuid,
    pub authorization: HeaderValue,
}

fn validate(users: &[LiveGrant]) -> Result<(), DeviceError> {
    if users.len() > 64 {
        return Err(rejected("Use up to 64 Live accounts"));
    }
    let mut names = HashSet::new();
    for grant in users {
        let name = &grant.username;
        if name.is_empty()
            || name.trim() != name
            || name.len() > 128
            || name.chars().any(char::is_control)
        {
            return Err(rejected("Enter the PSF Guard username"));
        }
        if !names.insert(name) {
            return Err(rejected("List each Guard user once"));
        }
        if grant.role == Role::Configure {
            return Err(rejected("Choose View or Operate for Live"));
        }
    }
    Ok(())
}

impl Director {
    /// Local configure-only view. The public Director status never includes
    /// the grant list or pairing credentials.
    pub fn live_settings(&self) -> LiveStatus {
        let now = self.shared.lock();
        let pairing = now.kept.pairing.as_ref();
        let access = pairing.map(|p| LiveAccess {
            client_id: p.client_id.to_string(),
            users: now.kept.live.clone(),
        });
        let insecure = pairing.is_some_and(|p| client::in_the_open(&p.address));
        let url = pairing
            .filter(|_| !insecure)
            .map(|p| format!("{}/capture/rigs/{}/", p.address, p.rig_id));
        LiveStatus {
            access,
            url,
            connected: false,
            problem: insecure.then(|| "Pair over HTTPS to use Live".into()),
        }
    }

    pub fn set_live(&self, wanted: LiveAccess) -> Result<(), DeviceError> {
        validate(&wanted.users)?;
        let mut now = self.shared.lock();
        let p = now
            .kept
            .pairing
            .as_ref()
            .ok_or_else(|| rejected("Pair with PSF Guard first"))?;
        if wanted.client_id != p.client_id.to_string() {
            return Err(rejected("Pairing changed. Reload Live access"));
        }
        if !wanted.users.is_empty() && client::in_the_open(&p.address) {
            return Err(rejected("Pair over HTTPS to use Live"));
        }
        now.keep(|kept| kept.live = wanted.users)
            .map_err(|e| DeviceError::Failed(format!("Cannot save Live access: {e}")))
    }

    pub fn live_client(&self) -> Option<Uuid> {
        let now = self.shared.lock();
        let pairing = now.kept.pairing.as_ref()?;
        (!now.kept.live.is_empty() && !client::in_the_open(&pairing.address))
            .then_some(pairing.client_id)
    }

    /// Use the same profile and authorization as an ordinary Director
    /// request. The URL never contains a token or a supplied redirect.
    pub fn live_target(&self) -> Option<LiveTarget> {
        let now = self.shared.lock();
        let p = now.kept.pairing.as_ref()?;
        if now.kept.live.is_empty()
            || validate(&now.kept.live).is_err()
            || client::in_the_open(&p.address)
        {
            return None;
        }
        let mut url = client::address(&p.address).ok()?;
        url.set_scheme(if url.scheme() == "https" { "wss" } else { "ws" })
            .ok()?;
        url.path_segments_mut().ok()?.pop_if_empty().extend([
            "capture",
            "connect",
            &p.rig_id.to_string(),
        ]);
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {}", p.token.reveal())).ok()?;
        authorization.set_sensitive(true);
        Some(LiveTarget {
            endpoint: url.into(),
            client: p.client_id,
            profile: now.kept.profile_id?,
            authorization,
        })
    }

    /// Recheck on every request and while streaming. Even a forged
    /// configure value from the relay cannot grant the configure role.
    pub fn live_role(&self, client: Uuid, name: &str, may_write: bool) -> Option<Role> {
        let now = self.shared.lock();
        let p = now.kept.pairing.as_ref()?;
        if p.client_id != client || client::in_the_open(&p.address) {
            return None;
        }
        let grant = now.kept.live.iter().find(|g| g.username == name)?;
        let ceiling = if may_write { Role::Operate } else { Role::View };
        Some(grant.role.min(ceiling))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grant_is_unambiguous_and_never_configures_equipment() {
        let ada = LiveGrant {
            username: "Ada".into(),
            role: Role::Operate,
        };
        assert!(validate(std::slice::from_ref(&ada)).is_ok());
        assert!(validate(&[ada.clone(), ada.clone()]).is_err());
        assert!(
            validate(&[LiveGrant {
                role: Role::Configure,
                ..ada.clone()
            }])
            .is_err()
        );
        for bad in ["", " Ada", "Ada\n", "A\tB"] {
            assert!(
                validate(&[LiveGrant {
                    username: bad.into(),
                    ..ada.clone()
                }])
                .is_err()
            );
        }
    }
}
