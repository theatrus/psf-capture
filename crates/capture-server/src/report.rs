//! A small, shareable check of the running rig. Project only named fields.
//! No setup reads, driver calls, active tests or arbitrary error text.
use super::{ApiResponse, AppState, ok};
use axum::extract::State;
use capture_types::{
    Connection, DeviceClass, DeviceReport, DeviceState, DeviceSummary, Finding, NetworkLink,
    PositionState, RigReport, RunReport, SafetyState, SafetyVerdict,
    Severity::{self, Blocked, Warning},
    SourceReport,
};
use std::time::{SystemTime, UNIX_EPOCH};

fn finding(items: &mut Vec<Finding>, severity: Severity, subject: &str, action: &str) {
    items.push(Finding {
        severity,
        subject: subject.into(),
        action: action.into(),
    });
}

/// Use the same short variant names as the rest of the API. Discard all
/// attached fields, which can include device errors or target names.
fn tag(item: &impl serde::Serialize, field: &str) -> String {
    serde_json::to_value(item)
        .ok()
        .and_then(|v| v[field].as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".into())
}

fn check_device(
    device: DeviceSummary,
    motion_blocked: bool,
    findings: &mut Vec<Finding>,
) -> DeviceReport {
    let id = &device.id.0;
    match device.connection {
        Connection::Connecting => finding(findings, Warning, id, "Wait for connection"),
        Connection::Lost { .. } => finding(findings, Blocked, id, "Reconnect device"),
        Connection::Faulted { .. } => finding(findings, Blocked, id, "Check driver fault"),
        Connection::Connected => {}
    }
    if device.class == DeviceClass::Mount && device.network == Some(NetworkLink::Bridge) {
        finding(
            findings,
            Warning,
            id,
            "Remote bridge. Check mount stop on link loss",
        );
    }
    if motion_blocked {
        finding(findings, Blocked, id, "Motion blocked. Verify device state");
    }
    if let Some(DeviceState::Mount(mount)) = &device.state {
        if mount.position_state == PositionState::Unknown {
            finding(findings, Blocked, id, "Verify mount position");
        }
        if mount.fault.is_some() {
            finding(findings, Blocked, id, "Check mount fault");
        }
    }
    let frame = match &device.state {
        Some(DeviceState::Camera(c)) => c.last_frame.as_ref().map(|frame| frame.sequence),
        _ => None,
    };
    DeviceReport {
        id: device.id,
        class: device.class,
        backend: device.backend,
        network: device.network,
        connection: tag(&device.connection, "state"),
        age_ms: device.age_ms,
        command: device.running.as_ref().map(|c| tag(c, "command")),
        claimed: device.held_by.is_some(),
        motion_blocked,
        frame,
    }
}

fn check_safety(safety: &SafetyState, findings: &mut Vec<Finding>) -> Vec<SourceReport> {
    match safety.verdict {
        SafetyVerdict::Unwatched {} => finding(findings, Warning, "Safety", "No active monitor"),
        SafetyVerdict::Unsafe { .. } => {
            finding(findings, Blocked, "Safety", "Check unsafe readings")
        }
        SafetyVerdict::Settling { .. } => {
            finding(findings, Warning, "Safety", "Wait for stable readings")
        }
        SafetyVerdict::Safe {} => {}
    }
    if safety.acting {
        finding(findings, Blocked, "Safety", "Wait for the safety response");
    }
    if safety.trouble.is_some() {
        finding(findings, Blocked, "Safety", "Check failed response");
    }
    if safety.blocked.is_some() {
        finding(findings, Blocked, "Roof", "Check mount clearance");
    }
    if safety.mount_limit.is_some() {
        finding(findings, Blocked, "Mount", "Check motion limits");
    }
    if safety.rehearsal.as_ref().is_some_and(|r| r.held()) {
        finding(findings, Blocked, "Mount", "Review flip rehearsal");
    }
    safety
        .sources
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let source = i + 1;
            let overridden = item.overridden_until_ms.is_some();
            let label = format!("{:?} {source}", item.kind);
            if item.enabled {
                if item.network == Some(NetworkLink::Bridge) {
                    finding(
                        findings,
                        Warning,
                        &label,
                        "Remote bridge. Check response on link loss",
                    );
                }
                if overridden {
                    finding(findings, Warning, &label, "Override active");
                }
                if item.drill {
                    finding(findings, Warning, &label, "Drill active");
                }
            }
            SourceReport {
                source,
                kind: item.kind,
                enabled: item.enabled,
                network: item.network,
                phase: item.phase,
                permits: item.permits,
                overridden,
                drill: item.drill,
            }
        })
        .collect()
}

