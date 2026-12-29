//! An owner writes to one TCP connection. Its reader owns the XML parser,
//! including across timeouts in the command loop. No motion is replayed.
use super::{
    Result,
    wire::{self, Message, Parser, Vector},
};
use capture_device::{DeviceError, Interrupt};
use capture_types::{DeviceClass, DriverChoice, FoundDriver};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufReader, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, RecvTimeoutError},
};
use std::time::{Duration, Instant};

pub const TICK: Duration = Duration::from_millis(50);
const REPLY: Duration = Duration::from_secs(5);
pub fn lost(e: impl std::fmt::Display) -> DeviceError {
    DeviceError::Lost(format!("INDI: {e}"))
}
pub fn uncertain(e: impl std::fmt::Display) -> DeviceError {
    DeviceError::Uncertain(format!("Check INDI device state. {e}"))
}
pub fn failed(e: impl std::fmt::Display) -> DeviceError {
    DeviceError::Failed(format!("INDI: {e}"))
}

struct Socket {
    outgoing: TcpStream,
    incoming: Receiver<io::Result<Message>>,
    armed: Arc<AtomicBool>,
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = self.outgoing.shutdown(Shutdown::Both);
    }
}

impl Socket {
    fn open(address: &str, device: Option<String>) -> Result<Self> {
        capture_types::check_indi_address(address).map_err(DeviceError::Rejected)?;
        let mut opened = Err(lost("Check address"));
        for endpoint in address.to_socket_addrs().map_err(lost)?.take(4) {
            opened = TcpStream::connect_timeout(&endpoint, Duration::from_secs(2)).map_err(lost);
            if opened.is_ok() {
                break;
            }
        }
        let outgoing = opened?;
        outgoing
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(lost)?;
        outgoing.set_nodelay(true).map_err(lost)?;
        let input = outgoing.try_clone().map_err(lost)?;
        let (tx, incoming) = mpsc::sync_channel(64);
        let armed = Arc::new(AtomicBool::new(false));
        let active = armed.clone();
        std::thread::Builder::new()
            .name("INDI reader".into())
            .spawn(move || {
                let mut reader = Parser::new(BufReader::with_capacity(64 * 1024, input));
                loop {
                    let event = reader.next(device.as_deref(), &active);
                    let done = event.is_err();
                    if tx.send(event).is_err() || done {
                        break;
                    }
                }
            })
            .map_err(lost)?;
        Ok(Self {
            outgoing,
            incoming,
            armed,
        })
    }

    fn send(&mut self, data: &str) -> io::Result<()> {
        self.outgoing.write_all(data.as_bytes())
    }
    fn next(&mut self, within: Duration) -> Result<Option<Message>> {
        match self.incoming.recv_timeout(within) {
            Ok(result) => result.map(Some).map_err(lost),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(lost("Server disconnected")),
        }
    }
}

/// A discovery reads definitions, including DRIVER_INTERFACE bitmasks,
/// without switching on the connection or requesting any image.
pub fn discover(address: &str) -> Result<Vec<FoundDriver>> {
    let mut socket = Socket::open(address, None)?;
    socket.send(&wire::properties(None, None)).map_err(lost)?;
    let until = Instant::now() + Duration::from_millis(1600);
    let mut found = BTreeMap::<String, u32>::new();
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        let Some(msg) = socket.next(left)? else {
            break;
        };
        match msg {
            Message::Delete { device, name } if name.is_empty() => {
                found.remove(&device);
            }
            Message::Vector { property: v, .. } => {
                let mask = match v.name.as_str() {
                    "DRIVER_INFO" => v
                        .value("DRIVER_INTERFACE")
                        .and_then(|n| n.parse::<u32>().ok())
                        .unwrap_or(0),
                    "CCD_EXPOSURE" => 2,
                    "EQUATORIAL_EOD_COORD" => 1,
                    "FILTER_SLOT" => 16,
                    "ABS_FOCUS_POSITION" => 8,
                    _ => continue,
                };
                if found.len() >= 256 && !found.contains_key(&v.device) {
                    continue;
                }
                *found.entry(v.device).or_default() |= mask;
            }
            _ => {}
        }
    }
    let mut devices = Vec::new();
    for (name, mask) in found {
        let driver = DriverChoice::Indi {
            address: address.to_owned(),
            device: name.clone(),
        };
        if driver.check().is_err() {
            continue;
        }
        for (bit, class) in [
            (1, DeviceClass::Mount),
            (2, DeviceClass::Camera),
            (8, DeviceClass::Focuser),
            (16, DeviceClass::FilterWheel),
        ] {
            if mask & bit != 0 {
                devices.push(FoundDriver {
                    name: name.clone(),
                    class,
                    driver: driver.clone(),
                });
            }
        }
    }
    Ok(devices)
}

