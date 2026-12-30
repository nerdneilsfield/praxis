//! NDJSON JSON-RPC 2.0 server transport and method registry.

use super::{
    PROTOCOL_VERSION, build_id, handlers, rpc_error,
    types::{
        AgentWaitNotification, AgentWaitParams, ClientInfo, ClientSurfaceInfo, ControlApplyParams,
        DaemonStatusParams, EventsWatchParams, GroupWaitNotification, GroupWaitParams,
        InitializeParams, InitializeResult, NotifySendParams, Origin, PeerEventsParams,
        PortsTunnelNotification, PortsTunnelParams, PortsTunnelWriteParams, RpcErrorCode,
        SessionAskNotification, SessionAskParams, SessionAskUserParams, SessionBtwNotification,
        SessionBtwParams, SessionNotification, SessionSubscribeParams, TerminalOutputNotification,
        TerminalSubscribeParams, WatchNotification,
    },
};
use crate::platform::identity::Principal;
use crate::{Result, config::Permission, daemon, history};
use jsonrpsee::{
    RpcModule,
    core::{
        id_providers::RandomIntegerIdProvider,
        server::{
            BoundedSubscriptions, ConnectionId, Extensions, MethodCallback, MethodResponse,
            MethodSink, Methods, PendingSubscriptionSink, SubscriptionMessage, SubscriptionSink,
            SubscriptionState,
        },
    },
    types::{ErrorObjectOwned, Id, Params, Request, error::ErrorCode},
};
use serde_json::{Value, value::RawValue};
use std::{
    collections::HashSet,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc,
    task::JoinSet,
};
use tracing::Instrument;

static NEXT_CONN_ID: AtomicUsize = AtomicUsize::new(1);
const MAX_SUBSCRIPTIONS_PER_CONN: u32 = 64;
const SINK_CHANNEL_CAP: usize = 1024;

/// Shared daemon state handed to all JSON-RPC method and subscription handlers.
#[derive(Clone)]
pub struct RpcContext {
    svc: daemon::Service,
    methods: Methods,
}

impl RpcContext {
    pub(crate) fn new(svc: daemon::Service) -> Self {
        let methods = build_module(svc.clone()).into();
        Self { svc, methods }
    }
}

#[derive(serde::Deserialize)]
struct ConnectionMetadata {
    agent_session: Option<String>,
    owner_device: Option<String>,
    bridge_channel: Option<String>,
}

#[derive(Debug)]
enum ConnectionIdentity {
    Local,
    Browser(Option<String>),
    Bridge(String),
    Host { session: Option<String>, mcp: bool },
}

impl ConnectionIdentity {
    // The same-user daemon socket is the trust boundary. Client declarations
    // can narrow its authority. Browser gateways overwrite them before handoff.
    fn new(
        name: &str,
        init: ConnectionMetadata,
        settings: &crate::config::Daemon,
        current: &[crate::config::Remote],
    ) -> Self {
        match name {
            "praxis-web" => Self::Browser(init.owner_device),
            "praxis-host" | "praxis-mcp" => Self::Host {
                session: init.agent_session,
                mcp: name == "praxis-mcp",
            },
            "praxis-bridge" | "bridge" => Self::Bridge(init.bridge_channel.unwrap_or_default()),
            "praxis-feishu" => Self::Bridge("feishu".into()),
            "praxis-telegram" => Self::Bridge("telegram".into()),
            _ => {
                let channel = name.strip_prefix("praxis-").unwrap_or(name);
                // Startup channel names remain restricted after their last user is removed.
                // Only the published roster grants access to a user.
                if settings.bridge.iter().any(|b| b.name == channel)
                    || settings
                        .remote
                        .iter()
                        .chain(current)
                        .any(|r| r.channel == channel)
                {
                    Self::Bridge(channel.into())
                } else if let Some(channel) = init.bridge_channel {
                    Self::Bridge(channel)
                } else {
                    Self::Local
                }
            }
        }
    }

    fn resolve(
        &self,
        method: &str,
        params: Params<'_>,
        configured: impl FnOnce(&Origin) -> bool,
    ) -> std::result::Result<(Principal, Option<String>), &'static str> {
        #[derive(Default, serde::Deserialize)]
        struct Source {
            origin: Option<Origin>,
            caller: Option<String>,
            author_session_id: Option<String>,
            session_id: Option<String>,
        }
        if params
            .as_str()
            .is_some_and(|raw| raw.trim_start().starts_with('['))
        {
            return Err("named request parameters required");
        }
        let source = params
            .parse::<Option<Source>>()
            .map_err(|_| "invalid request identity")?
            .unwrap_or_default();
        let actor = match self {
            Self::Browser(device) if source.origin.is_none() => Principal::Owner {
                device: device.clone(),
            },
            Self::Browser(_) => return Err("browser cannot assert a bridge identity"),
            Self::Host { session, mcp } if source.origin.is_none() => {
                let bound = session
                    .as_deref()
                    .filter(|id| !id.trim().is_empty())
                    .ok_or("missing delegated session")?;
                if source.caller.as_deref().is_some_and(|id| id != bound)
                    || source
                        .author_session_id
                        .as_deref()
                        .is_some_and(|id| id != bound)
                {
                    return Err("delegated caller mismatch");
                }
                if (method.starts_with("agent/")
                    || method.starts_with("group/")
                    || matches!(
                        method,
                        "session/arm_auto"
                            | "session/ask"
                            | "session/askUser"
                            | "session/send"
                            | "session/enqueue"
                            | "session/peers"
                            | "session/handoff"
                            | "control/apply"
                            | "session/peerHistory"
                            | "session/peerStatus"
                            | "session/inbox"
                            | "session/cancelDelivery"
                            | "session/peerCancel"
                            | "session/peerControl"
                            | "session/watch"
                            | "session/unwatch"
                            | "session/watches"
                            | "session/events"
                            | "session/questionReply"
                            | "session/fork"
                    ))
                    && source.session_id.as_deref() != Some(bound)
                {
                    return Err("delegated session mismatch");
                }
                if *mcp
                    && method == "control/apply"
                    && !matches!(
                        params.parse::<ControlApplyParams>().map(|p| p.control),
                        Ok(crate::ControlOp::SetTodo(_))
                    )
                {
                    return Err("MCP may only update todos");
                }
                if matches!(
                    method.split_once('/').map(|p| p.0),
                    Some("schedule" | "jobs" | "artifacts")
                ) && source
                    .caller
                    .as_deref()
                    .is_none_or(|id| id.trim().is_empty())
                {
                    return Err("missing delegated caller");
                }
                Principal::Agent {
                    session: bound.to_owned(),
                    mcp: *mcp,
                }
            }
            Self::Host { .. } => return Err("agent cannot assert a bridge identity"),
            Self::Local if source.origin.is_none() => Principal::Owner { device: None },
            Self::Bridge(_) | Self::Local => {
                let origin = source.origin.ok_or("missing bridge user")?;
                if matches!(self, Self::Bridge(channel) if channel != &origin.channel) {
                    return Err("origin does not match bound bridge channel");
                }
                Principal::Bridge(origin)
            }
        };
        if let Principal::Bridge(origin) = &actor {
            // A caller-only method rejects the field before inspecting the
            // remote roster. Never reveal whether that user is configured.
            if !actor.permits_rpc(method) {
                return Err("unknown field `origin` on local-only method");
            }
            if origin.channel.trim().is_empty()
                || origin.user.trim().is_empty()
                || !configured(origin)
            {
                return Err("origin is not a configured remote");
            }
        } else if !actor.permits_rpc(method) {
            return Err("operation unavailable to principal");
        }
        Ok((actor, source.session_id))
    }
}

#[derive(Default)]
struct ConnectionState {
    pairing: crate::relay::management::Pairing,
    identity: std::sync::OnceLock<ConnectionIdentity>,
    initialized: AtomicBool,
    build_match: AtomicBool,
    disconnected: Arc<AtomicBool>,
    client: std::sync::Mutex<Option<ClientInfo>>,
    surface: std::sync::Mutex<Option<ClientSurfaceInfo>>,
    lagged: tokio::sync::Notify,
}

