//! NDJSON JSON-RPC 2.0 server transport and method registry.

use super::{
    PROTOCOL_VERSION, build_id, rpc_error,
    types::{
        ActiveSessionInfo, ClientInfo, DaemonStatusResult, InitializeParams, InitializeResult,
        RpcErrorCode, SessionNotification, SessionRunState, SessionSubscribeParams, SessionSummary,
        SessionsListParams, SessionsListResult,
    },
};
use crate::{Result, config::Permission, daemon, history};
use jsonrpsee::{
    RpcModule,
    core::{
        id_providers::RandomIntegerIdProvider,
        server::{
            BoundedSubscriptions, ConnectionId, Extensions, MethodCallback, MethodResponse,
            MethodSink, Methods, SubscriptionMessage, SubscriptionSink, SubscriptionState,
        },
    },
    types::{ErrorObjectOwned, Id, Request, error::ErrorCode},
};
use serde_json::{Value, value::RawValue};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc,
    task::JoinSet,
};

static NEXT_CONN_ID: AtomicUsize = AtomicUsize::new(1);
const MAX_SUBSCRIPTIONS_PER_CONN: u32 = 64;
const SINK_CHANNEL_CAP: usize = 1024;
const LIVE_CHANNEL_CAP: usize = 256;

/// Shared daemon state handed to all JSON-RPC method and subscription handlers.
#[derive(Clone)]
pub struct RpcContext {
    svc: daemon::Service,
}

impl RpcContext {
    pub(crate) fn new(svc: daemon::Service) -> Self {
        Self { svc }
    }
}

#[derive(Default)]
struct ConnectionState {
    initialized: AtomicBool,
    build_match: AtomicBool,
    client: std::sync::Mutex<Option<ClientInfo>>,
}

