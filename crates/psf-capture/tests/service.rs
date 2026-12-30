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
}
