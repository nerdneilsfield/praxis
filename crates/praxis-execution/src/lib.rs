//! Cancellation, interactive PTY terminals, and OS sandboxes.

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub mod cancel;
pub mod ports;
pub mod pty;
pub mod sandbox;
