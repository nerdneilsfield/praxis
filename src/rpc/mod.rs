//! JSON-RPC 2.0 protocol layer for daemon clients and remote proxies.

pub mod client;
pub mod format;
#[cfg(any(feature = "local", feature = "web"))]
pub(crate) mod owner;
#[cfg(feature = "local")]
mod handlers;
#[cfg(feature = "local")]
pub mod proxy;
#[cfg(feature = "local")]
pub mod schema;
#[cfg(feature = "local")]
pub mod server;
pub mod types;

use jsonrpsee::types::ErrorObjectOwned;
use types::{RpcErrorCode, RpcErrorData};

pub const PROTOCOL_VERSION: u32 = 1;

/// Compile-time build identifier shared across binaries built from the same source.
pub fn build_id() -> &'static str {
    env!("PRAXIS_BUILD_ID")
}

/// Construct a `-32000` JSON-RPC error with a structured `data.code`.
pub fn rpc_error(code: RpcErrorCode, message: impl Into<String>) -> ErrorObjectOwned {
    ErrorObjectOwned::owned(-32000, message, Some(RpcErrorData { code }))
}
