//! Run under tools/check_imagebytes.py. The server lives in a separate
//! process so only the capture client counts towards peak memory.
use capture_device::{Driver, Interrupt};
use capture_types::{AlpacaAddress, DeviceCommand, DeviceState};
use std::time::Instant;

fn main() {
    let port: u16 = std::env::args()
        .nth(1)
        .expect("Supply fixture port")
        .parse()
        .unwrap();
    let address = AlpacaAddress {
        address: format!("127.0.0.1:{port}"),
        number: 0,
    };
    let mut driver = capture_driver_alpaca::camera("Bench".into(), &address).unwrap();
    let DeviceState::Camera(state) = driver.state().unwrap() else {
        panic!()
    };
    assert_eq!(state.model.as_deref(), Some("ASCOM transfer fixture"));
    assert_eq!((state.width, state.height), (10_000, 6_000));
    let start = Instant::now();
    driver
        .command(&DeviceCommand::look(0.01), &Interrupt::default())
        .unwrap();
    let elapsed = start.elapsed();
    let frame = driver.frame().unwrap();
    assert_eq!(frame.pixels.len(), 60_000_000);
    // Verify the whole image, including the transpose, outside the timer.
    for (y, row) in frame.pixels.chunks_exact(frame.width).enumerate() {
        for (x, n) in row.iter().enumerate() {
            assert_eq!(*n, ((x % 16) * 4_000 + y) as u16, "({x}, {y})");
        }
    }
    driver.close();
    println!(
        "{}",
        serde_json::json!({"elapsed_ms":elapsed.as_millis(),"pixels":frame.pixels.len()})
    );
}
