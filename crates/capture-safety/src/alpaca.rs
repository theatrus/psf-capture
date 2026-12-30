//! Asks an Alpaca server whether it is safe, or how a roof stands, and tells
//! a roof to close.
//!
//! An answer has to be right in every part to count. Nothing here tries
//! again or waits: that is the watch's business, so no hidden retry outlasts
//! a safe reading. Redirects are not followed, and a device that others use
//! too is never disconnected.

use capture_types::{RoofState, SafetyKind, SafetyReading, SafetySource, SafetyTest};
use reqwest::{Method, StatusCode, Url, redirect};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::Value;
use std::time::{Duration, Instant};

/// Far more than an answer has, in bytes.
const LARGEST: usize = 64 * 1024;
/// How long one connection is used, since a device behind a proxy may have
/// moved.
const LASTS: Duration = Duration::from_secs(1800);
/// The interface versions it knows.
const VERSIONS: std::ops::RangeInclusive<i64> = 1..=3;
/// Alpaca's numbers for errors that mean something here.
const NOT_IMPLEMENTED: i64 = 0x400;
const NOT_CONNECTED: i64 = 0x407;

/// What one request came to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Answer {
    Reading(SafetyReading),
    /// Another try may help, no sooner than `after` if the server said so.
    Failed {
        why: String,
        after: Option<Duration>,
    },
    /// Another try does not help.
    Fault(String),
}

fn failed(why: impl Into<String>) -> Answer {
    Answer::Failed {
        why: why.into(),
        after: None,
    }
}

fn fault(why: impl Into<String>) -> Answer {
    Answer::Fault(why.into())
}

/// The server answers, but not its device.
fn away() -> Answer {
    failed("Its server is not connected to it")
}

/// The address of an Alpaca server, from what a person typed.
pub(crate) fn address(typed: &str) -> Result<Url, String> {
    let typed = typed.trim();
    let none = || format!("{typed:?} is not an address. One looks like http://192.168.1.30:11111");
    let full = match typed.contains("://") {
        true => typed.to_owned(),
        false => format!("http://{typed}"),
    };
    let mut url = Url::parse(&full).map_err(|_| none())?;
    let plain = url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    if typed.is_empty() || !matches!(url.scheme(), "http" | "https") || !url.has_host() || !plain {
        return Err(none());
    }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    Ok(url)
}

/// An answer's fields in the order they came, as one that comes twice says
/// two things.
struct Fields(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Each;
        impl<'de> Visitor<'de> for Each {
            type Value = Fields;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields, A::Error> {
                let mut fields = Vec::new();
                while let Some(field) = map.next_entry()? {
                    fields.push(field);
                }
                Ok(Fields(fields))
            }
        }
        from.deserialize_map(Each)
    }
}

/// The value in an answer to the request numbered `asked`.
fn value(body: &[u8], asked: u32) -> Result<Value, Answer> {
    let Fields(fields) = serde_json::from_slice(body)
        .map_err(|_| fault("Its answer is not one of an Alpaca server"))?;
    for (i, (name, _)) in fields.iter().enumerate() {
        if fields[..i]
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case(name))
        {
            return Err(fault(format!("Its answer has {name} twice")));
        }
    }
    let field = |name: &str| fields.iter().find(|(n, _)| n == name).map(|(_, v)| v);
    let is_number = |v: Option<&Value>| v.is_some_and(|v| v.as_u64().is_some());
    let answers = field("ClientTransactionID").and_then(Value::as_u64) == Some(asked.into());
    if !answers || !is_number(field("ServerTransactionID")) {
        return Err(fault("Its answer is to another question"));
    }
    // ASCOM's own library takes a missing error for none, and so do some
    // observatories' servers
    let number = match field("ErrorNumber") {
        None => 0,
        Some(number) => number
            .as_i64()
            .ok_or_else(|| fault("Its answer has an odd error number"))?,
    };
    let message = match field("ErrorMessage") {
        None => "",
        Some(message) => message
            .as_str()
            .ok_or_else(|| fault("Its answer has an odd error message"))?,
    };
    match number {
        0 if message.is_empty() => Ok(field("Value").cloned().unwrap_or_default()),
        0 => Err(fault("Its answer has an error without a number")),
        NOT_CONNECTED => Err(away()),
        NOT_IMPLEMENTED => Err(fault("Its server cannot say that")),
        // the message is not passed on, as it may hold an address or more
        _ => Err(fault(format!("Its server has error {number:#x}"))),
    }
}

