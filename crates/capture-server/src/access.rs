//! Who a request comes from, and what they may do.
//!
//! With no accounts, a daemon on loopback trusts whoever is on the
//! computer; one on the network serves nobody. With accounts, everyone
//! signs in, on loopback too, since a proxy or tunnel arrives from there.
//!
//! A sign-in makes a session: a random secret in a cookie, of which
//! `sessions.json` keeps the SHA-256. Sessions outlive a restart, so a
//! daemon that comes back at night does not lock its operator out. A
//! session follows its account: a new role holds at once, and a new
//! password or a removed account ends it.
//!
//! A session can also ask for a pairing code, which signs one other device
//! in to the same account. The console shows it as a QR code. It works
//! once, for a few minutes, and only the newest of an account does. Codes
//! are kept in memory, so a restart drops them.
//!
//! A program sends an API token instead, as `Authorization: Bearer psfc_…`.
//! It works for one request at a time, and makes neither a session nor a
//! pairing code, so one that got out cannot outlive its end.

use crate::ApiError;
use crate::accounts::{self, Account, Accounts};
use axum::http::{HeaderMap, HeaderValue, header};
use capture_types::{PairingCode, Role, Session, SignedInDevice};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const SESSIONS_FILE: &str = "sessions.json";
const SESSION_LENGTH: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// The oldest session of an account ends when it has more.
const SESSIONS_PER_ACCOUNT: usize = 32;
/// Sign-in attempts from everyone together: a burst, then a rate. A guess
/// costs a password hash, so this bounds the rig's work as well.
const ATTEMPT_BURST: f64 = 5.0;
const ATTEMPTS_PER_SECOND: f64 = 0.5;
/// How long a pairing code holds.
const PAIRING_LENGTH: Duration = Duration::from_secs(5 * 60);

