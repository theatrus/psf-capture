//! PSF Guard's Director API, as a paired rig sees it.
//!
//! The credential goes to the address the rig was paired at and nowhere
//! else: redirects are not followed.

use crate::kept::{Pairing, Secret};
use psf_guard_director_core::program::{Configuration, Program};
use psf_guard_director_core::visibility::{Horizon, Site};
use psf_guard_director_core::windows::MeridianExclusion;
use reqwest::header::{ETAG, IF_NONE_MATCH};
use reqwest::{Method, RequestBuilder, Response, StatusCode, Url, multipart, redirect};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use uuid::Uuid;

const PROTOCOL: u32 = 1;
const CONNECT: Duration = Duration::from_secs(10);
const ANSWER: Duration = Duration::from_secs(60);
/// How long a frame may take on its way, over a slow link.
const UPLOAD: Duration = Duration::from_secs(900);
/// How long to wait before asking for work again, unless PSF Guard says.
const AGAIN: u64 = 30;
/// The largest answer that is read, in bytes. A whole plan is far smaller.
const LARGEST: usize = 16 * 1024 * 1024;
/// The longest reason that is passed on, in characters.
const LONGEST: usize = 1_000;
const PROFILE: &str = "x-psf-director-profile";
const CAPABILITIES: &str = "x-psf-guard-plugin-capabilities";
/// What a plan may use that not every program can do: a project's own times
/// around the meridian, targets that move among the stars, and limits on
/// what moonlight may cost.
const ABLE_TO: &str = "director_project_meridian_v1,director_comet_tracks_v1,director_moonlight_v1";
/// What PSF Guard calls this program.
const NAME: &str = "PSF Capture";
/// What a pairing code starts with, and how many digits follow.
const CODE: (&str, usize) = ("psfdpt_", 64);

/// Why a call did not succeed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Trouble {
    #[error("PSF Guard cannot be reached: {0}")]
    Unreachable(String),
    #[error("PSF Guard no longer knows this rig. Pair it again")]
    Forgotten,
    #[error("{message}")]
    Refused { status: StatusCode, message: String },
    #[error("PSF Guard's answer makes no sense: {0}")]
    Odd(String),
    #[error("{0}")]
    Own(String),
}

type Result<T> = std::result::Result<T, Trouble>;

/// The address of a PSF Guard, from what a person typed.
pub(crate) fn address(typed: &str) -> std::result::Result<Url, String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err("Give PSF Guard's address".into());
    }
    let full = match typed.contains("://") {
        true => typed.to_owned(),
        false => format!("http://{typed}"),
    };
    let none = || format!("{typed} is not an address. One looks like http://192.168.1.30:3000");
    let mut url = Url::parse(&full).map_err(|_| none())?;
    let plain = url.username().is_empty() && url.password().is_none();
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() || !plain {
        return Err(none());
    }
    url.set_query(None);
    url.set_fragment(None);
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    Ok(url)
}

/// Whether nothing encrypts what is sent there, and it leaves this computer.
pub(crate) fn in_the_open(address: &str) -> bool {
    let Ok(url) = Url::parse(address) else {
        return true;
    };
    let host = url.host_str().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let own = host.eq_ignore_ascii_case("localhost")
        || (host.parse::<std::net::IpAddr>()).is_ok_and(|ip| ip.is_loopback());
    url.scheme() != "https" && !own
}

/// What a person pasted as the code, if it can be one.
pub(crate) fn code(typed: &str) -> std::result::Result<Secret, String> {
    let typed = typed.trim();
    let digits = typed.strip_prefix(CODE.0).unwrap_or_default();
    if digits.len() != CODE.1 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "That is not a pairing code. PSF Guard gives one that starts with {}",
            CODE.0
        ));
    }
    // it reads as any other text does, which keeps the field private
    serde_json::from_value(typed.into()).map_err(|e| e.to_string())
}

#[derive(Deserialize)]
struct Envelope<T> {
    success: bool,
    data: Option<T>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Paired {
    protocol_version: u32,
    coordinator_instance_id: Uuid,
    catalog_id: Uuid,
    rig_id: Uuid,
    profile_id: Uuid,
    client_id: Uuid,
    token: Secret,
}

/// The rig's equipment, as PSF Guard is told of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Report {
    #[serde(skip)]
    pub(crate) rotator: bool,
    pub(crate) configuration: Configuration,
    pub(crate) filter_names: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) camera_defaults: Option<CameraDefaults>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub(crate) struct CameraDefaults {
    pub(crate) gain: Option<i32>,
    pub(crate) offset: Option<i32>,
}