fn boolean(value: &Value) -> Result<bool, Answer> {
    let odd = || fault("Its answer is neither true nor false");
    value.as_bool().ok_or_else(odd)
}

/// The Alpaca device of one source.
pub(crate) struct Alpaca {
    source: SafetySource,
    /// None if the address is none.
    base: Option<Url>,
    http: Option<(reqwest::Client, Instant)>,
    client_id: u32,
    asked: u32,
    /// Its version is known and it was connected.
    ready: bool,
    /// When the last request was sent.
    pub(crate) sent: Instant,
}

fn problem(answer: Answer) -> String {
    match answer {
        Answer::Failed { why, .. } | Answer::Fault(why) => why,
        Answer::Reading(_) => "Unexpected reply".into(),
    }
}

impl Alpaca {
    pub(crate) fn new(source: SafetySource) -> Self {
        Self {
            base: address(&source.address).ok(),
            source,
            http: None,
            // any but 0, and the same for one daemon
            client_id: std::process::id().max(1),
            asked: 0,
            ready: false,
            sent: Instant::now(),
        }
    }

    pub(crate) async fn ask(&mut self) -> Answer {
        match self.read().await {
            Ok(reading) => Answer::Reading(reading),
            Err(miss) => {
                self.ready &= miss != away();
                miss
            }
        }
    }

    /// Asks once, for a person who tries it out.
    pub(crate) async fn test(source: SafetySource) -> SafetyTest {
        let mut alpaca = Self::new(source);
        let began = Instant::now();
        let mut answer = alpaca.ask().await;
        if matches!(answer, Answer::Reading(_))
            && alpaca.source.closes
            && let Err(miss) = alpaca.can_close().await
        {
            answer = miss;
        }
        let took = began.elapsed().as_millis();
        let (reading, problem) = match answer {
            Answer::Reading(reading) => (Some(reading), None),
            Answer::Failed { why, .. } | Answer::Fault(why) => (None, Some(why)),
        };
        SafetyTest {
            reading,
            problem,
            milliseconds: u32::try_from(took).unwrap_or(u32::MAX),
        }
    }

    async fn read(&mut self) -> Result<SafetyReading, Answer> {
        if !self.ready {
            self.prepare().await?;
            self.ready = true;
        }
        match self.source.kind {
            SafetyKind::Limit => {
                let limit = self.source.limit.ok_or_else(|| fault("Missing limit"))?;
                let sensor = limit
                    .metric
                    .sensor()
                    .ok_or_else(|| fault("Local measurement required"))?;
                // Ask for age first. If the observation changes between the
                // two requests we use the older, more conservative age.
                let began = Instant::now();
                let age = self
                    .request(
                        Method::GET,
                        "timesincelastupdate",
                        &[("SensorName", sensor)],
                    )
                    .await?
                    .as_f64()
                    .filter(|v| v.is_finite() && *v >= 0.)
                    .ok_or_else(|| fault("Missing weather observation time"))?;
                let value = self
                    .get(&sensor.to_ascii_lowercase())
                    .await?
                    .as_f64()
                    .filter(|v| limit.metric.valid(*v))
                    .ok_or_else(|| fault("Invalid weather reading"))?;
                self.sent = began;
                Ok(crate::limits::reading(
                    limit,
                    value,
                    age + began.elapsed().as_secs_f64(),
                    self.source.timing().max_age_seconds,
                ))
            }
            SafetyKind::Monitor => Ok(SafetyReading {
                sample: None,
                safe: boolean(&self.get("issafe").await?)?,
                roof: None,
            }),
            SafetyKind::Roof => {
                let roof = match self.get("shutterstatus").await?.as_i64() {
                    Some(0) => RoofState::Open,
                    Some(1) => RoofState::Closed,
                    Some(2) => RoofState::Opening,
                    Some(3) => RoofState::Closing,
                    Some(4) => RoofState::Error,
                    _ => return Err(fault("Its answer is no state of a roof")),
                };
                Ok(SafetyReading {
                    sample: None,
                    safe: roof == RoofState::Open,
                    roof: Some(roof),
                })
            }
        }
    }