pub(super) async fn inspect(State(s): State<AppState>) -> ApiResponse<RigReport> {
    let health = s.rig.health(s.version);
    let safety = s.safety.state();
    let director = s.director.state();
    let mut findings = Vec::new();
    let devices: Vec<_> = s
        .rig
        .devices()
        .iter()
        .map(|d| {
            let (view, blocked) = d.inspect();
            check_device(view, blocked, &mut findings)
        })
        .collect();
    if !devices.iter().any(|d| d.class == DeviceClass::Camera) {
        finding(&mut findings, Warning, "Camera", "Add a camera to capture");
    }
    let sources = check_safety(&safety, &mut findings);
    let guard = match director.link {
        None => "unpaired",
        Some(link) if link.problem.is_some() => {
            finding(&mut findings, Warning, "Guard", "Check plan sync");
            "problem"
        }
        Some(link) if link.reached_at_ms.is_none() => "connecting",
        Some(_) => "paired",
    };
    if director.uploads.problem.is_some() || director.uploads.refused > 0 {
        finding(&mut findings, Warning, "Guard", "Check frame uploads");
    }
    let mut runs = Vec::new();
    if let Some(run) = director.run {
        runs.push(RunReport {
            plan: true,
            camera: director.camera,
            stage: tag(&run.stage, "stage"),
            taken: u64::from(run.taken),
            total: None,
            focus_next: run.focus_next.is_some(),
            action_next: run.action_next.map(|change| change.action),
        });
    }
    for run in s.exposures.latest() {
        runs.push(RunReport {
            plan: false,
            camera: Some(run.request.camera.clone()),
            stage: tag(&run.stage, "stage"),
            taken: run.taken.iter().copied().map(u64::from).sum(),
            total: Some(run.request.frames()),
            focus_next: run.focus_next.is_some(),
            action_next: run.action_next.map(Into::into),
        });
    }
    let at_ms = now_ms();
    ok(RigReport {
        at_ms,
        earth: Some(capture_astro::earth::report(at_ms)),
        version: health.version,
        uptime_seconds: health.uptime_seconds,
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        devices,
        sources,
        findings,
        runs,
        site_configured: s.rig.site().is_some(),
        safety: tag(&safety.verdict, "is"),
        guard: guard.into(),
        uploads_waiting: director.uploads.waiting,
    })
}

pub(super) fn now_ms() -> u64 {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lost_mount_and_remote_safety_reports_keep_addresses_and_driver_text_private() {
        let mut findings = Vec::new();
        let device:DeviceSummary=serde_json::from_value(json!({
            "id":"mount","name":"Private serial","class":"mount","backend":"indi","network":"bridge",
            "connection":{"state":"lost","reason":"No response from 192.0.2.5:7624"},
            "running":{"command":"slew","ra_hours":1.0,"dec_degrees":2.0},
            "state":null,"held_by":"Private target","age_ms":3000,"looks_through":[]
        })).unwrap();
        let item = check_device(device, true, &mut findings);
        assert_eq!(item.connection, "lost");
        assert_eq!(item.command.as_deref(), Some("slew"));
        assert!(item.motion_blocked);
        let source = |kind: &str, enabled: bool| {
            json!({
                "name":"Private device","kind":kind,"enabled":enabled,"network":"bridge",
                "response":"hold","phase":"unknown","failed_checks":2,"unsafe_readings":0,
                "safe_readings":0,"reason":"192.0.2.9:11111 refused","drill":false,"permits":false,
                "closes":false
            })
        };
        let safety: SafetyState = serde_json::from_value(json!({
            "verdict":{"is":"unsafe","reason":"Private site"},
            "sources":[source("monitor",true),source("roof",true),source("monitor",false)],
            "blocked":"Private location","acting":false
        }))
        .unwrap();
        let sources = check_safety(&safety, &mut findings);
        assert_eq!(sources.len(), 3);
        let bridges = findings
            .iter()
            .filter(|f| f.action.starts_with("Remote bridge"))
            .map(|f| f.subject.as_str())
            .collect::<Vec<_>>();
        assert_eq!(bridges, ["mount", "Monitor 1", "Roof 2"]);
        assert!(
            findings
                .iter()
                .any(|f| f.severity == Blocked && f.subject == "Roof")
        );
        let report = json!([item, sources, findings]).to_string();
        for private in ["Private", "192.0.2.", "ra_hours", "dec_degrees"] {
            assert!(!report.contains(private));
        }
    }
}