#[derive(Deserialize)]
struct Acknowledgement {
    report_id: Uuid,
    accepted_revision: Option<u64>,
}

/// The plan, with what the rig needs to carry it out.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Issued {
    pub(crate) coordinator_instance_id: Uuid,
    pub(crate) catalog_id: Uuid,
    pub(crate) rig_id: Uuid,
    pub(crate) revision: String,
    pub(crate) issued_at_ms: u64,
    pub(crate) program: Program,
    pub(crate) links: Vec<Link>,
    pub(crate) rig: Limits,
    #[serde(default)]
    pub(crate) omitted: Vec<String>,
}

/// Which of PSF Guard's projects a goal is for.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Link {
    pub(crate) goal_id: String,
    pub(crate) project_name: String,
}

/// Where the rig stands and how far it may point, as set in PSF Guard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Limits {
    #[serde(default)]
    pub(crate) profile_revision: u64,
    pub(crate) site: Option<Site>,
    pub(crate) horizon: Horizon,
    pub(crate) limits: Altitudes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Altitudes {
    pub(crate) minimum_altitude_degrees: f64,
    pub(crate) maximum_altitude_degrees: f64,
    pub(crate) meridian_exclusion: MeridianExclusion,
}

/// The newest plan, as far as there is one.
pub(crate) enum Pulled {
    New {
        issued: Box<Issued>,
        tag: String,
    },
    Unchanged,
    /// There is none, and why.
    None(String),
}

/// How PSF Guard answers a rig that asks for work.
pub(crate) enum Granted {
    /// This is it, until it is given back.
    Work(Box<Issued>),
    /// It was given back already, so another request has to be made.
    Over,
    /// There is none for now. Ask the same again after so many seconds.
    Wait(u64),
}

/// How far PSF Guard has what it was told.
#[derive(Deserialize)]
pub(crate) struct Received {
    pub(crate) acknowledged_through: u64,
}

/// Whether PSF Guard takes frames.
#[derive(Deserialize)]
pub(crate) struct Takes {
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) max_bytes: Option<u64>,
}

pub(crate) struct Client {
    http: reqwest::Client,
}

/// An error without the address, which may be private, and with its cause.
fn unreachable(error: reqwest::Error) -> Trouble {
    if error.is_timeout() {
        return Trouble::Unreachable("it did not answer in time".into());
    }
    let error = error.without_url();
    let mut cause: &dyn std::error::Error = &error;
    while let Some(next) = cause.source() {
        cause = next;
    }
    Trouble::Unreachable(cause.to_string())
}

async fn body(mut response: Response) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await.map_err(unreachable)? {
        if bytes.len() + part.len() > LARGEST {
            return Err(Trouble::Odd("it is too long".into()));
        }
        bytes.extend_from_slice(&part);
    }
    Ok(bytes)
}

/// The data of an answer, or the reason it gives for having none.
async fn data<T: DeserializeOwned>(response: Response) -> Result<T> {
    let status = response.status();
    if status == StatusCode::UNAUTHORIZED {
        return Err(Trouble::Forgotten);
    }
    let bytes = body(response).await?;
    if status.is_success() {
        let read: Envelope<T> =
            serde_json::from_slice(&bytes).map_err(|e| Trouble::Odd(e.to_string()))?;
        if let (true, Some(data)) = (read.success, read.data) {
            return Ok(data);
        }
        return Err(Trouble::Odd(
            "it says it failed, and gives no reason".into(),
        ));
    }
    let said = serde_json::from_slice::<Envelope<Value>>(&bytes);
    let said = said.ok().and_then(|envelope| envelope.error);
    let message = match said {
        Some(said) => said.chars().take(LONGEST).collect(),
        None => format!("PSF Guard answered {status}"),
    };
    Err(Trouble::Refused { status, message })
}

impl Client {
    pub(crate) fn new() -> Result<Self> {
        let http = reqwest::Client::builder()
            .redirect(redirect::Policy::none())
            .connect_timeout(CONNECT)
            .timeout(ANSWER)
            .user_agent("psf-capture")
            .build();
        Ok(Self {
            http: http.map_err(unreachable)?,
        })
    }