pub struct Link {
    socket: Socket,
    device: String,
    props: BTreeMap<String, Vector>,
    pub revision: u64,
    last: Instant,
    pub image: Option<Vec<u8>>,
    pub target_c: Option<i32>,
    pub temperature_at_ms: Option<u64>,
    notice: Option<String>,
    connected: bool,
    // Names whose write was acknowledged by a newer value, not a stale
    // definition. Most drivers update only the changed members.
    changed: BTreeSet<String>,
}

impl Link {
    pub fn open(address: &str, device: &str, required: &[&str]) -> Result<Self> {
        let mut link = Self {
            socket: Socket::open(address, Some(device.to_string()))?,
            device: device.into(),
            props: BTreeMap::new(),
            revision: 0,
            last: Instant::now(),
            image: None,
            target_c: None,
            temperature_at_ms: None,
            notice: None,
            connected: false,
            changed: BTreeSet::new(),
        };
        link.query(None)?;
        let until = Instant::now() + REPLY;
        while !link.has("CONNECTION") || link.prop("CONNECTION")?.busy() {
            if Instant::now() >= until {
                return Err(lost(format!("No connection response from {device}")));
            }
            link.pump(TICK)?;
        }
        let opening = !link.on("CONNECTION", "CONNECT");
        if opening {
            link.switch("CONNECTION", "CONNECT")?;
            if !link.on("CONNECTION", "CONNECT") {
                return Err(lost(format!("Cannot connect {device}")));
            }
        }
        let until = Instant::now() + REPLY;
        while required.iter().any(|name| !link.has(name)) {
            if Instant::now() >= until {
                let name = required.iter().find(|n| !link.has(n)).unwrap();
                return Err(lost(format!("{device} needs {name}")));
            }
            link.pump(TICK)?;
        }
        // Some mounts define coordinates at (0,0) before their first
        // telemetry tick. Allow the driver to publish its initial position.
        if opening && required.contains(&"EQUATORIAL_EOD_COORD") {
            let until = Instant::now() + Duration::from_secs(2);
            while !link.changed.contains("EQUATORIAL_EOD_COORD") && Instant::now() < until {
                link.pump(TICK)?;
            }
        }
        // Collect the optional definitions that follow the mandatory ones.
        // A busy telemetry stream must not postpone readiness forever.
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until && link.pump(Duration::from_millis(90))? {}
        link.connected = true;
        link.refresh()?;
        Ok(link)
    }

    /// A fresh sample is essential for park confirmation and for stopping
    /// a mount after a driver or daemon restart. Busy is a valid answer.
    pub fn sample(&mut self, names: &[&str]) -> Result<()> {
        let rev = self.revision;
        for &name in names {
            self.query(Some(name))?;
        }
        let until = Instant::now() + Duration::from_secs(3);
        for &name in names {
            while self.prop(name).map_err(lost)?.revision <= rev {
                if Instant::now() >= until {
                    return Err(lost(format!("No fresh {name}")));
                }
                self.pump(TICK)?;
            }
        }
        Ok(())
    }

    fn query(&mut self, name: Option<&str>) -> Result<()> {
        self.socket
            .send(&wire::properties(Some(&self.device), name))
            .map_err(lost)
    }

    pub fn pump(&mut self, within: Duration) -> Result<bool> {
        let Some(msg) = self.socket.next(within)? else {
            return Ok(false);
        };
        self.last = Instant::now();
        self.revision += 1;
        match msg {
            Message::Delete { device, name } => {
                if name.is_empty() || name == "CONNECTION" {
                    return Err(lost(format!("{device} removed")));
                }
                self.props.remove(&name);
            }
            Message::Notice(s) => self.notice = Some(s),
            Message::Image { device, bytes } if device == self.device => self.image = Some(bytes),
            Message::Vector {
                definition,
                mut property,
            } => {
                property.revision = self.revision;
                let key = property.name.clone();
                if key == "CCD_TEMPERATURE" && property.number("CCD_TEMPERATURE_VALUE").is_some() {
                    self.temperature_at_ms = Some(property.received_ms);
                }
                if key == "CCD_COOLER" && property.value("COOLER_OFF") == Some("On") {
                    self.target_c = None;
                }
                if definition {
                    if self.props.len() >= 512 && !self.props.contains_key(&key) {
                        return Err(lost("Too many INDI properties"));
                    }
                    self.props.insert(key, property);
                } else if let Some(old) = self.props.get_mut(&key)
                    && old.kind == property.kind
                {
                    old.merge(property);
                    self.changed.insert(key);
                }
            }
            _ => {}
        }
        if self.connected && (!self.on("CONNECTION", "CONNECT") || self.prop("CONNECTION")?.alert())
        {
            return Err(lost("Device disconnected"));
        }
        Ok(true)
    }

