//! The host's daemon connection behind `praxis_web::DaemonLink`: the local Unix socket
//! (starting the daemon when needed) or an SSH proxy chosen by `RpcTarget`.

use crate::rpc::client::{REMOTE_PROXY_COMMAND, RpcClient, RpcTarget};
use praxis_web::link::{DaemonLink, LinkFuture, RawUpstream};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{process::Command, sync::Mutex};

const MEDIA_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const MEDIA_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Upstream {
    target: RpcTarget,
    media_client: Mutex<Option<RpcClient>>,
    tunnel_client: Mutex<Option<Arc<RpcClient>>>,
}

impl Upstream {
    pub fn new(target: RpcTarget) -> Self {
        Self {
            target,
            media_client: Mutex::new(None),
            tunnel_client: Mutex::new(None),
        }
    }

    /// Return a shared persistent `RpcClient` for multiplexed `ports/tunnel` streams.
    pub async fn tunnel_client(&self) -> std::result::Result<Arc<RpcClient>, String> {
        let mut guard = self.tunnel_client.lock().await;
        if let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let client = tokio::time::timeout(
            MEDIA_CONNECT_TIMEOUT,
            self.target.connect_required(true, "praxis-web-port-tunnel"),
        )
        .await
        .map_err(|_| "port tunnel RPC connect timed out".to_owned())?
        .map_err(|err| err.to_string())?;
        let shared = Arc::new(client);
        *guard = Some(Arc::clone(&shared));
        Ok(shared)
    }

    /// Drop the cached tunnel client if it still points to `failed`, so the next
    /// tunnel connection opens a fresh transport without disturbing a newer client.
    pub async fn invalidate_tunnel_client(&self, failed: &Arc<RpcClient>) {
        let mut guard = self.tunnel_client.lock().await;
        if guard
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, failed))
        {
            *guard = None;
        }
    }

    /// Ensure the upstream daemon is reachable (and auto-started locally if needed).
    pub async fn ensure_ready(&self) -> std::result::Result<(), String> {
        let client = self
            .target
            .connect_required(true, "praxis-web-media")
            .await
            .map_err(|err| err.to_string())?;
        *self.media_client.lock().await = Some(client);
        Ok(())
    }

    /// Open a dedicated raw NDJSON stream for one WebSocket connection.
    /// Closing/dropping `RawUpstream` immediately closes the Unix socket or kills the SSH proxy child.
    pub async fn open_raw_stream(&self) -> std::result::Result<RawUpstream, String> {
        match &self.target {
            #[cfg(feature = "local")]
            RpcTarget::Local { state_dir, .. } => {
                let sock_path = crate::daemon::socket_path(state_dir);
                let stream = match tokio::net::UnixStream::connect(&sock_path).await {
                    Ok(s) => s,
                    Err(_) => {
                        // Daemon may have been restarted or stopped; wake it via connect_required.
                        self.ensure_ready().await?;
                        tokio::net::UnixStream::connect(&sock_path)
                            .await
                            .map_err(|err| {
                                format!(
                                    "failed to connect to daemon socket {}: {err}",
                                    sock_path.display()
                                )
                            })?
                    }
                };
                let (r, w) = stream.into_split();
                Ok(RawUpstream {
                    reader: Box::new(r),
                    writer: Box::new(w),
                    stderr: None,
                    _child: None,
                })
            }
            RpcTarget::Remote { host } => {
                let mut cmd = Command::new("ssh");
                cmd.args([
                    "-T",
                    "-o",
                    "ConnectTimeout=15",
                    "-o",
                    "ServerAliveInterval=15",
                    "-o",
                    "ServerAliveCountMax=3",
                    "--",
                    host,
                    REMOTE_PROXY_COMMAND,
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
                let mut child = cmd
                    .spawn()
                    .map_err(|err| format!("failed to spawn ssh proxy to {host}: {err}"))?;
                let stdout = child
                    .stdout
                    .take()
                    .ok_or_else(|| "ssh proxy stdout unavailable".to_owned())?;
                let stdin = child
                    .stdin
                    .take()
                    .ok_or_else(|| "ssh proxy stdin unavailable".to_owned())?;
                let stderr = child.stderr.take();
                Ok(RawUpstream {
                    reader: Box::new(stdout),
                    writer: Box::new(stdin),
                    stderr,
                    _child: Some(child),
                })
            }
        }
    }

    /// Execute one JSON-RPC request via the shared media `RpcClient`, reconnecting once if dropped.
    pub async fn media_request<P, R>(
        &self,
        method: &str,
        params: P,
    ) -> std::result::Result<R, String>
    where
        P: Serialize + Clone + Send,
        R: DeserializeOwned,
    {
        for attempt in 0..2 {
            let mut guard = self.media_client.lock().await;
            if guard.is_none() {
                let client = tokio::time::timeout(
                    MEDIA_CONNECT_TIMEOUT,
                    self.target.connect_required(true, "praxis-web-media"),
                )
                .await
                .map_err(|_| "media RPC connect timed out".to_owned())?
                .map_err(|err| err.to_string())?;
                *guard = Some(client);
            }
            let client = guard.as_ref().expect("connected media client");
            match tokio::time::timeout(
                MEDIA_REQUEST_TIMEOUT,
                client.request(method, params.clone()),
            )
            .await
            {
                Ok(Ok(val)) => return Ok(val),
                Ok(Err(err)) => {
                    let msg = err.to_string();
                    let transport_lost = matches!(
                        err,
                        crate::rpc::client::RpcClientError::Transport(_)
                            | crate::rpc::client::RpcClientError::RestartNeeded(_)
                    );
                    if transport_lost && attempt == 0 {
                        *guard = None;
                        continue;
                    }
                    return Err(msg);
                }
                Err(_) => {
                    *guard = None;
                    if attempt == 0 {
                        continue;
                    }
                    return Err(format!("media RPC request timed out: {method}"));
                }
            }
        }
        Err("media RPC client unavailable".to_owned())
    }
}

impl DaemonLink for Upstream {
    fn request<'a>(
        &'a self,
        method: &'a str,
        params: Value,
    ) -> LinkFuture<'a, std::result::Result<Value, String>> {
        Box::pin(self.media_request(method, params))
    }

    fn tunnel_client(&self) -> LinkFuture<'_, std::result::Result<Arc<RpcClient>, String>> {
        Box::pin(Upstream::tunnel_client(self))
    }

    fn invalidate_tunnel_client<'a>(&'a self, failed: &'a Arc<RpcClient>) -> LinkFuture<'a, ()> {
        Box::pin(Upstream::invalidate_tunnel_client(self, failed))
    }

    fn ensure_ready(&self) -> LinkFuture<'_, std::result::Result<(), String>> {
        Box::pin(Upstream::ensure_ready(self))
    }

    fn open_raw_stream(&self) -> LinkFuture<'_, std::result::Result<RawUpstream, String>> {
        Box::pin(Upstream::open_raw_stream(self))
    }
}
