//! The analysis worker as its own process, through the real executable.

use capture_device::{Analyst, Frame, Sensor, Shot, frame};
use capture_imaging::worker::{Deadline, Worker};
use capture_types::ImageType;
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_psf-capture");

/// A sky with one star.
fn sky() -> Frame {
    let (width, height) = (320_usize, 240_usize);
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let r2 = (x as f64 - 150.0).powi(2) + (y as f64 - 100.0).powi(2);
            let noise = (x * 31 + y * 17) % 13;
            pixels.push((600.0 + 20_000.0 * (-r2 / 8.0).exp()) as u16 + noise as u16);
        }
    }
    let shot = Shot {
        sequence: 1,
        seconds: 1.0,
        image_type: ImageType::Light,
        started_at_ms: 0,
        sensor: Sensor::default(),
    };
    Frame::new(width, height, pixels, shot).unwrap()
}

fn worker(program: &str, arguments: &[&str], base: Duration) -> Worker {
    let arguments = arguments.iter().map(Into::into).collect();
    let deadline = Deadline {
        base,
        per_megapixel: Duration::ZERO,
    };
    Worker::new(program.into(), arguments, deadline)
}

fn kill(process: u32) {
    let process = process.to_string();
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("taskkill");
        command.args(["/F", "/PID", &process]);
        command
    } else {
        let mut command = std::process::Command::new("kill");
        command.args(["-9", &process]);
        command
    };
    assert!(command.output().unwrap().status.success());
}

#[test]
fn a_worker_measures_as_the_daemon_would_and_is_replaced_when_it_dies() {
    let sky = sky();
    let here = frame::measure(sky.width, sky.height, sky.pixels.to_vec()).unwrap();
    assert_eq!(here.stars.len(), 1, "{here:?}");

    let mut worker = worker(PROGRAM, &["worker"], Duration::from_secs(30));
    assert_eq!(worker.process(), None, "none until it is needed");
    assert_eq!(worker.analyse(&sky), Ok(here.clone()));
    let first = worker.process().unwrap();
    assert_eq!(worker.analyse(&sky), Ok(here.clone()));
    assert_eq!(worker.process(), Some(first), "kept for the next frame");

    kill(first);
    let started = Instant::now();
    while worker.process().is_some() {
        assert!(started.elapsed() < Duration::from_secs(20), "still alive");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(worker.analyse(&sky), Ok(here));
    assert!(worker.process().is_some_and(|p| p != first));
}

#[test]
fn a_worker_that_hangs_is_ended_and_one_that_cannot_start_says_so() {
    // it takes the request, or as much as the pipe holds, and says nothing
    let (program, arguments): (_, &[&str]) = if cfg!(windows) {
        ("ping", &["-n", "60", "127.0.0.1"])
    } else {
        ("sleep", &["60"])
    };
    let started = Instant::now();
    let mut hung = worker(program, arguments, Duration::from_millis(500));
    let late = hung.analyse(&sky()).unwrap_err();
    // ping talks, which is no reply either
    assert!(
        late.contains("did not finish") || (cfg!(windows) && late.contains("ended early")),
        "{late}"
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(hung.process(), None);

    // one that ends with the frame in hand
    let mut gone = worker(PROGRAM, &["--version"], Duration::from_secs(30));
    let ended = gone.analyse(&sky()).unwrap_err();
    assert!(ended.contains("ended early"), "{ended}");

    let mut none = worker("no-such-program", &[], Duration::from_secs(5));
    assert!(
        none.analyse(&sky())
            .unwrap_err()
            .contains("could not start")
    );
}
