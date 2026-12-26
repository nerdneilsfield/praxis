//! Praxis JSON-RPC protocol and async transports.
pub mod client;
pub mod protocol;
pub mod schedule;
pub mod values;
pub use client::RpcClient;

use jsonrpsee::types::ErrorObjectOwned;
use protocol::{RpcErrorCode, RpcErrorData};

pub const PROTOCOL_VERSION: u32 = 2;

/// Construct a `-32000` JSON-RPC error with a structured `data.code`.
pub fn rpc_error(code: RpcErrorCode, message: impl Into<String>) -> ErrorObjectOwned {
    ErrorObjectOwned::owned(-32000, message, Some(RpcErrorData { code }))
}