#[derive(Serialize, Deserialize)]
struct SessionRecord {
    /// Public handle, generated independently of the sign-in secret.
    #[serde(default)]
    id: String,
    #[serde(default)]
    client: String,
    /// The SHA-256 of the cookie's secret.
    secret: String,
    account: String,
    /// The SHA-256 of the account's password hash at the sign-in.
    password: String,
    /// Seconds since the Unix epoch.
    ends_at: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Sessions {
    sessions: Vec<SessionRecord>,
}

/// The accounts file as last read.
#[derive(Default)]
struct Known {
    stamp: Option<(SystemTime, u64)>,
    accounts: Accounts,
}

struct Pairing {
    /// The SHA-256 of the code.
    code: String,
    account: String,
    /// As in [`SessionRecord`].
    password: String,
    ends_at: Instant,
}

struct Attempts {
    left: f64,
    at: Instant,
}

/// Decides who may do what. See the module.
pub struct Access {
    live: Option<crate::live::Viewer>,
    /// The folder with both files; none for a daemon that keeps nothing.
    folder: Option<PathBuf>,
    /// Whether to trust everyone while there are no accounts.
    trusts_loopback: bool,
    /// The address served, if the daemon knows it.
    address: Option<SocketAddr>,
    /// Two daemons on one computer share its cookies, so each has a name.
    cookie: String,
    known: Mutex<Known>,
    sessions: Mutex<Sessions>,
    changed: tokio::sync::watch::Sender<()>,
    pairings: Mutex<Vec<Pairing>>,
    attempts: Mutex<Attempts>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

pub(crate) fn sha256(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A secret nobody can guess, so tries at one need no limit.
pub(crate) fn secret() -> String {
    let bytes = rand::random::<[u8; 16]>();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The address to open on another device. For a daemon that serves every
/// address, that is the one this computer would use to reach the network;
/// finding it sends nothing.
pub fn reach(served: SocketAddr) -> Option<SocketAddr> {
    if !served.ip().is_unspecified() {
        return (!served.ip().is_loopback()).then_some(served);
    }
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then(|| SocketAddr::new(ip, served.port()))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Only coarse names are kept. A User-Agent can contain private text.
fn client_name(headers: &HeaderMap) -> String {
    let agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let family = |names: &[(&str, &'static str)]| {
        names
            .iter()
            .find(|(key, _)| agent.contains(key))
            .map(|(_, name)| *name)
    };
    let browser = family(&[
        ("Edg", "Edge"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("Chrome/", "Chrome"),
        ("CriOS/", "Chrome"),
        ("Safari/", "Safari"),
    ])
    .unwrap_or("Browser");
    match family(&[
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Windows", "Windows"),
        ("Macintosh", "Mac"),
        ("Linux", "Linux"),
    ]) {
        Some(platform) => format!("{browser} · {platform}"),
        None => browser.into(),
    }
}

impl Access {
    /// Access for a daemon that serves `address`, with its files in
    /// `folder`.
    pub fn new(folder: &Path, address: SocketAddr) -> anyhow::Result<Self> {
        let path = folder.join(SESSIONS_FILE);
        let mut sessions: Sessions = accounts::read_json(&path)?;
        // Preserve pre-upgrade sessions. Never expose a cookie digest as an ID.
        if sessions.sessions.iter().any(|s| s.id.is_empty()) {
            for device in sessions.sessions.iter_mut().filter(|s| s.id.is_empty()) {
                device.id = secret();
                device.client = "Browser".into();
            }
            accounts::write_json(&path, &sessions)?;
        }
        let access = Self {
            folder: Some(folder.into()),
            trusts_loopback: address.ip().is_loopback(),
            address: Some(address),
            cookie: format!("psf_capture_{}", address.port()),
            sessions: Mutex::new(sessions),
            ..Self::loopback()
        };
        drop(access.known()?);
        Ok(access)
    }

    /// Constructed only after the outbound channel accepts a request.
    /// Never read an identity or a role out of forwarded HTTP headers.
    pub(crate) fn from_live(viewer: crate::live::Viewer) -> Self {
        Self {
            live: Some(viewer),
            trusts_loopback: false,
            ..Self::loopback()
        }
    }

    /// Trusts this computer, and has no accounts.
    pub fn loopback() -> Self {
        Self {
            folder: None,
            live: None,
            trusts_loopback: true,
            address: None,
            cookie: "psf_capture".into(),
            known: Mutex::default(),
            sessions: Mutex::default(),
            changed: tokio::sync::watch::Sender::new(()),
            pairings: Mutex::default(),
            attempts: Mutex::new(Attempts {
                left: ATTEMPT_BURST,
                at: Instant::now(),
            }),
        }
    }

    /// The accounts as they are now. An unreadable file lets nobody in.
    fn known(&self) -> anyhow::Result<MutexGuard<'_, Known>> {
        let mut known = lock(&self.known);
        if let Some(folder) = &self.folder {
            let path = folder.join(accounts::FILE);
            let stamp = match std::fs::metadata(&path) {
                Ok(m) => Some((m.modified()?, m.len())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            if stamp != known.stamp {
                known.accounts = Accounts::load(&path)?;
                known.stamp = stamp;
            }
        }
        Ok(known)
    }

    fn accounts(&self) -> Result<MutexGuard<'_, Known>, ApiError> {
        self.known().map_err(|e| {
            tracing::error!(error = format!("{e:#}"), "accounts");
            ApiError::Internal("The daemon cannot read its accounts; see its log".into())
        })
    }

    /// Who sent a request with these headers, and their role if they are
    /// signed in.
    pub fn session(&self, headers: &HeaderMap) -> Result<Session, ApiError> {
        self.identity(headers).map(|(session, _)| session)
    }

    /// Resolve role, account and label together, even during a token change.
    fn identity(&self, headers: &HeaderMap) -> Result<(Session, Option<String>), ApiError> {
        if let Some(viewer) = &self.live {
            return Ok((viewer.session()?, None));
        }
        let known = self.accounts()?;
        if known.accounts.is_empty() {
            return Ok((
                Session {
                    live: None,
                    accounts: false,
                    name: None,
                    role: (self.trusts_loopback && names_loopback(headers))
                        .then_some(Role::Configure),
                },
                None,
            ));
        }
        if let Some(token) = bearer(headers) {
            // a wrong one is not made up for by a cookie
            let secret = sha256(token);
            let mut tokens = known.accounts.tokens.iter();
            let token =
                tokens.find(|t| t.secret == secret && t.ends_at.is_none_or(|at| at > now()));
            let grant = token.and_then(|token| {
                let account = known.accounts.get(&token.account)?;
                Some((account.name.clone(), account.role.min(token.role)))
            });
            return Ok((
                Session {
                    live: None,
                    accounts: true,
                    role: grant.as_ref().map(|(_, role)| *role),
                    name: grant.map(|(name, _)| name),
                },
                token.map(|t| t.label.clone()),
            ));
        }
        let account = self.secret(headers).and_then(|secret| {
            let secret = sha256(secret);
            let sessions = lock(&self.sessions);
            let session = sessions
                .sessions
                .iter()
                .find(|s| s.secret == secret && s.ends_at > now())?;
            known
                .accounts
                .get(&session.account)
                .filter(|a| sha256(a.password_hash()) == session.password)
        });
        Ok((
            Session {
                live: None,
                accounts: true,
                name: account.map(|a| a.name.clone()),
                role: account.map(|a| a.role),
            },
            None,
        ))
    }

    /// Refuses a request whose sender may not do what `needs` allows.
    pub fn check(&self, headers: &HeaderMap, needs: Role) -> Result<(), ApiError> {
        self.actor(headers, needs, false).map(drop)
    }

    pub fn actor(
        &self,
        headers: &HeaderMap,
        needs: Role,
        mcp: bool,
    ) -> Result<capture_types::CommandActor, ApiError> {
        use capture_types::{CommandActor, CommandSource};
        let (session, token_label) = self.identity(headers)?;
        match session {
            Session {
                name,
                role: Some(role),
                ..
            } if role >= needs => Ok(CommandActor {
                account: name,
                source: if self.live.is_some() {
                    CommandSource::Live
                } else if mcp {
                    CommandSource::Mcp
                } else if token_label.is_some() {
                    CommandSource::Api
                } else {
                    CommandSource::Console
                },
                token_label,
            }),
            Session { role: Some(_), .. } => Err(ApiError::Forbidden(
                match needs {
                    Role::Configure => "Your account may not change the rig's equipment",
                    _ => "Your account may watch the rig, but not operate it",
                }
                .into(),
            )),
            Session { accounts: true, .. } if bearer(headers).is_some() => Err(
                ApiError::SignedOut("This API token is wrong, was revoked, or has ended".into()),
            ),
            Session { accounts: true, .. } => Err(ApiError::SignedOut("Sign in first".into())),
            _ => Err(ApiError::Forbidden(
                "This daemon has no accounts, so it answers only at this computer's own address. \
                 Add one with `psf-capture users add`"
                    .into(),
            )),
        }
    }

    fn secret<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .find_map(|(name, value)| (name == self.cookie).then_some(value))
    }

    fn attempt(&self) -> bool {
        let mut attempts = lock(&self.attempts);
        let earned = attempts.at.elapsed().as_secs_f64() * ATTEMPTS_PER_SECOND;
        attempts.left = (attempts.left + earned).min(ATTEMPT_BURST);
        attempts.at = Instant::now();
        let allowed = attempts.left >= 1.0;
        if allowed {
            attempts.left -= 1.0;
        }
        allowed
    }

    /// Checks a password and starts a session. Returns its cookie. Slow by
    /// design; keep it off the async threads.
    pub fn sign_in(
        &self,
        name: &str,
        password: &str,
        headers: &HeaderMap,
    ) -> Result<(Session, HeaderValue), ApiError> {
        let (account, first) = {
            let known = self.accounts()?;
            let Some(first) = known.accounts.accounts.first() else {
                return Err(ApiError::BadRequest("This daemon has no accounts".into()));
            };
            (known.accounts.get(name).cloned(), first.clone())
        };
        if !self.attempt() {
            return Err(ApiError::TooMany(
                "Too many attempts to sign in. Wait a few seconds".into(),
            ));
        }
        // an unknown name takes as long as a wrong password, so the time
        // does not tell which names exist
        let right = account.as_ref().unwrap_or(&first).verify(password);
        let Some(account) = account.filter(|_| right) else {
            tracing::warn!(name, "sign-in refused");
            return Err(ApiError::WrongPassword(
                "The name or the password is wrong".into(),
            ));
        };
        Ok(self.start(account, headers))
    }

    /// Makes a pairing code for the account these headers are signed in to.
    pub fn pairing(&self, headers: &HeaderMap) -> Result<PairingCode, ApiError> {
        if bearer(headers).is_some() {
            return Err(ApiError::Forbidden(
                "An API token cannot sign a device in".into(),
            ));
        }
        let Session {
            name: Some(name), ..
        } = self.session(headers)?
        else {
            return Err(ApiError::SignedOut("Sign in first".into()));
        };
        let known = self.accounts()?;
        let Some(account) = known.accounts.get(&name) else {
            return Err(ApiError::SignedOut("Sign in first".into()));
        };
        let code = secret();
        let mut pairings = lock(&self.pairings);
        pairings.retain(|p| p.account != name && p.ends_at > Instant::now());
        pairings.push(Pairing {
            code: sha256(&code),
            account: name,
            password: sha256(account.password_hash()),
            ends_at: Instant::now() + PAIRING_LENGTH,
        });
        Ok(PairingCode {
            code,
            seconds: PAIRING_LENGTH.as_secs(),
            address: self
                .address
                .and_then(reach)
                .map(|address| format!("http://{address}/")),
        })
    }

    /// Starts a session with a pairing code, which is then spent.
    pub fn pair(
        &self,
        code: &str,
        headers: &HeaderMap,
    ) -> Result<(Session, HeaderValue), ApiError> {
        let code = sha256(code);
        let pairing = {
            let mut pairings = lock(&self.pairings);
            pairings.retain(|p| p.ends_at > Instant::now());
            let found = pairings.iter().position(|p| p.code == code);
            found.map(|at| pairings.remove(at))
        };
        let account = match pairing {
            Some(p) => {
                let known = self.accounts()?;
                let account = known.accounts.get(&p.account);
                account
                    .filter(|a| sha256(a.password_hash()) == p.password)
                    .cloned()
            }
            None => None,
        };
        let account = account.ok_or_else(|| {
            ApiError::WrongCode("This code was used already, or has run out".into())
        })?;
        Ok(self.start(account, headers))
    }

    /// Starts a session. Returns its cookie.
    fn start(&self, account: Account, headers: &HeaderMap) -> (Session, HeaderValue) {
        let secret = secret();
        {
            let mut sessions = lock(&self.sessions);
            let now = now();
            sessions.sessions.retain(|s| s.ends_at > now);
            let own = |s: &SessionRecord| s.account == account.name;
            // in the order they began
            if sessions.sessions.iter().filter(|s| own(s)).count() >= SESSIONS_PER_ACCOUNT
                && let Some(oldest) = sessions.sessions.iter().position(own)
            {
                sessions.sessions.remove(oldest);
            }
            sessions.sessions.push(SessionRecord {
                id: self::secret(),
                client: client_name(headers),
                secret: sha256(&secret),
                account: account.name.clone(),
                password: sha256(account.password_hash()),
                ends_at: now + SESSION_LENGTH.as_secs(),
            });
            self.keep(&sessions);
        }
        tracing::info!(name = account.name, role = ?account.role, "signed in");
        let session = Session {
            live: None,
            accounts: true,
            name: Some(account.name),
            role: Some(account.role),
        };
        (session, self.cookie(&secret, SESSION_LENGTH, headers))
    }

    /// Browser-only personal settings, including for a view-only account.
    /// Check membership under the same locks used for the requested change.
    pub fn browsers(
        &self,
        headers: &HeaderMap,
        revoke: Option<&str>,
    ) -> Result<Vec<SignedInDevice>, ApiError> {
        if bearer(headers).is_some() {
            return Err(ApiError::Forbidden("Use a signed-in browser".into()));
        }
        let signed_out = || ApiError::SignedOut("Sign in first".into());
        let cookie = sha256(self.secret(headers).ok_or_else(signed_out)?);
        let known = self.accounts()?;
        let mut sessions = lock(&self.sessions);
        let at = now();
        let account = sessions
            .sessions
            .iter()
            .find(|s| s.secret == cookie && s.ends_at > at)
            .and_then(|s| {
                known
                    .accounts
                    .get(&s.account)
                    .filter(|a| sha256(a.password_hash()) == s.password)
            })
            .ok_or_else(signed_out)?;
        let proof = sha256(account.password_hash());
        let own =
            |s: &SessionRecord| s.account == account.name && s.password == proof && s.ends_at > at;
        if let Some(id) = revoke {
            let index = sessions
                .sessions
                .iter()
                .position(|s| s.id == id && own(s))
                .ok_or_else(|| ApiError::NotFound("Session ended".into()))?;
            if sessions.sessions[index].secret == cookie {
                return Err(ApiError::BadRequest("Use Sign out for this device".into()));
            }
            let removed = sessions.sessions.remove(index);
            if let Some(folder) = &self.folder
                && let Err(e) = accounts::write_json(&folder.join(SESSIONS_FILE), &*sessions)
            {
                sessions.sessions.insert(index, removed);
                tracing::error!(error = format!("{e:#}"), "revoking session");
                return Err(ApiError::Internal("Could not save sign-ins".into()));
            }
            self.changed.send_replace(());
        }
        Ok(sessions
            .sessions
            .iter()
            .rev()
            .filter(|s| own(s))
            .map(|s| SignedInDevice {
                id: s.id.clone(),
                client: s.client.clone(),
                current: s.secret == cookie,
                started_at_ms: s
                    .ends_at
                    .saturating_sub(SESSION_LENGTH.as_secs())
                    .saturating_mul(1000),
                ends_at_ms: s.ends_at.saturating_mul(1000),
            })
            .collect())
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// Ends the session of a request. Returns the cookie that clears it.
    pub fn sign_out(&self, headers: &HeaderMap) -> HeaderValue {
        if let Some(secret) = self.secret(headers).map(sha256) {
            let mut sessions = lock(&self.sessions);
            sessions.sessions.retain(|s| s.secret != secret);
            self.keep(&sessions);
        }
        self.cookie("", Duration::ZERO, headers)
    }

    /// A session that cannot be written still holds until the daemon ends.
    fn keep(&self, sessions: &Sessions) {
        self.changed.send_replace(());
        if let Some(folder) = &self.folder
            && let Err(e) = accounts::write_json(&folder.join(SESSIONS_FILE), sessions)
        {
            tracing::error!(error = format!("{e:#}"), "sessions");
        }
    }

    fn cookie(&self, value: &str, age: Duration, headers: &HeaderMap) -> HeaderValue {
        // a browser would drop a Secure cookie that came over plain HTTP
        let https = headers
            .get(header::ORIGIN)
            .is_some_and(|o| o.as_bytes().starts_with(b"https://"));
        let secure = if https { "; Secure" } else { "" };
        HeaderValue::from_str(&format!(
            "{}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{secure}",
            self.cookie,
            age.as_secs()
        ))
        .expect("the cookie is plain ASCII")
    }
}

/// The API token a request brings. A proxy's own sign-in may use the same
/// header, in another scheme.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let sent = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = sent.split_once(' ').unwrap_or((sent, ""));
    scheme
        .eq_ignore_ascii_case("bearer")
        .then_some(token.trim())
}

/// Whether the address the client used is this computer's own. A page
/// elsewhere can point a name of its own at 127.0.0.1, and a browser then
/// takes the daemon for that page's site; the name gives it away. A client
/// that names no host is not a browser.
fn names_loopback(headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(header::HOST) else {
        return true;
    };
    let Ok(host) = host
        .to_str()
        .unwrap_or("")
        .parse::<axum::http::uri::Authority>()
    else {
        return false;
    };
    let host = host.host().trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Whether a browser sent this for a page of another site. It says so
/// itself in `Sec-Fetch-Site`, but only over HTTPS or on loopback; over
/// plain HTTP the page's origin has to match the address it called. A
/// client that is not a browser sends neither.
pub(crate) fn from_another_site(headers: &HeaderMap) -> bool {
    if let Some(site) = headers.get("sec-fetch-site") {
        return site != "same-origin" && site != "none";
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        return false;
    };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let origin = origin
        .to_str()
        .ok()
        .and_then(|o| o.split_once("://"))
        .map(|(_, authority)| authority);
    origin.is_none() || origin != host
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &str = "a dark clear night";

    fn headers(list: &[(&'static str, &str)]) -> HeaderMap {
        list.iter()
            .map(|(k, v)| {
                (
                    axum::http::HeaderName::from_static(k),
                    HeaderValue::from_str(v).unwrap(),
                )
            })
            .collect()
    }

    fn write(folder: &Path, change: impl FnOnce(&mut Accounts)) {
        let path = folder.join(accounts::FILE);
        let mut accounts = Accounts::load(&path).unwrap();
        change(&mut accounts);
        accounts.save(&path).unwrap();
    }

    fn sign_in(access: &Access) -> HeaderMap {
        let (_, cookie) = access.sign_in("ada", PASSWORD, &headers(&[])).unwrap();
        let cookie = cookie.to_str().unwrap().split(';').next().unwrap();
        headers(&[("cookie", &format!("other=1; {cookie}"))])
    }

    #[test]
    fn without_accounts_only_this_computer_is_trusted() {
        let folder = tempfile::tempdir().unwrap();
        let local = Access::new(folder.path(), "127.0.0.1:7340".parse().unwrap()).unwrap();
        for host in ["localhost:7340", "127.0.0.1:7340", "[::1]:7340"] {
            let role = local.session(&headers(&[("host", host)])).unwrap().role;
            assert_eq!(role, Some(Role::Configure), "{host}");
        }
        // a name that some other site points at this computer
        for host in ["rig.example:7340", "localhost.example", ""] {
            let sent = headers(&[("host", host)]);
            assert!(
                matches!(local.check(&sent, Role::View), Err(ApiError::Forbidden(_))),
                "{host}"
            );
        }
        let lan = Access::new(folder.path(), "0.0.0.0:7340".parse().unwrap()).unwrap();
        assert!(lan.check(&headers(&[]), Role::View).is_err());
    }

    #[test]
    fn a_session_outlives_a_restart_and_follows_its_account() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let address = "0.0.0.0:7340".parse().unwrap();
        write(folder, |a| {
            a.add(Account::new("ada", Role::View, PASSWORD).unwrap())
                .unwrap();
        });
        let access = Access::new(folder, address).unwrap();
        assert!(matches!(
            access.check(&headers(&[]), Role::View),
            Err(ApiError::SignedOut(_))
        ));
        let cookie = sign_in(&access);
        access.check(&cookie, Role::View).unwrap();
        assert!(matches!(
            access.check(&cookie, Role::Operate),
            Err(ApiError::Forbidden(_))
        ));

        // the files hold neither the password nor the cookie
        let secret = cookie["cookie"].to_str().unwrap().rsplit('=').next();
        for file in [accounts::FILE, SESSIONS_FILE] {
            let text = std::fs::read_to_string(folder.join(file)).unwrap();
            assert!(!text.contains(PASSWORD) && !text.contains(secret.unwrap()));
        }

        let access = Access::new(folder, address).unwrap();
        access.check(&cookie, Role::View).unwrap();
        write(folder, |a| a.get_mut("ada").unwrap().role = Role::Operate);
        access.check(&cookie, Role::Operate).unwrap();
        write(folder, |a| {
            a.get_mut("ada").unwrap().set_password(PASSWORD).unwrap();
        });
        assert!(access.check(&cookie, Role::View).is_err());

        let cookie = sign_in(&access);
        access.sign_out(&cookie);
        assert!(access.check(&cookie, Role::View).is_err());

        let cookie = sign_in(&access);
        write(folder, |a| a.remove("ada").unwrap());
        assert!(access.check(&cookie, Role::View).is_err());
        std::fs::write(folder.join(accounts::FILE), "{").unwrap();
        assert!(matches!(
            access.check(&cookie, Role::View),
            Err(ApiError::Internal(_))
        ));
    }

    #[test]
    fn a_browser_cannot_see_or_revoke_another_accounts_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let addr = "0.0.0.0:7340".parse().unwrap();
        write(folder, |accounts| {
            for name in ["ada", "bo"] {
                accounts
                    .add(Account::new(name, Role::Configure, PASSWORD).unwrap())
                    .unwrap();
            }
        });
        let access = Access::new(folder, addr).unwrap();
        let my = sign_in(&access);
        let second = sign_in(&access);
        let (_, other) = access
            .sign_in(
                "bo",
                PASSWORD,
                &headers(&[("user-agent", "iPhone Safari/9.1 private-value")]),
            )
            .unwrap();
        let other = headers(&[("cookie", other.to_str().unwrap().split(';').next().unwrap())]);
        let list = access.browsers(&other, None).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].client, "Safari · iPhone");
        assert!(matches!(
            access.browsers(&my, Some(&list[0].id)),
            Err(ApiError::NotFound(_))
        ));
        // Recreate a pre-upgrade file without public IDs or browser labels.
        let path = folder.join(SESSIONS_FILE);
        let mut old: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for device in old["sessions"].as_array_mut().unwrap() {
            let object = device.as_object_mut().unwrap();
            object.remove("id");
            object.remove("client");
        }
        accounts::write_json(&path, &old).unwrap();
        let upgraded = Access::new(folder, addr).unwrap();
        let devices = upgraded.browsers(&my, None).unwrap();
        assert_eq!(devices.len(), 2);
        let remote = devices.iter().find(|d| !d.current).unwrap();
        assert!(!remote.id.is_empty());
        let back = Access::new(folder, addr).unwrap();
        assert_eq!(back.browsers(&my, Some(&remote.id)).unwrap().len(), 1);
        let back = Access::new(folder, addr).unwrap();
        assert!(back.check(&my, Role::Configure).is_ok());
        assert!(back.check(&other, Role::Configure).is_ok());
        assert!(back.check(&second, Role::View).is_err());
    }

    #[test]
    fn a_token_does_what_its_account_may_or_less() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let (mut full, mut less, mut over) = Default::default();
        write(folder, |a| {
            a.add(Account::new("ada", Role::Operate, PASSWORD).unwrap())
                .unwrap();
            full = a.add_token("ada", "agent", None, None).unwrap().1;
            less = a
                .add_token("ada", "graph", Some(Role::View), None)
                .unwrap()
                .1;
            over = a.add_token("ada", "old", None, Some(now() - 1)).unwrap().1;
            assert!(a.add_token("bob", "agent", None, None).is_err());
            assert!(a.add_token("ada", " ", None, None).is_err());
        });
        let access = Access::new(folder, "0.0.0.0:7340".parse().unwrap()).unwrap();
        let sent = |token: &str| headers(&[("authorization", &format!("Bearer {token}"))]);
        access.check(&sent(&full), Role::Operate).unwrap();
        assert!(matches!(
            access.browsers(&sent(&full), None),
            Err(ApiError::Forbidden(_))
        ));
        let actor = access.actor(&sent(&full), Role::Operate, false).unwrap();
        assert_eq!(actor.source, capture_types::CommandSource::Api);
        assert_eq!(actor.token_label.as_deref(), Some("agent"));
        access.check(&sent(&less), Role::View).unwrap();
        assert!(matches!(
            access.check(&sent(&less), Role::Operate),
            Err(ApiError::Forbidden(_))
        ));
        let signed_out = |token: &str| {
            matches!(
                access.check(&sent(token), Role::View),
                Err(ApiError::SignedOut(_))
            )
        };
        assert!(signed_out(&over) && signed_out("psfc_00") && signed_out(""));
        assert!(matches!(
            access.pairing(&sent(&full)),
            Err(ApiError::Forbidden(_))
        ));
        // a cookie beside a wrong one does not help
        let mut both = sign_in(&access);
        both.extend(sent("psfc_00"));
        assert!(access.check(&both, Role::View).is_err());
        let mut proxy = sign_in(&access);
        proxy.extend(headers(&[("authorization", "Basic YTpi")]));
        access.check(&proxy, Role::View).unwrap();

        let text = std::fs::read_to_string(folder.join(accounts::FILE)).unwrap();
        assert!(!text.contains(&full) && !text.contains(&less));
        write(folder, |a| a.get_mut("ada").unwrap().role = Role::View);
        assert!(access.check(&sent(&full), Role::Operate).is_err());
        write(folder, |a| {
            let id = a.tokens[0].id.clone();
            assert_eq!(a.revoke_token(&id).unwrap().label, "agent");
            assert!(a.revoke_token(&id).is_err());
        });
        assert!(signed_out(&full));
        access.check(&sent(&less), Role::View).unwrap();
        write(folder, |a| a.set_password("ada", PASSWORD).unwrap());
        assert!(signed_out(&less), "a new password");
        write(folder, |a| {
            less = a.add_token("ada", "graph", None, None).unwrap().1;
        });
        access.check(&sent(&less), Role::View).unwrap();
        write(folder, |a| a.remove("ada").unwrap());
        assert!(access.check(&sent(&less), Role::View).is_err());
    }

    #[test]
    fn a_pairing_code_signs_one_device_in_once() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        write(folder, |a| {
            a.add(Account::new("ada", Role::View, PASSWORD).unwrap())
                .unwrap();
        });
        let access = Access::new(folder, "192.168.1.20:7340".parse().unwrap()).unwrap();
        let none = headers(&[]);
        let refused = |r: Result<_, ApiError>| matches!(r, Err(ApiError::WrongCode(_)));
        assert!(matches!(access.pairing(&none), Err(ApiError::SignedOut(_))));
        let cookie = sign_in(&access);
        let make = || access.pairing(&cookie).unwrap();

        let old = make();
        let new = make();
        assert_eq!(new.address.as_deref(), Some("http://192.168.1.20:7340/"));
        assert!(
            refused(access.pair(&old.code, &none)),
            "a newer one was made"
        );
        assert!(refused(access.pair("", &none)));
        // a wrong code does not spend the right one
        let (session, set) = access.pair(&new.code, &none).unwrap();
        assert_eq!(session.name.as_deref(), Some("ada"));
        assert_eq!(session.role, Some(Role::View));
        assert_ne!(set, access.sign_out(&none), "it has a session of its own");
        assert!(refused(access.pair(&new.code, &none)), "spent");

        let late = make();
        lock(&access.pairings)[0].ends_at = Instant::now();
        assert!(refused(access.pair(&late.code, &none)));

        let code = make();
        write(folder, |a| {
            a.get_mut("ada").unwrap().set_password(PASSWORD).unwrap();
        });
        assert!(refused(access.pair(&code.code, &none)), "a new password");
    }

    #[test]
    fn names_an_address_only_when_others_can_reach_it() {
        assert_eq!(reach("127.0.0.1:7340".parse().unwrap()), None);
        let lan = "192.168.1.20:7340".parse().unwrap();
        assert_eq!(reach(lan), Some(lan));
        let every = reach("0.0.0.0:7340".parse().unwrap());
        assert!(every.is_none_or(|a| a.port() == 7340 && !a.ip().is_unspecified()));
    }

    #[test]
    fn guesses_run_out() {
        let folder = tempfile::tempdir().unwrap();
        write(folder.path(), |a| {
            a.add(Account::new("ada", Role::View, PASSWORD).unwrap())
                .unwrap();
        });
        let access = Access::new(folder.path(), "0.0.0.0:7340".parse().unwrap()).unwrap();
        // the bucket never refills here
        let guess = |name| {
            lock(&access.attempts).at = Instant::now();
            access.sign_in(name, "not the password", &headers(&[]))
        };
        for name in ["ada", "bob", "ada", "bob", "ada"] {
            assert!(matches!(guess(name), Err(ApiError::WrongPassword(_))));
        }
        assert!(matches!(guess("ada"), Err(ApiError::TooMany(_))));
    }

    #[test]
    fn only_https_makes_the_cookie_secure() {
        let access = Access::loopback();
        let cookie = |origin| access.sign_out(&headers(&[("origin", origin)]));
        let plain = cookie("http://192.168.1.20:7340");
        assert!(plain.to_str().unwrap().ends_with("Max-Age=0"));
        let secure = cookie("https://rig.example");
        assert!(secure.to_str().unwrap().ends_with("; Secure"));
    }

    #[test]
    fn over_plain_http_the_origin_tells_another_site() {
        let sent = |origin| {
            from_another_site(&headers(&[
                ("host", "192.168.1.20:7340"),
                ("origin", origin),
            ]))
        };
        assert!(!sent("http://192.168.1.20:7340"));
        for other in ["http://192.168.1.20:8080", "http://evil.example", "null"] {
            assert!(sent(other), "{other}");
        }
        assert!(!from_another_site(&headers(&[("host", "rig")])));
    }
}
