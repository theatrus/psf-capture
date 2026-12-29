//! Explicit setup-only discovery. No broadcasts on startup, reconnect or
//! an ordinary USB search. Only the UDP reply's source supplies the host.
use super::wire;
use capture_device::DeviceError;
use capture_types::{AlpacaAddress, DeviceClass, DriverChoice, FoundDriver};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
struct Reply {
    #[serde(rename = "AlpacaPort")]
    port: u16,
}
#[derive(Deserialize)]
struct Item {
    #[serde(rename = "DeviceName")]
    name: String,
    #[serde(rename = "DeviceType")]
    kind: String,
    #[serde(rename = "DeviceNumber")]
    number: u32,
}

fn failed(e: impl std::fmt::Display) -> DeviceError {
    DeviceError::Failed(format!("Alpaca search: {e}"))
}

fn servers(destination: SocketAddr, budget: Duration) -> Result<BTreeSet<String>, DeviceError> {
    let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(failed)?;
    udp.set_broadcast(true).map_err(failed)?;
    udp.send_to(b"alpacadiscovery1", destination)
        .map_err(failed)?;
    let mut servers = BTreeSet::new();
    let mut buf = [0; 1024];
    let until = Instant::now() + budget;
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        if left.is_zero() || servers.len() >= 16 {
            break;
        }
        udp.set_read_timeout(Some(left)).map_err(failed)?;
        match udp.recv_from(&mut buf) {
            Ok((n, from)) => {
                if let Ok(reply) = serde_json::from_slice::<Reply>(&buf[..n])
                    && reply.port > 0
                    && !from.ip().is_unspecified()
                    && !from.ip().is_multicast()
                {
                    servers.insert(SocketAddr::new(from.ip(), reply.port).to_string());
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(e) => return Err(failed(e)),
        }
    }
    Ok(servers)
}

fn list(address: &str) -> Result<Vec<FoundDriver>, DeviceError> {
    AlpacaAddress {
        address: address.to_owned(),
        number: 0,
    }
    .check()
    .map_err(DeviceError::Rejected)?;
    let url = format!("http://{address}/management/v1/configureddevices");
    let data = wire::client()?
        .get(url)
        .query(&wire::ids())
        .send()
        .map_err(failed)?;
    let devices: Vec<Item> =
        serde_json::from_value(wire::decode(data, 256 * 1024)?).map_err(failed)?;
    let mut selected = Vec::new();
    for d in devices {
        let class = match d.kind.to_ascii_lowercase().as_str() {
            "telescope" => DeviceClass::Mount,
            "camera" => DeviceClass::Camera,
            "focuser" => DeviceClass::Focuser,
            "filterwheel" => DeviceClass::FilterWheel,
            "rotator" => DeviceClass::Rotator,
            "covercalibrator" => DeviceClass::CoverCalibrator,
            "switch" => DeviceClass::Switch,
            _ => continue,
        };
        let device = AlpacaAddress {
            address: address.to_owned(),
            number: d.number,
        };
        let name = d.name.trim();
        if name.is_empty()
            || name.len() > 200
            || name.chars().any(char::is_control)
            || device.check().is_err()
        {
            continue;
        }
        let driver = DriverChoice::Alpaca { device };
        if !selected
            .iter()
            .any(|f: &FoundDriver| f.class == class && f.driver == driver)
        {
            selected.push(FoundDriver {
                class,
                name: name.to_string(),
                driver,
            });
        }
        if selected.len() >= 128 {
            break;
        }
    }
    Ok(selected)
}

pub fn discover(address: Option<&str>) -> Result<Vec<FoundDriver>, DeviceError> {
    if let Some(address) = address {
        return list(address);
    }
    let hosts = servers(
        (Ipv4Addr::BROADCAST, 32227).into(),
        Duration::from_millis(1200),
    )?;
    // A stale response from one server must not hide devices on others.
    std::thread::scope(|scope| {
        let tasks: Vec<_> = hosts
            .iter()
            .map(|addr| scope.spawn(move || list(addr)))
            .collect();
        let mut result = Vec::new();
        let mut last_error = None;
        for task in tasks {
            match task.join().map_err(|_| failed("Search interrupted"))? {
                Ok(mut devices) => result.append(&mut devices),
                Err(e) => last_error = Some(e),
            }
        }
        if result.is_empty()
            && let Some(e) = last_error
        {
            return Err(e);
        }
        Ok(result)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovery_uses_only_the_reply_source_and_deduplicates() {
        let sim = UdpSocket::bind("127.0.0.1:0").unwrap();
        sim.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let destination = sim.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            let mut buf = [0; 128];
            let (n, addr) = sim.recv_from(&mut buf).unwrap();
            assert_eq!(&buf[..n], b"alpacadiscovery1");
            for s in [
                r#"{"AlpacaPort":0}"#,
                "junk",
                r#"{"AlpacaPort":99999}"#,
                r#"{"AlpacaPort":13131,"Host":"ignored"}"#,
                r#"{"AlpacaPort":13131}"#,
            ] {
                sim.send_to(s.as_bytes(), addr).unwrap();
            }
        });
        let answers = servers(destination, Duration::from_millis(400)).unwrap();
        worker.join().unwrap();
        assert_eq!(answers, BTreeSet::from(["127.0.0.1:13131".into()]));
        assert!(discover(Some("host/extra:123")).is_err());
    }
}
