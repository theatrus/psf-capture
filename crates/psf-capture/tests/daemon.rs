//! The daemon as it is run, with regain's simulated devices behind the
//! real workers.
//!
//! It needs `regain-device` beside `psf-capture`, where testing or building
//! the whole workspace puts it.

#[path = "../../capture-driver-regain/tests/fake/mod.rs"]
mod fake;
#[path = "../../capture-safety/tests/fake/mod.rs"]
mod sky;

use capture_types::{SafetyKind, SafetyResponse};
use fake::FakeMount;
use regain_mount::Site;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_psf-capture");

struct Daemon {
    child: Child,
    address: SocketAddr,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Daemon {
    fn start(data: &Path, more: &[&str]) -> Self {
        let worker = format!("regain-device{}", std::env::consts::EXE_SUFFIX);
        let worker = Path::new(PROGRAM).with_file_name(worker);
        assert!(worker.is_file(), "first run: cargo build --workspace");
        let mut child = Command::new(PROGRAM)
            .args(["run", "--listen", "127.0.0.1:0", "--data-dir"])
            .arg(data)
            .args(more)
            .env("RUST_LOG", "info")
            .env("NO_COLOR", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let address = loop {
            let line = lines.next().expect("it serves").unwrap();
            if let Some((_, rest)) = line.split_once("address=") {
                break rest.split(' ').next().unwrap().parse().unwrap();
            }
        };
        // or it would wait for someone to read the rest
        std::thread::spawn(move || lines.for_each(drop));
        Self { child, address }
    }

    fn send(&self, method: &str, path: &str, body: Option<Value>) -> std::io::Result<Value> {
        let body = body.map_or(String::new(), |body| body.to_string());
        let mut stream = TcpStream::connect(self.address)?;
        stream.set_read_timeout(Some(Duration::from_secs(90)))?;
        write!(
            stream,
            "{method} /api/v1{path} HTTP/1.1\r\nhost: {}\r\nconnection: close\r\n\
             content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            self.address,
            body.len()
        )?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        let body = answer.split_once("\r\n\r\n").map(|(_, body)| body);
        serde_json::from_str(body.unwrap_or_default()).map_err(std::io::Error::other)
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let answer = self.send(method, path, body).unwrap();
        assert_eq!(answer["success"], true, "{method} {path}: {answer}");
        answer["data"].clone()
    }

    /// Dies without a word, as in a crash.
    fn crash(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    /// Waits until the devices are as `are` says.
    fn until(&self, are: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            // it may be between two rigs
            let answer = self.send("GET", "/devices", None).unwrap_or_default();
            let devices = answer["data"].as_array().cloned().unwrap_or_default();
            if answer["success"] == true && are(&devices) {
                return devices;
            }
            assert!(Instant::now() < deadline, "{devices:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn wait(what: &str, limit: Duration, is: impl Fn() -> bool) {
    let deadline = Instant::now() + limit;
    while !is() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Waits until the watchdog's log is as `is` says.
fn wait_for_log(data: &Path, limit: Duration, is: impl Fn(&str) -> bool) {
    let deadline = Instant::now() + limit;
    loop {
        let log = std::fs::read_to_string(data.join("watchdog.log")).unwrap();
        if is(&log) {
            return;
        }
        assert!(Instant::now() < deadline, "the watchdog's log: {log}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A daemon with a mount on the network, and with its watchdog.
fn watched(data: &Path, fake: &FakeMount, minutes: &str) -> Daemon {
    let address = fake.address.to_string();
    let daemon = Daemon::start(
        data,
        &[
            "--regain-mount",
            "ioptron",
            "--mount-tcp",
            &address,
            "--site",
            "40,-75",
            "--mount-stop-after",
            minutes,
            "--quit-file",
            data.join("end-watch").to_str().unwrap(),
        ],
    );
    daemon.until(|d| d.len() == 1 && connected(d));
    let log = data.join("watchdog.log");
    wait("a watchdog", Duration::from_secs(10), || log.exists());
    daemon
}

/// Only the fresh, stationary wire simulator is known to be in its
/// starting pose. A reconnect must pass the normal restart checks.
fn confirm_fresh_mount(daemon: &Daemon, fake: &FakeMount) {
    let devices = daemon.until(connected);
    assert_eq!(devices[0]["state"]["position_state"], "unknown");
    assert!(fake.mount(|m| !m.tracking && !m.slewing()));
    let refused = daemon
        .send(
            "POST",
            "/devices/mount/commands",
            Some(json!({"command": "tracking", "enabled": true})),
        )
        .unwrap();
    assert_eq!(refused["code"], "rejected", "{refused}");
    assert!(fake.mount(|m| !m.tracking && !m.slewing()));
    daemon.call(
        "POST",
        "/devices/mount/commands",
        Some(json!({"command": "confirm_position"})),
    );
    daemon.until(|devices| devices[0]["state"]["position_state"] == "assumed");
}

fn release(mut daemon: Daemon, data: &Path) {
    std::fs::write(data.join("end-watch"), "").unwrap();
    assert!(daemon.child.wait().unwrap().success());
}

/// The same, with the mount on a long slew.
fn slewing(data: &Path, fake: &FakeMount, minutes: &str) -> Daemon {
    let daemon = watched(data, fake, minutes);
    confirm_fresh_mount(&daemon, fake);
    let devices = daemon.until(connected);
    let ra = devices[0]["state"]["ra_hours"].as_f64().unwrap();
    fake.mount(|m| m.slew_rate = 0.5);
    let track = json!({"command": "tracking", "enabled": true});
    daemon.call("POST", "/devices/mount/commands", Some(track));
    let start = json!({"command": "slew", "ra_hours": (ra + 20.0) % 24.0, "dec_degrees": 20.0});
    daemon.call("POST", "/devices/mount/commands", Some(start));
    daemon.until(|d| d[0]["state"]["slewing"] == true);
    daemon
}

fn watchdog_records(daemon: &Daemon) -> Vec<Value> {
    let journal = daemon.call("GET", "/journal?limit=200", None);
    let records = journal.as_array().unwrap().iter().map(|e| &e["record"]);
    let stops = records.filter(|r| r["kind"] == "watchdog_stopped");
    stops.cloned().collect()
}

fn fake_mount() -> FakeMount {
    FakeMount::listen("127.0.0.1:0", "0122", Site::new(40.0, -75.0).unwrap()).unwrap()
}

#[test]
fn a_slew_ends_with_its_daemon_and_the_next_one_goes_on_tracking() {
    let data = tempfile::tempdir().unwrap();
    let fake = fake_mount();
    let daemon = slewing(data.path(), &fake, "5");
    assert!(fake.mount(|m| m.slewing()));
    daemon.crash();
    let soon = Duration::from_secs(20);
    wait("the slew goes on", soon, || !fake.mount(|m| m.slewing()));
    assert!(fake.mount(|m| m.tracking), "it has 5 minutes");
    // A worker can stop its slew as its input closes, even on Windows.
    // Wait until the watchdog has assessed the mount and committed any stop.
    wait_for_log(data.path(), soon, |log| log.contains("may track for"));
    let log = std::fs::read_to_string(data.path().join("watchdog.log")).unwrap();
    let report = log
        .lines()
        .find(|line| line.contains("the mount answered"))
        .expect("watchdog readback");

    let daemon = watched(data.path(), &fake, "0");
    let records = watchdog_records(&daemon);
    // with a problem, if the mount's answer to the stop came late
    let of_slew = |r: &Value| r["motion"] == "slew";
    assert!(records.iter().all(of_slew), "{records:?}");
    assert!(
        report.contains("stopped=true") || report.contains("stopped=false"),
        "{report}"
    );
    let stops = records.iter().filter(|r| r["problem"].is_null()).count();
    assert_eq!(
        stops,
        usize::from(report.contains("stopped=true")),
        "{records:?} / {report}"
    );
    // which ends the watch
    wait_for_log(data.path(), soon, |log| log.contains("a daemon is back"));
    assert!(fake.mount(|m| m.tracking));
    release(daemon, data.path());
}

#[test]
fn a_mount_that_stands_still_is_looked_at_once_more() {
    let data = tempfile::tempdir().unwrap();
    let fake = fake_mount();
    let daemon = watched(data.path(), &fake, "5");
    daemon.crash();
    let soon = Duration::from_secs(20);
    wait_for_log(data.path(), soon, |log| log.contains("may track for"));
    // The next boot never gets as far as opening drivers. The daemon
    // after it has a different mount, with its own live watchdog.
    let hold = std::fs::File::options()
        .write(true)
        .open(data.path().join("watchdog.lock"))
        .unwrap();
    hold.lock().unwrap();
    let mut starting = Command::new(PROGRAM)
        .args(["run", "--listen", "127.0.0.1:0", "--data-dir"])
        .arg(data.path())
        .arg("--simulate")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    wait("second boot holds the folder", soon, || {
        let probe = std::fs::File::open(data.path().join("daemon.lock")).unwrap();
        matches!(
            probe.try_lock_shared(),
            Err(std::fs::TryLockError::WouldBlock)
        )
    });
    std::thread::sleep(Duration::from_millis(1200));
    starting.kill().unwrap();
    starting.wait().unwrap();
    drop(hold);
    let other = fake_mount();
    let different = watched(data.path(), &other, "0");
    std::thread::sleep(Duration::from_millis(1200));
    release(different, data.path());
    let log = std::fs::read_to_string(data.path().join("watchdog.log")).unwrap();
    assert!(!log.contains("a daemon is back"), "{log}");
    let daemon = watched(data.path(), &fake, "0");
    wait_for_log(data.path(), soon, |log| log.contains("a daemon is back"));
    assert!(watchdog_records(&daemon).is_empty(), "nothing had to stop");
    release(daemon, data.path());
}

#[test]
fn the_tracking_ends_when_no_daemon_comes_back() {
    let data = tempfile::tempdir().unwrap();
    let fake = fake_mount();
    let daemon = slewing(data.path(), &fake, "0");
    // Even a new manual reservation with a handoff pending must not
    // defer the independent watchdog when the service disappears.
    let request = json!({"device":"mount","seconds":120});
    let reservation = daemon.call("POST", "/automation/reservations", Some(request));
    assert_eq!(reservation["ready"], false);
    // the mount is out of reach at first
    fake.plug(false);
    daemon.crash();
    let soon = Duration::from_secs(60);
    wait_for_log(data.path(), soon, |log| {
        log.contains("WARN") && log.contains("Tracking")
    });
    assert!(fake.mount(|m| m.slewing()));
    // A simulator in the same folder must not abandon this real mount.
    let daemon = Daemon::start(data.path(), &["--simulate"]);
    fake.plug(true);
    wait("it moves", soon, || {
        !fake.mount(|m| m.slewing() || m.tracking)
    });
    wait_for_log(data.path(), soon, |log| log.contains("stands still"));

    let records = watchdog_records(&daemon);
    assert_eq!(records.len(), 2, "newest first: {records:?}");
    assert_eq!(
        records[0],
        json!({"kind": "watchdog_stopped", "motion": "tracking", "problem": null})
    );
    assert!(records[1]["problem"].is_string());
}

fn connected(devices: &[Value]) -> bool {
    let mut states = devices.iter().map(|d| &d["connection"]["state"]);
    states.all(|state| state == "connected")
}

#[test]
fn the_equipment_is_set_up_while_the_daemon_runs() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path(), &["--simulate-setup"]);
    assert!(daemon.until(|_| true).is_empty(), "nothing is set up");
    let found = daemon.call("POST", "/setup/search", None);
    assert_eq!(found["problems"], json!([]));
    let by_library = json!({"model": "ZWO Simulated", "direct_usb": false});
    assert_eq!(found["cameras"][0], by_library);

    let mut setup = json!({
        "mount": {"make": "zwo", "connection": {"by": "simulated"},
                  "latitude": 40.0, "longitude": -75.0},
        "main_camera": found["cameras"][0],
        "focuser": {"serial": found["focusers"][0], "approach": "inward", "overshoot": 50},
        "filter_wheel": {"filters": ["L", "R", "G", "B"]},
    });
    daemon.call("PUT", "/setup", Some(setup.clone()));
    let devices = daemon.until(|d| d.len() == 4 && connected(d));
    let ids: Vec<_> = devices.iter().map(|d| d["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["mount", "main-camera", "focuser", "filter-wheel"]);
    assert_eq!(devices[2]["state"]["overshoot"], 50);
    assert_eq!(devices[3]["state"]["slots"][1], "R");
    let report = daemon.call("GET", "/recovery", None);
    assert_eq!(report["phase"], "ready", "{report}");

    // the rig lets go of its own for a search, and takes them again
    let again = daemon.call("POST", "/setup/search", None);
    assert_eq!(again, found);
    daemon.until(|d| d.len() == 4 && connected(d));

    setup["focuser"] = Value::Null;
    daemon.call("PUT", "/setup", Some(setup.clone()));
    daemon.until(|d| d.len() == 3 && connected(d));
    let next = daemon.call("GET", "/recovery", None);
    assert_ne!(report["session"], next["session"]);
    assert_eq!(next["phase"], "ready", "{next}");
    assert!(next["origin"]["previous"]["clean"].as_bool().unwrap());
    assert!(next["origin"]["previous"]["at_ms"].as_u64() <= next["started_ms"].as_u64());
    let journal = daemon.call("GET", "/journal?limit=100", None);
    let kinds = journal.as_array().unwrap().iter();
    let changes = kinds.filter(|e| e["record"]["kind"] == "setup_changed");
    assert_eq!(changes.count(), 2);

    // and it is there after a restart
    drop(daemon);
    let daemon = Daemon::start(data.path(), &["--simulate-setup"]);
    daemon.until(|d| d.len() == 3 && connected(d));
    let kept = daemon.call("GET", "/setup", None);
    assert_eq!(
        kept["setup"]["filter_wheel"]["filters"],
        json!(["L", "R", "G", "B"])
    );
    assert_eq!(
        (&kept["fixed"], &kept["problem"]),
        (&Value::Null, &Value::Null)
    );
}

#[test]
fn equipment_on_the_command_line_is_not_set_up_elsewhere() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path(), &["--simulate"]);
    daemon.until(|d| d.len() == 5);
    assert!(daemon.call("GET", "/setup", None)["fixed"].is_string());
    let refused = daemon.send("PUT", "/setup", Some(json!({}))).unwrap();
    assert_eq!(refused["code"], "rejected", "{refused}");
    assert_eq!(daemon.until(|_| true).len(), 5);
}

/// A stand-in for a roof's and a safety monitor's Alpaca server, which
/// answers for as long as the test runs.
struct Observatory {
    server: sky::Server,
    _runtime: tokio::runtime::Runtime,
}

impl Observatory {
    fn new() -> Self {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = runtime.block_on(sky::Server::start());
        Self {
            server,
            _runtime: runtime,
        }
    }

    /// Has the daemon close the roof when it is not safe, and waits until it
    /// is.
    fn watches(&self, daemon: &Daemon) {
        let monitor = self
            .server
            .source(SafetyKind::Monitor, SafetyResponse::Close);
        let settings = sky::settings([monitor, self.server.roof()]);
        let settings = serde_json::to_value(settings).unwrap();
        daemon.call("PUT", "/safety/settings", Some(settings));
        wait("safe", Duration::from_secs(20), || {
            daemon.call("GET", "/safety", None)["verdict"]["is"] == "safe"
        });
        // until the watchdog has been told of it
        std::thread::sleep(Duration::from_millis(2500));
    }

    fn shutter(&self) -> i32 {
        self.server.sky().shutter
    }
}

const SHUT: i32 = 1;

fn closed_by_the_watchdog(data: &Path) -> Vec<Value> {
    let daemon = Daemon::start(data, &["--simulate"]);
    let journal = daemon.call("GET", "/journal?limit=200", None);
    let records = journal.as_array().unwrap().iter().map(|e| &e["record"]);
    let closed = records.filter(|r| r["kind"] == "watchdog_closed");
    closed.cloned().collect()
}

#[test]
fn the_roof_closes_when_no_daemon_comes_back() {
    let data = tempfile::tempdir().unwrap();
    let (fake, sky) = (fake_mount(), Observatory::new());
    let daemon = watched(data.path(), &fake, "0");
    confirm_fresh_mount(&daemon, &fake);
    sky.watches(&daemon);
    let track = json!({"command": "tracking", "enabled": true});
    daemon.call("POST", "/devices/mount/commands", Some(track));
    assert!(fake.mount(|m| m.tracking));
    daemon.crash();
    let soon = Duration::from_secs(60);
    wait("the roof is told", soon, || sky.shutter() != 0);
    assert!(fake.mount(|m| m.parked && !m.slewing() && !m.tracking));
    wait("the roof is open", soon, || sky.shutter() == SHUT);
    wait_for_log(data.path(), soon, |log| log.contains("stands still"));
    let good = json!({"kind": "watchdog_closed", "problem": null});
    assert_eq!(closed_by_the_watchdog(data.path()), [good]);
}

#[test]
fn a_daemon_that_dies_as_it_closes_the_roof_leaves_that_to_its_watchdog() {
    let data = tempfile::tempdir().unwrap();
    let (fake, sky) = (fake_mount(), Observatory::new());
    // the mount has 5 minutes, but the rain has none
    let daemon = watched(data.path(), &fake, "5");
    confirm_fresh_mount(&daemon, &fake);
    sky.watches(&daemon);
    fake.mount(|m| m.slew_rate = 5.0);
    let track = json!({"command": "tracking", "enabled": true});
    daemon.call("POST", "/devices/mount/commands", Some(track));
    let ra = daemon.until(connected)[0]["state"]["ra_hours"].clone();
    let ra = (ra.as_f64().unwrap() + 5.0) % 24.0;
    let away = json!({"command": "slew", "ra_hours": ra, "dec_degrees": 20.0});
    daemon.call("POST", "/devices/mount/commands", Some(away));
    let soon = Duration::from_secs(60);
    wait("it is there", soon, || !fake.mount(|m| m.slewing()));
    sky.server.sky().safe = false;
    wait("it parks", soon, || {
        daemon.call("GET", "/safety", None)["step"] == "parking"
    });
    std::thread::sleep(Duration::from_millis(2500));
    assert!(fake.mount(|m| m.slewing()), "still on its way");
    assert_eq!(sky.shutter(), 0);
    daemon.crash();
    wait("the roof is open", soon, || sky.shutter() == SHUT);
    assert!(fake.mount(|m| m.parked));
    wait_for_log(data.path(), soon, |log| log.contains("stands still"));
    let good = json!({"kind": "watchdog_closed", "problem": null});
    assert_eq!(closed_by_the_watchdog(data.path()), [good]);
}

#[test]
fn a_daemon_told_to_stop_hands_a_moving_roof_over() {
    let data = tempfile::tempdir().unwrap();
    let (fake, sky) = (fake_mount(), Observatory::new());
    let quit = data.path().join("quit");
    let address = fake.address.to_string();
    let mut daemon = Daemon::start(
        data.path(),
        &[
            "--regain-mount",
            "ioptron",
            "--mount-tcp",
            &address,
            "--site",
            "40,-75",
            "--quit-file",
            quit.to_str().unwrap(),
        ],
    );
    daemon.until(|d| d.len() == 1 && connected(d));
    confirm_fresh_mount(&daemon, &fake);
    sky.watches(&daemon);
    sky.server.sky().closes = Some(Duration::from_secs(12));
    daemon.call("POST", "/safety/close", None);
    let soon = Duration::from_secs(60);
    wait("the roof is told", soon, || sky.shutter() == 3);
    std::fs::write(&quit, "").unwrap();
    assert!(daemon.child.wait().unwrap().success());
    assert_eq!(sky.shutter(), 3, "it is still closing");
    // Even an immediate restart cannot take the mount away mid-close.
    let replacement = Daemon::start(data.path(), &["--simulate"]);
    assert_eq!(sky.shutter(), SHUT, "served before the watchdog finished");
    wait_for_log(data.path(), soon, |log| log.contains("the roof is closed"));
    drop(replacement);
    assert_eq!(sky.server.times("PUT closeshutter"), 1, "told once");
    assert!(fake.mount(|m| m.parked));
}

#[test]
fn nothing_moves_under_a_roof_that_is_shut() {
    let data = tempfile::tempdir().unwrap();
    let (fake, sky) = (fake_mount(), Observatory::new());
    let daemon = watched(data.path(), &fake, "0");
    confirm_fresh_mount(&daemon, &fake);
    sky.watches(&daemon);
    let track = json!({"command": "tracking", "enabled": true});
    daemon.call("POST", "/devices/mount/commands", Some(track));
    // someone shuts it in the same moment
    sky.server.sky().shutter = SHUT;
    daemon.crash();
    let soon = Duration::from_secs(60);
    wait_for_log(data.path(), soon, |log| log.contains("stands still"));
    assert!(fake.mount(|m| !m.parked && !m.slewing() && !m.tracking));
    assert_eq!(sky.server.times("PUT closeshutter"), 0);
}

#[test]
fn a_crash_during_a_light_keeps_only_saved_frames_until_manual_resume() {
    let data = tempfile::tempdir().unwrap();
    let start = || {
        let daemon = Daemon::start(data.path(), &["--simulate", "--keep-free", "0"]);
        daemon.until(|d| d.len() == 5 && connected(d));
        daemon
    };
    let daemon = start();
    let run = daemon.call(
        "POST",
        "/exposures",
        Some(json!({
            "camera":"main-camera","steps":[{"count":1,"seconds":0.1},{"count":1,"seconds":6.0}]
        })),
    );
    daemon.until(|devices| {
        devices.iter().any(|d| {
            d["id"] == "main-camera"
                && d["running"]["command"] == "expose"
                && d["running"]["seconds"] == 6.0
        })
    });
    daemon.crash();

    let daemon = start();
    let restored = daemon.call("GET", "/exposures", None);
    assert_eq!(restored[0]["started_at_ms"], run["started_at_ms"]);
    assert_eq!(restored[0]["stage"]["stage"], "paused", "{restored}");
    assert_eq!(restored[0]["taken"], json!([1, 0]));
    let first = daemon.call("GET", "/captures?camera=main-camera", None);
    assert_eq!(first.as_array().unwrap().len(), 1);
    assert!(
        daemon
            .until(|_| true)
            .iter()
            .all(|d| d["running"].is_null() && d["held_by"].is_null())
    );
    wait(
        "read equipment after restart",
        Duration::from_secs(30),
        || daemon.call("GET", "/recovery", None)["phase"] != "checking",
    );
    let report = daemon.call("GET", "/recovery", None);
    assert_eq!(report["phase"], "verified", "{report}");
    let previous = &report["origin"]["previous"];
    let devices = previous["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 5);
    assert!(
        devices
            .iter()
            .all(|d| d["connected"] == true && d["observed_ms"].is_number()),
        "{previous}"
    );
    assert_eq!(previous["runs"][0]["started_at_ms"], run["started_at_ms"]);
    assert_eq!(report["runs"][0]["saved"], 1);
    assert_eq!(report["runs"][0]["next_step"], 2);
    assert_eq!(
        report["receipts"][0]["issued"],
        first[0]["record"]["issued"]
    );
    assert_eq!(
        daemon.call("GET", "/exposures", None)[0]["stage"]["stage"],
        "paused"
    );
    daemon.call("POST", "/exposures/main-camera/resume", None);
    wait("finish after restart", Duration::from_secs(60), || {
        daemon.call("GET", "/exposures", None)[0]["stage"]["stage"] == "done"
    });
    let files = daemon.call("GET", "/captures?camera=main-camera", None);
    assert_eq!(files.as_array().unwrap().len(), 2);
    assert_eq!(files[1]["seq"], first[0]["seq"]);
    assert_ne!(files[0]["record"]["file"], files[1]["record"]["file"]);
    assert_eq!(
        daemon.call("GET", "/exposures", None)[0]["taken"],
        json!([1, 1])
    );
}

fn inspect(daemon: &Daemon, cmd: &str) -> Command {
    let mut command = Command::new(PROGRAM);
    command.env_remove("PSF_CAPTURE_TOKEN").args([
        cmd,
        "--url",
        &format!("http://{}", daemon.address),
    ]);
    command
}

fn inspected_json(command: &mut Command) -> Value {
    let result = command.arg("--json").output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn inspection_reads_a_live_run_without_probing_or_touching_it() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path(), &["--simulate"]);
    daemon.until(connected);
    let run = json!({"camera":"main-camera","steps":[{"count":3,"seconds":30.0}]});
    daemon.call("POST", "/exposures", Some(run));
    daemon.until(|devices| {
        devices
            .iter()
            .any(|d| d["id"] == "main-camera" && d["running"]["command"] == "expose")
    });
    let before = daemon.call("GET", "/journal", None);
    let report = inspected_json(&mut inspect(&daemon, "doctor"));
    let devices = report["devices"].as_array().unwrap();
    assert!(devices.iter().any(|d| d["class"] == "mount"));
    assert!(
        devices
            .iter()
            .all(|d| d["backend"] == "simulator" && d["network"].is_null())
    );
    assert_eq!(report["runs"][0]["total"], 3);
    assert_eq!(report["runs"][0]["stage"], "running");
    assert_eq!(report["safety"], "unwatched");
    assert!(!report.to_string().contains("127.0.0.1"));
    let devices = inspected_json(inspect(&daemon, "devices").arg("--running"));
    let camera = devices
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == "main-camera")
        .unwrap();
    assert_eq!(camera["command"], "expose");
    assert_eq!(camera["connection"], "connected");
    assert_eq!(camera["network"], Value::Null);
    let status = inspect(&daemon, "status").output().unwrap();
    let text = String::from_utf8(status.stdout).unwrap();
    assert!(
        status.status.success() && text.contains("0/3 saved") && text.contains("expose"),
        "{text}"
    );
    assert_eq!(daemon.call("GET", "/journal", None), before);
    daemon.call("POST", "/stop", None);
}

#[test]
fn inspection_accepts_only_a_valid_view_token_on_a_signed_in_rig() {
    use capture_server::accounts::{Account, Accounts, FILE};
    use capture_types::Role;
    let dir = tempfile::tempdir().unwrap();
    let mut users = Accounts::default();
    users
        .add(Account::new("private-name", Role::Configure, "a good test password").unwrap())
        .unwrap();
    let (_, token) = users
        .add_token("private-name", "private-label", Some(Role::View), None)
        .unwrap();
    users.save(&dir.path().join(FILE)).unwrap();
    let file = dir.path().join("view.token");
    std::fs::write(&file, format!("{token}\n")).unwrap();
    let daemon = Daemon::start(dir.path(), &["--simulate"]);
    for request in [
        &mut inspect(&daemon, "status"),
        inspect(&daemon, "doctor").env("PSF_CAPTURE_TOKEN", "wrong"),
    ] {
        let result = request.output().unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8_lossy(&result.stderr).contains("View access required"));
    }
    let answer = inspected_json(inspect(&daemon, "status").arg("--token-file").arg(&file));
    for secret in [&token, "private-name", "private-label"] {
        assert!(!answer.to_string().contains(secret));
    }
    let devices = inspected_json(inspect(&daemon, "devices").env("PSF_CAPTURE_TOKEN", token));
    assert!(!devices.as_array().unwrap().is_empty());
}

#[test]
fn op_controls_a_named_run_and_steps_one_frame_after_queued_focus() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path(), &["--simulate", "--keep-free", "0"]);
    daemon.until(|d| d.len() == 5 && connected(d));
    let camera = "main-camera";
    let sequence =
        json!({"camera":camera,"steps":[{"count":1,"seconds":5.0},{"count":2,"seconds":0.2}]});
    daemon.call(
        "PUT",
        "/sequences",
        Some(json!({"name":"Three lights","request":sequence})),
    );
    let op = |args: &[&str]| inspected_json(inspect(&daemon, "op").args(args));
    let failed = |args: &[&str], reason: &str| {
        let response = inspect(&daemon, "op")
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&response.stderr);
        assert!(
            !response.status.success() && error.contains(reason),
            "{args:?} {error}"
        );
        response.stdout
    };
    let before = daemon.call("GET", "/journal", None);
    assert_eq!(op(&["list"])[0]["name"], "Three lights");
    assert!(failed(&["run", "No sequence"], "op list").is_empty());
    let report = op(&["check", "Three lights"]);
    assert_eq!(report["frames"], 3);
    assert_eq!(report["blockers"], json!([]));
    assert_eq!(report["request"]["camera"], camera);
    assert_eq!(daemon.call("GET", "/journal", None), before);

    let started = op(&["run", "Three lights"]);
    assert_eq!(started["stage"]["stage"], "running");
    daemon.until(|devices| {
        devices
            .iter()
            .any(|d| d["id"] == camera && d["running"]["command"] == "expose")
    });
    let pause = op(&["pause", camera]);
    assert_eq!(pause["stage"]["stage"], "pausing");
    let stage = |name: &str| {
        wait(name, Duration::from_secs(90), || {
            daemon.call("GET", "/exposures", None)[0]["stage"]["stage"] == name
        })
    };
    stage("paused");
    let report: Value =
        serde_json::from_slice(&failed(&["check", "Three lights"], "Run blocked")).unwrap();
    assert!(
        report["blockers"][0]
            .as_str()
            .unwrap()
            .contains("already has a run")
    );
    assert_eq!(op(&["show", camera])["taken"], json!([1, 0]));
    let focus = || {
        op(&[
            "focus-next",
            camera,
            "--step",
            "100",
            "--seconds",
            "0.25",
            "--no-save",
        ])
    };
    assert_eq!(focus()["focus_next"]["save"], false);
    assert!(op(&["remove-focus", camera])["focus_next"].is_null());
    assert_eq!(focus()["focus_next"]["seconds"], 0.25);
    assert!(failed(&["queue", camera, "dither"], "guiding").is_empty());
    let single = op(&["step", camera]);
    assert_eq!(single["single"], true);
    stage("paused");
    let one = op(&["show", camera]);
    assert_eq!(one["taken"], json!([1, 1]), "{one}");
    assert_eq!(one["started_at_ms"], started["started_at_ms"]);
    assert!(one["focus_next"].is_null());
    let focus = daemon.call("GET", "/autofocus", None);
    assert_eq!(focus["stage"]["stage"], "focused", "{focus}");
    op(&["resume", camera]);
    stage("done");
    assert_eq!(op(&["show", camera])["taken"], json!([1, 2]));
    let saved = daemon.call("GET", "/captures", None);
    assert_eq!(saved.as_array().unwrap().len(), 3);
}

#[test]
fn op_reads_json_and_respects_view_and_operate_tokens() {
    use capture_server::accounts::{Account, Accounts, FILE};
    use capture_types::Role;
    let dir = tempfile::tempdir().unwrap();
    let mut users = Accounts::default();
    users
        .add(Account::new("night", Role::Configure, "a good test password").unwrap())
        .unwrap();
    let (_, view) = users
        .add_token("night", "view", Some(Role::View), None)
        .unwrap();
    let (_, operate) = users
        .add_token("night", "operate", Some(Role::Operate), None)
        .unwrap();
    users.save(&dir.path().join(FILE)).unwrap();
    let file = dir.path().join("run.json");
    let request = json!({"camera":"main-camera","steps":[{"count":5,"seconds":0.3}]});
    std::fs::write(&file, format!("\u{feff}{request}\n")).unwrap();
    let daemon = Daemon::start(dir.path(), &["--simulate", "--keep-free", "0"]);
    let cli = |token: &str, args: &[&str]| {
        let mut c = inspect(&daemon, "op");
        c.env("PSF_CAPTURE_TOKEN", token).args(args);
        c
    };
    wait("simulator ready", Duration::from_secs(45), || {
        let states = inspected_json(inspect(&daemon, "devices").env("PSF_CAPTURE_TOKEN", &view));
        states
            .as_array()
            .is_some_and(|s| s.len() == 5 && s.iter().all(|d| d["connection"] == "connected"))
    });
    let checked = inspected_json(cli(&view, &["check", "--file"]).arg(&file));
    assert_eq!(checked["frames"], 5);
    assert_eq!(checked["blockers"], json!([]));
    let text = cli(&view, &["check", "--file"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&text.stdout).contains("main-camera"));
    let mut input = cli(&view, &["check", "-f", "-", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    input
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let checked = input.wait_with_output().unwrap();
    assert!(checked.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&checked.stdout).unwrap()["frames"],
        5
    );
    for output in [
        cli(&view, &["run", "--file"]).arg(&file).output().unwrap(),
        cli(&view, &["step", "main-camera"]).output().unwrap(),
    ] {
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success()
                && output.stdout.is_empty()
                && error.contains("Operate access required")
        );
        assert!(!error.contains(&view));
    }
    let running = inspected_json(cli(&operate, &["run", "--file"]).arg(&file));
    assert_eq!(running["stage"]["stage"], "running");
    inspected_json(&mut cli(&operate, &["end", "main-camera"]));
    wait("end", Duration::from_secs(15), || {
        inspected_json(&mut cli(&view, &["show", "main-camera"]))["stage"]["stage"] == "ended"
    });
}
