//! Authenticate both ends against the existing Guard API. Browser cookies
//! never go to the rig. The rig credential only goes to its scoped GET.
use super::super::wire::User;
use crate::ApiError;
use anyhow::ensure;
use axum::http::{HeaderMap, HeaderValue, Method, header};
use reqwest::{Client, Url};
use serde::{Deserialize, de::DeserializeOwned};
use std::net::IpAddr;
use std::time::Duration;
use uuid::Uuid;

pub(super) const PROFILE: &str = "x-psf-director-profile";
const AUTH_LIMIT: usize = 64 * 1024;

pub(super) struct Guard {
    http: Client,
    backend: String,
    origin: String,
    authority: String,
}

pub(super) struct Login {
    cookie: HeaderValue,
    pub user: User,
}

pub(super) struct Pairing {
    authorization: HeaderValue,
    profile: Uuid,
    pub rig: Uuid,
}

#[derive(Deserialize)]
struct Answer<T> {
    success: bool,
    data: T,
}

#[derive(Deserialize)]
struct Session {
    authentication_required: bool,
    authenticated: bool,
    username: Option<String>,
    role: Option<String>,
}

fn checked_url(value: &str) -> anyhow::Result<Url> {
    let url = Url::parse(value)?;
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let local = host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|a| a.is_loopback());
    ensure!(
        url.has_host() && (url.scheme() == "https" || (url.scheme() == "http" && local)),
        "Use HTTPS or a loopback address"
    );
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Use a URL without credentials, query or fragment"
    );
    Ok(url)
}

fn sign_in() -> ApiError {
    ApiError::SignedOut("Sign in to PSF Guard first".into())
}

fn offline() -> ApiError {
    ApiError::Device(capture_device::DeviceError::Lost(
        "PSF Guard is offline".into(),
    ))
}

async fn data<T: DeserializeOwned>(request: reqwest::RequestBuilder) -> Result<T, ApiError> {
    let mut response = request.send().await.map_err(|_| offline())?;
    if matches!(response.status().as_u16(), 401 | 403) {
        return Err(sign_in());
    }
    if !response.status().is_success() {
        return Err(offline());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| offline())? {
        if chunk.len() > AUTH_LIMIT - bytes.len() {
            return Err(offline());
        }
        bytes.extend_from_slice(&chunk);
    }
    let answer: Answer<T> = serde_json::from_slice(&bytes).map_err(|_| offline())?;
    if !answer.success {
        return Err(sign_in());
    }
    Ok(answer.data)
}

impl Guard {
    pub fn new(backend: &str, public: &str) -> anyhow::Result<Self> {
        let backend = checked_url(backend)?;
        let public = checked_url(public)?;
        let origin = public.origin().ascii_serialization();
        let authority = origin.split_once("://").unwrap().1.to_owned();
        Ok(Self {
            http: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(4))
                .no_proxy()
                .build()?,
            backend: backend.as_str().trim_end_matches('/').to_owned(),
            origin,
            authority,
        })
    }

    pub fn own_site(&self, headers: &HeaderMap, method: &Method) -> Result<(), ApiError> {
        let denied = || ApiError::Forbidden("Open Live from PSF Guard".into());
        if headers.get_all(header::HOST).iter().count() != 1
            || !headers
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case(&self.authority))
            || headers.get_all(header::ORIGIN).iter().count() > 1
            || headers
                .get("sec-fetch-site")
                .is_some_and(|v| v != "same-origin" && v != "none")
        {
            return Err(denied());
        }
        match headers.get(header::ORIGIN) {
            Some(origin) if origin != self.origin.as_str() => Err(denied()),
            None if !method.is_safe() => Err(denied()),
            _ => Ok(()),
        }
    }

    async fn viewer(&self, cookie: &HeaderValue) -> Result<User, ApiError> {
        let request = self
            .http
            .get(format!("{}/api/auth/status", self.backend))
            .header(header::COOKIE, cookie.clone());
        let who: Session = data(request).await?;
        if !who.authentication_required || !who.authenticated {
            return Err(sign_in());
        }
        let name = who
            .username
            .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
            .ok_or_else(sign_in)?;
        let write = match who.role.as_deref() {
            Some("read_write") => true,
            Some("read_only") => false,
            _ => return Err(sign_in()),
        };
        Ok(User { name, write })
    }

    pub async fn login(&self, headers: &HeaderMap) -> Result<Login, ApiError> {
        if headers.contains_key(header::AUTHORIZATION) {
            return Err(sign_in());
        }
        let mut cookies = Vec::new();
        for field in headers.get_all(header::COOKIE) {
            let line = field.to_str().map_err(|_| sign_in())?;
            for pair in line.split(';').map(str::trim) {
                if let Some((name, _)) = pair.split_once('=')
                    && name
                        .strip_prefix("psf_guard_session_")
                        .is_some_and(|port| port.parse::<u16>().is_ok())
                {
                    cookies.push(pair);
                }
            }
        }
        if cookies.is_empty() {
            return Err(sign_in());
        }
        let mut cookie = HeaderValue::from_str(&cookies.join("; ")).map_err(|_| sign_in())?;
        cookie.set_sensitive(true);
        let user = self.viewer(&cookie).await?;
        Ok(Login { cookie, user })
    }

    pub async fn valid(&self, login: &Login) -> bool {
        self.viewer(&login.cookie)
            .await
            .is_ok_and(|who| who == login.user)
    }

    pub async fn pairing(&self, rig: Uuid, headers: &HeaderMap) -> Result<Pairing, ApiError> {
        if headers.contains_key(header::COOKIE)
            || headers.contains_key(header::ORIGIN)
            || headers.get_all(header::AUTHORIZATION).iter().count() != 1
            || headers.get_all(PROFILE).iter().count() != 1
        {
            return Err(sign_in());
        }
        let mut authorization = headers[header::AUTHORIZATION].clone();
        authorization.set_sensitive(true);
        let valid = authorization
            .to_str()
            .ok()
            .and_then(|v| v.strip_prefix("Bearer psfdrc_"))
            .is_some_and(|v| {
                v.len() == 64
                    && v.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            });
        if !valid {
            return Err(sign_in());
        }
        let profile = headers[PROFILE]
            .to_str()
            .ok()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(sign_in)?;
        let proof = Pairing {
            authorization,
            profile,
            rig,
        };
        self.confirm(&proof).await?;
        Ok(proof)
    }

    /// Director checks the pairing, rig and profile on this read-only
    /// endpoint even when the catalog does not accept uploads.
    pub async fn confirm(&self, proof: &Pairing) -> Result<(), ApiError> {
        #[derive(Deserialize)]
        struct Uploads {
            #[serde(rename = "enabled")]
            _enabled: bool,
        }
        let request = self
            .http
            .get(format!(
                "{}/api/director/v1/rigs/{}/uploads",
                self.backend, proof.rig
            ))
            .header(header::AUTHORIZATION, proof.authorization.clone())
            .header(PROFILE, proof.profile.to_string());
        let _: Uploads = data(request).await?;
        Ok(())
    }
}