    /// Redeems a code, which works once.
    pub(crate) async fn pair(
        &self,
        address: &Url,
        code: &Secret,
        profile: Uuid,
    ) -> Result<Pairing> {
        let address = address.as_str().trim_end_matches('/').to_owned();
        let sent = self
            .http
            .post(format!("{address}/api/director/v1/pair"))
            .json(&json!({
                "protocol_version": PROTOCOL,
                "pairing_token": code.reveal(),
                "profile_id": profile,
                "client_name": NAME,
            }));
        let response = sent.send().await.map_err(unreachable)?;
        let paired: Paired = match data(response).await {
            Err(Trouble::Forgotten) => {
                return Err(Trouble::Refused {
                    status: StatusCode::UNAUTHORIZED,
                    message: "PSF Guard did not take the code. One works once, and for an hour"
                        .into(),
                });
            }
            Err(Trouble::Odd(_)) => {
                return Err(Trouble::Odd("is that PSF Guard's address?".into()));
            }
            other => other?,
        };
        if paired.protocol_version != PROTOCOL || paired.profile_id != profile {
            return Err(Trouble::Odd("it paired something else".into()));
        }
        Ok(Pairing {
            address,
            coordinator_instance_id: paired.coordinator_instance_id,
            catalog_id: paired.catalog_id,
            rig_id: paired.rig_id,
            client_id: paired.client_id,
            token: paired.token,
        })
    }

    fn call(&self, on: &Pairing, profile: Uuid, method: Method, path: &str) -> RequestBuilder {
        let url = format!("{}/api/director/v1/rigs/{}/{path}", on.address, on.rig_id);
        self.http
            .request(method, url)
            .bearer_auth(on.token.reveal())
            .header(PROFILE, profile.to_string())
            .header(CAPABILITIES, ABLE_TO)
    }

    /// Posts `what`, with which PSF Guard and which of its catalogs it is
    /// for.
    async fn post<T: DeserializeOwned>(
        &self,
        on: &Pairing,
        profile: Uuid,
        path: &str,
        mut what: Value,
    ) -> Result<T> {
        what["coordinator_instance_id"] = json!(on.coordinator_instance_id);
        what["catalog_id"] = json!(on.catalog_id);
        let sent = self.call(on, profile, Method::POST, path).json(&what);
        data(sent.send().await.map_err(unreachable)?).await
    }

    /// Tells it of the equipment. True if it plans for it from now on.
    pub(crate) async fn report(
        &self,
        on: &Pairing,
        profile: Uuid,
        report: &Report,
        now_ms: u64,
    ) -> Result<bool> {
        let id = Uuid::new_v4();
        let mut what = serde_json::to_value(report).map_err(|e| Trouble::Odd(e.to_string()))?;
        what["report_id"] = json!(id);
        what["observed_at_ms"] = json!(now_ms);
        let taken: Acknowledgement = self.post(on, profile, "equipment-reports", what).await?;
        if taken.report_id != id {
            return Err(Trouble::Odd("it took another report".into()));
        }
        Ok(taken.accepted_revision.is_some())
    }

    /// Says what the rig does, for whoever watches it there.
    pub(crate) async fn status(
        &self,
        on: &Pairing,
        profile: Uuid,
        session: Uuid,
        revision: Option<&str>,
        status: Value,
        now_ms: u64,
    ) -> Result<Option<u64>> {
        let what = json!({
            "session_id": session,
            "reported_at_ms": now_ms,
            "program_revision": revision,
            "status": status,
        });
        let ack: Value = self.post(on, profile, "status", what).await?;
        Ok(ack["received_at_ms"].as_u64())
    }

    /// The plan, unless it is still the one with the tag `known`.
    pub(crate) async fn program(
        &self,
        on: &Pairing,
        profile: Uuid,
        known: Option<&str>,
    ) -> Result<Pulled> {
        // both are UUIDs, which need no encoding
        let path = format!(
            "program?coordinator_instance_id={}&catalog_id={}",
            on.coordinator_instance_id, on.catalog_id
        );
        let mut sent = self.call(on, profile, Method::GET, &path);
        if let Some(known) = known {
            sent = sent.header(IF_NONE_MATCH, known);
        }
        let response = sent.send().await.map_err(unreachable)?;
        if response.status() == StatusCode::NOT_MODIFIED && known.is_some() {
            return Ok(Pulled::Unchanged);
        }
        let tag = response.headers().get(ETAG).and_then(|t| t.to_str().ok());
        let tag = tag.unwrap_or_default().to_owned();
        let issued: Issued = match data(response).await {
            // it is well, and has nothing for the rig
            Err(Trouble::Refused { status, message })
                if status == StatusCode::UNPROCESSABLE_ENTITY =>
            {
                return Ok(Pulled::None(message));
            }
            other => other?,
        };
        if issued.rig_id != on.rig_id
            || issued.catalog_id != on.catalog_id
            || issued.coordinator_instance_id != on.coordinator_instance_id
        {
            return Err(Trouble::Odd("the plan is another rig's".into()));
        }
        let issued = Box::new(issued);
        Ok(Pulled::New { issued, tag })
    }

