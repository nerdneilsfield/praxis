//! JSON-RPC 2.0 protocol layer for daemon clients and remote proxies.

pub mod client;
pub mod format;
#[cfg(feature = "local")]
mod handlers;
#[cfg(any(feature = "local", feature = "web"))]
pub(crate) mod owner;
#[cfg(feature = "local")]
pub mod proxy;
#[cfg(feature = "local")]
pub mod schema;
#[cfg(feature = "local")]
pub mod server;
pub mod types;

pub use praxis_client::{PROTOCOL_VERSION, rpc_error};

/// Compile-time build identifier shared across binaries built from the same source.
pub fn build_id() -> &'static str {
    env!("PRAXIS_BUILD_ID")
}
