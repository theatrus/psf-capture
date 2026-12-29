//! Read a running daemon without opening devices, probing drivers or
//! starting operations. All three views use the same report as the console.
use anyhow::{Context, Result, bail, ensure};
use capture_types::{DeviceReport, NetworkLink, RigReport, Severity};
use reqwest::{StatusCode, Url};
use std::{net::IpAddr, path::PathBuf, time::Duration};

#[derive(Default, PartialEq, Eq, clap::Args)]
pub struct Query {
    /// Daemon URL. Defaults to http://127.0.0.1:7340.
    #[arg(long)]
    url: Option<String>,
    /// Read an API token from the first line instead of PSF_CAPTURE_TOKEN.
    #[arg(long, value_name = "PATH")]
    token_file: Option<PathBuf>,
    /// Print JSON. For devices, this selects the running daemon.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Status,
    Devices,
    Doctor,
}

#[derive(serde::Deserialize)]
struct Reply {
    success: bool,
    data: Option<RigReport>,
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
        .extend(["api", "v1", "report"]);
    Ok(url)
}

impl Query {
    async fn fetch(&self) -> Result<RigReport> {
        let token = super::bridge::token(self.token_file.as_deref())?;
        let address = endpoint(
            self.url.as_deref().unwrap_or("http://127.0.0.1:7340"),
            token.is_some(),
        )?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()?;
        let mut request = client.get(address);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let mut response = request
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("Check the daemon and --url")?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                bail!("Check PSF_CAPTURE_TOKEN or --token-file. View access required")
            }
            StatusCode::NOT_FOUND => bail!("Check --url and update the daemon"),
            code => bail!("Rig report failed ({code})"),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url())? {
            ensure!(
                bytes.len() + chunk.len() <= 1024 * 1024,
                "Unexpected rig report size"
            );
            bytes.extend_from_slice(&chunk);
        }
        let reply: Reply = serde_json::from_slice(&bytes).context("Check the daemon version")?;
        reply
            .data
            .filter(|_| reply.success)
            .context("Missing rig report")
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
    assert_eq!(url.as_str(), "https://example.org/rig/api/v1/report");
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
