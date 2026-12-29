//! Bounded replies and a single send per command. See the
//! [Alpaca API](https://ascom-standards.org/AlpacaDeveloper/ASCOMAlpacaAPIReference.html).
use capture_device::DeviceError;
use capture_types::AlpacaAddress;
use reqwest::blocking::{Client, Response};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io::Read;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

static NEXT: AtomicU32 = AtomicU32::new(1);

pub(crate) struct Api {
    base: String,
    client: Option<Client>,
    asynchronous: u32,
    connected_here: bool,
    connecting: Option<Instant>,
}

fn lost(why: impl std::fmt::Display) -> DeviceError {
    DeviceError::Lost(format!("Alpaca: {why}"))
}

pub(crate) fn uncertain(why: impl std::fmt::Display) -> DeviceError {
    DeviceError::Uncertain(format!("Check Alpaca device state. {why}"))
}

pub(crate) fn client() -> Result<Client, DeviceError> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(lost)
}

pub(crate) fn ids() -> [(String, String); 2] {
    [
        ("ClientID".into(), std::process::id().max(1).to_string()),
        (
            "ClientTransactionID".into(),
            NEXT.fetch_add(1, Ordering::Relaxed).max(1).to_string(),
        ),
    ]
}

pub(crate) fn decode(response: Response, limit: usize) -> Result<Value, DeviceError> {
    if response.status() != reqwest::StatusCode::OK {
        return Err(lost(response.status()));
    }
    let mut data = Vec::new();
    response
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(lost)?;
    if data.len() > limit {
        return Err(lost("Reply too large"));
    }
    let mut json: Value = serde_json::from_slice(&data).map_err(lost)?;
    let object = json
        .as_object_mut()
        .ok_or_else(|| lost("Expected an object"))?;
    let number = match object.get("ErrorNumber") {
        None => 0,
        Some(n) => n.as_i64().ok_or_else(|| lost("Bad error number"))?,
    };
    if number == 0x400 {
        return Err(DeviceError::Rejected(
            "Alpaca property not implemented".into(),
        ));
    }
    if number != 0 {
        let message = object
            .get("ErrorMessage")
            .and_then(Value::as_str)
            .unwrap_or("Device error");
        return Err(DeviceError::Failed(format!(
            "Alpaca {number}: {}",
            message.chars().take(400).collect::<String>()
        )));
    }
    Ok(object.remove("Value").unwrap_or(Value::Null))
}

impl Api {
    pub(crate) fn new(
        address: &AlpacaAddress,
        kind: &'static str,
        asynchronous: u32,
    ) -> Result<Self, DeviceError> {
        address.check().map_err(DeviceError::Rejected)?;
        Ok(Self {
            base: format!(
                "http://{}/api/v1/{kind}/{}",
                address.address, address.number
            ),
            client: None,
            asynchronous,
            connected_here: false,
            connecting: None,
        })
    }
    fn client(&mut self) -> Result<&Client, DeviceError> {
        if self.client.is_none() {
            self.client = Some(client()?)
        }
        Ok(self.client.as_ref().unwrap())
    }
    pub(crate) fn get<T: DeserializeOwned>(&mut self, method: &str) -> Result<T, DeviceError> {
        self.read(method, &[])
    }
    fn read<T: DeserializeOwned>(
        &mut self,
        method: &str,
        args: &[(&str, u16)],
    ) -> Result<T, DeviceError> {
        let url = format!("{}/{method}", self.base);
        let reply = self
            .client()?
            .get(url)
            .query(&ids())
            .query(args)
            .send()
            .map_err(lost)?;
        serde_json::from_value(decode(reply, 256 * 1024)?)
            .map_err(|e| lost(format!("{method}: {e}")))
    }
    pub(crate) fn put(
        &mut self,
        method: &str,
        pairs: &[(&str, String)],
    ) -> Result<(), DeviceError> {
        let url = format!("{}/{method}", self.base);
        let mut body = ids().to_vec();
        body.extend(pairs.iter().map(|(k, v)| (k.to_string(), v.clone())));
        let response = self
            .client()?
            .put(url)
            .form(&body)
            .send()
            .map_err(uncertain)?;
        match decode(response, 64 * 1024) {
            Ok(_) => Ok(()),
            Err(e @ (DeviceError::Failed(_) | DeviceError::Rejected(_))) => Err(e),
            Err(e) => Err(uncertain(e)),
        }
    }
    /// Read back the state before any new connect. The asynchronous
    /// form first appeared in a different version of each interface.
    pub(crate) fn connect(&mut self) -> Result<(), DeviceError> {
        if self.get::<bool>("connected")? {
            self.connecting = None;
            return Ok(());
        }
        let modern = self.get::<u32>("interfaceversion")? >= self.asynchronous;
        if let Some(at) = self.connecting {
            if modern && self.get::<bool>("connecting")? {
                return Err(lost(if at.elapsed() > Duration::from_secs(60) {
                    "Connection timed out"
                } else {
                    "Connecting"
                }));
            }
            self.connecting = None;
            return Err(lost("Connection did not complete"));
        }
        self.connecting = Some(Instant::now());
        if modern {
            self.put("connect", &[])?;
        } else {
            self.put("connected", &[("Connected", "true".into())])?;
        }
        self.connected_here = true;
        if modern && self.get::<bool>("connecting")? {
            return Err(lost("Connecting"));
        }
        if !self.get::<bool>("connected")? {
            return Err(lost("Waiting for connection"));
        }
        self.connecting = None;
        Ok(())
    }

    pub(crate) fn close(&mut self) {
        if self.connected_here
            && let Ok(version) = self.get::<u32>("interfaceversion")
        {
            if version >= self.asynchronous {
                let _ = self.put("disconnect", &[]);
            } else {
                let _ = self.put("connected", &[("Connected", "false".into())]);
            }
        }
        self.connected_here = false;
    }
}

impl capture_driver_ascom::SwitchConnection for Api {
    fn channel<T: DeserializeOwned>(&mut self, key: &str, id: u16) -> Result<T, DeviceError> {
        self.read(key, &[("Id", id)])
    }
}

impl capture_driver_ascom::Connection for Api {
    fn backend(&self) -> capture_types::Backend {
        capture_types::Backend::Alpaca
    }
    fn get<T: DeserializeOwned>(&mut self, key: &str) -> Result<T, DeviceError> {
        self.get(key)
    }
    fn put(&mut self, key: &str, args: &[(&str, String)]) -> Result<(), DeviceError> {
        self.put(key, args)
    }
    fn connect(&mut self) -> Result<(), DeviceError> {
        self.connect()
    }
    fn close(&mut self) {
        self.close()
    }
    fn image(
        &mut self,
        width: usize,
        height: usize,
        stop: &capture_device::Interrupt,
    ) -> Result<std::sync::Arc<[u16]>, DeviceError> {
        let url = format!("{}/imagearray", self.base);
        let response = self
            .client()?
            .get(url)
            .query(&ids())
            .header(reqwest::header::ACCEPT, "application/imagebytes")
            .timeout(Duration::from_secs(60))
            .send()
            .map_err(lost)?;
        let binary = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| {
                s.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("application/imagebytes")
            });
        if !binary || !response.status().is_success() {
            return Err(DeviceError::Failed(format!(
                "Alpaca camera requires ImageBytes ({})",
                response.status()
            )));
        }
        crate::imagebytes::read(response, width, height, stop)
    }
}
