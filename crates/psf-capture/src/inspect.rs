//! A client for the running daemon and three read-only rig reports.
use anyhow::{Context, Result, bail, ensure};
use capture_types::{DeviceReport, NetworkLink, RigReport, Severity};
use reqwest::{StatusCode, Url};
use std::{net::IpAddr, path::PathBuf, time::Duration};

#[derive(Default, PartialEq, Eq, clap::Args)]
pub struct Query {
    /// Daemon URL. Defaults to http://127.0.0.1:7340.
    #[arg(long, global = true)]
    url: Option<String>,
    /// Read an API token from the first line instead of PSF_CAPTURE_TOKEN.
    #[arg(long, global = true, value_name = "PATH")]
    token_file: Option<PathBuf>,
    /// Print JSON.
    #[arg(long, global = true)]
    pub(crate) json: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Status,
    Devices,
    Doctor,
}

#[derive(serde::Deserialize)]
struct Reply<T> {
    success: bool,
    data: Option<T>,
    error: Option<String>,
}

pub(crate) struct Daemon {
    client: reqwest::Client,
    base: Url,
    token: Option<String>,
}

impl Daemon {
    /// Only the caller decides to issue another command after a lost reply.
    pub async fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &[&str],
        body: Option<serde_json::Value>,
    ) -> Result<T> {
        let mut address = self.base.clone();
        ensure!(
            path.iter().all(|s| !matches!(*s, "" | "." | "..")),
            "Use a valid camera ID"
        );
        address
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("Check the daemon URL"))?
            .pop_if_empty()
            .extend(path);
        let change = !method.is_safe() && path != ["exposures", "check"];
        let mut request = self.client.request(method, address);
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let context = if change {
            "No reply. Check psf-capture status before retrying"
        } else {
            "Check the daemon and --url"
        };
        let mut response = request
            .send()
            .await
            .map_err(|e| e.without_url())
            .context(context)?;
        let status = response.status();
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                let role = if change { "Operate" } else { "View" };
                bail!("Check PSF_CAPTURE_TOKEN or --token-file. {role} access required")
            }
            StatusCode::NOT_FOUND => bail!("Check --url, the camera ID and the daemon version"),
            code if code.is_redirection() => bail!("Use the daemon URL directly. Redirect refused"),
            _ => {}
        }
        let max = if path == ["report"] {
            1024 * 1024
        } else {
            8 * 1024 * 1024
        };
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| e.without_url())
            .context(context)?
        {
            ensure!(
                bytes.len() + chunk.len() <= max,
                "Unexpected daemon response size"
            );
            bytes.extend_from_slice(&chunk);
        }
        let reply: Reply<T> = serde_json::from_slice(&bytes).with_context(|| {
            if change {
                format!("Unexpected reply ({status}). Check psf-capture status before retrying")
            } else {
                format!("Unexpected reply ({status}). Check the daemon version")
            }
        })?;
        if !status.is_success() || !reply.success {
            let reason = reply
                .error
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| format!("Daemon returned {status}"));
            bail!("{}", reason.escape_debug());
        }
        reply.data.context(if change {
            "Missing result. Check psf-capture status before retrying"
        } else {
            "Missing daemon reply"
        })
    }

    pub async fn get<T: serde::de::DeserializeOwned>(&self, path: &[&str]) -> Result<T> {
        self.call(reqwest::Method::GET, path, None).await
    }
}

fn endpoint(base: &str, authenticated: bool) -> Result<Url> {
    let mut url =
        Url::parse(base).context("Enter the daemon URL, including http:// or https://")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Use an HTTP or HTTPS address without credentials, query or fragment"
    );
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let local = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback());
    ensure!(
        !authenticated || local || url.scheme() == "https",
        "Use HTTPS or loopback to send a token"
    );
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Check the daemon URL"))?
        .pop_if_empty()
        .extend(["api", "v1"]);
    Ok(url)
}

impl Query {
    pub(crate) fn connect(&self) -> Result<Daemon> {
        let token = super::bridge::token(self.token_file.as_deref())?;
        let base = endpoint(
            self.url.as_deref().unwrap_or("http://127.0.0.1:7340"),
            token.is_some(),
        )?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Daemon {
            client,
            base,
            token,
        })
    }

    async fn fetch(&self) -> Result<RigReport> {
        self.connect()?.get(&["report"]).await
    }

    pub fn show(self, view: View) -> Result<()> {
        let report = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(self.fetch())?;
        if self.json {
            let text = if view == View::Devices {
                serde_json::to_string_pretty(&report.devices)?
            } else {
                serde_json::to_string_pretty(&report)?
            };
            println!("{text}");
        } else {
            print_report(view, &report);
        }
        if view == View::Doctor
            && report
                .findings
                .iter()
                .any(|f| f.severity == Severity::Blocked)
        {
            bail!("Rig checks found a block");
        }
        Ok(())
    }
}

fn link(network: Option<NetworkLink>) -> &'static str {
    match network {
        None => "",
        Some(NetworkLink::Bridge) => " · Remote bridge",
        Some(NetworkLink::Direct) => " · Network",
    }
}

fn print_device(d: &DeviceReport) {
    let activity = d
        .command
        .as_deref()
        .unwrap_or(if d.claimed { "reserved" } else { "idle" });
    println!(
        "{}  {:?}  {}  {activity}{}",
        d.id,
        d.backend,
        d.connection,
        link(d.network)
    );
}

fn print_report(view: View, r: &RigReport) {
    if view != View::Devices {
        let online = r
            .devices
            .iter()
            .filter(|d| d.connection == "connected")
            .count();
        println!(
            "Capture {} · {} {} · {}s",
            r.version, r.os, r.arch, r.uptime_seconds
        );
        println!(
            "Devices {online}/{} · Safety {} · Guard {}",
            r.devices.len(),
            r.safety,
            r.guard
        );
        for run in &r.runs {
            let kind = if run.plan { "Plan" } else { "Run" };
            let camera = run.camera.as_ref().map_or("", |d| d.0.as_str());
            let total = run.total.map(|t| format!("/{t}")).unwrap_or_default();
            let focus = if run.focus_next { " · AF next" } else { "" };
            let action = run
                .action_next
                .map(|a| format!(" · {a:?} next"))
                .unwrap_or_default();
            println!(
                "{kind} {camera} · {} · {}{total} saved{focus}{action}",
                run.stage, run.taken
            );
        }
    }
    if view == View::Devices && r.devices.is_empty() {
        println!("No devices");
    }
    for d in &r.devices {
        if view != View::Status || d.command.is_some() {
            print_device(d);
        }
    }
    if view == View::Doctor {
        for source in &r.sources {
            if source.enabled {
                println!(
                    "{:?} {} · {:?}{}",
                    source.kind,
                    source.source,
                    source.phase,
                    link(source.network)
                );
            }
        }
        for item in &r.findings {
            println!("{:?} · {} · {}", item.severity, item.subject, item.action);
        }
        if r.findings.is_empty() {
            println!("No issues found");
        }
    }
}

#[test]
fn secure_connection_and_explicit_destination_for_a_token() {
    let url = endpoint("https://example.org/rig/", true).unwrap();
    assert_eq!(url.as_str(), "https://example.org/rig/api/v1");
    for allowed in ["http://127.0.0.2:7340", "http://[::1]", "http://localhost"] {
        assert!(endpoint(allowed, true).is_ok());
    }
    for denied in [
        "file:///tmp/rig",
        "http://local.example.net",
        "https://token@example.org",
        "https://example.org?token=secret",
        "http://localhost.other",
    ] {
        assert!(endpoint(denied, true).is_err());
    }
}
