//! Daemon transport for interpreter host calls.
use super::{RUNTIME, peer_closed};
use crate::{
    Result,
    cancel::Cancellation,
    daemon, host,
    rpc::{
        client::{RpcClient, RpcClientError},
        types::{
            AgentWaitNotification, AgentWaitParams, GroupWaitNotification, GroupWaitParams,
            PeerEventsParams, SessionAskNotification, SessionAskParams, SessionNotification,
        },
    },
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    io::Write,
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};

fn rpc_failure(err: RpcClientError) -> Box<dyn std::error::Error> {
    if let RpcClientError::Call(obj) = &err {
        let code = obj
            .data()
            .and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok())
            .and_then(|val| val["code"].as_str().map(str::to_owned));
        let static_code = match code.as_deref() {
            Some("not_found") => Some("not_found"),
            Some("busy") => Some("busy"),
            Some("already_resolved") => Some("already_resolved"),
            Some("denied") => Some("denied"),
            Some("limit") => Some("limit"),
            Some("invalid") => Some("invalid"),
            Some("failed") => Some("failed"),
            _ => None,
        };
        if let Some(code) = static_code {
            return host::failure(code, obj.message());
        }
        return obj.message().to_owned().into();
    }
    err.to_string().into()
}

async fn connect_host_rpc(state: &Path, caller: &str) -> Result<RpcClient> {
    let sock = daemon::socket_path(state);
    RpcClient::connect_agent(
        &sock,
        "praxis-host",
        env!("CARGO_PKG_VERSION"),
        None,
        caller,
    )
    .await
    .map_err(|_| "no daemon is listening on this state directory".into())
}

pub(super) fn daemon_call<P, R>(
    history: &crate::history::History,
    method: &str,
    params: P,
) -> Result<R>
where
    P: Serialize + Send,
    R: DeserializeOwned,
{
    RUNTIME.block_on(async {
        let client = connect_host_rpc(&history.state, &history.session).await?;
        client.request(method, params).await.map_err(rpc_failure)
    })
}