struct CancelOnDrop(crate::cancel::Cancellation);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Build the `RpcModule` with Stage 1 methods and subscriptions.
fn build_module(svc: daemon::Service) -> RpcModule<daemon::Service> {
    let mut module = RpcModule::new(svc);

    module
        .register_method("initialize", |params, svc, ext| {
            let conn = ext.get::<Arc<ConnectionState>>().ok_or_else(|| {
                let err = rpc_error(RpcErrorCode::Failed, "missing connection state");
                log_rpc_error("initialize", "local", &err);
                err
            })?;
            if conn.initialized.load(Ordering::Acquire) {
                return Err(ErrorObjectOwned::owned(
                    ErrorCode::InvalidRequest.code(),
                    "connection already initialized",
                    None::<()>,
                ));
            }
            let init: ConnectionMetadata = params.parse()?;
            let params: InitializeParams = params.parse()?;
            let identity = ConnectionIdentity::new(
                &params.client.name,
                init,
                &svc.settings,
                &svc.config_publication().remote,
            );
            conn.identity
                .set(identity)
                .map_err(|_| rpc_error(RpcErrorCode::Denied, "connection already bound"))?;
            let local_build = build_id();
            let build_match = params
                .build
                .as_deref()
                .is_none_or(|remote| remote == local_build);
            *conn.client.lock().unwrap() = Some(params.client);
            *conn.surface.lock().unwrap() = params.surface;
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

    #[derive(Default, serde::Deserialize)]
    struct OriginOnly {
        #[serde(default)]
        origin: Option<Origin>,
    }

    module
        .register_async_method("daemon/status", |params, svc, ext| async move {
            let parsed: DaemonStatusParams = parse_default(params)?;
            let origin_kind = origin_channel(parsed.origin.as_ref());
            let build_match = ext
                .get::<Arc<ConnectionState>>()
                .is_none_or(|conn| conn.build_match.load(Ordering::Acquire));
            let svc = Arc::clone(&svc);
            let span = tracing::Span::current();
            let res = tokio::task::spawn_blocking(move || {
                span.in_scope(|| {
                    handlers::check_origin(&svc, parsed.origin.as_ref(), Permission::Read, None)?;
                    let projects = parsed.origin.as_ref().map(|_| daemon::admitted(&svc));
                    daemon::status(&svc, build_match, projects.as_deref())
                        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
                })
            })
            .await
            .map_err(|e| join_task_error("daemon/status", e))?;
            if let Err(ref err) = res {
                log_rpc_error("daemon/status", &origin_kind, err);
            }
            res
        })
        .expect("register daemon/status");

    register_blocking_default(&mut module, "daemon/stop", |svc, parsed: OriginOnly| {
        handlers::reject_remote(parsed.origin.as_ref(), "daemon/stop")?;
        handlers::daemon_stop(svc)
    });

    register_message(&mut module, "turn/start", handlers::turn_start);
    register_blocking(&mut module, "turn/cancel", handlers::turn_cancel);
    register_blocking(&mut module, "inbox/pause", handlers::inbox_pause);
    register_blocking(&mut module, "inbox/resume", handlers::inbox_resume);
    register_blocking(&mut module, "inbox/move", handlers::inbox_move);
    register_blocking(&mut module, "session/inbox", handlers::sender_inbox);
    register_message(&mut module, "inbox/queue", handlers::inbox_queue);
    register_message(&mut module, "inbox/inject", handlers::inbox_inject);
    register_message(&mut module, "inbox/steer", handlers::inbox_steer);
    register_message(&mut module, "inbox/redirect", handlers::inbox_redirect);
    register_blocking(&mut module, "inbox/dismiss", handlers::inbox_dismiss);
    register_blocking(&mut module, "inbox/delivery", handlers::inbox_delivery);
    register_blocking(
        &mut module,
        "session/cancelDelivery",
        handlers::cancel_delivery,
    );
    register_blocking(&mut module, "control/apply", handlers::control_apply);
    register_blocking(&mut module, "decision/get", handlers::decision_get);
    register_blocking(&mut module, "decision/answer", handlers::decision_answer);
    register_message(&mut module, "tasks/list", handlers::tasks_list);
    register_message(&mut module, "tasks/change", handlers::tasks_change);
    register_message(&mut module, "bot/templates", handlers::bot_templates);
    register_message(&mut module, "bot/create", handlers::bot_create);
    register_blocking(&mut module, "bot/update", handlers::bot_update);
    module
        .register_async_method("relay/manage", |params, svc, ext| async move {
            let conn = ext
                .get::<Arc<ConnectionState>>()
                .ok_or_else(|| rpc_error(RpcErrorCode::Denied, "missing connection"))?;
            conn.pairing
                .manage(&svc.state, &svc.settings, params.parse()?)
                .await
                .map_err(|error| rpc_error(RpcErrorCode::Failed, error))
        })
        .expect("register relay/manage");
    register_message(&mut module, "bot/delivery", handlers::bot_delivery);
    register_blocking(&mut module, "session/create", handlers::session_create);
    register_blocking(&mut module, "session/revert", handlers::session_revert);
    register_blocking(
        &mut module,
        "session/revertFork",
        handlers::session_revert_fork,
    );
    register_blocking(
        &mut module,
        "session/revertPreview",
        handlers::session_revert_preview,
    );
    register_blocking(
        &mut module,
        "session/redoPreview",
        handlers::session_redo_preview,
    );
    register_blocking(&mut module, "session/redo", handlers::session_redo);
    register_blocking(&mut module, "session/fork", handlers::session_fork);
    register_blocking(&mut module, "session/enqueue", handlers::session_enqueue);
    register_blocking(&mut module, "session/arm_auto", handlers::session_arm_auto);
    register_blocking(&mut module, "session/btw", handlers::session_btw);
    register_blocking(&mut module, "session/rewrite", handlers::session_rewrite);
    register_blocking(
        &mut module,
        "session/btwCancel",
        handlers::session_btw_cancel,
    );
    register_blocking(&mut module, "session/markRead", handlers::mark_read);
    register_blocking_default(&mut module, "sessions/list", handlers::sessions_list);
    register_blocking(&mut module, "session/show", handlers::session_show);
    register_blocking(&mut module, "session/usage", handlers::session_usage);
    register_blocking(&mut module, "session/context", handlers::session_context);
    register_blocking(
        &mut module,
        "session/compactions",
        handlers::session_compactions,
    );
    register_blocking(&mut module, "session/worktree", handlers::session_worktree);
    register_blocking(&mut module, "session/diff", handlers::session_diff);
    register_message(&mut module, "session/review", handlers::session_review);
    register_blocking(&mut module, "session/recap", handlers::session_recap);
    register_blocking(&mut module, "session/reply", handlers::session_reply);
    register_blocking(&mut module, "session/pending", handlers::session_pending);
    register_blocking(&mut module, "session/search", handlers::session_search);
    register_blocking(&mut module, "session/history", handlers::session_history);
    register_blocking(
        &mut module,
        "session/historyPage",
        handlers::session_history_page,
    );
    register_blocking(
        &mut module,
        "session/historyAround",
        handlers::session_history_around,
    );
    register_blocking(&mut module, "session/blob", handlers::session_blob);
    register_blocking(
        &mut module,
        "session/uploadWrite",
        handlers::session_upload_write,
    );
    register_blocking(
        &mut module,
        "session/uploadStatus",
        handlers::session_upload_status,
    );
    register_blocking(&mut module, "session/export", handlers::session_export);
    register_blocking(
        &mut module,
        "session/importPreview",
        handlers::session_import_preview,
    );
    register_blocking(&mut module, "session/import", handlers::session_import);
    register_blocking(&mut module, "external/import", handlers::external_import);
    register_blocking(&mut module, "external/read", handlers::external_read);
    register_blocking(&mut module, "external/list", handlers::external_list);
    register_blocking_default(&mut module, "models/list", handlers::models_list);
    register_blocking_default(&mut module, "workspace/list", handlers::workspace_list);
    register_blocking(&mut module, "workspace/trust", handlers::workspace_trust);
    register_blocking_default(
        &mut module,
        "workspace/trustDefault",
        handlers::workspace_trust_default,
    );
    register_blocking(&mut module, "workspace/create", handlers::workspace_create);
    register_blocking(&mut module, "workspace/git", handlers::workspace_git);
    register_blocking(
        &mut module,
        "workspace/gitStatus",
        handlers::workspace_git_status,
    );
    register_blocking(
        &mut module,
        "workspace/gitAction",
        handlers::workspace_git_action,
    );
    register_blocking(
        &mut module,
        "workspace/prStatus",
        handlers::workspace_pr_status,
    );
    register_blocking(
        &mut module,
        "workspace/prAction",
        handlers::workspace_pr_action,
    );
    register_blocking(&mut module, "workspace/diff", handlers::workspace_diff);
    register_blocking(
        &mut module,
        "workspace/complete",
        handlers::workspace_complete,
    );
    register_blocking(
        &mut module,
        "workspace/documentPreview",
        handlers::document_preview,
    );
    register_blocking(
        &mut module,
        "workspace/fileRead",
        handlers::workspace_file_read,
    );
    register_blocking(
        &mut module,
        "workspace/fileReadChunk",
        handlers::workspace_file_read_chunk,
    );
    register_blocking(
        &mut module,
        "workspace/fileWrite",
        handlers::workspace_file_write,
    );
    register_blocking_default(&mut module, "config/show", handlers::config_show);
    register_blocking_default(&mut module, "config/defaults", handlers::config_defaults);
    register_blocking(
        &mut module,
        "config/setDefault",
        handlers::config_set_default,
    );
    register_blocking_default(&mut module, "models/images", handlers::models_images);
    register_blocking_default(&mut module, "daemon/logs", handlers::daemon_logs);
    register_blocking_default(&mut module, "skills/list", handlers::skills_list);
    register_blocking(&mut module, "skills/read", handlers::skills_read);
    register_blocking_default(&mut module, "mcp/list", handlers::mcp_list);
    register_blocking(&mut module, "mcp/tools", handlers::mcp_tools);
    register_blocking_default(&mut module, "doctor/run", handlers::doctor_run);
    register_blocking_default(&mut module, "auth/status", handlers::auth_status);
    register_blocking(&mut module, "auth/use", handlers::auth_use);
    register_blocking(&mut module, "auth/logout", handlers::auth_logout);

    register_blocking(&mut module, "session/resolve", handlers::session_resolve);
    register_blocking(&mut module, "session/name", handlers::session_name);
    register_blocking(&mut module, "session/archive", handlers::session_archive);
    register_blocking(&mut module, "session/discard", handlers::session_discard);
    register_blocking(&mut module, "session/watches", handlers::session_watches);
    register_blocking(&mut module, "session/unwatch", handlers::session_unwatch);
    register_blocking(&mut module, "agent/spawn", handlers::agent_spawn);
    register_blocking_default(&mut module, "agents/profiles", handlers::agents_profiles);
    register_blocking(
        &mut module,
        "session/worktreeRemove",
        handlers::session_worktree_remove,
    );
    register_blocking(&mut module, "agent/list", handlers::agent_list);
    register_blocking(&mut module, "agent/status", handlers::agent_status);
    register_blocking(&mut module, "agent/reuse", handlers::agent_reuse);
    register_blocking(&mut module, "agent/send", handlers::agent_send);
    register_blocking(&mut module, "agent/cancel", handlers::agent_cancel);
    register_blocking(&mut module, "session/peers", handlers::session_peers);
    register_blocking(
        &mut module,
        "session/peerHistory",
        handlers::session_peer_history,
    );
    register_blocking(
        &mut module,
        "session/callOutput",
        handlers::session_call_output,
    );
    register_blocking(
        &mut module,
        "session/peerStatus",
        handlers::session_peer_status,
    );
    register_blocking(&mut module, "session/send", handlers::session_send);
    register_blocking(
        &mut module,
        "session/questionReply",
        handlers::session_question_reply,
    );
    module
        .register_async_method("session/askUser", |params, svc, ext| async move {
            let parsed: SessionAskUserParams = params.parse()?;
            let origin_kind = origin_channel(parsed.origin.as_ref());
            let disconnected = ext
                .get::<Arc<ConnectionState>>()
                .map(|conn| Arc::clone(&conn.disconnected))
                .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
            let svc = Arc::clone(&svc);
            let span = tracing::Span::current();
            let res = tokio::task::spawn_blocking(move || {
                span.in_scope(|| handlers::session_ask_user(&svc, parsed, disconnected))
            })
            .await
            .map_err(|e| join_task_error("session/askUser", e))?;
            if let Err(ref err) = res {
                log_rpc_error("session/askUser", &origin_kind, err);
            }
            res
        })
        .expect("register session/askUser");
    register_blocking(&mut module, "group/list", handlers::group_list);
    register_blocking(&mut module, "group/get", handlers::group_get);
    register_blocking(&mut module, "group/add", handlers::group_add);
    register_blocking(&mut module, "group/members", handlers::group_members);
    register_blocking(&mut module, "group/send", handlers::group_send);
    register_blocking(&mut module, "group/cancel", handlers::group_cancel);
    register_blocking(
        &mut module,
        "session/peerCancel",
        handlers::session_peer_cancel,
    );
    register_blocking(
        &mut module,
        "session/peerControl",
        handlers::session_peer_control,
    );
    register_blocking(&mut module, "session/watch", handlers::session_watch);
    register_message(&mut module, "schedule/add", handlers::schedule_add);
    register_message(&mut module, "schedule/update", handlers::schedule_update);
    register_blocking_default(&mut module, "schedule/list", handlers::schedule_list);
    register_blocking_default(&mut module, "schedule/runs", handlers::schedule_runs);
    register_blocking(&mut module, "schedule/remove", handlers::schedule_remove);
    register_blocking(
        &mut module,
        "schedule/cancelWait",
        handlers::schedule_cancel_wait,
    );
    register_blocking(&mut module, "jobs/start", handlers::jobs_start);
    register_blocking_default(&mut module, "jobs/list", handlers::jobs_list);
    register_blocking(&mut module, "jobs/get", handlers::jobs_get);
    register_blocking(&mut module, "jobs/read", handlers::jobs_read);
    register_blocking(&mut module, "jobs/stop", handlers::jobs_stop);
    register_blocking(
        &mut module,
        "session/webSearches",
        handlers::session_web_searches,
    );
    register_blocking(&mut module, "session/handoff", handlers::session_handoff);
    register_blocking(
        &mut module,
        "session/handoffRead",
        handlers::session_handoff_read,
    );
    register_blocking(&mut module, "web/search", handlers::web_search);
    register_blocking(&mut module, "web/fetch", handlers::web_fetch);
    register_blocking(&mut module, "web/scrape", handlers::web_scrape);
    register_blocking(&mut module, "web/map", handlers::web_map);
    register_blocking(&mut module, "web/crawl", handlers::web_crawl);
    register_blocking(&mut module, "artifacts/list", handlers::artifacts_list);
    register_blocking(&mut module, "artifacts/get", handlers::artifacts_get);
    register_blocking(&mut module, "artifacts/read", handlers::artifacts_read);
    register_blocking(&mut module, "ui/panels", handlers::ui_panels);
    register_blocking(&mut module, "terminal/create", handlers::terminal_create);
    register_blocking_default(&mut module, "terminal/list", handlers::terminal_list);
    register_blocking(&mut module, "terminal/write", handlers::terminal_write);
    register_blocking(&mut module, "terminal/resize", handlers::terminal_resize);
    register_blocking(&mut module, "terminal/close", handlers::terminal_close);
    register_blocking_default(&mut module, "forum/list", handlers::forum_list);
    register_blocking(&mut module, "forum/get", handlers::forum_get);
    register_blocking(&mut module, "forum/post", handlers::forum_post);
    register_blocking(&mut module, "forum/reply", handlers::forum_reply);
    register_blocking(&mut module, "forum/update", handlers::forum_update);
    register_blocking(&mut module, "forum/delete", handlers::forum_delete);
    register_blocking(&mut module, "forum/favorite", handlers::forum_favorite);
    register_blocking(&mut module, "ports/forward", handlers::ports_forward);
    register_blocking_default(&mut module, "ports/list", handlers::ports_list);
    register_blocking(&mut module, "ports/get", handlers::ports_get);
    register_blocking(&mut module, "ports/close", handlers::ports_close);
    register_blocking(
        &mut module,
        "ports/tunnelClose",
        handlers::ports_tunnel_close,
    );
    register_blocking_default(&mut module, "memory/list", handlers::memory_list);
    register_blocking(&mut module, "memory/get", handlers::memory_get);
    register_blocking(&mut module, "memory/create", handlers::memory_create);
    register_blocking(&mut module, "memory/update", handlers::memory_update);
    register_blocking(&mut module, "memory/delete", handlers::memory_delete);
    register_blocking(&mut module, "memory/search", handlers::memory_search);
    register_blocking_default(&mut module, "memory/settings", handlers::memory_settings);
    register_blocking(
        &mut module,
        "memory/setSettings",
        handlers::memory_set_settings,
    );
    register_blocking(&mut module, "memory/digest", handlers::memory_digest);
    module
        .register_async_method("notify/send", |params, _, _| async move {
            let parsed: NotifySendParams = params.parse()?;
            let origin_kind = origin_channel(parsed.origin.as_ref());
            let res = handlers::notify_send(parsed).await;
            if let Err(ref err) = res {
                log_rpc_error("notify/send", &origin_kind, err);
            }
            res
        })
        .expect("register notify/send");
    module
        .register_async_method("ports/tunnelWrite", |params, svc, _| async move {
            use base64::Engine as _;

            let parsed: PortsTunnelWriteParams = params.parse()?;
            let origin_kind = origin_channel(parsed.origin.as_ref());
            if let Err(err) = handlers::reject_remote(parsed.origin.as_ref(), "ports/tunnelWrite") {
                log_rpc_error("ports/tunnelWrite", &origin_kind, &err);
                return Err(err);
            }
            let max_b64 = crate::ports::MAX_TUNNEL_WRITE_BYTES.div_ceil(3) * 4 + 4;
            if parsed.data_base64.len() > max_b64 {
                let err = rpc_error(
                    RpcErrorCode::Limit,
                    format!(
                        "encoded payload exceeds port tunnel write limit ({} raw bytes)",
                        crate::ports::MAX_TUNNEL_WRITE_BYTES
                    ),
                );
                log_rpc_error("ports/tunnelWrite", &origin_kind, &err);
                return Err(err);
            }
            let bytes = match base64::engine::general_purpose::STANDARD
                .decode(parsed.data_base64.as_bytes())
            {
                Ok(b) => b,
                Err(e) => {
                    let err = rpc_error(
                        RpcErrorCode::Invalid,
                        format!("invalid base64 payload: {e}"),
                    );
                    log_rpc_error("ports/tunnelWrite", &origin_kind, &err);
                    return Err(err);
                }
            };
            match svc.ports.write_tunnel(&parsed.conn_id, bytes).await {
                Ok(()) => Ok(super::types::EmptyResult {}),
                Err(err) => {
                    let rpc_err = handlers::map_port_err(err);
                    log_rpc_error("ports/tunnelWrite", &origin_kind, &rpc_err);
                    Err(rpc_err)
                }
            }
        })
        .expect("register ports/tunnelWrite");

    module
        .register_subscription(
            "session/subscribe",
            "session/notification",
            "session/unsubscribe",
            |params, pending, svc, ext| async move {
                let conn = ext.get::<Arc<ConnectionState>>().cloned();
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
                let after = params.after;
                let origin_kind = origin_channel(params.origin.as_ref());
                let span = tracing::Span::current();
                let setup = tokio::task::spawn_blocking({
                    let svc = Arc::clone(&svc);
                    move || {
                        span.in_scope(|| {
                            prepare_subscribe(
                                &svc,
                                &params.session_id,
                                after,
                                params.snapshot_only,
                                params.origin.as_ref(),
                            )
                        })
                    }
                })
                .await;
                accept_session_subscription(
                    "session/subscribe",
                    &origin_kind,
                    pending,
                    setup,
                    conn,
                )
                .await;
            },
        )
        .expect("register session/subscribe");

    module
        .register_subscription(
            "models/fingerprint",
            "models/fingerprintEvent",
            "models/fingerprintCancel",
            |params, pending, svc, _| async move {
                use super::types::{FingerprintEvent, FingerprintParams};
                let args: FingerprintParams = match params.parse() {
                    Ok(args) => args,
                    Err(err) => return pending.reject(err).await,
                };
                if let Err(err) =
                    handlers::reject_remote(args.origin.as_ref(), "models/fingerprint")
                {
                    return pending.reject(err).await;
                }
                let Ok(sink) = pending.accept().await else {
                    return;
                };
                let cancel = crate::cancel::Cancellation::new();
                let _guard = CancelOnDrop(cancel.clone());
                let (tx, mut rx) = mpsc::unbounded_channel();
                tokio::task::spawn_blocking(move || {
                    if let Err(error) =
                        super::fingerprint::run(&svc, args.action, &cancel, |event| {
                            tx.send(event)?;
                            Ok(())
                        })
                    {
                        let _ = tx.send(FingerprintEvent::Error {
                            message: crate::logging::redact_secrets(&error.to_string())
                                .into_owned(),
                        });
                    }
                });
                loop {
                    tokio::select! {
                        _ = sink.closed() => break,
                        event = rx.recv() => {
                            let Some(event) = event else { break };
                            if send_notif(&sink, &event).await.is_err() { break; }
                        }
                    }
                }
            },
        )
        .expect("register models/fingerprint");
    module
        .register_subscription(
            "session/btwSubscribe",
            "session/btwNotification",
            "session/btwUnsubscribe",
            |params, pending, svc, _| async move {
                let params: SessionBtwParams = match params.parse() {
                    Ok(params) => params,
                    Err(err) => {
                        pending.reject(err).await;
                        return;
                    }
                };
                let request_id = params.request_id.clone();
                let origin_kind = origin_channel(params.origin.as_ref());
                let question = params.question;
                let history = params.history;
                let span = tracing::Span::current();
                let setup = tokio::task::spawn_blocking({
                    let svc = Arc::clone(&svc);
                    let span = span.clone();
                    move || {
                        span.in_scope(|| {
                            handlers::prepare_btw(
                                &svc,
                                &params.session_id,
                                params.request_id,
                                params.workspace.as_deref(),
                                params.config.as_deref(),
                                params.origin.as_ref(),
                            )
                        })
                    }
                })
                .await;
                let mut prepared = match setup {
                    Ok(Ok(prepared)) => prepared,
                    Ok(Err(err)) => {
                        log_rpc_error("session/btwSubscribe", &origin_kind, &err);
                        pending.reject(err).await;
                        return;
                    }
                    Err(err) => {
                        pending
                            .reject(join_task_error("session/btwSubscribe", err))
                            .await;
                        return;
                    }
                };
                let cancel = prepared.cancel.clone();
                let _cancel_on_drop = CancelOnDrop(cancel.clone());
                let Ok(sink) = pending.accept().await else {
                    return;
                };
                let (tx, mut rx) = mpsc::unbounded_channel::<SessionBtwNotification>();
                {
                    let tx = tx.clone();
                    let cancel = cancel.clone();
                    let request_id = request_id.clone();
                    prepared.model.set_delta_sink(Box::new(move |delta| {
                        if !cancel.is_cancelled()
                            && let crate::provider::Delta::Text(text) = delta
                        {
                            let _ = tx.send(SessionBtwNotification::Delta {
                                request_id: request_id.clone(),
                                text: text.to_owned(),
                            });
                        }
                    }));
                }
                {
                    let tx = tx.clone();
                    let cancel = cancel.clone();
                    let request_id = request_id.clone();
                    prepared.model.set_retry_sink(Box::new(move |_, _| {
                        if !cancel.is_cancelled() {
                            let _ = tx.send(SessionBtwNotification::Reset {
                                request_id: request_id.clone(),
                            });
                        }
                        Ok(())
                    }));
                }
                let task_cancel = cancel.clone();
                tokio::task::spawn_blocking(move || {
                    span.in_scope(|| {
                        let _guard = prepared._guard;
                        let outcome =
                            prepared
                                .view
                                .side_question(&mut prepared.model, &question, &history);
                        let notif = match outcome {
                            Ok(_) if task_cancel.is_cancelled() => {
                                SessionBtwNotification::Cancelled { request_id }
                            }
                            Ok(text) => SessionBtwNotification::Done { request_id, text },
                            Err(_) if task_cancel.is_cancelled() => {
                                SessionBtwNotification::Cancelled { request_id }
                            }
                            Err(err) if err.to_string() == "turn cancelled" => {
                                SessionBtwNotification::Cancelled { request_id }
                            }
                            Err(err) => SessionBtwNotification::Error {
                                request_id,
                                message: err.to_string(),
                            },
                        };
                        let _ = tx.send(notif);
                    });
                });
                loop {
                    tokio::select! {
                        _ = sink.closed() => {
                            cancel.cancel();
                            break;
                        }
                        maybe = rx.recv() => match maybe {
                            Some(notif) => {
                                if send_notif(&sink, &notif).await.is_err() {
                                    cancel.cancel();
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                }
            },
        )
        .expect("register session/btwSubscribe");

    module
        .register_subscription(
            "agent/events",
            "agent/events/notification",
            "agent/events/unwatch",
            |params, pending, svc, ext| async move {
                let conn = ext.get::<Arc<ConnectionState>>().cloned();
                let params: PeerEventsParams = match params.parse() {
                    Ok(params) => params,
                    Err(err) => {
                        pending.reject(err).await;
                        return;
                    }
                };
                let after = params.after.unwrap_or(0);
                if after < 0 {
                    pending
                        .reject(ErrorObjectOwned::owned(
                            ErrorCode::InvalidParams.code(),
                            "after must be non-negative",
                            None::<()>,
                        ))
                        .await;
                    return;
                }
                let span = tracing::Span::current();
                let setup = tokio::task::spawn_blocking({
                    let svc = Arc::clone(&svc);
                    move || {
                        span.in_scope(|| {
                            daemon::require_child_op(&svc, &params.session_id, &params.target)
                                .map_err(|e| rpc_error(e.code, e.message))?;
                            prepare_subscribe(&svc, &params.target, after, false, None)
                        })
                    }
                })
                .await;
                accept_session_subscription("agent/events", "local", pending, setup, conn).await;
            },
        )
        .expect("register agent/events");

    module
        .register_subscription(
            "session/events",
            "session/events/notification",
            "session/events/unwatch",
            |params, pending, svc, ext| async move {
                let conn = ext.get::<Arc<ConnectionState>>().cloned();
                let params: PeerEventsParams = match params.parse() {
                    Ok(params) => params,
                    Err(err) => {
                        pending.reject(err).await;
                        return;
                    }
                };
                let after = params.after.unwrap_or(0);
                if after < 0 {
                    pending
                        .reject(ErrorObjectOwned::owned(
                            ErrorCode::InvalidParams.code(),
                            "after must be non-negative",
                            None::<()>,
                        ))
                        .await;
                    return;
                }
                let span = tracing::Span::current();
                let setup = tokio::task::spawn_blocking({
                    let svc = Arc::clone(&svc);
                    move || {
                        span.in_scope(|| {
                            let target =
                                daemon::caller_target_op(&svc, &params.session_id, &params.target)
                                    .map_err(|e| rpc_error(e.code, e.message))?;
                            prepare_subscribe(&svc, &target, after, false, None)
                        })
                    }
                })
                .await;
                accept_session_subscription("session/events", "local", pending, setup, conn).await;
            },
        )
        .expect("register session/events");

    module
        .register_subscription(
            "agent/wait",
            "agent/wait/notification",
            "agent/wait/unwait",
            |params, pending, svc, _| async move {
                let params: AgentWaitParams = match params.parse() {
                    Ok(params) => params,
                    Err(err) => {
                        pending.reject(err).await;
                        return;
                    }
                };
                if params.session_ids.is_empty() {
                    pending
                        .reject(rpc_error(
                            RpcErrorCode::Invalid,
                            "agent.wait needs a session id",
                        ))
                        .await;
                    return;
                }
                let span = tracing::Span::current();
                let check = tokio::task::spawn_blocking({
                    let svc = Arc::clone(&svc);
                    let caller = params.session_id.clone();
                    let ids = params.session_ids.clone();
                    move || {
                        span.in_scope(|| {
                            for id in &ids {
                                daemon::require_child_op(&svc, &caller, id)
                                    .map_err(|e| rpc_error(e.code, e.message))?;
                            }
                            Ok::<_, ErrorObjectOwned>(())
                        })
                    }
                })
                .await;
                match check {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        log_rpc_error("agent/wait", "local", &err);
                        pending.reject(err).await;
                        return;
                    }
                    Err(err) => {
                        pending.reject(join_task_error("agent/wait", err)).await;
                        return;
                    }
                }
                let Ok(sink) = pending.accept().await else {
                    return;
                };
                let any = params.any.unwrap_or(false);
                let deadline = params
                    .timeout
                    .map(|ms| Instant::now() + Duration::from_millis(ms));
                let mut reported = HashSet::new();
                let mut turn_rx = svc.turn_notify.subscribe();
                loop {
                    turn_rx.borrow_and_update();
                    let poll_svc = Arc::clone(&svc);
                    let ids = params.session_ids.clone();
                    let poll = tokio::task::spawn_blocking(move || {
                        let mut finished = Vec::new();
                        let mut newly_finished = Vec::new();
                        for id in &ids {
                            if let history::TurnWatch::Finished(event) =
                                daemon::turn_watch(&poll_svc, id)
                                    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
                            {
                                let mut row = history::end_row(id, &event);
                                if !event.turn.is_empty()
                                    && let Some(data) = history::latest_report_data(
                                        &poll_svc.state,
                                        id,
                                        &event.turn,
                                    )
                                    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
                                {
                                    row["data"] = data;
                                }
                                newly_finished.push((id.clone(), daemon::event_frame(&event)));
                                finished.push(row);
                            }
                        }
                        Ok::<_, ErrorObjectOwned>((newly_finished, finished))
                    })
                    .await;

                    let (newly_finished, finished) = match poll {
                        Ok(Ok(data)) => data,
                        Ok(Err(err)) => {
                            log_rpc_error("agent/wait", "local", &err);
                            break;
                        }
                        Err(err) => {
                            let _ = join_task_error("agent/wait", err);
                            break;
                        }
                    };
                    for (id, event) in &newly_finished {
                        if reported.insert(id.clone())
                            && send_notif(
                                &sink,
                                &AgentWaitNotification::Event {
                                    event: event.clone(),
                                },
                            )
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    let ready = if any {
                        !finished.is_empty()
                    } else {
                        finished.len() == params.session_ids.len()
                    };
                    let timed_out = deadline.is_some_and(|d| Instant::now() >= d);
                    if ready {
                        let read_svc = Arc::clone(&svc);
                        let caller = params.session_id.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            for (id, event) in newly_finished {
                                if event["kind"] == "turn_finished"
                                    && let Some(turn) = event["turn_id"].as_str()
                                {
                                    daemon::read_result(&read_svc, &caller, &id, turn);
                                }
                            }
                        })
                        .await;
                    }
                    if ready || timed_out {
                        let _ = send_notif(
                            &sink,
                            &AgentWaitNotification::Done {
                                finished,
                                timed_out: timed_out && !ready,
                            },
                        )
                        .await;
                        return;
                    }
                    let wait = deadline
                        .map(|d| {
                            d.saturating_duration_since(Instant::now())
                                .min(Duration::from_millis(500))
                        })
                        .unwrap_or(Duration::from_millis(500));
                    tokio::select! {
                        _ = sink.closed() => return,
                        _ = turn_rx.changed() => {}
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
            },
        )
        .expect("register agent/wait");

    module
        .register_subscription(
            "session/ask",
            "session/ask/notification",
            "session/ask/unwait",
            |params, pending, svc, _| async move {
                let params: SessionAskParams = match params.parse() {
                    Ok(params) => params,
                    Err(err) => {
                        pending.reject(err).await;
                        return;
                    }
                };
                let span = tracing::Span::current();
                let started = tokio::task::spawn_blocking({
                    let svc = Arc::clone(&svc);
                    let caller = params.session_id.clone();
                    let target = params.target.clone();
                    let text = params.text.clone();
                    move || {
                        span.in_scope(|| {
                            daemon::session_ask_op(&svc, &caller, &target, &text)
                                .map_err(|e| rpc_error(e.code, e.message))
                        })
                    }
                })
                .await;
                let question_id = match started {
                    Ok(Ok(id)) => id,
                    Ok(Err(err)) => {
                        log_rpc_error("session/ask", "local", &err);
                        pending.reject(err).await;
                        return;
                    }
                    Err(err) => {
                        pending.reject(join_task_error("session/ask", err)).await;
                        return;
                    }
                };
                let Ok(sink) = pending.accept().await else {
                    let svc = Arc::clone(&svc);
                    let id = question_id.clone();
                    let _ =
                        tokio::task::spawn_blocking(move || daemon::release_asker(&svc, &id)).await;
                    return;
                };
                let deadline = params
                    .timeout
                    .map(|ms| Instant::now() + Duration::from_millis(ms));
                let mut question_rx = svc.question_notify.subscribe();
                loop {
                    question_rx.borrow_and_update();
                    let poll_svc = Arc::clone(&svc);
                    let id = question_id.clone();
                    let poll = tokio::task::spawn_blocking(move || {
                        history::question_answer(&poll_svc.state, &id)
                            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
                    })
                    .await;
                    let answered = match poll {
                        Ok(Ok(answered)) => answered,
                        Ok(Err(err)) => {
                            log_rpc_error("session/ask", "local", &err);
                            let release_svc = Arc::clone(&svc);
                            let id = question_id.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                daemon::release_asker(&release_svc, &id)
                            })
                            .await;
                            return;
                        }
                        Err(err) => {
                            let _ = join_task_error("session/ask", err);
                            let release_svc = Arc::clone(&svc);
                            let id = question_id.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                daemon::release_asker(&release_svc, &id)
                            })
                            .await;
                            return;
                        }
                    };
                    if let Some(text) = answered {
                        let _ = send_notif(
                            &sink,
                            &SessionAskNotification::Done {
                                text,
                                timed_out: false,
                            },
                        )
                        .await;
                        return;
                    }
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        let stop_svc = Arc::clone(&svc);
                        let id = question_id.clone();
                        let stop = tokio::task::spawn_blocking(move || {
                            history::stop_waiting(&stop_svc.state, &id)
                                .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
                        })
                        .await;
                        let note = match stop {
                            Ok(Ok(history::WaitStop::Answer(text))) => {
                                SessionAskNotification::Done {
                                    text,
                                    timed_out: false,
                                }
                            }
                            _ => SessionAskNotification::Done {
                                text: String::new(),
                                timed_out: true,
                            },
                        };
                        let _ = send_notif(&sink, &note).await;
                        return;
                    }
                    let wait = deadline
                        .map(|d| {
                            d.saturating_duration_since(Instant::now())
                                .min(Duration::from_millis(500))
                        })
                        .unwrap_or(Duration::from_millis(500));
                    tokio::select! {
                        _ = sink.closed() => {
                            let release_svc = Arc::clone(&svc);
                            let id = question_id;
                            let _ = tokio::task::spawn_blocking(move || {
                                daemon::release_asker(&release_svc, &id)
                            })
                            .await;
                            return;
                        }
                        _ = question_rx.changed() => {}
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
            },
        )
        .expect("register session/ask");

    module
        .register_subscription(
            "group/wait",
            "group/wait/notification",
            "group/wait/unwait",
            |params, pending, svc, _| async move {
                let params: GroupWaitParams = match params.parse() {
                    Ok(params) => params,
                    Err(err) => {
                        pending.reject(err).await;
                        return;
                    }
                };
                let any = params.any.unwrap_or(false);
                let origin_kind = origin_channel(params.origin.as_ref());
                let span = tracing::Span::current();
                let opened = tokio::task::spawn_blocking({
                    let svc = Arc::clone(&svc);
                    let caller = params.session_id.clone();
                    let name = params.name.clone();
                    let origin = params.origin.clone();
                    move || {
                        span.in_scope(|| {
                            handlers::prepare_group_wait(&svc, origin.as_ref(), &caller, &name)?;
                            daemon::group_wait_view(&svc, &caller, &name)
                                .map_err(|e| rpc_error(e.code, e.message))
                        })
                    }
                })
                .await;
                match opened {
                    Ok(Ok(_)) => {}
                    Ok(Err(err)) => {
                        log_rpc_error("group/wait", &origin_kind, &err);
                        pending.reject(err).await;
                        return;
                    }
                    Err(err) => {
                        pending.reject(join_task_error("group/wait", err)).await;
                        return;
                    }
                };
                let Ok(sink) = pending.accept().await else {
                    return;
                };
                let deadline = params
                    .timeout
                    .map(|ms| Instant::now() + Duration::from_millis(ms));
                let mut baseline: Option<HashSet<String>> = None;
                let mut group_rx = svc.group_notify.subscribe();
                let mut turn_rx = svc.turn_notify.subscribe();
                loop {
                    group_rx.borrow_and_update();
                    turn_rx.borrow_and_update();
                    let poll_svc = Arc::clone(&svc);
                    let caller = params.session_id.clone();
                    let name = params.name.clone();
                    let poll = tokio::task::spawn_blocking(move || {
                        daemon::group_wait_view(&poll_svc, &caller, &name)
                            .map_err(|e| rpc_error(e.code, e.message))
                    })
                    .await;
                    let (idle, working) = match poll {
                        Ok(Ok(view)) => (view.idle, view.working),
                        Ok(Err(err)) => {
                            log_rpc_error("group/wait", &origin_kind, &err);
                            return;
                        }
                        Err(err) => {
                            let _ = join_task_error("group/wait", err);
                            return;
                        }
                    };
                    let base = baseline.get_or_insert_with(|| working.iter().cloned().collect());
                    let stopped = base.iter().any(|id| !working.iter().any(|live| live == id));
                    let ready = if any {
                        base.is_empty() || stopped
                    } else {
                        working.is_empty()
                    };
                    let timed_out = deadline.is_some_and(|d| Instant::now() >= d);
                    if ready || timed_out {
                        let sessions = if any && !base.is_empty() {
                            base.iter()
                                .filter(|id| !working.iter().any(|live| live == *id))
                                .cloned()
                                .collect()
                        } else {
                            idle
                        };
                        let _ = send_notif(
                            &sink,
                            &GroupWaitNotification::Done {
                                sessions,
                                timed_out: timed_out && !ready,
                            },
                        )
                        .await;
                        return;
                    }
                    let wait = deadline
                        .map(|d| {
                            d.saturating_duration_since(Instant::now())
                                .min(Duration::from_millis(500))
                        })
                        .unwrap_or(Duration::from_millis(500));
                    tokio::select! {
                        _ = sink.closed() => return,
                        _ = group_rx.changed() => {}
                        _ = turn_rx.changed() => {}
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
            },
        )
        .expect("register group/wait");

    module
        .register_subscription(
            "events/watch",
            "events/notification",
            "events/unwatch",
            |params, pending, svc, ext| async move {
                let conn = ext.get::<Arc<ConnectionState>>().cloned();
                let params: EventsWatchParams = match parse_default(params) {
                    Ok(params) => params,
                    Err(err) => {
                        pending.reject(err).await;
                        return;
                    }
                };
                let after = params.after.unwrap_or(0);
                if after < 0 {
                    pending
                        .reject(ErrorObjectOwned::owned(
                            ErrorCode::InvalidParams.code(),
                            "after must be non-negative",
                            None::<()>,
                        ))
                        .await;
                    return;
                }
                let origin_kind = origin_channel(params.origin.as_ref());
                let span = tracing::Span::current();
                let setup = tokio::task::spawn_blocking({
                    let svc = Arc::clone(&svc);
                    move || span.in_scope(|| prepare_watch(&svc, &params, after))
                })
                .await;

                let (grant, watching, mut rx, events, drained) = match setup {
                    Ok(Ok(data)) => data,
                    Ok(Err(err)) => {
                        log_rpc_error("events/watch", &origin_kind, &err);
                        pending.reject(err).await;
                        return;
                    }
                    Err(err) => {
                        pending.reject(join_task_error("events/watch", err)).await;
                        return;
                    }
                };

                let Ok(sink) = pending.accept().await else {
                    return;
                };

                let mut max_cursor = after;
                for watched in events {
                    max_cursor = max_cursor.max(watched.event.cursor);
                    let notif = WatchNotification::Event {
                        session_id: watched.session,
                        workspace: watched.workspace,
                        project: watched.project,
                        seq: watched.event.seq,
                        cursor: watched.event.cursor,
                        at: watched.event.at,
                        turn_id: watched.event.turn,
                        kind: watched.event.kind,
                        payload: watched.event.payload,
                    };
                    if ReadGrant::send(grant.as_ref(), &sink, &notif).await.is_err() {
                        return;
                    }
                }
                for frame in drained {
                    if let daemon::Frame::Watch(notif) = frame {
                        if let WatchNotification::Event { cursor, .. } = notif.as_ref()
                            && *cursor <= max_cursor
                        {
                            continue;
                        }
                        if ReadGrant::send(grant.as_ref(), &sink, notif.as_ref()).await.is_err() {
                            return;
                        }
                    }
                }
                if ReadGrant::send(grant.as_ref(), &sink, &WatchNotification::State { caught_up: true })
                    .await
                    .is_err()
                {
                    return;
                }

                loop {
                    tokio::select! {
                        _ = sink.closed() => break,
                        maybe = rx.recv() => match maybe {
                            Some(frame) => {
                                if let daemon::Frame::Watch(notif) = frame
                                    && ReadGrant::send(grant.as_ref(), &sink, notif.as_ref()).await.is_err()
                                {
                                    break;
                                }
                            }
                            None => {
                                if !sink.is_closed() {
                                    tracing::warn!(
                                        lagged = true,
                                        "evicted lagged events/watch subscription; closing connection"
                                    );
                                }
                                if let Some(conn) = &conn {
                                    conn.lagged.notify_one();
                                }
                                break;
                            }
                        }
                    }
                }
                drop(rx);
                drop(watching);
            },
        )
        .expect("register events/watch");

    module
        .register_subscription(
            "terminal/subscribe",
            "terminal/output",
            "terminal/unsubscribe",
            |params, pending, svc, _| async move {
                use base64::Engine as _;

                let params: TerminalSubscribeParams = match params.parse() {
                    Ok(params) => params,
                    Err(err) => {
                        pending.reject(err).await;
                        return;
                    }
                };
                let terminal_id = params.terminal_id.clone();
                let origin_kind = origin_channel(params.origin.as_ref());
                let span = tracing::Span::current();
                let setup = tokio::task::spawn_blocking({
                    let svc = Arc::clone(&svc);
                    move || span.in_scope(|| handlers::prepare_terminal_subscribe(&svc, &params))
                })
                .await;
                let (replay, alive, exit_code, mut rx) = match setup {
                    Ok(Ok(data)) => data,
                    Ok(Err(err)) => {
                        log_rpc_error("terminal/subscribe", &origin_kind, &err);
                        pending.reject(err).await;
                        return;
                    }
                    Err(err) => {
                        pending
                            .reject(join_task_error("terminal/subscribe", err))
                            .await;
                        return;
                    }
                };
                let Ok(sink) = pending.accept().await else {
                    return;
                };
                let initial = TerminalOutputNotification {
                    terminal_id: terminal_id.clone(),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(&replay),
                    replay: true,
                    exited: !alive,
                    exit_code,
                };
                if send_notif(&sink, &initial).await.is_err() || !alive {
                    return;
                }
                loop {
                    tokio::select! {
                        _ = sink.closed() => break,
                        chunk = rx.recv() => match chunk {
                            Ok(crate::pty::PtyChunk::Output(bytes)) => {
                                let notif = TerminalOutputNotification {
                                    terminal_id: terminal_id.clone(),
                                    data_base64: base64::engine::general_purpose::STANDARD
                                        .encode(&bytes),
                                    replay: false,
                                    exited: false,
                                    exit_code: None,
                                };
                                if send_notif(&sink, &notif).await.is_err() {
                                    break;
                                }
                            }
                            Ok(crate::pty::PtyChunk::Exit(code)) => {
                                let notif = TerminalOutputNotification {
                                    terminal_id: terminal_id.clone(),
                                    data_base64: String::new(),
                                    replay: false,
                                    exited: true,
                                    exit_code: code,
                                };
                                let _ = send_notif(&sink, &notif).await;
                                break;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(lagged)) => {
                                tracing::warn!(
                                    terminal_id = %terminal_id,
                                    lagged,
                                    "terminal subscriber lagged; replaying scrollback snapshot"
                                );
                                if let Ok((snap, alive, exit_code, next_rx)) =
                                    svc.pty.subscribe(&terminal_id)
                                {
                                    // The snapshot already includes the old receiver's queued output.
                                    rx = next_rx;
                                    let notif = TerminalOutputNotification {
                                        terminal_id: terminal_id.clone(),
                                        data_base64: base64::engine::general_purpose::STANDARD
                                            .encode(&snap),
                                        replay: true,
                                        exited: !alive,
                                        exit_code,
                                    };
                                    if send_notif(&sink, &notif).await.is_err() || !alive {
                                        break;
                                    }
                                } else {
                                    tracing::warn!(
                                        terminal_id = %terminal_id,
                                        lagged,
                                        "terminal closed during lagged scrollback replay"
                                    );
                                    break;
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            },
        )
        .expect("register terminal/subscribe");

    module
        .register_subscription(
            "ports/tunnel",
            "ports/tunnelData",
            "ports/tunnelUnsubscribe",
            |params, pending, svc, _| async move {
                use base64::Engine as _;

                let params: PortsTunnelParams = match params.parse() {
                    Ok(params) => params,
                    Err(err) => {
                        pending.reject(err).await;
                        return;
                    }
                };
                let origin_kind = origin_channel(params.origin.as_ref());
                if let Err(err) = handlers::reject_remote(params.origin.as_ref(), "ports/tunnel") {
                    log_rpc_error("ports/tunnel", &origin_kind, &err);
                    pending.reject(err).await;
                    return;
                }
                let (conn_id, mut rx) = match svc.ports.open_tunnel(&params.id).await {
                    Ok(pair) => pair,
                    Err(err) => {
                        let rpc_err = handlers::map_port_err(err);
                        log_rpc_error("ports/tunnel", &origin_kind, &rpc_err);
                        pending.reject(rpc_err).await;
                        return;
                    }
                };
                struct Tunnel<'a>(&'a crate::ports::PortManager, &'a str);
                impl Drop for Tunnel<'_> {
                    fn drop(&mut self) {
                        let _ = self.0.close_tunnel(self.1);
                    }
                }
                let _tunnel = Tunnel(&svc.ports, &conn_id);
                let Ok(sink) = pending.accept().await else {
                    return;
                };
                let initial = PortsTunnelNotification {
                    conn_id: conn_id.clone(),
                    data_base64: String::new(),
                    closed: false,
                    error: None,
                };
                if send_notif(&sink, &initial).await.is_err() {
                    return;
                }
                loop {
                    tokio::select! {
                        _ = sink.closed() => break,
                        ev = rx.recv() => match ev {
                            Some(crate::ports::TunnelEvent::Data(bytes)) => {
                                let notif = PortsTunnelNotification {
                                    conn_id: conn_id.clone(),
                                    data_base64: base64::engine::general_purpose::STANDARD
                                        .encode(&bytes),
                                    closed: false,
                                    error: None,
                                };
                                if send_notif(&sink, &notif).await.is_err() {
                                    break;
                                }
                            }
                            Some(crate::ports::TunnelEvent::Closed) | None => {
                                let notif = PortsTunnelNotification {
                                    conn_id: conn_id.clone(),
                                    data_base64: String::new(),
                                    closed: true,
                                    error: None,
                                };
                                let _ = send_notif(&sink, &notif).await;
                                break;
                            }
                        }
                    }
                }
            },
        )
        .expect("register ports/tunnel");

    module
}

fn origin_channel(origin: Option<&Origin>) -> String {
    origin
        .map(|o| o.channel.as_str())
        .filter(|c| !c.is_empty())
        .unwrap_or("local")
        .to_owned()
}

fn extract_origin_kind(params: &Params<'_>) -> String {
    #[derive(serde::Deserialize)]
    struct PeekOrigin {
        origin: Option<PeekChannel>,
    }
    #[derive(serde::Deserialize)]
    struct PeekChannel {
        channel: Option<String>,
    }
    params
        .parse::<PeekOrigin>()
        .ok()
        .and_then(|p| p.origin)
        .and_then(|o| o.channel)
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| "local".to_owned())
}

fn join_task_error(method: &str, err: tokio::task::JoinError) -> ErrorObjectOwned {
    if err.is_panic() {
        tracing::error!(method = %method, error = %err, "rpc blocking worker panicked");
    } else {
        tracing::warn!(method = %method, error = %err, "rpc blocking worker failed");
    }
    rpc_error(RpcErrorCode::Failed, format!("task failed: {err}"))
}

fn log_rpc_error(method: &str, origin_kind: &str, err: &ErrorObjectOwned) {
    let biz_code = err
        .data()
        .and_then(|raw| serde_json::from_str::<super::types::RpcErrorData>(raw.get()).ok())
        .map(|data| data.code);
    match biz_code {
        Some(RpcErrorCode::Denied) => {
            let msg = crate::logging::redact_secrets(err.message());
            tracing::warn!(
                method = %method,
                code = "Denied",
                origin = %origin_kind,
                message = %msg,
                "rpc request denied"
            );
        }
        Some(RpcErrorCode::Failed) => {
            let msg = crate::logging::redact_secrets(err.message());
            tracing::warn!(
                method = %method,
                code = "Failed",
                origin = %origin_kind,
                message = %msg,
                "rpc request failed"
            );
        }
        _ if err.code() == ErrorCode::InternalError.code() => {
            let msg = crate::logging::redact_secrets(err.message());
            tracing::warn!(
                method = %method,
                code = err.code(),
                origin = %origin_kind,
                message = %msg,
                "rpc internal error"
            );
        }
        _ => {}
    }
}

fn parse_default<P: serde::de::DeserializeOwned + Default>(
    params: Params<'_>,
) -> std::result::Result<P, ErrorObjectOwned> {
    match params.as_str() {
        None | Some("null") => Ok(P::default()),
        Some(_) => Ok(params.parse()?),
    }
}

fn register_blocking<P, R>(
    module: &mut RpcModule<daemon::Service>,
    name: &'static str,
    handler: fn(&daemon::Service, P) -> std::result::Result<R, ErrorObjectOwned>,
) where
    P: serde::de::DeserializeOwned + Send + 'static,
    R: serde::Serialize + Clone + Send + Sync + 'static,
{
    module
        .register_async_method(name, move |params, svc, _| async move {
            let origin_kind = extract_origin_kind(&params);
            let parsed: P = params.parse()?;
            let span = tracing::Span::current();
            let res = tokio::task::spawn_blocking(move || span.in_scope(|| handler(&svc, parsed)))
                .await
                .map_err(|err| join_task_error(name, err))?;
            if let Err(ref err) = res {
                log_rpc_error(name, &origin_kind, err);
            }
            res
        })
        .unwrap_or_else(|err| panic!("register {name}: {err}"));
}

fn conn_surface(ext: &Extensions) -> Option<ClientSurfaceInfo> {
    ext.get::<Arc<ConnectionState>>()
        .and_then(|conn| conn.surface.lock().unwrap().clone())
}

fn register_message<P, R>(
    module: &mut RpcModule<daemon::Service>,
    name: &'static str,
    handler: fn(
        &daemon::Service,
        P,
        Option<ClientSurfaceInfo>,
        &Principal,
    ) -> std::result::Result<R, ErrorObjectOwned>,
) where
    P: serde::de::DeserializeOwned + Send + 'static,
    R: serde::Serialize + Clone + Send + Sync + 'static,
{
    module
        .register_async_method(name, move |params, svc, ext| async move {
            let origin_kind = extract_origin_kind(&params);
            let parsed: P = params.parse()?;
            let surface = conn_surface(&ext);
            let principal = ext
                .get::<Principal>()
                .ok_or_else(|| rpc_error(RpcErrorCode::Denied, "missing request identity"))?
                .clone();
            let span = tracing::Span::current();
            let res = tokio::task::spawn_blocking(move || {
                span.in_scope(|| handler(&svc, parsed, surface, &principal))
            })
            .await
            .map_err(|err| join_task_error(name, err))?;
            if let Err(ref err) = res {
                log_rpc_error(name, &origin_kind, err);
            }
            res
        })
        .unwrap_or_else(|err| panic!("register {name}: {err}"));
}

fn register_blocking_default<P, R>(
    module: &mut RpcModule<daemon::Service>,
    name: &'static str,
    handler: fn(&daemon::Service, P) -> std::result::Result<R, ErrorObjectOwned>,
) where
    P: serde::de::DeserializeOwned + Default + Send + 'static,
    R: serde::Serialize + Clone + Send + Sync + 'static,
{
    module
        .register_async_method(name, move |params, svc, _| async move {
            let origin_kind = extract_origin_kind(&params);
            let parsed: P = parse_default(params)?;
            let span = tracing::Span::current();
            let res = tokio::task::spawn_blocking(move || span.in_scope(|| handler(&svc, parsed)))
                .await
                .map_err(|err| join_task_error(name, err))?;
            if let Err(ref err) = res {
                log_rpc_error(name, &origin_kind, err);
            }
            res
        })
        .unwrap_or_else(|err| panic!("register {name}: {err}"));
}

/// Keep the original project set as an upper bound. A trust revocation ends
/// replay and live delivery before the next notification leaves the server.
#[derive(Clone)]
struct ReadGrant {
    svc: daemon::Service,
    origin: Origin,
    projects: Vec<String>,
}

impl ReadGrant {
    fn allowed(&self) -> bool {
        if handlers::check_origin(&self.svc, Some(&self.origin), Permission::Read, None).is_err() {
            return false;
        }
        let admitted = daemon::admitted(&self.svc);
        self.projects
            .iter()
            .all(|p| praxis_policy::remote::admitted(Some(Path::new(p)), &admitted))
    }

    async fn send<T: serde::Serialize>(
        grant: Option<&Self>,
        sink: &SubscriptionSink,
        notification: &T,
    ) -> std::result::Result<(), ()> {
        if let Some(grant) = grant {
            let grant = grant.clone();
            if !tokio::task::spawn_blocking(move || grant.allowed())
                .await
                .map_err(|_| ())?
            {
                tracing::warn!(target: "praxis::audit", "subscription access revoked");
                return Err(());
            }
        }
        send_notif(sink, notification).await
    }
}

type SubscribeSetup = (
    Option<ReadGrant>,
    daemon::Subscription,
    mpsc::Receiver<daemon::Frame>,
    Vec<history::Event>,
    Option<Box<super::types::TurnProgress>>,
    bool,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<usize>,
    Option<usize>,
);

async fn accept_session_subscription(
    method: &str,
    origin_kind: &str,
    pending: PendingSubscriptionSink,
    setup: std::result::Result<
        std::result::Result<SubscribeSetup, ErrorObjectOwned>,
        tokio::task::JoinError,
    >,
    conn: Option<Arc<ConnectionState>>,
) {
    let (
        grant,
        subscription,
        mut rx,
        events,
        progress,
        busy,
        turn_id,
        model,
        effort,
        committed_text,
        committed_reasoning,
    ) = match setup {
        Ok(Ok(data)) => data,
        Ok(Err(err)) => {
            log_rpc_error(method, origin_kind, &err);
            pending.reject(err).await;
            return;
        }
        Err(err) => {
            pending.reject(join_task_error(method, err)).await;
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
            at: event.at,
            turn_id: event.turn,
            kind: event.kind,
            payload: event.payload,
        };
        if ReadGrant::send(grant.as_ref(), &sink, &notif)
            .await
            .is_err()
        {
            return;
        }
    }
    if ReadGrant::send(
        grant.as_ref(),
        &sink,
        &SessionNotification::State {
            progress,
            caught_up: true,
            busy,
            turn_id,
            model,
            effort,
            committed_text,
            committed_reasoning,
        },
    )
    .await
    .is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            _ = sink.closed() => break,
            maybe = rx.recv() => match maybe {
                Some(frame) => {
                    if let daemon::Frame::Session(notif) = frame
                        && ReadGrant::send(grant.as_ref(), &sink, notif.as_ref()).await.is_err()
                    {
                        break;
                    }
                }
                None => {
                    if !sink.is_closed() {
                        tracing::warn!(
                            lagged = true,
                            "evicted lagged session subscription; closing connection"
                        );
                    }
                    if let Some(conn) = &conn {
                        conn.lagged.notify_one();
                    }
                    break;
                }
            }
        }
    }
    drop(rx);
    drop(subscription);
}

#[allow(clippy::type_complexity)]
fn prepare_watch(
    svc: &daemon::Service,
    params: &EventsWatchParams,
    after: i64,
) -> std::result::Result<
    (
        Option<ReadGrant>,
        daemon::Watching,
        mpsc::Receiver<daemon::Frame>,
        Vec<history::Watched>,
        Vec<daemon::Frame>,
    ),
    ErrorObjectOwned,
> {
    let projects = if let Some(ws) = params.workspace.as_deref() {
        let expanded = shellexpand::tilde(ws);
        let path = Path::new(expanded.as_ref());
        handlers::check_origin(svc, params.origin.as_ref(), Permission::Read, Some(path))?;
        let canon = path
            .canonicalize()
            .map_err(|e| rpc_error(RpcErrorCode::Invalid, format!("workspace {ws}: {e}")))?;
        let project = crate::config::project_root(&canon)
            .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
        Some(vec![project.to_string_lossy().into_owned()])
    } else if let Some(remote) = &params.origin {
        handlers::check_origin(svc, Some(remote), Permission::Read, None)?;
        let admitted = daemon::admitted(svc);
        if admitted.is_empty() {
            return Err(rpc_error(
                RpcErrorCode::Denied,
                format!(
                    "no admitted workspaces for remote {}/{}",
                    remote.channel, remote.user
                ),
            ));
        }
        Some(admitted)
    } else {
        None
    };

    let (tx, mut rx) = mpsc::channel::<daemon::Frame>(daemon::SUBSCRIBER_CHANNEL_CAP);
    let watching = daemon::Watching::push(&svc.watchers, tx, projects.clone());

    let events: Vec<_> = history::lifecycle(&svc.state, after)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
        .into_iter()
        .filter(|watched| {
            projects
                .as_ref()
                .is_none_or(|list| list.contains(&watched.project))
        })
        .collect();
    let drained = {
        let _guard = svc.watchers.lock().unwrap();
        let mut drained = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            drained.push(frame);
        }
        drained
    };

    let grant = params
        .origin
        .as_ref()
        .zip(projects)
        .map(|(origin, projects)| ReadGrant {
            svc: svc.clone(),
            origin: origin.clone(),
            projects,
        });
    Ok((grant, watching, rx, events, drained))
}

fn prepare_subscribe(
    svc: &daemon::Service,
    session_id: &str,
    after: i64,
    snapshot_only: bool,
    origin: Option<&Origin>,
) -> std::result::Result<SubscribeSetup, ErrorObjectOwned> {
    let grant = if let Some(origin) = origin {
        handlers::check_origin(svc, Some(origin), Permission::Read, None)?;
        let project = history::project(&svc.state, session_id)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
            .ok_or_else(|| {
                rpc_error(
                    RpcErrorCode::NotFound,
                    format!("unknown session {session_id}"),
                )
            })?;
        let admitted = daemon::admitted(svc);
        if !admitted.iter().any(|allowed| allowed == &project) {
            return Err(rpc_error(
                RpcErrorCode::Denied,
                format!(
                    "workspace is not admitted for remote {}/{}",
                    origin.channel, origin.user
                ),
            ));
        }
        Some(ReadGrant {
            svc: svc.clone(),
            origin: origin.clone(),
            projects: vec![project],
        })
    } else {
        None
    };

    let slot = daemon::slot(&svc.registry, &svc.state, session_id).map_err(|e| {
        let msg = e.to_string();
        if msg.contains("unknown session") {
            rpc_error(RpcErrorCode::NotFound, msg)
        } else {
            rpc_error(RpcErrorCode::Failed, msg)
        }
    })?;

    let config = history::stored_config(&svc.state, session_id)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    // Read history outside session locks so live delta broadcasts keep flowing.
    let mut events = if snapshot_only {
        Vec::new()
    } else {
        history::read(&svc.state, session_id, after)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
    };
    let tail_after = events.last().map_or(after, |event| event.seq);
    let (tx, rx) = mpsc::channel::<daemon::Frame>(daemon::SUBSCRIBER_CHANNEL_CAP);
    let (subscription, tail, busy, turn_id, progress, committed_text, committed_reasoning) = {
        let _event_guard = slot.event_lock.lock().unwrap();
        let mut guard = slot.entry.lock().unwrap();
        let tail = if snapshot_only {
            Vec::new()
        } else {
            history::read(&svc.state, session_id, tail_after)
                .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
        };
        // Both live deltas and committed events acquire entry before sending.
        // Register while the snapshot is still protected by the same lock.
        let (progress, committed_text, committed_reasoning) = guard.snapshot();
        // A completed turn can still be releasing its writer after the replay.
        let busy =
            guard.undoing || (guard.working && (guard.active.is_none() || progress.is_some()));
        let turn_id = progress.as_ref().map(|p| p.turn_id.clone());
        let progress = progress.map(Box::new);
        let subscription = daemon::Subscription::push(&slot.entry, &mut guard, session_id, tx);
        (
            subscription,
            tail,
            busy,
            turn_id,
            progress,
            committed_text,
            committed_reasoning,
        )
    };
    events.extend(tail);

    Ok((
        grant,
        subscription,
        rx,
        events,
        progress,
        busy,
        turn_id,
        config.model.name,
        config.model.effort,
        committed_text,
        committed_reasoning,
    ))
}

async fn send_notif<T: serde::Serialize>(
    sink: &SubscriptionSink,
    notif: &T,
) -> std::result::Result<(), ()> {
    let msg = SubscriptionMessage::new(sink.method_name(), sink.subscription_id(), notif)
        .map_err(|_| ())?;
    sink.send(msg).await.map_err(|_| ())
}

/// Serve one accepted Unix socket connection as NDJSON JSON-RPC 2.0.
pub async fn serve_unix(stream: std::os::unix::net::UnixStream, ctx: RpcContext) -> Result<()> {
    stream.set_nonblocking(true)?;
    let stream = tokio::net::UnixStream::from_std(stream)?;
    let (read_half, write_half) = stream.into_split();
    serve_ndjson(read_half, write_half, ctx).await
}

/// Run the per-connection NDJSON read/dispatch/write loop over arbitrary async streams.
pub async fn serve_ndjson<R, W>(reader: R, mut writer: W, ctx: RpcContext) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let conn_id = ConnectionId(NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed));
    let auth_svc = ctx.svc.clone();
    let svc_stop = ctx.svc;
    let methods = ctx.methods;
    let conn_state = Arc::new(ConnectionState::default());
    let mut ext = Extensions::new();
    ext.insert(Arc::clone(&conn_state));

    let (sink_tx, mut sink_rx) = mpsc::channel::<Box<RawValue>>(SINK_CHANNEL_CAP);
    let method_sink = MethodSink::new(sink_tx.clone());
    let max_resp = method_sink.max_response_size() as usize;
    let bounded_subs = BoundedSubscriptions::new(MAX_SUBSCRIPTIONS_PER_CONN);
    let id_provider = RandomIntegerIdProvider;

    let writer_disconnected = Arc::clone(&conn_state.disconnected);
    let writer_task = tokio::spawn(async move {
        let mut line_buf = Vec::with_capacity(1024);
        while let Some(raw) = sink_rx.recv().await {
            line_buf.clear();
            line_buf.extend_from_slice(raw.get().as_bytes());
            line_buf.push(b'\n');
            while let Ok(next) = sink_rx.try_recv() {
                line_buf.extend_from_slice(next.get().as_bytes());
                line_buf.push(b'\n');
                if line_buf.len() >= 64 * 1024 {
                    break;
                }
            }
            if writer.write_all(&line_buf).await.is_err() {
                writer_disconnected.store(true, Ordering::Release);
                break;
            }
            if writer.flush().await.is_err() {
                writer_disconnected.store(true, Ordering::Release);
                break;
            }
            if svc_stop.stopping.load(Ordering::Acquire) {
                daemon::wake_accept(&svc_stop);
            }
        }
        if svc_stop.stopping.load(Ordering::Acquire) {
            daemon::wake_accept(&svc_stop);
        }
    });

    let mut subscribed = false;
    let mut in_flight: JoinSet<()> = JoinSet::new();
    let mut sub_tasks: JoinSet<()> = JoinSet::new();
    let mut lines = BufReader::new(reader);
    let mut buf = String::new();

    loop {
        buf.clear();
        let read = tokio::select! {
            _ = conn_state.lagged.notified() => {
                tracing::warn!(conn_id = conn_id.0, "forced disconnect of lagged RPC connection");
                break;
            }
            res = lines.read_line(&mut buf) => res,
        };
        match read {
            Ok(0) => {
                tracing::debug!(conn_id = conn_id.0, "rpc connection EOF");
                break;
            }
            Err(err) => {
                tracing::warn!(conn_id = conn_id.0, error = %err, "rpc connection read error");
                break;
            }
            Ok(_) => {}
        }

        let trimmed = buf.trim();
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

        let mut ext = ext.clone();
        let mut principal = None;
        let mut session = None;
        if method_name != "initialize" && !matches!(callback, MethodCallback::Unsubscription(_)) {
            let identity = conn_state.identity.get().expect("initialized connection");
            match identity.resolve(method_name, req.params(), |origin| {
                handlers::remote_grants(&auth_svc.config_publication().remote, origin).is_ok()
            }) {
                Ok((actor, target)) => {
                    session = target;
                    ext.insert(actor.clone());
                    principal = Some(actor);
                }
                Err(reason) => {
                    tracing::warn!(target: "praxis::audit", method = method_name, conn_id = conn_id.0, request = ?req.id(), ?identity, reason, "denied");
                    let err =
                        MethodResponse::error(req.id(), rpc_error(RpcErrorCode::Denied, reason));
                    if sink_tx.send(err.into_json()).await.is_err() {
                        break;
                    }
                    continue;
                }
            }
        }
        let rpc_span = tracing::info_span!(target: "praxis::audit", "rpc", method = %method_name, conn_id = conn_id.0, request = ?req.id(), ?principal, ?session);
        match callback {
            MethodCallback::Sync(cb) => {
                let resp =
                    rpc_span.in_scope(|| (cb)(req.id(), req.params(), max_resp, ext.clone()));
                if !resp.is_notification() && sink_tx.send(resp.into_json()).await.is_err() {
                    break;
                }
            }
            MethodCallback::Unsubscription(cb) => {
                let resp = rpc_span
                    .in_scope(|| (cb)(req.id(), req.params(), conn_id, max_resp, ext.clone()));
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
                in_flight.spawn(
                    async move {
                        let resp = fut.await;
                        tracing::info!(target: "praxis::audit", success = resp.is_success(), error = ?resp.as_error_code(), "rpc completed");
                        if !resp.is_notification() {
                            let _ = tx.send(resp.into_json()).await;
                        }
                    }
                    .instrument(rpc_span),
                );
            }
            MethodCallback::Subscription(cb) => {
                subscribed = true;
                let Some(permit) = bounded_subs.acquire() else {
                    tracing::warn!(
                        method = %method_name,
                        conn_id = conn_id.0,
                        code = "Limit",
                        "too many active subscriptions"
                    );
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
                sub_tasks.spawn(
                    async move {
                        let response = fut.await;
                        tracing::info!(target: "praxis::audit", success = response.is_success(), "subscription setup");
                    }
                    .instrument(rpc_span),
                );
            }
        }
    }

    tracing::debug!(conn_id = conn_id.0, "rpc connection closed");

    conn_state.disconnected.store(true, Ordering::Release);
    sub_tasks.abort_all();
    // jsonrpsee runs subscription bodies in detached tasks. Closing their
    // sink wakes idle subscribers even when there is no further output.
    if subscribed {
        writer_task.abort();
    }
    while in_flight.join_next().await.is_some() {}
    drop(method_sink);
    drop(sink_tx);
    let _ = writer_task.await;
    Ok(())
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use crate::config::{Daemon, Remote};

    #[test]
    fn live_bridge_grant_tracks_read_revocation_and_user_removal() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let path = root.path().join("config.toml");
        let trust = crate::config::ProjectTrust::resolve(
            root.path().canonicalize().unwrap(),
            state.clone(),
        )
        .unwrap();
        trust.record(true).unwrap();
        let roster = "[[remote]]\nchannel='feishu'\nuser='a'\n";
        std::fs::write(&path, format!("{roster}allow=['read']")).unwrap();
        let svc = daemon::test_service(&state, Some(path.clone()));
        let origin = Origin {
            channel: "feishu".into(),
            user: "a".into(),
        };
        let grant = ReadGrant {
            svc: svc.clone(),
            origin: origin.clone(),
            projects: daemon::admitted(&svc),
        };
        assert!(!grant.projects.is_empty());
        assert!(grant.allowed());
        std::fs::write(&path, format!("{roster}allow=['message']")).unwrap();
        assert!(!grant.allowed());
        assert!(handlers::check_origin(&svc, Some(&origin), Permission::Message, None).is_ok());
        std::fs::write(&path, "").unwrap();
        assert!(handlers::remote_grants(&svc.config_publication().remote, &origin).is_err());
        assert!(!grant.allowed());
    }

    #[test]
    fn bridge_binds_channel_but_resolves_each_user() {
        let mut settings = Daemon::default();
        for (channel, user) in [("feishu", "a"), ("feishu", "b"), ("other", "a")] {
            settings.remote.push(Remote {
                channel: channel.into(),
                user: user.into(),
                allow: vec![Permission::Read],
            });
        }
        let configured =
            |origin: &Origin| handlers::remote_grants(&settings.remote, origin).is_ok();
        let bridge = ConnectionIdentity::new(
            "praxis-feishu",
            ConnectionMetadata {
                agent_session: None,
                owner_device: None,
                bridge_channel: None,
            },
            &settings,
            &settings.remote,
        );
        let resolve =
            |raw: &str| bridge.resolve("daemon/status", Params::new(Some(raw)), configured);
        let a = r#"{"origin":{"channel":"feishu","user":"a"}}"#;
        let b = r#"{"origin":{"channel":"feishu","user":"b"}}"#;
        assert_ne!(
            resolve(a).unwrap().0.message_scope(),
            resolve(b).unwrap().0.message_scope()
        );
        assert!(resolve("{}").is_err());
        assert_eq!(
            resolve(r#"{"origin":{"channel":"feishu","user":"unknown"}}"#).unwrap_err(),
            "origin is not a configured remote"
        );
        assert!(resolve(r#"{"origin":{"channel":"other","user":"a"}}"#).is_err());
        let relay = r#"{"op":"list","origin":{"channel":"feishu","user":"a"}}"#;
        assert!(
            bridge
                .resolve("bot/create", Params::new(Some(a)), configured)
                .is_ok()
        );
        assert_eq!(
            bridge
                .resolve("relay/manage", Params::new(Some(relay)), configured)
                .unwrap_err(),
            "unknown field `origin` on local-only method"
        );
        assert!(
            ConnectionIdentity::Host {
                session: Some("bot".into()),
                mcp: false
            }
            .resolve(
                "decision/answer",
                Params::new(Some(r#"{"remember":true}"#)),
                configured
            )
            .is_err()
        );
    }

    #[test]
    fn delegated_session_is_bound_before_selecting_a_target() {
        let settings = Daemon::default();
        let configured =
            |origin: &Origin| handlers::remote_grants(&settings.remote, origin).is_ok();
        let init = |name: &str, session: Option<&str>| {
            ConnectionIdentity::new(
                name,
                ConnectionMetadata {
                    owner_device: None,
                    bridge_channel: None,
                    agent_session: session.map(str::to_owned),
                },
                &settings,
                &settings.remote,
            )
        };
        let host = init("praxis-host", Some("a"));
        let mcp = init("praxis-mcp", Some("a"));
        let mine = Params::new(Some(r#"{"session_id":"a"}"#));
        let other = Params::new(Some(r#"{"session_id":"b"}"#));
        assert!(
            host.resolve("session/arm_auto", mine.clone(), configured)
                .is_ok()
        );
        assert!(
            host.resolve("session/arm_auto", other.clone(), configured)
                .is_err()
        );
        assert!(
            mcp.resolve("session/arm_auto", mine.clone(), configured)
                .is_err()
        );
        assert!(
            init("praxis-mcp", None)
                .resolve("sessions/list", Params::new(None), configured)
                .is_err()
        );
        let expected = Principal::Agent {
            session: "a".into(),
            mcp: true,
        };
        for method in [
            "sessions/list",
            "session/show",
            "skills/read",
            "agents/profiles",
        ] {
            assert_eq!(
                mcp.resolve(method, other.clone(), configured).unwrap().0,
                expected
            );
        }
        assert!(mcp.resolve("session/send", mine, configured).is_ok());
        assert!(mcp.resolve("session/send", other, configured).is_err());
        assert!(
            mcp.resolve("daemon/stop", Params::new(None), configured)
                .is_err()
        );
        let todo = Params::new(Some(r#"{"session_id":"a","control":{"set_todo":[]}}"#));
        assert!(mcp.resolve("control/apply", todo, configured).is_ok());
        let change = Params::new(Some(r#"{"session_id":"a","control":{"set_model":"x"}}"#));
        assert!(mcp.resolve("control/apply", change, configured).is_err());
    }

    #[test]
    fn bot_and_relay_management_require_owner() {
        let settings = Daemon::default();
        let configured =
            |origin: &Origin| handlers::remote_grants(&settings.remote, origin).is_ok();
        let spoof = r#"{"op":"grant","caller":"bot","bot_id":"bot","session_id":"chat"}"#;
        for (method, raw) in [
            ("bot/delivery", spoof),
            ("relay/manage", r#"{"op":"list"}"#),
        ] {
            for mcp in [false, true] {
                let agent = ConnectionIdentity::Host {
                    session: Some("bot".into()),
                    mcp,
                };
                assert_eq!(
                    agent
                        .resolve(method, Params::new(Some(raw)), configured)
                        .unwrap_err(),
                    "operation unavailable to principal",
                    "{method}, mcp={mcp}"
                );
            }
            for owner in [
                ConnectionIdentity::Local,
                ConnectionIdentity::Browser(Some("device".into())),
            ] {
                assert!(
                    matches!(
                        owner.resolve(method, Params::new(Some(raw)), configured),
                        Ok((Principal::Owner { .. }, _))
                    ),
                    "{method}"
                );
            }
        }
    }

    #[test]
    fn browser_cannot_choose_device_or_delegate() {
        let settings = Daemon::default();
        let configured =
            |origin: &Origin| handlers::remote_grants(&settings.remote, origin).is_ok();
        let owner = |device: &str| {
            let mut frame = serde_json::json!({"method":"initialize","params":{"client":["praxis-host","1"],"owner_device":"spoof","bridge_channel":"spoof"}});
            praxis_policy::owner::browser_frame(&mut frame, None, Some(device));
            let init = serde_json::from_value(frame["params"].clone()).unwrap();
            ConnectionIdentity::new(
                frame["params"]["client"]["name"].as_str().unwrap(),
                init,
                &settings,
                &settings.remote,
            )
            .resolve("turn/start", Params::new(None), configured)
            .unwrap()
            .0
        };
        assert_eq!(owner("a").message_scope(), "owner:a");
        assert_ne!(owner("a").message_scope(), owner("b").message_scope());
        assert!(owner("b").permits_rpc("daemon/stop"));
    }
}
