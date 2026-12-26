//! Praxis JSON-RPC wire types and protocol constants.
pub mod protocol;
pub mod schedule;
#[cfg(feature = "schema")]
pub mod schema;
pub mod values;

use jsonrpsee_types::ErrorObjectOwned;
use protocol::{RpcErrorCode, RpcErrorData};

pub const PROTOCOL_VERSION: u32 = 2;

/// Construct a `-32000` JSON-RPC error with a structured `data.code`.
pub fn rpc_error(code: RpcErrorCode, message: impl Into<String>) -> ErrorObjectOwned {
    ErrorObjectOwned::owned(-32000, message, Some(RpcErrorData { code }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn business_error_preserves_wire_code() {
        let error = rpc_error(RpcErrorCode::AlreadyResolved, "closed");
        assert_eq!(
            json!(error),
            json!({"code": -32000, "message": "closed", "data": {"code": "already_resolved"}})
        );
    }
}
