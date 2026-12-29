//! Tomoshibi runtime with a pre-start RA algorithm hook.
//!
//! Only Session and its strongly typed Runner are local to this crate.
//! The drivers, events, protocols and guiding algorithms come from the
//! pinned dependencies. See the adjacent README for provenance.

pub use tomoshibi_runtime::{Command, CommandError, Event, EventRecord};
pub use tomoshibi_runtime::{clock, command, device, event};
pub mod runner;
pub mod session;
pub use runner::{Handle, Runner};
pub use session::{Session, SessionConfig};
