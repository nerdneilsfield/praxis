//! JSON-RPC 2.0 protocol layer for daemon clients and remote proxies.

pub mod client;
pub mod format;
#[cfg(feature = "local")]
mod fingerprint;
#[cfg(feature = "local")]
mod handlers;
#[cfg(feature = "local")]
pub mod proxy;
#[cfg(feature = "local")]
pub use praxis_protocol::schema;
#[cfg(feature = "local")]
pub mod server;
pub use praxis_protocol::protocol as types;

pub use praxis_protocol::{PROTOCOL_VERSION, rpc_error};

/// Shared by the daemon, embedded clients and the CLI.
pub fn build_id() -> &'static str {
    env!("PRAXIS_BUILD_ID")
}
