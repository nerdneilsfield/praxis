//! JSON-RPC 2.0 client over Unix domain sockets and child-process stdio.

use super::{
    PROTOCOL_VERSION, build_id,
    types::{
        ClientInfo, DaemonStatusResult, DaemonStopResult, EventsWatchParams, ForumCreatePostParams,
        ForumCreatePostResult, ForumCreateReplyParams, ForumCreateReplyResult,
        ForumDeletePostParams, ForumDeletePostResult, ForumFavoriteParams, ForumFavoriteResult,
        ForumGetParams, ForumGetResult, ForumListParams, ForumListResult, ForumUpdatePostParams,
        ForumUpdatePostResult, InitializeParams, InitializeResult, SessionArchiveParams,
        SessionArchiveResult, SessionNotification, SessionSubscribeParams, SessionsListParams,
        SessionsListResult, WatchNotification, WorkspaceCreateParams, WorkspaceCreateResult,
    },
};
#[cfg(feature = "local")]
use crate::daemon;
use crate::history;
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
use serde_json::{Value, value::RawValue};
#[cfg(feature = "local")]
use std::path::{Path, PathBuf};
use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
#[cfg(feature = "local")]
use tokio::net::UnixStream;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    process::{Child, Command},
};

/// Effectively disable request timeouts so human-gated requests like
/// `session/revert` do not abort while waiting for a decision.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(365 * 24 * 60 * 60);

struct LineSender<W> {
    writer: W,
    buf: Vec<u8>,
}

impl<W> TransportSenderT for LineSender<W>
where
    W: AsyncWrite + Unpin + Send + 'static,
{
    type Error = io::Error;

    async fn send(&mut self, msg: String) -> std::result::Result<(), Self::Error> {
        self.buf.clear();
        self.buf.extend_from_slice(msg.as_bytes());
        self.buf.push(b'\n');
        self.writer.write_all(&self.buf).await?;
        self.writer.flush().await
    }

    async fn close(&mut self) -> std::result::Result<(), Self::Error> {
        self.writer.shutdown().await
    }
}

struct LineReceiver<R> {
    reader: BufReader<R>,
    started: bool,
    line: String,
}

impl<R> TransportReceiverT for LineReceiver<R>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    type Error = io::Error;

    async fn receive(&mut self) -> std::result::Result<ReceivedMessage, Self::Error> {
        loop {
            self.line.clear();
            let n = self.reader.read_line(&mut self.line).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "RPC connection closed",
                ));
            }
            let trimmed = self.line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                continue;
            }
            // Ignore any greeting/motd written to stdout by the remote login shell
            // before `exec praxis daemon proxy` emits the first JSON-RPC frame,
            // including prefixes without a trailing newline (e.g. `printf 'hi'`).
            if !self.started {
                let Some(pos) = trimmed.find("{\"jsonrpc\"") else {
                    continue;
                };
                self.started = true;
                return Ok(ReceivedMessage::Text(trimmed[pos..].to_owned()));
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

#[derive(Debug)]
pub struct ClientTransportError {
    pub message: String,
    pub io_kind: Option<io::ErrorKind>,
    #[cfg(feature = "local")]
    transient_disconnect: bool,
}

impl ClientTransportError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            io_kind: None,
            #[cfg(feature = "local")]
            transient_disconnect: false,
        }
    }

    #[cfg(feature = "local")]
    fn is_transient_disconnect(&self) -> bool {
        self.transient_disconnect
    }
}

impl std::fmt::Display for ClientTransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ClientTransportError {}

impl From<io::Error> for ClientTransportError {
    fn from(err: io::Error) -> Self {
        let kind = err.kind();
        Self {
            io_kind: Some(kind),
            message: err.to_string(),
            #[cfg(feature = "local")]
            transient_disconnect: matches!(
                kind,
                io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::UnexpectedEof
            ),
        }
    }
}