    /// Asks for work under an id of the rig's. Asking again with the same
    /// one gets the same work.
    pub(crate) async fn work(
        &self,
        on: &Pairing,
        profile: Uuid,
        id: Uuid,
        configuration_id: &str,
    ) -> Result<Granted> {
        #[derive(Deserialize)]
        struct Answer {
            request_id: Uuid,
            state: String,
            workload: Option<Workload>,
            retry_after_seconds: Option<u64>,
        }
        #[derive(Deserialize)]
        struct Workload {
            allocation: Allocation,
        }
        #[derive(Deserialize)]
        struct Allocation {
            allocation_id: Uuid,
            snapshot: Issued,
        }
        let what = json!({
            "request_id": id,
            "configuration_id": configuration_id,
            "execution_mode": "native_imaging_v1",
        });
        let answer: Answer = self.post(on, profile, "workloads/request", what).await?;
        if answer.request_id != id {
            return Err(Trouble::Odd("it answered another request".into()));
        }
        match (answer.state.as_str(), answer.workload) {
            ("released", _) => Ok(Granted::Over),
            ("waiting", _) => Ok(Granted::Wait(answer.retry_after_seconds.unwrap_or(AGAIN))),
            ("issued", Some(work)) => {
                let issued = work.allocation.snapshot;
                if work.allocation.allocation_id != id
                    || issued.rig_id != on.rig_id
                    || issued.catalog_id != on.catalog_id
                    || issued.program.configuration.id != configuration_id
                {
                    return Err(Trouble::Odd("the work is for something else".into()));
                }
                Ok(Granted::Work(Box::new(issued)))
            }
            (state, _) => Err(Trouble::Odd(format!("the work is {state:?}"))),
        }
    }

    /// Says that the work begins, with this ledger.
    pub(crate) async fn start(
        &self,
        on: &Pairing,
        profile: Uuid,
        id: Uuid,
        ledger_id: Uuid,
    ) -> Result<()> {
        let what = json!({ "allocation_id": id, "ledger_id": ledger_id });
        let _: Value = self.post(on, profile, "allocation/start", what).await?;
        Ok(())
    }

    /// Gives work back once all of it was told, and the mount is parked.
    pub(crate) async fn release(
        &self,
        on: &Pairing,
        profile: Uuid,
        id: Uuid,
        ledger_id: Uuid,
        last_event: u64,
    ) -> Result<()> {
        let what = json!({
            "allocation_id": id,
            "ledger_id": ledger_id,
            "terminal_sequence": last_event,
            "operations_quiescent": true,
            "parked": true,
        });
        let _: Value = self.post(on, profile, "workloads/release", what).await?;
        Ok(())
    }

    /// Gives work back that did not end as planned. Only once the camera is
    /// idle, the mount stands still and nothing guides.
    pub(crate) async fn reconcile(&self, on: &Pairing, profile: Uuid, id: Uuid) -> Result<()> {
        let what = json!({ "camera_idle": true, "mount_stopped": true, "guider_stopped": true });
        let path = format!("workloads/{id}/reconcile");
        match self.post::<Value>(on, profile, &path, what).await {
            // the rig's work is another by now, or none
            Err(Trouble::Refused { status, .. }) if status == StatusCode::NOT_FOUND => Ok(()),
            other => other.map(|_| ()),
        }
    }

    /// Tells it a page of a ledger, in order: `checkin` takes the frames and
    /// `operations` what came before them.
    pub(crate) async fn tell(
        &self,
        on: &Pairing,
        profile: Uuid,
        path: &str,
        ledger_id: Uuid,
        events: Value,
    ) -> Result<Received> {
        let what = json!({ "ledger_id": ledger_id, "events": events });
        self.post(on, profile, path, what).await
    }