async fn next_sub_item<T: DeserializeOwned>(
    sub: &mut jsonrpsee::core::client::Subscription<T>,
    cancel: &Cancellation,
    stream: &UnixStream,
) -> Option<std::result::Result<T, serde_json::Error>> {
    loop {
        if cancel.is_cancelled() || peer_closed(stream) {
            return None;
        }
        tokio::select! {
            item = sub.next() => return item,
            () = cancel.cancelled() => return None,
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}

pub(super) fn stream_daemon_wait(
    state: &Path,
    caller: &str,
    ids: &[String],
    any: bool,
    timeout: Option<u64>,
    cancel: Cancellation,
    stream: UnixStream,
) {
    RUNTIME.block_on(async {
        let client = match connect_host_rpc(state, caller).await {
            Ok(client) => client,
            Err(error) => {
                host::respond(stream, Err(error));
                return;
            }
        };
        let mut sub = match client
            .subscribe::<_, AgentWaitNotification>(
                "agent/wait",
                AgentWaitParams {
                    session_id: caller.to_owned(),
                    session_ids: ids.to_vec(),
                    any: Some(any),
                    timeout,
                },
                "agent/wait/unwait",
            )
            .await
        {
            Ok(sub) => sub,
            Err(error) => {
                host::respond(stream, Err(rpc_failure(error)));
                return;
            }
        };
        while let Some(item) = next_sub_item(&mut sub, &cancel, &stream).await {
            match item {
                Ok(AgentWaitNotification::Event { event }) => {
                    let Ok(mut out) = stream.try_clone() else {
                        return;
                    };
                    if writeln!(out, "{}", json!({"event": event})).is_err() {
                        return;
                    }
                }
                Ok(AgentWaitNotification::Done {
                    finished,
                    timed_out,
                }) => {
                    host::respond(
                        stream,
                        Ok(json!({"finished": finished, "timed_out": timed_out})),
                    );
                    return;
                }
                Err(error) => {
                    host::respond(stream, Err(error.into()));
                    return;
                }
            }
        }
    });
}

pub(super) fn stream_daemon_ask(
    state: &Path,
    caller: &str,
    session: &str,
    text: &str,
    timeout: Option<u64>,
    cancel: Cancellation,
    stream: UnixStream,
) {
    RUNTIME.block_on(async {
        let client = match connect_host_rpc(state, caller).await {
            Ok(client) => client,
            Err(error) => {
                host::respond(stream, Err(error));
                return;
            }
        };
        let mut sub = match client
            .subscribe::<_, SessionAskNotification>(
                "session/ask",
                SessionAskParams {
                    session_id: caller.to_owned(),
                    target: session.to_owned(),
                    text: text.to_owned(),
                    timeout,
                },
                "session/ask/unwait",
            )
            .await
        {
            Ok(sub) => sub,
            Err(error) => {
                host::respond(stream, Err(rpc_failure(error)));
                return;
            }
        };
        match next_sub_item(&mut sub, &cancel, &stream).await {
            Some(Ok(SessionAskNotification::Done { text, timed_out })) => {
                host::respond(stream, Ok(json!({"text": text, "timed_out": timed_out})));
            }
            Some(Err(error)) => host::respond(stream, Err(error.into())),
            None if cancel.is_cancelled() || peer_closed(&stream) => {}
            None => host::respond(
                stream,
                Err(host::failure(
                    "failed",
                    "session.ask ended without an answer",
                )),
            ),
        }
    });
}

/// Rest until `duration` milliseconds pass or a message reaches this session.
/// Nothing is sent to the model meanwhile.
pub(super) fn stream_daemon_sleep(
    state: &Path,
    caller: &str,
    after: i64,
    duration: u64,
    cancel: Cancellation,
    stream: UnixStream,
) {
    RUNTIME.block_on(async {
        let client = match connect_host_rpc(state, caller).await {
            Ok(client) => client,
            Err(error) => {
                host::respond(stream, Err(error));
                return;
            }
        };
        let mut sub = match client
            .subscribe::<_, SessionNotification>(
                "session/events",
                PeerEventsParams {
                    session_id: caller.to_owned(),
                    target: caller.to_owned(),
                    after: Some(after),
                },
                "session/events/unwatch",
            )
            .await
        {
            Ok(sub) => sub,
            Err(error) => {
                host::respond(stream, Err(rpc_failure(error)));
                return;
            }
        };
        let started = Instant::now();
        let woken = tokio::time::timeout(Duration::from_millis(duration), async {
            loop {
                match next_sub_item(&mut sub, &cancel, &stream).await {
                    Some(Ok(SessionNotification::Event { kind, .. }))
                        if matches!(
                            kind.as_str(),
                            "inbox_queued" | "inbox_steered" | "inbox_redirected"
                        ) =>
                    {
                        return Some(Ok(()));
                    }
                    Some(Ok(_)) => {}
                    Some(Err(error)) => return Some(Err(error)),
                    None => return None,
                }
            }
        })
        .await;
        let elapsed = started.elapsed().as_secs_f64();
        match woken {
            Ok(Some(Ok(()))) => {
                host::respond(stream, Ok(json!({"elapsed": elapsed, "woken": true})))
            }
            Ok(Some(Err(error))) => host::respond(stream, Err(error.into())),
            Ok(None) if cancel.is_cancelled() || peer_closed(&stream) => {}
            Ok(None) => host::respond(
                stream,
                Err(host::failure("failed", "sleep lost its event stream")),
            ),
            Err(_) => host::respond(stream, Ok(json!({"elapsed": elapsed, "woken": false}))),
        }
    });
}

pub(super) fn stream_daemon_group_wait(
    state: &Path,
    caller: &str,
    name: &str,
    any: bool,
    timeout: Option<u64>,
    cancel: Cancellation,
    stream: UnixStream,
) {
    RUNTIME.block_on(async {
        let client = match connect_host_rpc(state, caller).await {
            Ok(client) => client,
            Err(error) => {
                host::respond(stream, Err(error));
                return;
            }
        };
        let mut sub = match client
            .subscribe::<_, GroupWaitNotification>(
                "group/wait",
                GroupWaitParams {
                    name: name.to_owned(),
                    any: Some(any),
                    timeout,
                    session_id: caller.to_owned(),
                    origin: None,
                },
                "group/wait/unwait",
            )
            .await
        {
            Ok(sub) => sub,
            Err(error) => {
                host::respond(stream, Err(rpc_failure(error)));
                return;
            }
        };
        match next_sub_item(&mut sub, &cancel, &stream).await {
            Some(Ok(GroupWaitNotification::Done {
                sessions,
                timed_out,
            })) => {
                host::respond(
                    stream,
                    Ok(json!({"sessions": sessions, "timed_out": timed_out})),
                );
            }
            Some(Err(error)) => host::respond(stream, Err(error.into())),
            None if cancel.is_cancelled() || peer_closed(&stream) => {}
            None => host::respond(
                stream,
                Err(host::failure("failed", "group.wait ended without a result")),
            ),
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn stream_daemon_events(
    state: &Path,
    caller: &str,
    method: &str,
    unsub: &str,
    target: &str,
    after: i64,
    cancel: Cancellation,
    mut stream: UnixStream,
) {
    RUNTIME.block_on(async {
        let client = match connect_host_rpc(state, caller).await {
            Ok(client) => client,
            Err(error) => {
                host::respond(stream, Err(error));
                return;
            }
        };
        let mut sub = match client
            .subscribe::<_, SessionNotification>(
                method,
                PeerEventsParams {
                    session_id: caller.to_owned(),
                    target: target.to_owned(),
                    after: Some(after),
                },
                unsub,
            )
            .await
        {
            Ok(sub) => sub,
            Err(error) => {
                host::respond(stream, Err(rpc_failure(error)));
                return;
            }
        };
        while let Some(item) = next_sub_item(&mut sub, &cancel, &stream).await {
            match item {
                Ok(frame @ SessionNotification::Event { .. }) => {
                    if writeln!(stream, "{}", json!({"event": frame})).is_err() {
                        return;
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    host::respond(stream, Err(error.into()));
                    return;
                }
            }
        }
    });
}