/// Build the `RpcModule` with Stage 1 methods and subscriptions.
pub fn build_module(ctx: RpcContext) -> RpcModule<RpcContext> {
    let mut module = RpcModule::new(ctx);

    module
        .register_method("initialize", |params, _, ext| {
            let conn = ext
                .get::<Arc<ConnectionState>>()
                .ok_or_else(|| rpc_error(RpcErrorCode::Failed, "missing connection state"))?;
            if conn.initialized.load(Ordering::Acquire) {
                return Err(ErrorObjectOwned::owned(
                    ErrorCode::InvalidRequest.code(),
                    "connection already initialized",
                    None::<()>,
                ));
            }
            let params: InitializeParams = params.parse()?;
            let local_build = build_id();
            let build_match = params
                .build
                .as_deref()
                .is_none_or(|remote| remote == local_build);
            *conn.client.lock().unwrap() = Some(params.client);
            conn.build_match.store(build_match, Ordering::Release);
            conn.initialized.store(true, Ordering::Release);
            Ok(InitializeResult {
                protocol: PROTOCOL_VERSION,
                version: env!("CARGO_PKG_VERSION").to_owned(),
                build: local_build.to_owned(),
                build_match,
                pid: std::process::id(),
            })
        })
        .expect("register initialize");

    module
        .register_method("daemon/status", |_params, ctx, ext| {
            let build_match = ext
                .get::<Arc<ConnectionState>>()
                .is_none_or(|conn| conn.build_match.load(Ordering::Acquire));
            let sessions = ctx
                .svc
                .registry
                .lock()
                .unwrap()
                .iter()
                .filter_map(|(id, slot)| {
                    let entry = slot.entry.lock().unwrap();
                    let busy = entry.working || entry.undoing;
                    let subscribers = entry.subscriber_count();
                    if !busy && subscribers == 0 {
                        return None;
                    }
                    Some(ActiveSessionInfo {
                        session_id: id.clone(),
                        busy,
                        turn_id: entry.active.as_ref().map(|turn| turn.id.clone()),
                        subscribers,
                        parent: None,
                        name: None,
                    })
                })
                .collect();
            Ok::<_, ErrorObjectOwned>(DaemonStatusResult {
                pid: std::process::id(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                build: build_id().to_owned(),
                build_match,
                sessions,
            })
        })
        .expect("register daemon/status");

    module
        .register_async_method("sessions/list", |params, ctx, _| async move {
            let params: SessionsListParams = match params.as_str() {
                None | Some("null") => SessionsListParams::default(),
                Some(_) => params.parse()?,
            };
            tokio::task::spawn_blocking(move || list_sessions(&ctx.svc, params))
                .await
                .map_err(|err| rpc_error(RpcErrorCode::Failed, format!("task failed: {err}")))?
        })
        .expect("register sessions/list");

    module
        .register_subscription(
            "session/subscribe",
            "session/notification",
            "session/unsubscribe",
            |params, pending, ctx, _| async move {
                let params: SessionSubscribeParams = match params.parse() {
                    Ok(params) => params,
                    Err(err) => {
                        pending.reject(err).await;
                        return;
                    }
                };
                if params.after < 0 {
                    pending
                        .reject(ErrorObjectOwned::owned(
                            ErrorCode::InvalidParams.code(),
                            "after must be non-negative",
                            None::<()>,
                        ))
                        .await;
                    return;
                }
                let setup = tokio::task::spawn_blocking({
                    let ctx = ctx.clone();
                    let params = params.clone();
                    move || prepare_subscribe(&ctx.svc, &params)
                })
                .await;

                let (subscription, std_rx, events, drained, busy, turn_id, model, effort) =
                    match setup {
                        Ok(Ok(data)) => data,
                        Ok(Err(err)) => {
                            pending.reject(err).await;
                            return;
                        }
                        Err(err) => {
                            pending
                                .reject(rpc_error(
                                    RpcErrorCode::Failed,
                                    format!("task failed: {err}"),
                                ))
                                .await;
                            return;
                        }
                    };

                let Ok(sink) = pending.accept().await else {
                    return;
                };

                for event in events {
                    let notif = SessionNotification::Event {
                        seq: event.seq,
                        cursor: event.cursor,
                        turn_id: event.turn,
                        kind: event.kind,
                        payload: event.payload,
                    };
                    if send_notif(&sink, &notif).await.is_err() {
                        return;
                    }
                }
                for frame in drained {
                    if let Some(notif) = frame_to_notification(&frame)
                        && send_notif(&sink, &notif).await.is_err()
                    {
                        return;
                    }
                }
                if send_notif(
                    &sink,
                    &SessionNotification::State {
                        caught_up: true,
                        busy,
                        turn_id,
                        model,
                        effort,
                    },
                )
                .await
                .is_err()
                {
                    return;
                }

                let (live_tx, mut live_rx) = mpsc::channel::<daemon::Frame>(LIVE_CHANNEL_CAP);
                tokio::task::spawn_blocking(move || {
                    while let Ok(frame) = std_rx.recv() {
                        if live_tx.blocking_send(frame).is_err() {
                            break;
                        }
                    }
                });

                loop {
                    tokio::select! {
                        _ = sink.closed() => break,
                        maybe = live_rx.recv() => match maybe {
                            Some(frame) => {
                                if let Some(notif) = frame_to_notification(&frame)
                                    && send_notif(&sink, &notif).await.is_err()
                                {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                }
                drop(live_rx);
                drop(subscription);
            },
        )
        .expect("register session/subscribe");

    module
}

fn list_sessions(
    svc: &daemon::Service,
    params: SessionsListParams,
) -> std::result::Result<SessionsListResult, ErrorObjectOwned> {
    let origin_value = params
        .origin
        .as_ref()
        .map(|o| serde_json::json!({"channel": o.channel, "user": o.user}));
    let admitted_workspaces = if let Some(origin) = origin_value.as_ref() {
        let remote = daemon::remote(&svc.settings, origin)
            .map_err(|e| rpc_error(RpcErrorCode::Denied, e.to_string()))?;
        if !remote.allow.contains(&Permission::Read) {
            return Err(rpc_error(
                RpcErrorCode::Denied,
                format!("remote {}/{} may not read", remote.channel, remote.user),
            ));
        }
        Some((remote, daemon::admitted(svc, remote)))
    } else {
        None
    };

    let all = params.all.unwrap_or(false);
    let workspace_path = if let Some(ws) = params.workspace.as_deref() {
        let expanded = shellexpand::tilde(ws);
        let path = PathBuf::from(expanded.as_ref());
        let canon = path
            .canonicalize()
            .map_err(|e| rpc_error(RpcErrorCode::Invalid, format!("workspace {ws}: {e}")))?;
        if let Some((remote, admitted)) = &admitted_workspaces {
            let name = canon.to_string_lossy();
            if !admitted.iter().any(|allowed| allowed == name.as_ref()) {
                return Err(rpc_error(
                    RpcErrorCode::Denied,
                    format!(
                        "workspace {name} is not admitted for remote {}/{}",
                        remote.channel, remote.user
                    ),
                ));
            }
        }
        Some(canon)
    } else if all || admitted_workspaces.is_some() {
        None
    } else {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "workspace is required unless all is true",
        ));
    };

    let summaries = history::summaries(workspace_path.as_deref(), &svc.state, true)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;

    let live_snapshot: std::collections::HashMap<String, (bool, Option<String>, bool)> = svc
        .registry
        .lock()
        .unwrap()
        .iter()
        .map(|(id, slot)| {
            let entry = slot.entry.lock().unwrap();
            let busy = entry.working || entry.undoing;
            let turn_id = entry.active.as_ref().map(|t| t.id.clone());
            let waiting = !entry.decisions.is_empty();
            (id.clone(), (busy, turn_id, waiting))
        })
        .collect();

    let mut sessions = Vec::with_capacity(summaries.len());
    for summary in summaries {
        if let Some((_, admitted)) = &admitted_workspaces
            && params.workspace.is_none()
            && !admitted.iter().any(|allowed| allowed == &summary.workspace)
        {
            continue;
        }
        let brief = history::brief(&svc.state, &summary.id)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
        let (busy, turn_id, waiting) = live_snapshot
            .get(&summary.id)
            .cloned()
            .unwrap_or((false, None, false));
        sessions.push(SessionSummary {
            session_id: summary.id,
            workspace: summary.workspace,
            last_seq: summary.last_seq,
            state: if busy {
                SessionRunState::Running
            } else {
                SessionRunState::Idle
            },
            turn_id,
            pending: summary.pending,
            parent: summary.parent,
            name: summary.name,
            group: None,
            title: brief.title,
            failed: brief.failed,
            children: brief.children,
            waiting,
        });
    }

    Ok(SessionsListResult { sessions })
}

#[allow(clippy::type_complexity)]
fn prepare_subscribe(
    svc: &daemon::Service,
    params: &SessionSubscribeParams,
) -> std::result::Result<
    (
        daemon::Subscription,
        std::sync::mpsc::Receiver<daemon::Frame>,
        Vec<history::Event>,
        Vec<daemon::Frame>,
        bool,
        Option<String>,
        Option<String>,
        Option<String>,
    ),
    ErrorObjectOwned,
> {
    if let Some(origin) = &params.origin {
        let origin_val = serde_json::json!({"channel": origin.channel, "user": origin.user});
        let remote = daemon::remote(&svc.settings, &origin_val)
            .map_err(|e| rpc_error(RpcErrorCode::Denied, e.to_string()))?;
        if !remote.allow.contains(&Permission::Read) {
            return Err(rpc_error(
                RpcErrorCode::Denied,
                format!("remote {}/{} may not read", remote.channel, remote.user),
            ));
        }
        let ws = history::workspace(&svc.state, &params.session_id)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
            .ok_or_else(|| {
                rpc_error(
                    RpcErrorCode::NotFound,
                    format!("unknown session {}", params.session_id),
                )
            })?;
        let canon = Path::new(&ws)
            .canonicalize()
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
        let admitted = daemon::admitted(svc, remote);
        if !admitted
            .iter()
            .any(|allowed| allowed == canon.to_string_lossy().as_ref())
        {
            return Err(rpc_error(
                RpcErrorCode::Denied,
                format!("workspace {ws} is not admitted"),
            ));
        }
    }

    let slot = daemon::slot(&svc.registry, &svc.state, &params.session_id).map_err(|e| {
        let msg = e.to_string();
        if msg.contains("unknown session") {
            rpc_error(RpcErrorCode::NotFound, msg)
        } else {
            rpc_error(RpcErrorCode::Failed, msg)
        }
    })?;

    let (std_tx, std_rx) = std::sync::mpsc::channel::<daemon::Frame>();
    let subscription = {
        let mut guard = slot.entry.lock().unwrap();
        daemon::Subscription::push(&slot.entry, &mut guard, std_tx, false)
    };

    let config = history::stored_config(&svc.state, &params.session_id)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let events = history::read(&svc.state, &params.session_id, params.after)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;

    let (busy, turn_id, drained) = {
        let guard = slot.entry.lock().unwrap();
        let busy = guard.working || guard.undoing;
        let turn_id = guard.active.as_ref().map(|t| t.id.clone());
        let drained: Vec<_> = std_rx.try_iter().collect();
        (busy, turn_id, drained)
    };

    Ok((
        subscription,
        std_rx,
        events,
        drained,
        busy,
        turn_id,
        config.model.name,
        config.model.effort,
    ))
}

async fn send_notif(
    sink: &SubscriptionSink,
    notif: &SessionNotification,
) -> std::result::Result<(), ()> {
    let msg = SubscriptionMessage::new(sink.method_name(), sink.subscription_id(), notif)
        .map_err(|_| ())?;
    sink.send(msg).await.map_err(|_| ())
}

fn frame_to_notification(frame: &daemon::Frame) -> Option<SessionNotification> {
    let daemon::Frame::Line(line) = frame else {
        return None;
    };
    let value: Value = serde_json::from_str(line).ok()?;
    match value["type"].as_str()? {
        "event" => Some(SessionNotification::Event {
            seq: value["seq"].as_i64()?,
            cursor: value["cursor"].as_i64().unwrap_or_default(),
            turn_id: value["turn_id"].as_str()?.to_owned(),
            kind: value["kind"].as_str()?.to_owned(),
            payload: value["payload"].clone(),
        }),
        "response.output_text.delta" => Some(SessionNotification::Delta {
            turn_id: value["turn_id"].as_str().map(str::to_owned),
            delta: value["delta"].as_str()?.to_owned(),
        }),
        _ => None,
    }
}

/// Serve one accepted Unix socket connection after its first line was peeked.
pub async fn serve_unix(
    first_line: String,
    leftover: Vec<u8>,
    stream: std::os::unix::net::UnixStream,
    ctx: RpcContext,
) -> Result<()> {
    stream.set_nonblocking(true)?;
    let stream = tokio::net::UnixStream::from_std(stream)?;
    let (read_half, write_half) = stream.into_split();
    let reader = std::io::Cursor::new(leftover).chain(read_half);
    serve_ndjson(Some(first_line), reader, write_half, ctx).await
}

/// Run the per-connection NDJSON read/dispatch/write loop over arbitrary async streams.
pub async fn serve_ndjson<R, W>(
    first_line: Option<String>,
    reader: R,
    mut writer: W,
    ctx: RpcContext,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let conn_id = ConnectionId(NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed));
    let methods: Methods = build_module(ctx).into();
    let conn_state = Arc::new(ConnectionState::default());
    let mut ext = Extensions::new();
    ext.insert(Arc::clone(&conn_state));

    let (sink_tx, mut sink_rx) = mpsc::channel::<Box<RawValue>>(SINK_CHANNEL_CAP);
    let method_sink = MethodSink::new(sink_tx.clone());
    let max_resp = method_sink.max_response_size() as usize;
    let bounded_subs = BoundedSubscriptions::new(MAX_SUBSCRIPTIONS_PER_CONN);
    let id_provider = RandomIntegerIdProvider;

    let writer_task = tokio::spawn(async move {
        while let Some(raw) = sink_rx.recv().await {
            if writer.write_all(raw.get().as_bytes()).await.is_err() {
                break;
            }
            if writer.write_all(b"\n").await.is_err() {
                break;
            }
            if writer.flush().await.is_err() {
                break;
            }
        }
    });

    let mut in_flight: JoinSet<()> = JoinSet::new();
    let mut sub_tasks: JoinSet<()> = JoinSet::new();
    let mut lines = BufReader::new(reader);
    let mut pending_first = first_line;
    let mut buf = String::new();

    loop {
        let line = if let Some(first) = pending_first.take() {
            first
        } else {
            buf.clear();
            match lines.read_line(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(_) => std::mem::take(&mut buf),
            }
        };

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        while in_flight.try_join_next().is_some() {}
        while sub_tasks.try_join_next().is_some() {}

        let req = match serde_json::from_str::<Request<'_>>(trimmed) {
            Ok(req) => req,
            Err(_) => {
                // Ignore valid JSON-RPC notifications (requests without `id`).
                if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                    if val.is_object() && val.get("id").is_none() && val.get("method").is_some() {
                        continue;
                    }
                    let err = MethodResponse::error(
                        Id::Null,
                        ErrorObjectOwned::from(ErrorCode::InvalidRequest),
                    );
                    if sink_tx.send(err.into_json()).await.is_err() {
                        break;
                    }
                } else {
                    let err = MethodResponse::error(
                        Id::Null,
                        ErrorObjectOwned::from(ErrorCode::ParseError),
                    );
                    if sink_tx.send(err.into_json()).await.is_err() {
                        break;
                    }
                }
                continue;
            }
        };

        let method_name = req.method_name();
        if !conn_state.initialized.load(Ordering::Acquire) && method_name != "initialize" {
            let err = MethodResponse::error(
                req.id(),
                ErrorObjectOwned::owned(
                    ErrorCode::InvalidRequest.code(),
                    "connection is not initialized; call initialize first",
                    None::<()>,
                ),
            );
            if sink_tx.send(err.into_json()).await.is_err() {
                break;
            }
            continue;
        }

        let Some((_, callback)) = methods.method_with_name(method_name) else {
            let err =
                MethodResponse::error(req.id(), ErrorObjectOwned::from(ErrorCode::MethodNotFound));
            if sink_tx.send(err.into_json()).await.is_err() {
                break;
            }
            continue;
        };

        match callback {
            MethodCallback::Sync(cb) => {
                let resp = (cb)(req.id(), req.params(), max_resp, ext.clone());
                if !resp.is_notification() && sink_tx.send(resp.into_json()).await.is_err() {
                    break;
                }
            }
            MethodCallback::Unsubscription(cb) => {
                let resp = (cb)(req.id(), req.params(), conn_id, max_resp, ext.clone());
                if sink_tx.send(resp.into_json()).await.is_err() {
                    break;
                }
            }
            MethodCallback::Async(cb) => {
                let fut = (cb)(
                    req.id().into_owned(),
                    req.params().into_owned(),
                    conn_id,
                    max_resp,
                    ext.clone(),
                );
                let tx = sink_tx.clone();
                in_flight.spawn(async move {
                    let resp = fut.await;
                    if !resp.is_notification() {
                        let _ = tx.send(resp.into_json()).await;
                    }
                });
            }
            MethodCallback::Subscription(cb) => {
                let Some(permit) = bounded_subs.acquire() else {
                    let err = MethodResponse::error(
                        req.id(),
                        rpc_error(RpcErrorCode::Limit, "too many active subscriptions"),
                    );
                    if sink_tx.send(err.into_json()).await.is_err() {
                        break;
                    }
                    continue;
                };
                let sub_state = SubscriptionState {
                    conn_id,
                    id_provider: &id_provider,
                    subscription_permit: permit,
                };
                let fut = (cb)(
                    req.id().into_owned(),
                    req.params().into_owned(),
                    method_sink.clone(),
                    sub_state,
                    ext.clone(),
                );
                sub_tasks.spawn(async move {
                    let _ = fut.await;
                });
            }
        }
    }

    sub_tasks.abort_all();
    while in_flight.join_next().await.is_some() {}
    drop(method_sink);
    drop(sink_tx);
    let _ = writer_task.await;
    Ok(())
}
