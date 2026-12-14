//! JSON-RPC 2.0 client over Unix domain sockets and child-process stdio.

use super::{
    PROTOCOL_VERSION,
    types::{
        ClientInfo, DaemonStatusResult, DaemonStopResult, EventsWatchParams, InitializeParams,
        InitializeResult, SessionNotification, SessionSubscribeParams, SessionsListParams,
        SessionsListResult, WatchNotification,
    },
};
use crate::Result;
pub use jsonrpsee::core::client::Error as RpcClientError;
use jsonrpsee::{
    async_client::{Client, ClientBuilder},
    core::{
        client::{
            ClientT, ReceivedMessage, Subscription, SubscriptionClientT, TransportReceiverT,
            TransportSenderT,
        },
        params::ObjectParams,
        traits::ToRpcParams,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use std::{io, path::Path, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::UnixStream,
    process::{Child, Command},
};

/// Generous request timeout so human-gated requests like `session/revert` do
/// not abort while waiting for a decision.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

struct LineSender<W> {
    writer: W,
}

impl<W> TransportSenderT for LineSender<W>
where
    W: AsyncWrite + Unpin + Send + 'static,
{
    type Error = io::Error;

    async fn send(&mut self, msg: String) -> std::result::Result<(), Self::Error> {
        self.writer.write_all(msg.as_bytes()).await?;
        self.writer.write_all(b"\n").await?;
        self.writer.flush().await
    }

    async fn close(&mut self) -> std::result::Result<(), Self::Error> {
        self.writer.shutdown().await
    }
}

struct LineReceiver<R> {
    reader: BufReader<R>,
}

impl<R> TransportReceiverT for LineReceiver<R>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    type Error = io::Error;

    async fn receive(&mut self) -> std::result::Result<ReceivedMessage, Self::Error> {
        let mut line = String::new();
        loop {
            line.clear();
            let n = self.reader.read_line(&mut line).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "RPC connection closed",
                ));
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                continue;
            }
            return Ok(ReceivedMessage::Text(trimmed.to_owned()));
        }
    }
}

struct NamedParams<T>(T);

impl<T: Serialize> ToRpcParams for NamedParams<T> {
    fn to_rpc_params(self) -> std::result::Result<Option<Box<RawValue>>, serde_json::Error> {
        serde_json::value::to_raw_value(&self.0).map(Some)
    }
}

/// A long-lived JSON-RPC 2.0 client bound to a Unix socket or child-process stdio.
pub struct RpcClient {
    inner: Client,
    info: InitializeResult,
    _child: Option<Child>,
}

impl RpcClient {
    /// Connect to a local daemon Unix socket and perform `initialize`.
    pub async fn connect_unix(
        socket: &Path,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
        build: Option<String>,
    ) -> Result<Self> {
        let stream = UnixStream::connect(socket).await?;
        let (reader, writer) = stream.into_split();
        Self::connect_streams(reader, writer, None, client_name, client_version, build).await
    }

    /// Spawn a stdio transport child (such as `praxis daemon proxy` or `ssh -T HOST praxis daemon proxy`)
    /// and perform `initialize` over its stdin/stdout.
    pub async fn connect_stdio_command(
        command: &mut Command,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
        build: Option<String>,
    ) -> Result<Self> {
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().ok_or("child stdin unavailable")?;
        let stdout = child.stdout.take().ok_or("child stdout unavailable")?;
        Self::connect_streams(
            stdout,
            stdin,
            Some(child),
            client_name,
            client_version,
            build,
        )
        .await
    }

    /// Build a client over an arbitrary async reader/writer pair and perform `initialize`.
    pub async fn connect_streams<R, W>(
        reader: R,
        writer: W,
        child: Option<Child>,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
        build: Option<String>,
    ) -> Result<Self>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let client = ClientBuilder::default()
            .request_timeout(REQUEST_TIMEOUT)
            .build_with_tokio(
                LineSender { writer },
                LineReceiver {
                    reader: BufReader::new(reader),
                },
            );
        let params = InitializeParams {
            client: ClientInfo {
                name: client_name.into(),
                version: client_version.into(),
            },
            build,
        };
        let info: InitializeResult = client.request("initialize", NamedParams(params)).await?;
        if info.protocol != PROTOCOL_VERSION {
            return Err(format!(
                "RPC protocol version mismatch: daemon has {}, client expects {PROTOCOL_VERSION}",
                info.protocol
            )
            .into());
        }
        Ok(Self {
            inner: client,
            info,
            _child: child,
        })
    }

    pub fn initialize_info(&self) -> &InitializeResult {
        &self.info
    }

    pub fn inner(&self) -> &Client {
        &self.inner
    }

    pub async fn request<P: Serialize + Send, R: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
    ) -> std::result::Result<R, RpcClientError> {
        self.inner.request(method, NamedParams(params)).await
    }

    pub async fn subscribe<P: Serialize + Send, N: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
        unsubscribe: &str,
    ) -> std::result::Result<Subscription<N>, RpcClientError> {
        self.inner
            .subscribe(method, NamedParams(params), unsubscribe)
            .await
    }

    pub async fn daemon_status(&self) -> std::result::Result<DaemonStatusResult, RpcClientError> {
        self.inner
            .request("daemon/status", ObjectParams::new())
            .await
    }

    pub async fn daemon_stop(&self) -> std::result::Result<DaemonStopResult, RpcClientError> {
        self.inner.request("daemon/stop", ObjectParams::new()).await
    }

    pub async fn sessions_list(
        &self,
        params: SessionsListParams,
    ) -> std::result::Result<SessionsListResult, RpcClientError> {
        self.inner
            .request("sessions/list", NamedParams(params))
            .await
    }

    pub async fn subscribe_session(
        &self,
        session_id: impl Into<String>,
        after: i64,
    ) -> std::result::Result<Subscription<SessionNotification>, RpcClientError> {
        self.inner
            .subscribe(
                "session/subscribe",
                NamedParams(SessionSubscribeParams {
                    session_id: session_id.into(),
                    after,
                    origin: None,
                }),
                "session/unsubscribe",
            )
            .await
    }

    pub async fn subscribe_watch(
        &self,
        after: Option<i64>,
        workspace: Option<String>,
    ) -> std::result::Result<Subscription<WatchNotification>, RpcClientError> {
        self.inner
            .subscribe(
                "events/watch",
                NamedParams(EventsWatchParams {
                    after,
                    workspace,
                    origin: None,
                }),
                "events/unwatch",
            )
            .await
    }
}
