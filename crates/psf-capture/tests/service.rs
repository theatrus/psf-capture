//! `psf-capture service` as this computer really does it.
//!
//! It installs the daemon, so it runs only where nobody minds, as in CI,
//! and where the administrator's rights need no password.

#[path = "../../capture-driver-regain/tests/fake/mod.rs"]
mod fake;

use fake::FakeMount;
use regain_mount::Site;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_psf-capture");
const ADDRESS: &str = "127.0.0.1:17399";

fn service(arguments: &[&str]) {
    let done = Command::new(PROGRAM)
        .arg("service")
        .args(arguments)
        .output();
    let done = done.unwrap();
    let said = [&done.stdout[..], &done.stderr[..]].concat();
    let said = String::from_utf8_lossy(&said);
    println!("{arguments:?}: {said}");
    assert!(done.status.success(), "{arguments:?}: {said}");
}

fn get(path: &str) -> Option<Value> {
    let mut stream = TcpStream::connect(ADDRESS).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    let request =
        format!("GET /api/v1{path} HTTP/1.1\r\nhost: {ADDRESS}\r\nconnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).ok()?;
    serde_json::from_str(answer.split_once("\r\n\r\n")?.1).ok()
}

fn wait(what: &str, limit: Duration, log: &Path, is: impl Fn() -> bool) {
    let begun = Instant::now();
    while !is() {
        let log = || std::fs::read_to_string(log).unwrap_or_default();
        assert!(begun.elapsed() < limit, "{what}: {}", log());
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("{what}: {:?}", begun.elapsed());
}

/// The processes the daemon has had, the newest last.
fn processes(log: &Path) -> Vec<String> {
    let log = std::fs::read_to_string(log).unwrap_or_default();
    let of = log
        .lines()
        .filter(|line| line.contains(" starting version="));
    of.filter_map(|line| line.split_once("process="))
        .map(|(_, process)| process.trim().to_owned())
        .collect()
}

fn times(kind: &str) -> usize {
    let journal = get("/journal?limit=200").expect("it answers");
    let entries = journal["data"].as_array().unwrap();
    entries
        .iter()
        .filter(|e| e["record"]["kind"] == kind)
        .count()
}

/// Removes what a failed test leaves.
struct Installed;

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = Command::new(PROGRAM).args(["service", "remove"]).output();
    }
}

/// Exercise the operating system's round trip with two side-by-side
/// programs. The staging job has no equipment and a separate journal.
fn switch_release(folder: &Path, wait_for: Duration) {
    let data = folder.join("update rig");
    let log = folder.join("update log");
    let stage = folder.join("second release");
    std::fs::create_dir(&stage).unwrap();
    let installed = Path::new(PROGRAM);
    let from = installed.parent().unwrap();
    let program = stage.join(installed.file_name().unwrap());
    std::fs::copy(installed, &program).unwrap();
    let worker = format!("regain-device{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(from.join(&worker), stage.join(&worker)).unwrap();
    let data = data.to_str().unwrap();
    let change = |binary: &Path, source: &Path, apply: bool, expected: bool| {
        let mut command = Command::new(binary);
        command
            .args(["service", "update", "--from"])
            .arg(source)
            .args(["--data-dir", data]);
        if apply {
            command.arg("--apply");
        }
        let done = command.output().unwrap();
        assert_eq!(
            done.status.success(),
            expected,
            "{:?}",
            String::from_utf8_lossy(&done.stderr)
        );
    };
    service(&[
        "install",
        "--",
        "--listen",
        ADDRESS,
        "--data-dir",
        data,
        "--log-file",
        log.to_str().unwrap(),
    ]);
    let serves = || get("/devices").is_some();
    wait("update test is serving", wait_for, &log, serves);
    change(&program, from, true, false);
    service(&["stop"]);
    assert!(!serves());
    change(&program, from, false, true);
    change(&program, from, true, true);
    change(&program, from, false, false);
    assert!(!serves());
    service(&["start"]);
    wait("second release serves", wait_for, &log, serves);
    service(&["check", "--data-dir", data, "--json"]);
    service(&["stop"]);
    let staged = if cfg!(windows) {
        stage
    } else {
        stage.canonicalize().unwrap()
    };
    change(installed, &staged, true, true);
    assert!(!serves());
    service(&["start"]);
    wait("previous release serves", wait_for, &log, serves);
    service(&["check", "--data-dir", data]);
}

#[test]
#[ignore = "it installs the daemon on this computer"]
fn the_computer_starts_the_daemon_and_starts_it_again() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("the data");
    let log = folder.path().join("a log");
    let paths = [&data, &log].map(|path| path.to_str().unwrap().to_owned());
    let options = [
        "--listen",
        ADDRESS,
        "--data-dir",
        &paths[0],
        "--log-file",
        &paths[1],
    ];
    // with a watchdog, which outlives the daemon
    let site = Site::new(40.0, -75.0).unwrap();
    let mount = FakeMount::listen("127.0.0.1:0", "0122", site).unwrap();
    let mount = mount.address.to_string();
    let mount = [
        "--regain-mount",
        "ioptron",
        "--mount-tcp",
        &mount,
        "--site",
        "40,-75",
    ];
    let install = [&["install", "--"][..], &options, &mount].concat();
    let serves = || get("/devices").is_some();
    let long = Duration::from_secs(90);

    let installed = Installed;
    switch_release(folder.path(), long);
    service(&install);
    wait("it serves", long, &log, serves);
    service(&["check", "--data-dir", &paths[0], "--json"]);
    let watched = || data.join("watchdog.log").exists();
    wait("it is watched", long, &log, watched);

    // a crash
    let process = processes(&log).pop().unwrap();
    let killed = match cfg!(windows) {
        true => Command::new("taskkill")
            .args(["/F", "/PID", &process])
            .status(),
        false => Command::new("kill").args(["-9", &process]).status(),
    };
    assert!(killed.unwrap().success());
    wait("it is back", long, &log, || {
        processes(&log).len() == 2 && serves()
    });
    assert_eq!((times("started"), times("stopping")), (2, 0));

    // a stop is one the daemon hears of, and lasts
    service(&["stop"]);
    assert!(!serves());
    std::thread::sleep(Duration::from_secs(if cfg!(windows) { 65 } else { 8 }));
    assert!(!serves());
    service(&["start"]);
    wait("it is started", long, &log, serves);
    assert_eq!((times("started"), times("stopping")), (3, 1));

    // with other options
    service(&install);
    wait("it is installed anew", long, &log, serves);
    assert_eq!((times("started"), times("stopping")), (4, 2));
    service(&["check", "--data-dir", &paths[0]]);
    service(&["remove"]);
    assert!(!serves());
    std::mem::forget(installed);
}