    async fn can_close(&mut self) -> Result<(), Answer> {
        match boolean(&self.get("cansetshutter").await?)? {
            true => Ok(()),
            false => Err(fault("Its server cannot close it")),
        }
    }

    async fn flag(&mut self, name: &str) -> Result<bool, String> {
        let value = self.get(name).await.map_err(problem)?;
        boolean(&value).map_err(problem)
    }

    /// Read integrated following and motion separately. Roll-off roofs and
    /// standalone domes need only answer CanSlave.
    pub(super) async fn following(&mut self) -> Result<Option<(bool, bool)>, String> {
        if !self.source.follows || self.source.kind != SafetyKind::Roof {
            return Err("Dome following is off".into());
        }
        if !self.ready {
            self.prepare().await.map_err(problem)?;
            self.ready = true;
        }
        if !self.flag("connected").await? {
            return Err("Check dome connection".into());
        }
        if !self.flag("canslave").await? {
            return Ok(None);
        }
        Ok(Some((
            self.flag("slaved").await?,
            self.flag("slewing").await?,
        )))
    }

    pub(super) async fn follow(&mut self, on: bool, limit: Duration) -> Result<(), String> {
        if !self.source.follows || self.source.kind != SafetyKind::Roof {
            return Err("Dome following is off".into());
        }
        let value = if on { "true" } else { "false" };
        self.request_within(Method::PUT, "slaved", &[("Slaved", value)], limit)
            .await
            .map(|_| ())
            .map_err(problem)
    }

    pub(crate) async fn can_open(&mut self) -> Result<(), String> {
        if !self.source.opens || !self.source.closes {
            return Err("Opening is off".into());
        }
        self.can_close().await.map_err(problem)?;
        if self.source.follows && self.following().await?.is_some_and(|(on, _)| on) {
            return Err("Stop dome following first".into());
        }
        if self.flag("slewing").await? {
            return Err("Wait for the dome to stop".into());
        }
        Ok(())
    }

    pub(crate) async fn open_shutter(&mut self, limit: Duration) -> Result<(), Answer> {
        self.put("openshutter", limit).await
    }

    /// Tells a roof to close. That it was told is all this says, and not
    /// even that is sure if no answer comes: it has to be looked at.
    pub(crate) async fn close_shutter(&mut self, limit: Duration) -> Result<(), String> {
        if !self.source.closes {
            return Err("Nobody said that it may be closed".into());
        }
        if let Err(Answer::Fault(why) | Answer::Failed { why, .. }) = self.can_close().await {
            return Err(why);
        }
        match self.put("closeshutter", limit).await {
            Err(Answer::Fault(why)) => Err(why),
            _ => Ok(()),
        }
    }

    /// Tells it to stop where it is.
    pub(crate) async fn halt_shutter(&mut self, limit: Duration) -> Result<(), String> {
        match self.put("abortslew", limit).await {
            Ok(()) | Err(Answer::Reading(_)) => Ok(()),
            Err(Answer::Fault(why) | Answer::Failed { why, .. }) => Err(why),
        }
    }

    async fn put(&mut self, member: &str, limit: Duration) -> Result<(), Answer> {
        let sent = self.request_within(Method::PUT, member, &[], limit);
        sent.await.map(|_| ())
    }

