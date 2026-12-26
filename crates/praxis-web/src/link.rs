//! The gateway's connection to a daemon. The host picks the path (local socket or SSH
//! proxy), starts a local daemon when needed and owns the transports behind this trait.

use praxis_client::RpcClient;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{future::Future, pin::Pin, sync::Arc};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::{Child, ChildStderr},
};

pub type LinkFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One dedicated NDJSON byte stream for a browser WebSocket. Closing or dropping it
/// closes the Unix socket or kills the SSH proxy child.
pub struct RawUpstream {
    pub reader: Box<dyn AsyncRead + Unpin + Send>,
    pub writer: Box<dyn AsyncWrite + Unpin + Send>,
    pub stderr: Option<ChildStderr>,
    pub _child: Option<Child>,
}

pub trait DaemonLink: Send + Sync {
    /// A JSON-RPC request on the shared media connection, reconnecting once if dropped.
    fn request<'a>(
        &'a self,
        method: &'a str,
        params: Value,
    ) -> LinkFuture<'a, std::result::Result<Value, String>>;
    /// A shared persistent client for multiplexed `ports/tunnel` streams.
    fn tunnel_client(&self) -> LinkFuture<'_, std::result::Result<Arc<RpcClient>, String>>;
    /// Drop the cached tunnel client if it still points to `failed`, so the next tunnel
    /// connection opens a fresh transport without disturbing a newer client.
    fn invalidate_tunnel_client<'a>(&'a self, failed: &'a Arc<RpcClient>) -> LinkFuture<'a, ()>;
    /// Make sure the daemon is reachable (and started, when it is local).
    fn ensure_ready(&self) -> LinkFuture<'_, std::result::Result<(), String>>;
    /// Open a dedicated raw NDJSON stream for one WebSocket connection.
    fn open_raw_stream(&self) -> LinkFuture<'_, std::result::Result<RawUpstream, String>>;
}

impl dyn DaemonLink {
    /// One JSON-RPC request on the shared media connection, typed at the call site.
    pub async fn media_request<P, R>(
        &self,
        method: &str,
        params: P,
    ) -> std::result::Result<R, String>
    where
        P: Serialize + Clone + Send,
        R: DeserializeOwned,
    {
        let params = serde_json::to_value(params).map_err(|err| err.to_string())?;
        serde_json::from_value(self.request(method, params).await?).map_err(|err| err.to_string())
    }
}