impl From<RpcClientError> for ClientTransportError {
    fn from(err: RpcClientError) -> Self {
        #[cfg(feature = "local")]
        let transient_disconnect = matches!(
            err,
            RpcClientError::Transport(_) | RpcClientError::RestartNeeded(_)
        );
        Self {
            message: rpc_error_message(&err),
            io_kind: None,
            #[cfg(feature = "local")]
            transient_disconnect,
        }
    }
}

impl From<String> for ClientTransportError {
    fn from(err: String) -> Self {
        Self::new(err)
    }
}

impl From<&str> for ClientTransportError {
    fn from(err: &str) -> Self {
        Self::new(err)
    }
}

pub type SendResult<T> = std::result::Result<T, ClientTransportError>;

impl RpcClient {
    #[cfg(feature = "local")]
    /// Connect to a local daemon Unix socket and perform `initialize`.
    pub async fn connect_unix(
        socket: &Path,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
        build: Option<String>,
    ) -> SendResult<Self> {
        let stream = UnixStream::connect(socket).await?;
        let (reader, writer) = stream.into_split();
        Self::connect_streams(reader, writer, None, client_name, client_version, build).await
    }

    /// Spawn a stdio transport child (such as `praxis daemon proxy` or `ssh -T -- HOST ...`)
    /// and perform `initialize` over its stdin/stdout.
    pub async fn connect_stdio_command(
        command: &mut Command,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
        build: Option<String>,
    ) -> SendResult<Self> {
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().ok_or("child stdin unavailable")?;
        let stdout = child.stdout.take().ok_or("child stdout unavailable")?;
        let stderr_ring: Arc<Mutex<VecDeque<String>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(16)));
        let stderr_handle = child.stderr.take().map(|stderr| {
            let ring = Arc::clone(&stderr_ring);
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let text = String::from_utf8_lossy(&buf);
                            let line = text.trim_end_matches(['\r', '\n']);
                            if line.is_empty() {
                                continue;
                            }
                            tracing::warn!(target: "praxis::rpc::ssh", line = %line, "remote stderr");
                            let mut guard = ring.lock().unwrap_or_else(|e| e.into_inner());
                            if guard.len() == 16 {
                                guard.pop_front();
                            }
                            guard.push_back(line.to_owned());
                        }
                    }
                }
            })
        });
        match Self::connect_streams(
            stdout,
            stdin,
            Some(child),
            client_name,
            client_version,
            build,
        )
        .await
        {
            Ok(client) => Ok(client),
            Err(mut err) => {
                if let Some(handle) = stderr_handle {
                    let _ = tokio::time::timeout(Duration::from_millis(100), handle).await;
                }
                let lines: Vec<String> = stderr_ring
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .cloned()
                    .collect();
                if !lines.is_empty() {
                    err.message = format!("{}\nremote stderr:\n{}", err.message, lines.join("\n"));
                }
                Err(err)
            }
        }
    }

    /// Build a client over an arbitrary async reader/writer pair and perform `initialize`.
    pub async fn connect_streams<R, W>(
        reader: R,
        writer: W,
        child: Option<Child>,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
        build: Option<String>,
    ) -> SendResult<Self>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let client = ClientBuilder::default()
            .request_timeout(REQUEST_TIMEOUT)
            .build_with_tokio(
                LineSender {
                    writer,
                    buf: Vec::new(),
                },
                LineReceiver {
                    reader: BufReader::new(reader),
                    started: false,
                    line: String::new(),
                },
            );
        let params = InitializeParams {
            client: ClientInfo {
                name: client_name.into(),
                version: client_version.into(),
            },
            build,
            surface: None,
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

    pub async fn session_archive(
        &self,
        session_id: &str,
        archived: bool,
    ) -> std::result::Result<SessionArchiveResult, RpcClientError> {
        self.inner
            .request(
                "session/archive",
                NamedParams(SessionArchiveParams {
                    session_id: session_id.to_owned(),
                    archived,
                    origin: None,
                }),
            )
            .await
    }

    pub async fn forum_list(
        &self,
        params: ForumListParams,
    ) -> std::result::Result<ForumListResult, RpcClientError> {
        self.inner.request("forum/list", NamedParams(params)).await
    }

    pub async fn forum_get(
        &self,
        params: ForumGetParams,
    ) -> std::result::Result<ForumGetResult, RpcClientError> {
        self.inner.request("forum/get", NamedParams(params)).await
    }

    pub async fn forum_post(
        &self,
        params: ForumCreatePostParams,
    ) -> std::result::Result<ForumCreatePostResult, RpcClientError> {
        self.inner.request("forum/post", NamedParams(params)).await
    }

    pub async fn forum_reply(
        &self,
        params: ForumCreateReplyParams,
    ) -> std::result::Result<ForumCreateReplyResult, RpcClientError> {
        self.inner.request("forum/reply", NamedParams(params)).await
    }

    pub async fn forum_update(
        &self,
        params: ForumUpdatePostParams,
    ) -> std::result::Result<ForumUpdatePostResult, RpcClientError> {
        self.inner
            .request("forum/update", NamedParams(params))
            .await
    }

    pub async fn forum_delete(
        &self,
        params: ForumDeletePostParams,
    ) -> std::result::Result<ForumDeletePostResult, RpcClientError> {
        self.inner
            .request("forum/delete", NamedParams(params))
            .await
    }

    pub async fn forum_favorite(
        &self,
        params: ForumFavoriteParams,
    ) -> std::result::Result<ForumFavoriteResult, RpcClientError> {
        self.inner
            .request("forum/favorite", NamedParams(params))
            .await
    }

    pub async fn workspace_create(
        &self,
        params: WorkspaceCreateParams,
    ) -> std::result::Result<WorkspaceCreateResult, RpcClientError> {
        self.inner
            .request("workspace/create", NamedParams(params))
            .await
    }

    pub async fn subscribe_session(
        &self,
        session_id: impl Into<String>,
        after: i64,
    ) -> std::result::Result<Subscription<SessionNotification>, RpcClientError> {
        self.subscribe_session_with(session_id, after, false).await
    }

    pub async fn subscribe_session_snapshot(
        &self,
        session_id: impl Into<String>,
    ) -> std::result::Result<Subscription<SessionNotification>, RpcClientError> {
        self.subscribe_session_with(session_id, 0, true).await
    }

    async fn subscribe_session_with(
        &self,
        session_id: impl Into<String>,
        after: i64,
        snapshot_only: bool,
    ) -> std::result::Result<Subscription<SessionNotification>, RpcClientError> {
        self.inner
            .subscribe(
                "session/subscribe",
                NamedParams(SessionSubscribeParams {
                    snapshot_only,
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

/// Remote command run over SSH so POSIX env files (`~/.local/bin/env`,
/// `~/.cargo/env`), standard user/Homebrew bin directories, and the remote
/// default login shell profile (which reads `~/.profile` in `$SHELL`) are
/// loaded before invoking `praxis daemon proxy`, with an interactive fallback
/// for `bash`/`zsh` when `praxis` is only configured in `~/.bashrc` or `~/.zshrc`.
pub(crate) const REMOTE_PROXY_COMMAND: &str = r#"exec sh -c 'for f in "$HOME/.local/bin/env" "$HOME/.cargo/env"; do [ -r "$f" ] && . "$f" >/dev/null 2>&1; done; for d in "$HOME/.local/bin" "$HOME/.cargo/bin" /opt/homebrew/bin /home/linuxbrew/.linuxbrew/bin "$HOME/.linuxbrew/bin" /usr/local/bin; do case ":$PATH:" in *":$d:"*) ;; *) [ -d "$d" ] && PATH="$PATH:$d" ;; esac; done; export PATH; s="${SHELL:-/bin/sh}"; export SHELL="$s"; run="if command -v praxis >/dev/null 2>&1; then exec praxis daemon proxy; elif command -v praxis-local >/dev/null 2>&1; then exec praxis-local daemon proxy; fi"; case "${s##*/}" in bash|zsh) exec "$s" -l -c "$run; exec \"\$SHELL\" -i -c \"$run; exec praxis daemon proxy\"" ;; *) exec "$s" -l -c "$run; exec praxis daemon proxy" ;; esac'"#;

/// Where a client sends JSON-RPC requests: local `daemon.sock` or `ssh -T -- HOST`
/// running `praxis daemon proxy` inside the remote default login shell.
#[derive(Clone, Debug)]
pub enum RpcTarget {
    #[cfg(feature = "local")]
    Local {
        state_dir: PathBuf,
        config: Option<PathBuf>,
    },
    Remote {
        host: String,
    },
}

impl RpcTarget {
    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote { .. })
    }

    pub fn remote_host(&self) -> Option<&str> {
        match self {
            #[cfg(feature = "local")]
            Self::Local { .. } => None,
            Self::Remote { host } => Some(host),
        }
    }

    pub async fn connect(
        &self,
        auto_start: bool,
        client_name: &str,
    ) -> SendResult<Option<RpcClient>> {
        let _ = auto_start;
        match self {
            #[cfg(feature = "local")]
            Self::Local { state_dir, config } => {
                connect_local_rpc(state_dir, config.as_deref(), auto_start, client_name).await
            }
            Self::Remote { host } => {
                tracing::debug!(host = %host, "connecting remote daemon over ssh");
                let mut cmd = Command::new("ssh");
                // `--` keeps a host that starts with `-` from being read as an option.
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
                ]);
                let client = RpcClient::connect_stdio_command(
                    &mut cmd,
                    client_name,
                    env!("CARGO_PKG_VERSION"),
                    Some(build_id().to_owned()),
                )
                .await?;
                Ok(Some(client))
            }
        }
    }

    pub async fn connect_required(
        &self,
        auto_start: bool,
        client_name: &str,
    ) -> SendResult<RpcClient> {
        self.connect(auto_start, client_name).await?.ok_or_else(|| {
            ClientTransportError::new("no daemon is listening on this state directory")
        })
    }
}

fn build_matches(info: &InitializeResult) -> bool {
    info.build_match && info.build == build_id()
}

pub fn warn_remote_mismatch(client: &RpcClient) {
    let info = client.initialize_info();
    if !build_matches(info) {
        let s = crate::cli_style::Style::stderr();
        eprintln!(
            "{} {} remote daemon build ({}) differs from local client ({}); continuing",
            s.bold("praxis:"),
            s.warn("warning:"),
            info.build,
            build_id()
        );
    }
}

#[cfg(feature = "local")]
pub async fn status_local(state: &Path) -> SendResult<Option<DaemonStatusResult>> {
    let Some(client) = try_connect_local(state, "praxis").await? else {
        return Ok(None);
    };
    Ok(Some(client.daemon_status().await?))
}

#[cfg(feature = "local")]
pub enum StopLocal {
    NotRunning,
    Stopped(Option<InitializeResult>),
}

#[cfg(feature = "local")]
pub async fn stop_local(state: &Path) -> SendResult<StopLocal> {
    let client = match try_connect_local(state, "praxis").await {
        Ok(Some(client)) => client,
        Ok(None) => return Ok(StopLocal::NotRunning),
        Err(err) if err.is_transient_disconnect() => {
            daemon::wait_until_stopped_async(state)
                .await
                .map_err(|e| e.to_string())?;
            return Ok(StopLocal::Stopped(None));
        }
        Err(err) => return Err(err),
    };
    let info = client.initialize_info().clone();
    match client.daemon_stop().await {
        Ok(_) => {}
        Err(RpcClientError::Transport(_) | RpcClientError::RestartNeeded(_)) => {}
        Err(err) => return Err(err.into()),
    }
    drop(client);
    daemon::wait_until_stopped_async(state)
        .await
        .map_err(|e| e.to_string())?;
    Ok(StopLocal::Stopped(Some(info)))
}

#[cfg(feature = "local")]
pub(crate) async fn stop_outdated_local(state: &Path) -> SendResult<Option<InitializeResult>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut stopped = None;
    loop {
        match try_connect_local(state, "praxis-daemon").await {
            Ok(None) => return Ok(stopped),
            Ok(Some(client)) => {
                if build_matches(client.initialize_info()) {
                    return Err(format!(
                        "{} is already served by a running daemon",
                        daemon::socket_path(state).display()
                    )
                    .into());
                }
                let info = client.initialize_info().clone();
                match client.daemon_stop().await {
                    Ok(_) => {
                        drop(client);
                        daemon::wait_until_stopped_async(state)
                            .await
                            .map_err(|e| e.to_string())?;
                        return Ok(Some(info));
                    }
                    Err(RpcClientError::Transport(_) | RpcClientError::RestartNeeded(_)) => {
                        stopped = Some(info);
                        drop(client);
                    }
                    Err(err) => return Err(err.into()),
                }
            }
            Err(err) if err.is_transient_disconnect() => {}
            Err(err) => return Err(err),
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("daemon did not stop".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[cfg(feature = "local")]
async fn ensure_local_client(
    state: &Path,
    config: Option<&Path>,
    client_name: &str,
    keep_busy_outdated: bool,
) -> SendResult<(&'static str, RpcClient, Option<InitializeResult>)> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut replaced = None;
    loop {
        match try_connect_local(state, client_name).await {
            Ok(None) => break,
            Ok(Some(client)) => {
                if build_matches(client.initialize_info()) {
                    return Ok(("running", client, None));
                }
                let old_info = client.initialize_info().clone();
                match client.daemon_stop().await {
                    Ok(_) => {
                        replaced = Some(old_info);
                        drop(client);
                        daemon::wait_until_stopped_async(state)
                            .await
                            .map_err(|e| e.to_string())?;
                        break;
                    }
                    Err(err)
                        if keep_busy_outdated
                            && rpc_error_code(&err).as_deref() == Some("busy") =>
                    {
                        return Ok(("running", client, None));
                    }
                    Err(RpcClientError::Transport(_) | RpcClientError::RestartNeeded(_)) => {
                        replaced = Some(old_info);
                        drop(client);
                    }
                    Err(err) => return Err(err.into()),
                }
            }
            Err(err) if err.is_transient_disconnect() => {}
            Err(err) => return Err(err),
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("daemon did not stop".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tracing::debug!(state_dir = %state.display(), "starting local daemon");
    let client = start_fresh_local_client(state, config, client_name).await?;
    Ok(("started", client, replaced))
}

#[cfg(feature = "local")]
pub async fn ensure_local(
    state: &Path,
    config: Option<&Path>,
) -> SendResult<(&'static str, DaemonStatusResult, Option<InitializeResult>)> {
    let (label, client, replaced) = ensure_local_client(state, config, "praxis", false).await?;
    let status = client.daemon_status().await?;
    Ok((label, status, replaced))
}

#[cfg(feature = "local")]
async fn try_reuse_concurrent_start(
    state: &Path,
    client_name: &str,
) -> SendResult<Option<RpcClient>> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    loop {
        match try_connect_local(state, client_name).await {
            Ok(Some(client)) if build_matches(client.initialize_info()) => return Ok(Some(client)),
            Ok(_) => return Ok(None),
            Err(err) if err.is_transient_disconnect() => {}
            Err(_) => return Ok(None),
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[cfg(feature = "local")]
async fn start_fresh_local_client(
    state: &Path,
    config: Option<&Path>,
    client_name: &str,
) -> SendResult<RpcClient> {
    let mut child = daemon::spawn_background(state, config).map_err(|e| e.to_string())?;
    let sock = daemon::socket_path(state);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut delay = Duration::from_millis(5);
    loop {
        match try_connect_local(state, client_name).await {
            Ok(Some(client)) => {
                if build_matches(client.initialize_info()) {
                    return Ok(client);
                }
                let info = client.initialize_info();
                return Err(format!(
                    "daemon pid {} started with version {} (build {})",
                    info.pid, info.version, info.build
                )
                .into());
            }
            Ok(None) => {}
            Err(err) if err.is_transient_disconnect() && tokio::time::Instant::now() < deadline => {
            }
            Err(err) => return Err(err),
        }
        if let Some(exit) = child.try_wait()? {
            if let Some(client) = try_reuse_concurrent_start(state, client_name).await? {
                return Ok(client);
            }
            let stderr_path = state.join("daemon.stderr");
            let log = std::fs::read_to_string(&stderr_path).unwrap_or_default();
            let log = log.trim();
            return Err(if log.is_empty() {
                format!("daemon exited before accepting connections ({exit})").into()
            } else {
                format!("daemon exited before accepting connections ({exit}): {log}").into()
            });
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!("daemon did not accept connections on {}", sock.display()).into());
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_millis(20));
    }
}

#[cfg(feature = "local")]
pub async fn start_fresh_local(
    state: &Path,
    config: Option<&Path>,
) -> SendResult<DaemonStatusResult> {
    let client = start_fresh_local_client(state, config, "praxis").await?;
    Ok(client.daemon_status().await?)
}

#[cfg(feature = "local")]
async fn try_connect_local(state: &Path, client_name: &str) -> SendResult<Option<RpcClient>> {
    let sock = daemon::socket_path(state);
    match RpcClient::connect_unix(
        &sock,
        client_name,
        env!("CARGO_PKG_VERSION"),
        Some(build_id().to_owned()),
    )
    .await
    {
        Ok(client) => Ok(Some(client)),
        Err(error)
            if matches!(
                error.io_kind,
                Some(
                    io::ErrorKind::NotFound
                        | io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::InvalidInput
                )
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[cfg(feature = "local")]
async fn connect_local_rpc(
    state: &Path,
    config: Option<&Path>,
    auto_start: bool,
    client_name: &str,
) -> SendResult<Option<RpcClient>> {
    if !auto_start {
        if !daemon::socket_path(state).exists() {
            return Ok(None);
        }
        return try_connect_local(state, client_name).await;
    }
    let (_, client, _) = ensure_local_client(state, config, client_name, true).await?;
    Ok(Some(client))
}

pub fn rpc_error_code(err: &RpcClientError) -> Option<String> {
    let RpcClientError::Call(obj) = err else {
        return None;
    };
    obj.data()
        .and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok())
        .and_then(|val| val["code"].as_str().map(str::to_owned))
}

pub fn rpc_error_message(err: &RpcClientError) -> String {
    match err {
        RpcClientError::Call(obj) => obj.message().to_owned(),
        other => other.to_string(),
    }
}

pub fn rpc_error(err: RpcClientError) -> ClientTransportError {
    err.into()
}

pub(crate) fn watch_to_event(notif: &WatchNotification) -> Option<(String, history::Event)> {
    match notif {
        WatchNotification::Event {
            session_id,
            seq,
            cursor,
            at,
            turn_id,
            kind,
            payload,
            ..
        } => Some((
            session_id.clone(),
            history::Event {
                seq: *seq,
                cursor: *cursor,
                at: at.clone(),
                turn: turn_id.clone(),
                kind: kind.clone(),
                payload: payload.clone(),
            },
        )),
        WatchNotification::State { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn line_receiver_skips_login_shell_banners_before_jsonrpc() {
        let stream = io::Cursor::new(
            b"\nWelcome to Ubuntu\nMOTD line {not rpc}\nbanner-no-newline{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\nnext line\n"
                .as_slice(),
        );
        let mut receiver = LineReceiver {
            reader: BufReader::new(stream),
            started: false,
            line: String::new(),
        };
        let first = receiver.receive().await.unwrap();
        assert!(matches!(
            first,
            ReceivedMessage::Text(ref s) if s == "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}"
        ));
        let second = receiver.receive().await.unwrap();
        assert!(matches!(second, ReceivedMessage::Text(ref s) if s == "next line"));
    }

    #[cfg(unix)]
    #[test]
    fn remote_proxy_command_loads_user_env_files() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Stdio;

        let base = std::env::temp_dir().join(format!("px-remote-cmd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let custom_bin = base.join("custom-bin");
        let local_bin = home.join(".local/bin");
        std::fs::create_dir_all(&custom_bin).unwrap();
        std::fs::create_dir_all(&local_bin).unwrap();

        let stub = custom_bin.join("praxis");
        std::fs::write(
            &stub,
            "#!/bin/sh\nIFS= read -r line\nprintf 'ARGS:%s|STDIN:%s\\n' \"$*\" \"$line\"\n",
        )
        .unwrap();
        let mut perms = std::fs::metadata(&stub).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub, perms).unwrap();

        std::fs::write(
            local_bin.join("env"),
            format!("export PATH=\"{}:$PATH\"\n", custom_bin.display()),
        )
        .unwrap();

        // Remove host system bin dirs in the test command so a globally
        // installed `praxis` on the developer machine does not shadow the
        // isolated `praxis-local` fallback check.
        let isolated_cmd = REMOTE_PROXY_COMMAND
            .replace(" /opt/homebrew/bin", "")
            .replace(" /home/linuxbrew/.linuxbrew/bin", "")
            .replace(" \"$HOME/.linuxbrew/bin\"", "")
            .replace(" /usr/local/bin", "");
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&isolated_cmd)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("SHELL", "/bin/sh")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            stdin
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
                .unwrap();
        }
        let output = child.wait_with_output().unwrap();
        let _ = std::fs::remove_dir_all(&base);

        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            stdout.trim(),
            "ARGS:daemon proxy|STDIN:{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn remote_proxy_command_falls_back_to_praxis_local() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Stdio;

        let base = std::env::temp_dir().join(format!("px-remote-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let custom_bin = base.join("custom-bin");
        let local_bin = home.join(".local/bin");
        std::fs::create_dir_all(&custom_bin).unwrap();
        std::fs::create_dir_all(&local_bin).unwrap();

        let stub = custom_bin.join("praxis-local");
        std::fs::write(
            &stub,
            "#!/bin/sh\nIFS= read -r line\nprintf 'LOCAL:%s|STDIN:%s\\n' \"$*\" \"$line\"\n",
        )
        .unwrap();
        let mut perms = std::fs::metadata(&stub).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub, perms).unwrap();

        std::fs::write(
            local_bin.join("env"),
            format!("export PATH=\"{}:$PATH\"\n", custom_bin.display()),
        )
        .unwrap();

        // Remove host system bin dirs in the test command so a globally
        // installed `praxis` on the developer machine does not shadow the
        // isolated `praxis-local` fallback check.
        let isolated_cmd = REMOTE_PROXY_COMMAND
            .replace(" /opt/homebrew/bin", "")
            .replace(" /home/linuxbrew/.linuxbrew/bin", "")
            .replace(" \"$HOME/.linuxbrew/bin\"", "")
            .replace(" /usr/local/bin", "");
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&isolated_cmd)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("SHELL", "/bin/sh")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            stdin
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
                .unwrap();
        }
        let output = child.wait_with_output().unwrap();
        let _ = std::fs::remove_dir_all(&base);

        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            stdout.trim(),
            "LOCAL:daemon proxy|STDIN:{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}"
        );
    }
}