    pub(crate) async fn takes(&self, on: &Pairing, profile: Uuid) -> Result<Takes> {
        let sent = self.call(on, profile, Method::GET, "uploads");
        data(sent.send().await.map_err(unreachable)?).await
    }

    /// Sends a frame's file under `name`.
    pub(crate) async fn upload(
        &self,
        on: &Pairing,
        profile: Uuid,
        file: &Path,
        name: String,
        sha256: &str,
        rate: &crate::transfer::Rate,
    ) -> Result<Option<u64>> {
        let unread = |e: std::io::Error| Trouble::Own(format!("The frame cannot be read: {e}"));
        let opened = tokio::fs::File::open(file).await.map_err(unread)?;
        let bytes = opened.metadata().await.map_err(unread)?.len();
        // read as it goes, since a frame can be larger than what is free
        let pace = crate::transfer::Pacing::default();
        let body = reqwest::Body::wrap_stream(pace.stream(opened, bytes, rate));
        let part = multipart::Part::stream_with_length(body, bytes).file_name(name);
        let sent = self
            .call(on, profile, Method::POST, "images")
            .timeout(crate::transfer::Pacing::maximum(bytes, UPLOAD))
            .header("x-content-sha256", sha256)
            .multipart(multipart::Form::new().part("image", part));
        let exchange = async { data(sent.send().await.map_err(unreachable)?).await };
        let ack: Value = pace
            .during(UPLOAD, exchange)
            .await
            .ok_or_else(|| Trouble::Unreachable("Upload timed out".into()))??;
        Self::upload_confirmation(&ack, sha256, bytes)
    }

    /// Older servers may accept a frame without returning its digest or
    /// byte count. Such a reply can finish delivery but never retire a file.
    fn upload_confirmation(ack: &Value, sha256: &str, bytes: u64) -> Result<Option<u64>> {
        if ack.get("sha256").is_some_and(|hash| hash != sha256)
            || ack.get("bytes").is_some_and(|size| size != bytes)
        {
            return Err(Trouble::Odd(
                "The frame receipt does not match its file".into(),
            ));
        }
        Ok((ack.get("sha256").is_some() && ack.get("bytes").is_some()).then_some(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_needs_both_an_exact_digest_and_size() {
        use serde_json::json;
        let confirm = |v| Client::upload_confirmation(&v, "abc", 42);
        for ack in [json!({}), json!({"sha256":"abc"}), json!({"bytes":42})] {
            assert_eq!(confirm(ack).unwrap(), None);
        }
        assert!(confirm(json!({"sha256":"abc","bytes":43})).is_err());
        assert!(confirm(json!({"sha256":"def","bytes":42})).is_err());
        assert_eq!(
            confirm(json!({"sha256":"abc","bytes":42,"already_present":true})).unwrap(),
            Some(42)
        );
    }

    #[test]
    fn an_address_is_read_as_people_type_it() {
        for (typed, read) in [
            ("http://10.0.0.5:3000", "http://10.0.0.5:3000/"),
            (" 10.0.0.5:3000/ ", "http://10.0.0.5:3000/"),
            ("https://guard.example/psf/", "https://guard.example/psf"),
            ("https://guard.example/#/director", "https://guard.example/"),
        ] {
            assert_eq!(address(typed).unwrap().as_str(), read);
        }
        for typed in [
            "",
            "ftp://a",
            "http://",
            "http://me:secret@guard.example",
            "a b",
        ] {
            assert!(address(typed).is_err(), "{typed}");
        }
    }

    #[test]
    fn a_network_without_encryption_is_told_apart() {
        for own in [
            "http://localhost:3000",
            "http://127.0.0.1",
            "http://[::1]:3000",
            "https://a.example",
        ] {
            assert!(!in_the_open(own), "{own}");
        }
        for open in ["http://10.0.0.5:3000", "http://localhost.example"] {
            assert!(in_the_open(open), "{open}");
        }
    }

    #[test]
    fn a_code_is_checked_and_never_shown() {
        let good = format!("psfdpt_{}", "0a".repeat(32));
        let read = code(&format!(" {good}\n")).unwrap();
        assert_eq!(read.reveal(), good);
        assert_eq!(format!("{read:?}"), "Secret");
        for bad in [
            "",
            "psfdpt_12",
            &good.replace("psfdpt_", "psfg_"),
            &good.replace('a', "z"),
        ] {
            let why = code(bad).unwrap_err();
            assert!(bad.is_empty() || !why.contains(bad));
        }
    }
}