    /// Sees that it is a device it knows, and that it is connected.
    async fn prepare(&mut self) -> Result<(), Answer> {
        let version = self.get("interfaceversion").await?.as_i64();
        if !version.is_some_and(|v| VERSIONS.contains(&v)) {
            return Err(fault("Its version is not one this daemon knows"));
        }
        if boolean(&self.get("connected").await?)? {
            return Ok(());
        }
        if !self.source.connect {
            return Err(away());
        }
        self.request(Method::PUT, "connected", &[("Connected", "true")])
            .await?;
        match boolean(&self.get("connected").await?)? {
            true => Ok(()),
            false => Err(away()),
        }
    }

    async fn get(&mut self, member: &str) -> Result<Value, Answer> {
        self.request(Method::GET, member, &[]).await
    }

    fn client(&mut self) -> Result<reqwest::Client, Answer> {
        if let Some((client, since)) = &self.http
            && since.elapsed() < LASTS
        {
            return Ok(client.clone());
        }
        let idle = 2.0 * self.source.timing().poll_seconds;
        let client = reqwest::Client::builder()
            .user_agent(concat!("PSF-Capture/", env!("CARGO_PKG_VERSION")))
            .redirect(redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .pool_max_idle_per_host(1)
            .pool_idle_timeout(Duration::from_secs_f64(idle.clamp(1.0, 1800.0)))
            .build()
            .map_err(|e| fault(format!("Nothing can be asked from here: {e}")))?;
        self.http = Some((client.clone(), Instant::now()));
        Ok(client)
    }

    async fn request(
        &mut self,
        method: Method,
        member: &str,
        form: &[(&str, &str)],
    ) -> Result<Value, Answer> {
        let limit = Duration::from_secs_f64(self.source.timing().timeout_seconds);
        self.request_within(method, member, form, limit).await
    }

    /// Sends one request, and gives it up after its time, which ends its
    /// connection too: no answer comes later on, and no two overlap.
    async fn request_within(
        &mut self,
        method: Method,
        member: &str,
        form: &[(&str, &str)],
        limit: Duration,
    ) -> Result<Value, Answer> {
        let client = self.client()?;
        let mut url = self
            .base
            .clone()
            .ok_or_else(|| fault("It has no address"))?;
        let device = match self.source.kind {
            SafetyKind::Monitor => "safetymonitor",
            SafetyKind::Limit => "observingconditions",
            SafetyKind::Roof => "dome",
        };
        let number = self.source.device.to_string();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty();
            path.extend(["api", "v1", device, &number, member]);
        }
        self.asked = self.asked.checked_add(1).unwrap_or(1);
        let asked = self.asked;
        let ids = [
            ("ClientID", self.client_id.to_string()),
            ("ClientTransactionID", asked.to_string()),
        ];
        let request = match method {
            Method::GET => {
                url.query_pairs_mut().extend_pairs(&ids).extend_pairs(form);
                client.get(url)
            }
            _ => {
                let mut body = url::form(&ids);
                form.iter().for_each(|pair| url::add(&mut body, *pair));
                client
                    .request(method, url)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(body)
            }
        };
        let request = request
            .header("accept", "application/json")
            .header("cache-control", "no-cache, no-store");
        self.sent = Instant::now();
        match tokio::time::timeout(limit, answer(request)).await {
            Ok(body) => value(&body?, asked),
            Err(_) => Err(failed("It did not answer in time")),
        }
    }
}

/// The two Alpaca forms there are, whose names and values need no more than
/// this.
mod url {
    pub(super) fn add(form: &mut String, (name, value): (&str, &str)) {
        if !form.is_empty() {
            form.push('&');
        }
        form.push_str(name);
        form.push('=');
        form.push_str(value);
    }

    pub(super) fn form(pairs: &[(&str, String)]) -> String {
        let mut form = String::new();
        pairs.iter().for_each(|(n, v)| add(&mut form, (n, v)));
        form
    }
}