    pub fn refresh(&mut self) -> Result<()> {
        for _ in 0..1024 {
            if !self.pump(Duration::ZERO)? {
                if self.last.elapsed() > Duration::from_secs(5) {
                    let rev = self.revision;
                    self.query(Some("CONNECTION"))?;
                    self.wait_for("CONNECTION", rev, Duration::from_secs(3), None, false)?;
                }
                if !self.on("CONNECTION", "CONNECT") || self.prop("CONNECTION")?.alert() {
                    return Err(lost("Device disconnected"));
                }
                return Ok(());
            }
        }
        Err(lost("Too many pending messages"))
    }

    /// Drivers can stop sending temperature updates at equilibrium.
    /// A readback refreshes the sample without changing the set point.
    pub fn sample_temperature(&mut self) -> Result<()> {
        if self
            .temperature_at_ms
            .is_some_and(|ms| capture_device::frame::now_ms().abs_diff(ms) > 7000)
            && self.has("CCD_TEMPERATURE")
        {
            let rev = self.revision;
            self.query(Some("CCD_TEMPERATURE"))?;
            let until = Instant::now() + Duration::from_secs(2);
            while self.prop("CCD_TEMPERATURE")?.revision <= rev {
                if Instant::now() >= until {
                    self.temperature_at_ms = None;
                    break;
                }
                self.pump(TICK)?;
            }
        }
        Ok(())
    }
    pub fn has(&self, name: &str) -> bool {
        self.props.contains_key(name)
    }
    pub fn prop(&self, name: &str) -> Result<&Vector> {
        self.props
            .get(name)
            .ok_or_else(|| DeviceError::Rejected(format!("INDI device has no {name}")))
    }
    pub fn writable(&self, name: &str, member: &str) -> bool {
        self.prop(name)
            .is_ok_and(|v| v.writable() && v.get(member).is_some())
    }
    pub fn on(&self, name: &str, member: &str) -> bool {
        self.prop(name).is_ok_and(|p| p.value(member) == Some("On"))
    }
    pub fn number(&self, name: &str, member: &str) -> Result<f64> {
        self.prop(name)?
            .number(member)
            .ok_or_else(|| failed(format!("Invalid {name}.{member}")))
    }
    pub fn issue(&mut self, name: &str, values: &[(&str, String)]) -> Result<u64> {
        let prop = self.prop(name)?;
        if !prop.writable()
            || !matches!(prop.kind.as_str(), "Switch" | "Number")
            || values.is_empty()
            || values.iter().any(|(member, _)| prop.get(member).is_none())
        {
            return Err(DeviceError::Rejected(format!("Cannot set {name}")));
        }
        let data = wire::update(&self.device, &prop.kind, name, values);
        self.changed.remove(name);
        self.notice = None;
        self.socket.send(&data).map_err(uncertain)?;
        Ok(self.revision)
    }

    pub fn error(&self, name: &str) -> DeviceError {
        let message = self
            .props
            .get(name)
            .map(|v| v.message.as_str())
            .filter(|s| !s.is_empty())
            .or(self.notice.as_deref())
            .unwrap_or("Driver alert");
        failed(format!(
            "{name}: {}",
            message.chars().take(256).collect::<String>()
        ))
    }

    pub fn updated(&self, name: &str, rev: u64) -> Result<bool> {
        let prop = self.prop(name).map_err(uncertain)?;
        if prop.revision <= rev || !self.changed.contains(name) {
            return Ok(false);
        }
        if prop.alert() {
            return Err(self.error(name));
        }
        Ok(true)
    }

    pub fn switch(&mut self, name: &str, key: &str) -> Result<()> {
        let rev = self.issue(name, &[(key, "On".into())])?;
        self.wait_for(name, rev, REPLY, None, true)
    }

    pub fn wait_for(
        &mut self,
        name: &str,
        after: u64,
        within: Duration,
        stop: Option<&Interrupt>,
        ack: bool,
    ) -> Result<()> {
        let until = Instant::now() + within;
        loop {
            let prop = self.prop(name).map_err(uncertain)?;
            if prop.revision > after && (!ack || self.changed.contains(name)) && !prop.busy() {
                if prop.alert() {
                    return Err(self.error(name));
                }
                return Ok(());
            }
            if stop.is_some_and(Interrupt::is_raised) {
                return Err(DeviceError::Aborted(format!("Stop {name}")));
            }
            if Instant::now() >= until {
                return Err(uncertain(format!("{name} timed out")));
            }
            self.pump(TICK).map_err(uncertain)?;
        }
    }
    pub fn expect_image(&mut self, enable: bool) -> Result<()> {
        if enable {
            self.image = None;
        }
        self.socket.armed.store(enable, Ordering::Release);
        self.socket
            .send(&wire::blobs(&self.device, enable))
            .map_err(lost)
    }
}