/// A self-contained launch, without registering anything on this host.
#[test]
fn bound_service_cannot_initialize_a_missing_or_different_journal() {
    use capture_store::Journal;
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("my rig");
    let db = data.join("journal.sqlite");
    let log = data.join("daemon.log");
    let launch = |id: &str| {
        let mut run = Command::new(PROGRAM);
        run.args([
            "run",
            "--simulate",
            "--listen",
            "127.0.0.1:0",
            "--service-journal",
            id,
            "--data-dir",
        ])
        .arg(&data)
        .arg("--log-file")
        .arg(&log)
        .env_remove("PSF_CAPTURE_TOKEN");
        run
    };
    let refused = |id: &str| {
        let mut child = launch(id)
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(75));
        }
        if child.try_wait().unwrap().is_none() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("Started on an unbound journal");
        }
        let out = child.wait_with_output().unwrap();
        assert!(!out.status.success());
        let why = String::from_utf8_lossy(&out.stderr);
        assert!(why.contains("installed journal"), "{why}");
        assert!(!why.contains(id));
        assert!(!log.exists());
    };
    let label = "110023456789abcdeffedcba98760011";
    refused(label);
    assert!(!data.exists());
    std::fs::create_dir(&data).unwrap();
    refused(label);
    assert!(!db.exists());
    let actual = Journal::open(&db).unwrap().service_identity().unwrap();
    refused(label);
    assert!(Journal::open_service(&db, label).is_err());
    let journal = Journal::open_service(&db, &actual).unwrap();
    assert_eq!(journal.last_seq().unwrap(), None);
    drop(journal);

    // A matching installation can boot, preserve the previous session,
    // and shut down without speaking to any real driver.
    let quit = data.join("quit");
    for _ in 0..2 {
        let before = Journal::open_service(&db, &actual)
            .unwrap()
            .last_seq()
            .unwrap();
        let mut child = launch(&actual)
            .arg("--quit-file")
            .arg(&quit)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if Journal::inspect_checkpoint(&db)
                .ok()
                .flatten()
                .is_some_and(|f| f.current.first_seq > before.unwrap_or(0))
            {
                break;
            }
            if child.try_wait().unwrap().is_some() || Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("Simulator failed to start");
            }
            std::thread::sleep(Duration::from_millis(75));
        }
        std::fs::write(&quit, "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(75));
        }
        if child.try_wait().unwrap().is_none() {
            let _ = child.kill();
        }
        assert!(child.wait().unwrap().success());
        assert!(
            Journal::inspect_checkpoint(&db)
                .unwrap()
                .unwrap()
                .current
                .clean
        );
    }
    let baseline = Journal::inspect_checkpoint(&db).unwrap().unwrap().current;
    let invalid = data.join("unavailable");
    std::fs::write(&invalid, "not an image directory").unwrap();
    for count in 1..=2 {
        let failed = launch(&actual)
            .arg("--images")
            .arg(&invalid)
            .output()
            .unwrap();
        assert!(!failed.status.success());
        assert!(
            String::from_utf8_lossy(&failed.stderr).contains("Could not open the image folder")
        );
        let snapshot = Journal::inspect_checkpoint(&db).unwrap().unwrap();
        assert_eq!(snapshot.starts_without_sample, count);
        assert_eq!(snapshot.current, baseline);
        let last = snapshot.last_start.unwrap();
        assert!(last.seq > baseline.through);
        let cli = Command::new(PROGRAM)
            .args(["recovery", "--json", "--data-dir"])
            .arg(&data)
            .output()
            .unwrap();
        assert!(cli.status.success());
        let value: Value = serde_json::from_slice(&cli.stdout).unwrap();
        assert_eq!(value["starts_without_sample"], count);
        assert_eq!(value["last_start"]["seq"], last.seq);
        assert_eq!(value["current"]["at_ms"], baseline.at_ms);
    }
}
