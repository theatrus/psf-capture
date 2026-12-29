//! ASCOM Alpaca devices. The device owner runs the blocking client.
//! Only connected hardware receives motion commands.
mod rotator;
mod wire;
pub use rotator::Rotator;