async fn answer(request: reqwest::RequestBuilder) -> Result<Vec<u8>, Answer> {
    let mut response = request.send().await.map_err(|e| trouble(&e))?;
    let status = response.status();
    if status != StatusCode::OK {
        let busy = matches!(status.as_u16(), 429 | 503);
        let after = response.headers().get("retry-after").filter(|_| busy);
        let after = after.and_then(|after| after.to_str().ok()?.trim().parse().ok());
        let why = format!("Its server answered {status}");
        return Err(match status.as_u16() {
            408 | 429 | 500 | 502 | 503 | 504 => Answer::Failed {
                why,
                after: after.map(Duration::from_secs),
            },
            _ => fault(why),
        });
    }
    let mut body = Vec::new();
    while let Some(part) = response.chunk().await.map_err(|e| trouble(&e))? {
        if body.len() + part.len() > LARGEST {
            return Err(fault("Its answer is far too long"));
        }
        body.extend_from_slice(&part);
    }
    Ok(body)
}

/// What went wrong on the way.
fn trouble(e: &reqwest::Error) -> Answer {
    let mut cause: Option<&dyn std::error::Error> = Some(e);
    while let Some(now) = cause {
        // a server that is not who it says it is
        if now.to_string().contains("certificate") {
            return fault("Its server's certificate is not right");
        }
        cause = now.source();
    }
    failed(match e.is_connect() {
        true => "Its server cannot be reached",
        false => "Its server broke off",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(body: &str) -> Result<Value, Answer> {
        value(body.as_bytes(), 7)
    }

    #[test]
    fn an_answer_is_right_in_every_part() {
        let whole = r#"{"Value":true,"ClientTransactionID":7,"ServerTransactionID":3,"ErrorNumber":0,"ErrorMessage":""}"#;
        assert_eq!(read(whole), Ok(Value::Bool(true)));
        // as Starfront's server answers
        let short = r#"{"Value":false,"ClientTransactionID":7,"ServerTransactionID":3}"#;
        assert_eq!(read(short), Ok(Value::Bool(false)));
        let faults = [
            "",
            "true",
            "[]",
            "<html>",
            r#"{"Value":true}"#,
            r#"{"Value":true,"ClientTransactionID":8,"ServerTransactionID":3}"#,
            r#"{"Value":true,"ClientTransactionID":7,"ServerTransactionID":"3"}"#,
            r#"{"Value":false,"Value":true,"ClientTransactionID":7,"ServerTransactionID":3}"#,
            r#"{"value":false,"Value":true,"ClientTransactionID":7,"ServerTransactionID":3}"#,
            r#"{"Value":true,"ClientTransactionID":7,"ServerTransactionID":3,"ErrorNumber":null}"#,
            r#"{"Value":true,"ClientTransactionID":7,"ServerTransactionID":3,"ErrorNumber":1280}"#,
            r#"{"Value":true,"ClientTransactionID":7,"ServerTransactionID":3,"ErrorMessage":"no"}"#,
        ];
        for body in faults {
            assert!(matches!(read(body), Err(Answer::Fault(_))), "{body}");
        }
        assert!(matches!(
            value(b"{\"Value\":\"\xff\"}", 7),
            Err(Answer::Fault(_))
        ));
        let away = r#"{"Value":true,"ClientTransactionID":7,"ServerTransactionID":3,"ErrorNumber":1031,"ErrorMessage":"x"}"#;
        assert!(matches!(read(away), Err(Answer::Failed { .. })));
        // only true is true
        for odd in ["null", "1", "\"true\""] {
            assert!(boolean(&serde_json::from_str(odd).unwrap()).is_err());
        }
    }

    #[test]
    fn addresses() {
        let good = |typed: &str| address(typed).unwrap().to_string();
        assert_eq!(good(" 192.168.1.30:11111 "), "http://192.168.1.30:11111/");
        assert_eq!(
            good("https://a.example/alpaca/"),
            "https://a.example/alpaca"
        );
        for bad in [
            "",
            "ftp://a",
            "http://me:secret@a",
            "http://a?x=1",
            "http://",
        ] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }
}
