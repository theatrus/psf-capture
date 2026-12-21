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

use crate::ApiError;
use crate::accounts::{self, Accounts};
use axum::http::{HeaderMap, HeaderValue, header};
use capture_types::{Role, Session};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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

#[derive(Serialize, Deserialize)]
struct SessionRecord {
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

struct Attempts {
    left: f64,
    at: Instant,
}

/// Decides who may do what. See the module.
pub struct Access {
    /// The folder with both files; none for a daemon that keeps nothing.
    folder: Option<PathBuf>,
    /// Whether to trust everyone while there are no accounts.
    trusts_loopback: bool,
    /// Two daemons on one computer share its cookies, so each has a name.
    cookie: String,
    known: Mutex<Known>,
    sessions: Mutex<Sessions>,
    attempts: Mutex<Attempts>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

fn sha256(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Access {
    /// Access for a daemon that serves `address`, with its files in
    /// `folder`.
    pub fn new(folder: &Path, address: std::net::SocketAddr) -> anyhow::Result<Self> {
        let access = Self {
            folder: Some(folder.into()),
            trusts_loopback: address.ip().is_loopback(),
            cookie: format!("psf_capture_{}", address.port()),
            sessions: Mutex::new(accounts::read_json(&folder.join(SESSIONS_FILE))?),
            ..Self::loopback()
        };
        drop(access.known()?);
        Ok(access)
    }

    /// Trusts this computer, and has no accounts.
    pub fn loopback() -> Self {
        Self {
            folder: None,
            trusts_loopback: true,
            cookie: "psf_capture".into(),
            known: Mutex::default(),
            sessions: Mutex::default(),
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
        let known = self.accounts()?;
        if known.accounts.is_empty() {
            return Ok(Session {
                accounts: false,
                name: None,
                role: (self.trusts_loopback && names_loopback(headers)).then_some(Role::Configure),
            });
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
        Ok(Session {
            accounts: true,
            name: account.map(|a| a.name.clone()),
            role: account.map(|a| a.role),
        })
    }

    /// Refuses a request whose sender may not do what `needs` allows.
    pub fn check(&self, headers: &HeaderMap, needs: Role) -> Result<(), ApiError> {
        match self.session(headers)? {
            Session {
                role: Some(role), ..
            } if role >= needs => Ok(()),
            Session { role: Some(_), .. } => Err(ApiError::Forbidden(
                "Your account may watch the rig, but not operate it".into(),
            )),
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
        let secret: String = rand::random::<[u8; 32]>()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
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
                secret: sha256(&secret),
                account: account.name.clone(),
                password: sha256(account.password_hash()),
                ends_at: now + SESSION_LENGTH.as_secs(),
            });
            self.keep(&sessions);
        }
        tracing::info!(name, role = ?account.role, "signed in");
        let session = Session {
            accounts: true,
            name: Some(account.name),
            role: Some(account.role),
        };
        Ok((session, self.cookie(&secret, SESSION_LENGTH, headers)))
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
    use crate::accounts::Account;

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
