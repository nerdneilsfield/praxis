//! Host target selection, daemon lifecycle and history adaptation.
#[cfg(feature = "local")]
use super::types::DaemonStatusResult;
use super::{
    build_id,
    types::{InitializeResult, WatchNotification},
};
#[cfg(feature = "local")]
use crate::daemon;
use crate::history;
pub use praxis_client::client::*;
#[cfg(feature = "local")]
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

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
                let client = RpcClient::connect_ssh(
                    host,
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
            ClientTransportError::from("no daemon is listening on this state directory")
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
