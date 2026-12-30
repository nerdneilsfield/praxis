//! JSON-RPC 2.0 method handlers backed by `daemon`, `history`, `config`, and `inspect`.

use super::{
    rpc_error,
    types::{
        AgentCallerParams, AgentListResult, AgentSendParams, AgentSendResult, AgentSpawnParams,
        AgentSpawnResult, AgentStatusResult, AgentTargetParams, AgentsProfilesParams,
        AgentsProfilesResult, ArtifactInfo, ArtifactReadResult, ArtifactsGetParams,
        ArtifactsListParams, ArtifactsListResult, ArtifactsReadParams, AuthAccountStatus,
        AuthLogoutParams, AuthProviderStatus, AuthStatusParams, AuthStatusResult, AuthUseParams,
        ClientSurfaceInfo, ConfigShowParams, ControlApplyParams, ControlApplyResult,
        DaemonLogsParams, DaemonLogsResult, DaemonStopResult, DecisionAnswerParams,
        DecisionAnswerResult, DoctorRunParams, EmptyResult, ForumCreatePostParams,
        ForumCreatePostResult, ForumCreateReplyParams, ForumCreateReplyResult,
        ForumDeletePostParams, ForumDeletePostResult, ForumFavoriteParams, ForumFavoriteResult,
        ForumGetParams, ForumGetResult, ForumListParams, ForumListResult, ForumUpdatePostParams,
        ForumUpdatePostResult, ForwardedPortInfo, GitAction, GitLogCommit, GitStatusEntry,
        GoalBlockInfo, GroupAddParams, GroupCancelResult, GroupGetResult, GroupListParams,
        GroupListResult, GroupMembersResult, GroupNameParams, GroupSendParams, GroupSendResult,
        GroupSent, HandoffFormat, HandoffResult, InboxDismissParams, InboxDismissResult,
        InboxQueueParams, InboxQueueResult, InboxRedirectParams, InboxRedirectResult,
        InboxSteerParams, InboxSteerResult, JobInfo, JobsGetParams, JobsListParams, JobsListResult,
        JobsReadParams, JobsReadResult, JobsStartParams, JobsStopParams, MAX_FILE_READ_CHUNK_BYTES,
        MAX_FILE_RPC_BYTES, McpTool, McpToolsParams, MemoryCreateParams, MemoryDeleteResult,
        MemoryDigestParams, MemoryDigestResult, MemoryHitInfo, MemoryIdParams, MemoryInfo,
        MemoryListParams, MemoryListResult, MemorySearchParams, MemorySearchResult,
        MemorySetSettingsParams, MemorySettingsInfo, MemorySettingsParams, MemoryUpdateParams,
        ModelsListParams, NotifySendParams, NotifySendResult, Origin, PortsForwardParams,
        PortsIdParams, PortsListParams, PortsListResult, PortsTunnelCloseParams, PrCheckInfo,
        PrDetails, PrReviewComment, RpcErrorCode, RpcErrorData, ScheduleAddParams,
        ScheduleCancelWaitParams, ScheduleCancelWaitResult, ScheduleInfo, ScheduleListParams,
        ScheduleListResult, ScheduleRemoveParams, ScheduleRunsParams, ScheduleRunsResult,
        ScheduleUpdateParams, SessionArchiveParams, SessionArchiveResult, SessionAskUserParams,
        SessionAskUserResult, SessionBlobParams, SessionBlobResult, SessionBtwCancelParams,
        SessionBtwParams, SessionBtwResult, SessionCreateParams, SessionCreateResult,
        SessionDiscardResult, SessionEnqueueParams, SessionEvent, SessionExportParams,
        SessionExportResult, SessionForkParams, SessionForkResult, SessionHandoffParams,
        SessionHandoffReadParams, SessionHistoryAroundParams, SessionHistoryAroundResult,
        SessionHistoryPageParams, SessionHistoryPageResult, SessionHistoryParams,
        SessionHistoryResult, SessionIdParams, SessionImportParams, SessionImportPreviewParams,
        SessionImportPreviewResult, SessionImportResult, SessionNameParams, SessionNameResult,
        SessionPeerControlParams, SessionPeerStatusResult, SessionPeersResult,
        SessionPendingResult, SessionQuestionReplyParams, SessionReplyResult, SessionResolveParams,
        SessionResolveResult, SessionRevertResult, SessionRewriteParams, SessionRunState,
        SessionSummary, SessionUnwatchParams, SessionUploadStatusParams, SessionUploadStatusResult,
        SessionUploadWriteParams, SessionUploadWriteResult, SessionWatchInfo, SessionWatchParams,
        SessionWatchResult, SessionWatchesParams, SessionWatchesResult, SessionWebSearchesParams,
        SessionWebSearchesResult, SessionWorktreeRemoveParams, SessionsListParams,
        SessionsListResult, SkillsReadParams, SkillsReadResult, TerminalCloseParams,
        TerminalCreateParams, TerminalInfo, TerminalListParams, TerminalListResult,
        TerminalResizeParams, TerminalSubscribeParams, TerminalWriteParams, TrustStatusKind,
        TurnCancelParams, TurnCancelResult, TurnStartParams, TurnStartResult, UiPanelInfo,
        UiPanelsParams, UiPanelsResult, WebCrawlParams, WebFetchParams, WebFetchResult,
        WebMapParams, WebScrapeParams, WebSearchParams, WebSearchRecord, WebSearchRpcResult,
        WorkspaceCompleteParams, WorkspaceCompleteResult, WorkspaceConfigParams,
        WorkspaceCreateParams, WorkspaceCreateResult, WorkspaceDiffParams, WorkspaceDiffResult,
        WorkspaceFileReadChunkParams, WorkspaceFileReadChunkResult, WorkspaceFileReadParams,
        WorkspaceFileReadResult, WorkspaceFileWriteParams, WorkspaceFileWriteResult,
        WorkspaceGitActionParams, WorkspaceGitActionResult, WorkspaceGitResult,
        WorkspaceGitStatusParams, WorkspaceGitStatusResult, WorkspaceListParams,
        WorkspaceListResult, WorkspacePrActionKind, WorkspacePrActionParams,
        WorkspacePrActionResult, WorkspacePrStatusParams, WorkspacePrStatusResult,
        WorkspaceTrustDefaultParams, WorkspaceTrustDefaultResult, WorkspaceTrustParams,
        WorkspaceTrustResult,
    },
};
use crate::{
    Session,
    auth::AuthStore,
    config::{self, CatalogUse, Config, Options, Permission, ProjectTrust, TrustStatus},
    daemon::{self, OpError, Service, StartedTurnInfo},
    diagnostics, history, inspect,
};
use jsonrpsee::types::{ErrorObjectOwned, error::ErrorCode};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

mod rewrite;

fn map_op_err(err: OpError) -> ErrorObjectOwned {
    rpc_error(err.code, err.message)
}

fn expand_path(raw: &str) -> PathBuf {
    PathBuf::from(shellexpand::tilde(raw).as_ref())
}

fn origin_json(origin: Option<&Origin>) -> Option<Value> {
    origin.map(|o| json!({"channel": o.channel, "user": o.user}))
}

pub(super) fn remote_grants<'a>(
    remotes: &'a [config::Remote],
    origin: &Origin,
) -> std::result::Result<&'a [Permission], ErrorObjectOwned> {
    praxis_policy::remote::grants(
        origin,
        remotes
            .iter()
            .map(|r| (r.channel.as_str(), r.user.as_str(), r.allow.as_slice())),
    )
    .map_err(|message| rpc_error(RpcErrorCode::Denied, message))
}

pub(super) fn check_origin(
    svc: &Service,
    origin: Option<&Origin>,
    needed: Permission,
    workspace: Option<&Path>,
) -> std::result::Result<(), ErrorObjectOwned> {
    let Some(origin) = origin else {
        return Ok(());
    };
    praxis_policy::remote::require(
        origin,
        remote_grants(&svc.config_publication().remote, origin)?,
        needed,
    )
    .map_err(|message| rpc_error(RpcErrorCode::Denied, message))?;
    // A path that does not resolve is denied like any other unadmitted one,
    // and the denial names no path: a remote learns nothing outside its
    // workspaces.
    if let Some(ws) = workspace {
        let project = ws
            .canonicalize()
            .ok()
            .and_then(|canon| config::project_root(&canon).ok());
        let admitted = daemon::admitted(svc);
        if !praxis_policy::remote::admitted(project.as_deref(), &admitted) {
            return Err(rpc_error(
                RpcErrorCode::Denied,
                format!(
                    "workspace is not admitted for remote {}/{}",
                    origin.channel, origin.user
                ),
            ));
        }
    }
    Ok(())
}

/// A query that loads a configuration. From an origin it must name an
/// admitted workspace; without one the configuration would come from the
/// daemon's working directory.
fn check_config_query(
    svc: &Service,
    origin: Option<&Origin>,
    workspace: Option<&Path>,
) -> std::result::Result<(), ErrorObjectOwned> {
    if origin.is_some() && workspace.is_none() {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "a remote request must name a workspace",
        ));
    }
    check_origin(svc, origin, Permission::Read, workspace)
}

pub(super) fn reject_remote(
    origin: Option<&Origin>,
    method: &str,
) -> std::result::Result<(), ErrorObjectOwned> {
    praxis_policy::remote::reject_remote(origin, method)
        .map_err(|message| rpc_error(RpcErrorCode::Denied, message))
}

fn session_workspace(
    svc: &Service,
    session_id: &str,
    explicit: Option<&str>,
) -> std::result::Result<PathBuf, ErrorObjectOwned> {
    let ws = history::workspace(&svc.state, session_id)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
        .ok_or_else(|| {
            rpc_error(
                RpcErrorCode::NotFound,
                format!("unknown session {session_id}"),
            )
        })?;
    let actual = PathBuf::from(ws);
    if let Some(raw) = explicit {
        let given = expand_path(raw);
        let given_canon = std::fs::canonicalize(&given).unwrap_or(given);
        let actual_canon = std::fs::canonicalize(&actual).unwrap_or_else(|_| actual.clone());
        if given_canon != actual_canon {
            return Err(rpc_error(
                RpcErrorCode::Invalid,
                format!("session {session_id} belongs to another workspace"),
            ));
        }
    }
    Ok(actual)
}

fn authorize_session(
    svc: &Service,
    origin: Option<&Origin>,
    needed: Permission,
    session_id: &str,
    explicit: Option<&str>,
) -> std::result::Result<PathBuf, ErrorObjectOwned> {
    let hint = explicit.map(expand_path);
    check_origin(svc, origin, needed, hint.as_deref())?;
    let ws = session_workspace(svc, session_id, explicit)?;
    check_origin(svc, origin, needed, Some(&ws))?;
    Ok(ws)
}

/// Claim a `client_msg_id` within the request's origin, so another origin that
/// reuses the id gets its own answer. The session is not part of the scope: a
/// channel redelivers a message after the bridge has bound it to a session.
fn claim_id(
    svc: &Service,
    principal: &praxis_policy::identity::Principal,
    client_msg_id: Option<&str>,
) -> std::result::Result<(Option<daemon::Claim>, Option<Value>), ErrorObjectOwned> {
    let Some(id) = client_msg_id else {
        return Ok((None, None));
    };
    let scope = principal.message_scope();
    match history::claim_message(&svc.state, &scope, id) {
        Ok(None) => Ok((
            Some(daemon::Claim::new(svc.state.clone(), scope, id.to_owned())),
            None,
        )),
        Ok(Some(mut cached)) => {
            cached["duplicate"] = json!(true);
            Ok((None, Some(cached)))
        }
        Err(err) => {
            let msg = err.to_string();
            let code = if msg.contains("still in progress") {
                RpcErrorCode::Busy
            } else {
                RpcErrorCode::Failed
            };
            Err(rpc_error(code, msg))
        }
    }
}

fn decode_cached<T: DeserializeOwned>(value: Value) -> std::result::Result<T, ErrorObjectOwned> {
    serde_json::from_value(value)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("invalid cached reply: {e}")))
}

/// The options of a request. A remote origin runs under the daemon's own
/// configuration: it may not name another config file or base URL.
fn build_options(
    svc: &Service,
    origin: Option<&Origin>,
    workspace: Option<PathBuf>,
    config: Option<&str>,
    model: Option<String>,
    effort: Option<String>,
    base_url: Option<String>,
) -> std::result::Result<Options, ErrorObjectOwned> {
    if origin.is_some() && (config.is_some() || base_url.is_some()) {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            "a remote origin may not override config or base_url",
        ));
    }
    Ok(Options {
        workspace,
        config: match origin {
            Some(_) => svc.settings.config.clone(),
            None => config.map(expand_path),
        },
        state_dir: Some(svc.state.clone()),
        model,
        effort,
        base_url,
    })
}

pub(super) fn daemon_stop(
    svc: &Service,
) -> std::result::Result<DaemonStopResult, ErrorObjectOwned> {
    daemon::begin_stop(svc).map_err(map_op_err)?;
    Ok(DaemonStopResult {})
}

pub(super) fn daemon_logs(
    svc: &Service,
    params: DaemonLogsParams,
) -> std::result::Result<DaemonLogsResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "daemon/logs")?;
    let filter = crate::logging::LogFilter::build(
        params.level.as_deref(),
        params.target.as_deref(),
        &params.grep,
        &params.exclude,
        params.since.as_deref(),
        params.until.as_deref(),
    )
    .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
    let log_cfg = match crate::logging::active_config() {
        Some(active) => config::Log {
            file: active.file.clone(),
            rotation: active.rotation,
            ..Default::default()
        },
        None => svc.config_publication().log,
    };
    let (display_path, files) = crate::logging::resolve_target_files(
        &svc.state,
        &log_cfg,
        params.bridge.as_deref(),
        params.stderr.unwrap_or(false),
    )
    .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
    let max_lines = params.lines.unwrap_or(100).min(10_000);
    let exists = !files.is_empty();
    let lines = crate::logging::read_tail_lines_filtered(&files, max_lines, &filter)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(DaemonLogsResult {
        path: display_path.display().to_string(),
        exists,
        lines,
    })
}

fn store_images(
    svc: &Service,
    images: &[crate::rpc::types::ImageInput],
) -> std::result::Result<Vec<crate::images::ImageRef>, ErrorObjectOwned> {
    images
        .iter()
        .map(|image| crate::images::store(&svc.state, image))
        .collect::<crate::Result<Vec<_>>>()
        .map_err(|err| rpc_error(RpcErrorCode::Invalid, err.to_string()))
}

fn to_client_surface(info: Option<ClientSurfaceInfo>) -> Option<crate::agent::ClientSurface> {
    info.map(|s| crate::agent::ClientSurface {
        kind: s.kind,
        url: s.url,
    })
}

pub(super) fn turn_start(
    svc: &Service,
    params: TurnStartParams,
    surface: Option<ClientSurfaceInfo>,
    principal: &praxis_policy::identity::Principal,
) -> std::result::Result<TurnStartResult, ErrorObjectOwned> {
    let needed = if matches!(
        params.turn,
        crate::TurnOp::Message(_) | crate::TurnOp::Continue { .. }
    ) {
        Permission::Message
    } else {
        Permission::Control
    };
    let ws = expand_path(&params.workspace);
    check_origin(svc, params.origin.as_ref(), needed, Some(&ws))?;

    let (claim, cached) = claim_id(svc, principal, params.client_msg_id.as_deref())?;
    if let Some(cached) = cached {
        return decode_cached(cached);
    }

    let options = build_options(
        svc,
        params.origin.as_ref(),
        Some(ws),
        params.config.as_deref(),
        params.model,
        params.effort,
        params.base_url,
    )?;
    let to_result = |info: &StartedTurnInfo| TurnStartResult {
        session_id: info.session_id.clone(),
        turn_id: info.turn_id.clone(),
        created: info.created,
        model: info.model.clone(),
        effort: info.effort.clone(),
        name: info.name.clone(),
        duplicate: None,
    };
    let images = store_images(svc, &params.images)?;
    let info = daemon::start_turn_op(
        svc,
        params.turn,
        images,
        params.session_id.as_deref(),
        options,
        origin_json(params.origin.as_ref()),
        to_client_surface(surface),
        claim,
        |info| serde_json::to_value(to_result(info)).unwrap_or(Value::Null),
    )
    .map_err(map_op_err)?;
    Ok(to_result(&info))
}

pub(super) fn turn_cancel(
    svc: &Service,
    params: TurnCancelParams,
) -> std::result::Result<TurnCancelResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        &params.session_id,
        None,
    )?;
    let turn_id = daemon::cancel_turn_op(svc, &params.session_id, params.turn_id.as_deref())
        .map_err(map_op_err)?;
    Ok(TurnCancelResult { turn_id })
}

pub(super) fn inbox_queue(
    svc: &Service,
    params: InboxQueueParams,
    surface: Option<ClientSurfaceInfo>,
    principal: &praxis_policy::identity::Principal,
) -> std::result::Result<InboxQueueResult, ErrorObjectOwned> {
    let ws = authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        &params.session_id,
        params.workspace.as_deref(),
    )?;

    let (claim, cached) = claim_id(svc, principal, params.client_msg_id.as_deref())?;
    if let Some(cached) = cached {
        return decode_cached(cached);
    }

    let options = build_options(
        svc,
        params.origin.as_ref(),
        Some(ws),
        params.config.as_deref(),
        params.model,
        None,
        params.base_url,
    )?;
    let replaces = params.replaces;
    let to_result = |seq: i64, turn_id: Option<&str>| InboxQueueResult {
        seq,
        turn_id: turn_id.map(str::to_owned),
        replaces,
        duplicate: None,
    };
    let (seq, turn_id) = daemon::queue_op(
        svc,
        &params.session_id,
        &params.text,
        store_images(svc, &params.images)?,
        replaces,
        params.preserve_paused,
        params.replace_images,
        options,
        origin_json(params.origin.as_ref()),
        to_client_surface(surface),
        claim,
        |seq, turn_id| serde_json::to_value(to_result(seq, turn_id)).unwrap_or(Value::Null),
    )
    .map_err(map_op_err)?;
    Ok(to_result(seq, turn_id.as_deref()))
}

pub(super) fn inbox_inject(
    svc: &Service,
    params: InboxQueueParams,
    _surface: Option<ClientSurfaceInfo>,
    principal: &praxis_policy::identity::Principal,
) -> std::result::Result<InboxQueueResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        &params.session_id,
        params.workspace.as_deref(),
    )?;

    let (claim, cached) = claim_id(svc, principal, params.client_msg_id.as_deref())?;
    if let Some(cached) = cached {
        return decode_cached(cached);
    }

    let to_result = |seq: i64, turn_id: Option<&str>| InboxQueueResult {
        seq,
        turn_id: turn_id.map(str::to_owned),
        replaces: None,
        duplicate: None,
    };
    let (seq, turn_id) = daemon::inject_op(
        svc,
        &params.session_id,
        &params.text,
        store_images(svc, &params.images)?,
        origin_json(params.origin.as_ref()),
        claim,
        |seq, turn_id| serde_json::to_value(to_result(seq, turn_id)).unwrap_or(Value::Null),
    )
    .map_err(map_op_err)?;
    Ok(to_result(seq, turn_id.as_deref()))
}

pub(super) fn inbox_steer(
    svc: &Service,
    params: InboxSteerParams,
    _surface: Option<ClientSurfaceInfo>,
    principal: &praxis_policy::identity::Principal,
) -> std::result::Result<InboxSteerResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        &params.session_id,
        None,
    )?;

    let (claim, cached) = claim_id(svc, principal, params.client_msg_id.as_deref())?;
    if let Some(cached) = cached {
        return decode_cached(cached);
    }

    let replaces = params.replaces;
    let to_result = |turn_id: &str, seq: i64, retained: bool| InboxSteerResult {
        seq,
        turn_id: turn_id.to_owned(),
        retained,
        replaces,
        duplicate: None,
    };
    let (turn_id, seq, retained) = daemon::steer_op(
        svc,
        &params.session_id,
        &params.text,
        store_images(svc, &params.images)?,
        params.turn_id.as_deref(),
        replaces,
        params.replace_images,
        origin_json(params.origin.as_ref()),
        claim,
        |turn_id, seq, retained| {
            serde_json::to_value(to_result(turn_id, seq, retained)).unwrap_or(Value::Null)
        },
    )
    .map_err(map_op_err)?;
    Ok(to_result(&turn_id, seq, retained))
}

pub(super) fn inbox_redirect(
    svc: &Service,
    params: InboxRedirectParams,
    surface: Option<ClientSurfaceInfo>,
    principal: &praxis_policy::identity::Principal,
) -> std::result::Result<InboxRedirectResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        &params.session_id,
        None,
    )?;

    let (claim, cached) = claim_id(svc, principal, params.client_msg_id.as_deref())?;
    if let Some(cached) = cached {
        return decode_cached(cached);
    }

    let replaces = params.replaces;
    let to_result = |turn_id: &str, seq: i64| InboxRedirectResult {
        seq,
        turn_id: turn_id.to_owned(),
        replaces,
        duplicate: None,
    };
    let (turn_id, seq) = daemon::redirect_op(
        svc,
        &params.session_id,
        &params.text,
        store_images(svc, &params.images)?,
        params.turn_id.as_deref(),
        replaces,
        params.replace_images,
        origin_json(params.origin.as_ref()),
        to_client_surface(surface),
        claim,
        |turn_id, seq| serde_json::to_value(to_result(turn_id, seq)).unwrap_or(Value::Null),
    )
    .map_err(map_op_err)?;
    Ok(to_result(&turn_id, seq))
}

fn manage_queue(
    svc: &Service,
    id: &str,
    sender: Option<&str>,
    action: daemon::QueueAction,
) -> std::result::Result<SessionPendingResult, ErrorObjectOwned> {
    daemon::queue_control(svc, id, sender, action)
        .map_err(|e| map_op_err(daemon::OpError::classify(e)))
}

pub(super) fn sender_inbox(
    svc: &Service,
    p: super::types::SenderInboxParams,
) -> std::result::Result<SessionPendingResult, ErrorObjectOwned> {
    use super::types::SenderAction::*;
    let id = daemon::caller_target_op(svc, &p.session_id, &p.target).map_err(map_op_err)?;
    let action = match p.operation {
        List => daemon::QueueAction::List,
        Edit { seq, text } => daemon::QueueAction::Edit(seq, text),
        Move { seq, before } => daemon::QueueAction::Move(seq, before),
        Remove { seq } => daemon::QueueAction::Remove(seq),
    };
    manage_queue(svc, &id, Some(&p.session_id), action)
}

pub(super) fn inbox_pause(
    svc: &Service,
    p: super::types::SessionIdParams,
) -> std::result::Result<SessionPendingResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        p.origin.as_ref(),
        Permission::Message,
        &p.session_id,
        p.workspace.as_deref(),
    )?;
    manage_queue(svc, &p.session_id, None, daemon::QueueAction::Pause(true))
}

pub(super) fn inbox_resume(
    svc: &Service,
    p: super::types::SessionIdParams,
) -> std::result::Result<SessionPendingResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        p.origin.as_ref(),
        Permission::Message,
        &p.session_id,
        p.workspace.as_deref(),
    )?;
    manage_queue(svc, &p.session_id, None, daemon::QueueAction::Pause(false))
}

pub(super) fn inbox_move(
    svc: &Service,
    p: super::types::InboxMoveParams,
) -> std::result::Result<SessionPendingResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        p.origin.as_ref(),
        Permission::Message,
        &p.session_id,
        p.workspace.as_deref(),
    )?;
    manage_queue(
        svc,
        &p.session_id,
        None,
        daemon::QueueAction::Move(p.seq, p.before),
    )
}

pub(super) fn inbox_dismiss(
    svc: &Service,
    params: InboxDismissParams,
) -> std::result::Result<InboxDismissResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        &params.session_id,
        params.workspace.as_deref(),
    )?;
    daemon::dismiss_op(
        svc,
        &params.session_id,
        params.seq,
        params.workspace.as_deref().map(expand_path).as_deref(),
        origin_json(params.origin.as_ref()),
    )
    .map_err(map_op_err)?;
    Ok(InboxDismissResult { seq: params.seq })
}

pub(super) fn control_apply(
    svc: &Service,
    params: ControlApplyParams,
) -> std::result::Result<ControlApplyResult, ErrorObjectOwned> {
    let ws = authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        &params.session_id,
        params.workspace.as_deref(),
    )?;
    let options = build_options(
        svc,
        params.origin.as_ref(),
        Some(ws),
        params.config.as_deref(),
        None,
        None,
        params.base_url,
    )?;
    let report = daemon::run_control_op(svc, &params.session_id, params.control, options)
        .map_err(map_op_err)?;
    Ok(ControlApplyResult { report })
}

pub(super) fn decision_get(
    svc: &Service,
    params: super::types::DecisionGetParams,
) -> std::result::Result<super::types::DecisionGetResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Decide,
        &params.session_id,
        None,
    )?;
    let resolution = history::decision_result(&svc.state, &params.session_id, &params.decision_id)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(super::types::DecisionGetResult { resolution })
}

pub(super) fn decision_answer(
    svc: &Service,
    params: DecisionAnswerParams,
) -> std::result::Result<DecisionAnswerResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Decide,
        &params.session_id,
        None,
    )?;
    if params.remember {
        reject_remote(params.origin.as_ref(), "decision/answer remember")?;
    }
    daemon::answer_decision_op(
        svc,
        &params.session_id,
        &params.decision_id,
        daemon::Reply {
            can_control: check_origin(svc, params.origin.as_ref(), Permission::Control, None)
                .is_ok(),
            accepted: params.accepted,
            remember: params.remember,
            answers: params.answers.map(|answers| json!(answers)),
            origin: origin_json(params.origin.as_ref()),
        },
    )
    .map_err(map_op_err)?;
    Ok(DecisionAnswerResult { resolved: true })
}

pub(super) fn session_ask_user(
    svc: &Service,
    params: SessionAskUserParams,
    disconnected: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> std::result::Result<SessionAskUserResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "session/askUser")?;
    if params.workspace.is_some() {
        session_workspace(svc, &params.session_id, params.workspace.as_deref())?;
    }
    let (accepted, answers) =
        daemon::ask_user_op(svc, &params.session_id, params.questions, disconnected)
            .map_err(map_op_err)?;
    Ok(SessionAskUserResult { accepted, answers })
}

pub(super) fn bot_delivery(
    svc: &Service,
    params: Value,
    _surface: Option<ClientSurfaceInfo>,
    principal: &praxis_policy::identity::Principal,
) -> std::result::Result<Value, ErrorObjectOwned> {
    if !matches!(principal, praxis_policy::identity::Principal::Owner { .. }) {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            "delivery management requires owner",
        ));
    }
    daemon::delivery::manage(svc, params).map_err(|e| map_op_err(OpError::classify(e)))
}

fn bot_name(name: &str) -> std::result::Result<&str, ErrorObjectOwned> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "a bot needs a single-line name",
        ));
    }
    Ok(name)
}

pub(super) fn bot_create(
    svc: &Service,
    params: super::types::BotCreateParams,
    _surface: Option<ClientSurfaceInfo>,
    principal: &praxis_policy::identity::Principal,
) -> std::result::Result<SessionCreateResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Control, None)?;
    let name = bot_name(&params.name)?;
    let local = params.workspace.is_some();
    let workspace = if let Some(path) = params.workspace {
        let path = expand_path(&path)
            .canonicalize()
            .map_err(|e| map_op_err(OpError::classify(e)))?;
        if !daemon::workspaces(svc)
            .iter()
            .any(|ws| Path::new(ws) == path)
        {
            return Err(rpc_error(
                RpcErrorCode::Denied,
                "choose a registered workspace",
            ));
        }
        path
    } else {
        let dir = svc.state.join("bots").join("shared");
        if params.origin.is_some() && !dir.exists() {
            let policy = ProjectTrust::policy(&svc.state)
                .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
            if !policy.status(&dir).is_trusted() {
                return Err(rpc_error(
                    RpcErrorCode::Denied,
                    "global Bot workspace is not admitted",
                ));
            }
        }
        std::fs::create_dir_all(&dir).map_err(|e| map_op_err(OpError::classify(e)))?;
        dir
    };
    check_origin(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        Some(&workspace),
    )?;
    let (claim, cached) = claim_id(svc, principal, params.client_msg_id.as_deref())?;
    if let Some(cached) = cached {
        return decode_cached(cached);
    }
    let config = Config::load_for(
        Options {
            state_dir: Some(svc.state.clone()),
            config: svc.settings.config.clone(),
            workspace: Some(workspace),
            ..Default::default()
        },
        Some(CatalogUse::Turn),
    )
    .map_err(|e| map_op_err(OpError::classify(e)))?;
    let session =
        Session::create_with_bot(&config, Some((name, params.instructions.trim(), local)))
            .map_err(|e| map_op_err(OpError::classify(e)))?;
    let result = native_session_result(&session, Some(name.to_owned()), None);
    daemon::answered(claim, &json!(result))
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(result)
}

pub(super) fn bot_update(
    svc: &Service,
    params: super::types::BotUpdateParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        &params.session_id,
        None,
    )?;
    let name = bot_name(&params.name)?;
    let db = history::open_state(&svc.state).map_err(|e| map_op_err(OpError::classify(e)))?;
    let changed = db.execute(
        "UPDATE sessions SET name=?2, manual_name=1, bot_instructions=?3 WHERE id=?1 AND bot_instructions IS NOT NULL",
        [&params.session_id, name, params.instructions.trim()],
    ).map_err(|e| map_op_err(OpError::classify(e)))?;
    if changed == 0 {
        return Err(rpc_error(RpcErrorCode::NotFound, "unknown bot"));
    }
    Ok(EmptyResult {})
}

fn native_session_result(
    session: &Session,
    name: Option<String>,
    branch: Option<String>,
) -> SessionCreateResult {
    SessionCreateResult {
        session_id: session.id().to_owned(),
        model: session.fixed().model.name.clone(),
        effort: session.fixed().model.effort.clone(),
        name,
        backend: Some("native".to_owned()),
        backend_profile: None,
        workspace: Some(session.workspace().display().to_string()),
        branch,
    }
}

pub(super) fn session_create(
    svc: &Service,
    params: SessionCreateParams,
) -> std::result::Result<SessionCreateResult, ErrorObjectOwned> {
    let ws = expand_path(&params.workspace);
    let requested_backend = params
        .backend
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let requested_profile = params
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let needed = if requested_backend == Some("acp") || requested_profile.is_some() {
        Permission::Control
    } else {
        Permission::Message
    };
    check_origin(svc, params.origin.as_ref(), needed, Some(&ws))?;
    let create_worktree = params.worktree.unwrap_or(false);
    let requested_branch = if create_worktree {
        match params.branch.as_deref() {
            Some(branch) => Some(validate_git_branch(branch)?.to_owned()),
            None => None,
        }
    } else {
        None
    };
    let is_acp = requested_backend == Some("acp") || requested_profile.is_some();
    let requested_model = params.model.clone();
    let requested_effort = params.effort.clone();
    let options = build_options(
        svc,
        params.origin.as_ref(),
        Some(ws.clone()),
        params.config.as_deref(),
        if is_acp { None } else { params.model },
        if is_acp { None } else { params.effort },
        params.base_url,
    )?;
    let worktree_base = if create_worktree {
        let trust = ProjectTrust::from_options(&options)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
        if trust.status != TrustStatus::Trusted {
            return Err(rpc_error(
                RpcErrorCode::Denied,
                format!(
                    "workspace {} is not trusted ({}); trust the project before creating a worktree",
                    trust.root.display(),
                    trust.status.as_str()
                ),
            ));
        }
        Some(
            crate::worktree::require_head(&ws)
                .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?,
        )
    } else {
        None
    };
    let config = Config::load_for(options, Some(CatalogUse::Turn))
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    match (requested_backend, requested_profile) {
        (None | Some("native"), None) => {
            let mut session = Session::create(&config)
                .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
            let name = session
                .name()
                .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
            let branch = if let Some(base) = worktree_base.as_deref() {
                match daemon::attach_session_worktree(
                    &svc.state,
                    &config.workspace,
                    &mut session,
                    name.as_deref(),
                    requested_branch.as_deref(),
                    base,
                ) {
                    Ok((_, branch)) => Some(branch),
                    Err(e) => {
                        let _ = session.discard();
                        return Err(rpc_error(RpcErrorCode::Failed, e.to_string()));
                    }
                }
            } else {
                None
            };
            Ok(native_session_result(&session, name, branch))
        }
        (Some("native"), Some(_)) => Err(rpc_error(
            RpcErrorCode::Invalid,
            "native backend does not accept an ACP profile",
        )),
        (Some("acp"), None) => Err(rpc_error(
            RpcErrorCode::Invalid,
            "ACP backend requires a configured profile name",
        )),
        (None | Some("acp"), Some(profile)) => {
            let wt_spec = worktree_base.as_deref().map(|base| {
                (
                    config.workspace.as_path(),
                    requested_branch.as_deref(),
                    base,
                )
            });
            let (session, name, launch_ws, branch) = daemon::create_acp_session_op(
                svc,
                &config,
                profile,
                requested_model.as_deref(),
                requested_effort.as_deref(),
                wt_spec,
            )
            .map_err(map_op_err)?;
            let (acp_model, acp_effort) = daemon::acp_config_options(svc, session.id())
                .map(|opts| daemon::acp_effective_fields(&opts))
                .unwrap_or_default();
            Ok(SessionCreateResult {
                session_id: session.id().to_owned(),
                model: acp_model.or_else(|| session.fixed().model.name.clone()),
                effort: acp_effort.or_else(|| session.fixed().model.effort.clone()),
                name,
                backend: Some("acp".to_owned()),
                backend_profile: Some(profile.to_owned()),
                workspace: Some(launch_ws.display().to_string()),
                branch,
            })
        }
        (Some(other), _) => Err(rpc_error(
            RpcErrorCode::Invalid,
            format!("unknown session backend `{other}` (expected `native` or `acp`)"),
        )),
    }
}

pub(super) fn session_revert(
    svc: &Service,
    params: SessionIdParams,
) -> std::result::Result<SessionRevertResult, ErrorObjectOwned> {
    let ws = authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        &params.session_id,
        params.workspace.as_deref(),
    )?;
    let options = build_options(
        svc,
        params.origin.as_ref(),
        Some(ws),
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    let (slot, flag) = daemon::acquire_undo(svc, &params.session_id).map_err(map_op_err)?;
    let result = daemon::execute_undo(svc, &slot, &params.session_id, options);
    drop(flag);
    crate::daemon::flush_pending_idle_reload(svc, &slot);
    let text = result.map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(SessionRevertResult { text })
}

pub(super) fn session_revert_fork(
    svc: &Service,
    p: SessionForkParams,
) -> std::result::Result<SessionForkResult, ErrorObjectOwned> {
    with_undo_session(svc, p, "session/revertFork", |slot, session, turn| {
        daemon::revert_fork(svc, slot, session, turn)
    })
}

pub(super) fn session_revert_preview(
    svc: &Service,
    p: SessionForkParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    with_undo_session(svc, p, "session/revertPreview", |_, session, turn| {
        crate::undo::revert_preview(&session.history, turn)
    })
}

pub(super) fn session_redo_preview(
    svc: &Service,
    p: SessionForkParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    with_undo_session(svc, p, "session/redoPreview", |_, session, _| {
        crate::undo::redo(&session.history, None)
    })
}

pub(super) fn session_redo(
    svc: &Service,
    p: SessionForkParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    with_undo_session(svc, p, "session/redo", |slot, session, _| {
        daemon::redo(svc, slot, session)
    })
}

fn with_undo_session<T>(
    svc: &Service,
    p: SessionForkParams,
    method: &str,
    run: impl FnOnce(&daemon::SessionSlot, &Session, &str) -> crate::Result<T>,
) -> std::result::Result<T, ErrorObjectOwned> {
    reject_remote(p.origin.as_ref(), method)?;
    let turn = p.turn_id.as_deref().unwrap_or_default();
    if method.starts_with("session/revert") && turn.is_empty() {
        return Err(rpc_error(RpcErrorCode::Invalid, "请选择一个回合"));
    }
    let ws = authorize_session(
        svc,
        None,
        Permission::Control,
        &p.session_id,
        p.workspace.as_deref(),
    )?;
    if history::session_backend(&svc.state, &p.session_id)
        .map_err(|e| map_op_err(OpError::classify(e)))?
        .0
        == "acp"
    {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "ACP 会话不支持文件回退和分叉",
        ));
    }
    let options = build_options(svc, None, Some(ws), p.config.as_deref(), None, None, None)?;
    let config =
        Config::load(options).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let (slot, flag) = daemon::acquire_undo(svc, &p.session_id).map_err(map_op_err)?;
    let result = (|| {
        let session = Session::resume(&config, &p.session_id)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
        ensure_session_trust_not_revoked(&config, &session, &p.session_id)?;
        if p.expected_seq
            .is_some_and(|seq| seq != session.history.last_seq())
        {
            return Err(rpc_error(
                RpcErrorCode::Invalid,
                "预览后会话已更新，请重新预览",
            ));
        }
        run(&slot, &session, turn).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
    })();
    drop(flag);
    daemon::flush_pending_idle_reload(svc, &slot);
    result
}

pub(super) fn session_fork(
    svc: &Service,
    params: SessionForkParams,
) -> std::result::Result<SessionForkResult, ErrorObjectOwned> {
    let ws = authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        &params.session_id,
        params.workspace.as_deref(),
    )?;
    let (backend, profile, external_id) = history::session_backend(&svc.state, &params.session_id)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    if backend == "acp"
        && (params.turn_id.is_some() || !params.btw_turns.is_empty() || params.by_model)
    {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "ACP session/fork supports only a user fork at the current session tip",
        ));
    }
    if (params.boundary.is_some() && params.turn_id.is_none())
        || (params.turn_id.is_some() && !params.btw_turns.is_empty())
        || (params.boundary == Some(super::types::ForkBoundary::Before) && params.prompt.is_some())
    {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "invalid historical fork options",
        ));
    }
    if params.turn_id.is_some() {
        check_origin(svc, params.origin.as_ref(), Permission::Read, Some(&ws))?;
    }
    let name = match params.name {
        Some(name) if name.is_empty() => {
            return Err(rpc_error(RpcErrorCode::Invalid, "name cannot be empty"));
        }
        Some(name) => Some(name),
        None => None,
    };
    let prompt = match params.prompt {
        Some(prompt) if prompt.trim().is_empty() => {
            return Err(rpc_error(
                RpcErrorCode::Invalid,
                "fork prompt cannot be empty",
            ));
        }
        Some(prompt) => Some(prompt),
        None => None,
    };
    if params.by_model {
        daemon::require_fork(svc, &params.session_id, prompt.is_some()).map_err(map_op_err)?;
    }
    let options = build_options(
        svc,
        params.origin.as_ref(),
        Some(ws),
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    let config = Config::load(options.clone())
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let view = Session::read_only(&config, &params.session_id)
        .map_err(|e| rpc_error(RpcErrorCode::NotFound, e.to_string()))?;
    ensure_session_trust_not_revoked(&config, &view, &params.session_id)?;
    let result = if backend == "acp" {
        let (Some(profile), Some(source)) = (profile, external_id) else {
            return Err(rpc_error(
                RpcErrorCode::Invalid,
                "missing ACP session binding",
            ));
        };
        let result = view
            .history
            .prepare_fork(None, None, false)
            .map_err(|e| map_op_err(OpError::classify(e)))?;
        check_origin(
            svc,
            params.origin.as_ref(),
            Permission::Message,
            Some(std::path::Path::new(&result.workspace)),
        )?;
        daemon::fork_acp_session(
            svc,
            &config,
            &view,
            &result,
            &profile,
            source,
            name.as_deref(),
        )
        .map_err(|e| map_op_err(OpError::classify(e)))?;
        result
    } else {
        view.fork_at(
            params.by_model.then_some(params.session_id.as_str()),
            &params.btw_turns,
            params.turn_id,
            params.boundary,
            name.as_deref(),
        )
        .map_err(|e| map_op_err(OpError::classify(e)))?
    };
    let session_id = &result.session_id;
    if let Some(prompt) = prompt {
        if params.by_model {
            daemon::session_send_op(
                svc,
                &params.session_id,
                session_id,
                &prompt,
                "queue",
                Some(false),
                None,
                None,
            )
            .map_err(map_op_err)?;
            return Ok(result);
        }
        let mut turn_options = options;
        if !result.workspace.is_empty() {
            let fork_ws = PathBuf::from(&result.workspace);
            check_origin(
                svc,
                params.origin.as_ref(),
                Permission::Message,
                Some(&fork_ws),
            )?;
            turn_options.workspace = Some(fork_ws);
        }
        daemon::start_turn_op(
            svc,
            crate::TurnOp::Message(prompt),
            Vec::new(),
            Some(session_id),
            turn_options,
            None,
            None,
            None,
            |_| Value::Null,
        )
        .map_err(map_op_err)?;
    }
    Ok(result)
}

pub(super) fn session_enqueue(
    svc: &Service,
    params: SessionEnqueueParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    daemon::enqueue_turn_op(svc, &params.session_id, params.op).map_err(map_op_err)?;
    Ok(EmptyResult {})
}

pub(super) fn session_arm_auto(
    svc: &Service,
    params: SessionIdParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    daemon::arm_auto_deadline(svc, &params.session_id)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(EmptyResult {})
}

pub(super) struct PreparedBtw {
    pub(super) view: Session,
    pub(super) model: crate::provider::chat::Chat,
    pub(super) cancel: crate::cancel::Cancellation,
    pub(super) _guard: daemon::BtwCancelGuard,
}

fn open_side_request(
    svc: &Service,
    ids: &SessionIdParams,
) -> std::result::Result<Session, ErrorObjectOwned> {
    let (config, mut view) = open_read_only_with_config(svc, ids)?;
    authorize_session(
        svc,
        ids.origin.as_ref(),
        Permission::Message,
        &ids.session_id,
        ids.workspace.as_deref(),
    )?;
    ensure_session_trust_not_revoked(&config, &view, &ids.session_id)?;
    daemon::observe_reader(svc, &mut view)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(view)
}

pub(super) fn session_rewrite(
    svc: &Service,
    params: SessionRewriteParams,
) -> std::result::Result<super::types::SessionRewriteResult, ErrorObjectOwned> {
    let ids = SessionIdParams {
        session_id: params.session_id,
        workspace: params.workspace,
        config: params.config,
        origin: params.origin,
    };
    let mut view = open_side_request(svc, &ids)?;
    let (cancel, _guard) =
        daemon::register_btw_cancel(svc, &ids.session_id, Some(params.request_id));
    view.set_cancellation(cancel);
    rewrite::run(
        view,
        &params.model,
        &params.instructions,
        &params.text,
        params.context,
    )
    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn prepare_btw(
    svc: &Service,
    session_id: &str,
    request_id: Option<String>,
    workspace: Option<&str>,
    config: Option<&str>,
    origin: Option<&Origin>,
) -> std::result::Result<PreparedBtw, ErrorObjectOwned> {
    let ids = SessionIdParams {
        session_id: session_id.to_owned(),
        workspace: workspace.map(str::to_owned),
        config: config.map(str::to_owned),
        origin: origin.cloned(),
    };
    let mut view = open_side_request(svc, &ids)?;
    if history::session_backend(&svc.state, &ids.session_id)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
        .0
        == "acp"
    {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "ACP sessions do not support /btw side questions",
        ));
    }
    let (cancel, _guard) = daemon::register_btw_cancel(svc, &ids.session_id, request_id);
    view.set_cancellation(cancel.clone());
    let mut model = view
        .model()
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    model.set_cancellation(cancel.clone());
    Ok(PreparedBtw {
        view,
        model,
        cancel,
        _guard,
    })
}

pub(super) fn session_btw(
    svc: &Service,
    params: SessionBtwParams,
) -> std::result::Result<SessionBtwResult, ErrorObjectOwned> {
    let mut prepared = prepare_btw(
        svc,
        &params.session_id,
        params.request_id,
        params.workspace.as_deref(),
        params.config.as_deref(),
        params.origin.as_ref(),
    )?;
    let text = prepared
        .view
        .side_question(&mut prepared.model, &params.question, &params.history)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(SessionBtwResult { text })
}

pub(super) fn session_btw_cancel(
    svc: &Service,
    params: SessionBtwCancelParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    let ids = SessionIdParams {
        session_id: params.session_id,
        workspace: params.workspace,
        config: params.config,
        origin: params.origin,
    };
    let _view = open_read_only(svc, &ids)?;
    authorize_session(
        svc,
        ids.origin.as_ref(),
        Permission::Message,
        &ids.session_id,
        ids.workspace.as_deref(),
    )?;
    daemon::cancel_btw(svc, &ids.session_id, params.request_id.as_deref());
    Ok(EmptyResult {})
}

pub(super) fn sessions_list(
    svc: &Service,
    params: SessionsListParams,
) -> std::result::Result<SessionsListResult, ErrorObjectOwned> {
    let admitted_workspaces = if let Some(origin) = params.origin.as_ref() {
        praxis_policy::remote::require(
            origin,
            remote_grants(&svc.config_publication().remote, origin)?,
            Permission::Read,
        )
        .map_err(|_| {
            rpc_error(
                RpcErrorCode::Denied,
                format!("remote {}/{} may not read", origin.channel, origin.user),
            )
        })?;
        Some(daemon::admitted(svc))
    } else {
        None
    };

    let all = params.all.unwrap_or(false);
    let workspace_path = if let Some(ws) = params.workspace.as_deref() {
        let path = expand_path(ws);
        check_origin(svc, params.origin.as_ref(), Permission::Read, Some(&path))?;
        let canon = path
            .canonicalize()
            .map_err(|e| rpc_error(RpcErrorCode::Invalid, format!("workspace {ws}: {e}")))?;
        Some(canon)
    } else if all || admitted_workspaces.is_some() {
        None
    } else {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "workspace is required unless all is true",
        ));
    };

    let opts = build_options(
        svc,
        params.origin.as_ref(),
        None,
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    // Validate the TOML config file without loading the full model catalog.
    config::Tui::load(opts.config.as_deref())
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;

    let admitted_filter = if params.workspace.is_none() {
        admitted_workspaces.as_deref()
    } else {
        None
    };
    let rows = history::list_summaries(
        workspace_path.as_deref(),
        &svc.state,
        all,
        svc.agents().max_unattended_wakes,
        admitted_filter,
        params.include_archived.unwrap_or(false),
    )
    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;

    let live_snapshot: std::collections::HashMap<_, _> = svc
        .registry
        .lock()
        .unwrap()
        .iter()
        .map(|(id, slot)| {
            let entry = slot.entry.lock().unwrap();
            let busy = entry.working || entry.undoing;
            let turn_id = entry.active.as_ref().map(|t| t.id.clone());
            let waiting = !entry.decisions.is_empty();
            let activity = if params.origin.is_none() && slot.is_subagent() {
                entry.activity()
            } else {
                None
            };
            (id.clone(), (busy, turn_id, waiting, activity))
        })
        .collect();

    let mut redo = std::collections::HashSet::new();
    if !rows.is_empty() && params.origin.is_none() {
        let db = history::open_state(&svc.state).map_err(|e| map_op_err(OpError::classify(e)))?;
        let mut stmt = db
            .prepare_cached("SELECT branch FROM workspace_redo_ready")
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
        redo = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect())
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    }
    let mut sessions = Vec::with_capacity(rows.len());
    for row in rows {
        let summary = row.summary;
        let brief = row.brief;
        let (busy, turn_id, waiting, activity) =
            live_snapshot.get(&summary.id).cloned().unwrap_or_default();
        // A channel identity does not share the daemon owner's reading position.
        let (first_unread_seq, unread_count) = if params.origin.is_none() {
            brief.unread
        } else {
            (None, 0)
        };
        let blocked = history::goal_blocked(&svc.state, &summary.id)
            .ok()
            .flatten()
            .map(|(reason, category)| GoalBlockInfo { reason, category });
        sessions.push(SessionSummary {
            acp_steer: summary.backend.as_deref() == Some("acp")
                && daemon::acp_steerable(svc, &summary.id, summary.backend_profile.as_deref()),
            activity,
            bot_scope: row.bot_instructions.as_ref().map(|_| {
                if row.workspace_bot {
                    super::types::BotScope::Workspace
                } else {
                    super::types::BotScope::Global
                }
            }),
            bot_instructions: row.bot_instructions,
            can_redo: !busy && redo.contains(&summary.id),
            interrupted_seq: brief.interrupted_seq.filter(|_| !busy),
            own_cost_usd: brief.own_cost_usd,
            first_unread_seq,
            unread_count,
            session_id: summary.id,
            workspace: summary.workspace,
            project: summary.project,
            last_seq: summary.last_seq,
            last_activity_at: brief.last_activity_at,
            state: if busy {
                SessionRunState::Running
            } else {
                SessionRunState::Idle
            },
            turn_id,
            pending: summary.pending,
            parent: summary.parent,
            name: summary.name,
            manual_name: row.manual_name,
            group: summary.group,
            backend: summary.backend,
            backend_profile: summary.backend_profile,
            title: brief.title,
            failed: brief.failed,
            children: brief.children,
            waiting,
            depth: row.depth,
            unattended: summary.unattended,
            limited: row.limited,
            blocked,
            archived_at: summary.archived_at,
        });
    }

    Ok(SessionsListResult { sessions })
}

fn ensure_session_trust_not_revoked(
    config: &Config,
    view: &Session,
    session_id: &str,
) -> std::result::Result<(), ErrorObjectOwned> {
    if !config.project_trusted && view.snapshot_project_trusted() {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            format!(
                "session {session_id} was created while this project was trusted, but that trust is now revoked or unset; re-trust or reload the project first"
            ),
        ));
    }
    Ok(())
}

fn open_read_only_with_config(
    svc: &Service,
    params: &SessionIdParams,
) -> std::result::Result<(Config, Session), ErrorObjectOwned> {
    let ws = authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        params.workspace.as_deref(),
    )?;
    let options = build_options(
        svc,
        params.origin.as_ref(),
        Some(ws),
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    let config =
        Config::load(options).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let session = Session::read_only(&config, &params.session_id).map_err(|e| {
        let msg = e.to_string();
        if msg.contains("unknown session") {
            rpc_error(RpcErrorCode::NotFound, msg)
        } else if msg.contains("belongs to another workspace") {
            rpc_error(RpcErrorCode::Invalid, msg)
        } else {
            rpc_error(RpcErrorCode::Failed, msg)
        }
    })?;
    Ok((config, session))
}

fn open_read_only(
    svc: &Service,
    params: &SessionIdParams,
) -> std::result::Result<Session, ErrorObjectOwned> {
    open_read_only_with_config(svc, params).map(|(_, session)| session)
}

pub(super) fn session_show(
    svc: &Service,
    params: SessionIdParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    let session = open_read_only(svc, &params)?;
    let pending_mode = daemon::pending_mode(svc, &params.session_id);
    let access = match params.origin.as_ref() {
        Some(origin) => crate::host::Access::Bridge {
            control: check_origin(svc, Some(origin), Permission::Control, None).is_ok(),
        },
        None => crate::host::Access::Daemon,
    };
    let mut value = session
        .show_for(access)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    if let Some(mode) = pending_mode {
        value["pending_mode"] = json!(mode.as_str());
    }
    if value["backend"] == "acp" {
        value["acp_steer"] = json!(daemon::acp_steerable(
            svc,
            &params.session_id,
            value["backend_profile"].as_str()
        ));
        if let Some(commands) = daemon::acp_commands(svc, &params.session_id) {
            value["acp_commands"] = json!(commands);
        }
        let mut options = daemon::acp_config_options(svc, &params.session_id)
            .or_else(|| {
                crate::history::latest_acp_config_options(&svc.state, &params.session_id)
                    .ok()
                    .flatten()
            })
            .unwrap_or_default();
        let kind =
            daemon::acp_agent_kind(svc, &params.session_id, value["backend_profile"].as_str());
        let perms =
            serde_json::from_value::<crate::config::Permissions>(value["permissions"].clone())
                .unwrap_or_default();
        kind.augment_config_options(&mut options, &perms);
        if !options.is_empty() {
            if let Some(opt) = daemon::acp_fast_option(&options) {
                let fast = daemon::acp_fast_value(&opt.current_value);
                value["fast"] = json!(fast);
                value["fast_override"] = json!(fast);
            }
            let (model, effort) = daemon::acp_effective_fields(&options);
            if let Some(model) = model {
                value["model"] = json!(model);
            }
            if let Some(effort) = effort {
                value["effort"] = json!(effort);
            }
            value["acp_config_options"] = json!(options);
        }
    }
    Ok(value)
}

pub(super) fn session_usage(
    svc: &Service,
    params: SessionIdParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    open_read_only(svc, &params)?
        .usage_json()
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn session_diff(
    svc: &Service,
    params: crate::rpc::types::SessionDiffParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    open_read_only(svc, &params.scope)?
        .diff(&params.range)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn session_review(
    svc: &Service,
    params: super::types::SessionReviewParams,
    _: Option<ClientSurfaceInfo>,
    principal: &praxis_policy::identity::Principal,
) -> std::result::Result<Value, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        &params.session_id,
        None,
    )?;
    if params.note.trim().is_empty() {
        return Err(rpc_error(RpcErrorCode::Invalid, "empty review"));
    }
    daemon::add_review(svc, &params, principal).map_err(map_op_err)
}

pub(super) fn session_recap(
    svc: &Service,
    params: SessionIdParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    open_read_only(svc, &params)?
        .archive("recap")
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn session_compactions(
    svc: &Service,
    params: SessionIdParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    open_read_only(svc, &params)?
        .archive("compactions")
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn session_context(
    svc: &Service,
    params: SessionIdParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    open_read_only(svc, &params)?
        .context_json()
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn session_reply(
    svc: &Service,
    params: SessionIdParams,
) -> std::result::Result<SessionReplyResult, ErrorObjectOwned> {
    let view = open_read_only(svc, &params)?;
    let text = view.last_reply().map_err(|e| {
        let msg = e.to_string();
        if msg.contains("no assistant reply") {
            rpc_error(RpcErrorCode::NotFound, msg)
        } else {
            rpc_error(RpcErrorCode::Failed, msg)
        }
    })?;
    Ok(SessionReplyResult {
        session_id: params.session_id,
        text,
    })
}

pub(super) fn session_pending(
    svc: &Service,
    params: SessionIdParams,
) -> std::result::Result<SessionPendingResult, ErrorObjectOwned> {
    let ws = authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        params.workspace.as_deref(),
    )?;
    if params.workspace.is_some() {
        history::require_workspace(&ws, &svc.state, &params.session_id)
            .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
    }
    let pending = history::pending_inbox(&svc.state, &params.session_id)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(SessionPendingResult {
        paused: history::queue_paused(&svc.state, &params.session_id)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?,
        session_id: params.session_id,
        pending,
    })
}

pub(super) fn session_search(
    svc: &Service,
    params: super::types::SessionSearchParams,
) -> std::result::Result<super::types::SessionSearchResult, ErrorObjectOwned> {
    let origin = params.origin.as_ref();
    let mut resolved = history::resolve_search(&params)
        .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
    if let Some(path) = &resolved.workspace {
        let path = expand_path(path);
        check_origin(svc, origin, Permission::Read, Some(&path))?;
        resolved.workspace = Some(
            path.canonicalize()
                .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?
                .display()
                .to_string(),
        );
    }
    let project = resolved.project.as_deref().map(expand_path);
    check_origin(svc, origin, Permission::Read, project.as_deref())?;
    if let Some(id) = &resolved.session_id {
        authorize_session(svc, origin, Permission::Read, id, None)?;
    }
    if origin.is_some()
        && let Some(ids) = &resolved.session_ids
    {
        for id in ids {
            authorize_session(svc, origin, Permission::Read, id, None)?;
        }
    }
    let admitted = origin.map(|_| daemon::admitted(svc));
    if admitted.as_ref().is_some_and(Vec::is_empty) {
        return Err(rpc_error(RpcErrorCode::Denied, "no admitted projects"));
    }
    history::search(
        &svc.state,
        &resolved,
        project.as_deref(),
        admitted.as_deref(),
    )
    .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))
}

pub(super) fn session_history(
    svc: &Service,
    params: SessionHistoryParams,
) -> std::result::Result<SessionHistoryResult, ErrorObjectOwned> {
    if params.after < 0 {
        return Err(ErrorObjectOwned::owned(
            ErrorCode::InvalidParams.code(),
            "after must be non-negative",
            None::<()>,
        ));
    }
    if let Some(limit) = params.limit
        && limit < 0
    {
        return Err(ErrorObjectOwned::owned(
            ErrorCode::InvalidParams.code(),
            "limit must be non-negative",
            None::<()>,
        ));
    }
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        None,
    )?;
    let events = history::read_limit(
        &svc.state,
        &params.session_id,
        params.after,
        params.limit.unwrap_or(i64::MAX),
    )
    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(SessionHistoryResult {
        events: events.into_iter().map(session_event).collect(),
    })
}

fn session_event(e: history::Event) -> SessionEvent {
    SessionEvent {
        seq: e.seq,
        cursor: e.cursor,
        at: e.at,
        turn_id: e.turn,
        kind: e.kind,
        payload: e.payload,
    }
}

pub(super) fn session_history_page(
    svc: &Service,
    params: SessionHistoryPageParams,
) -> std::result::Result<SessionHistoryPageResult, ErrorObjectOwned> {
    if params.limit <= 0 {
        return Err(ErrorObjectOwned::owned(
            ErrorCode::InvalidParams.code(),
            "limit must be positive",
            None::<()>,
        ));
    }
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        None,
    )?;
    let (events, has_more) = history::read_page(
        &svc.state,
        &params.session_id,
        params.before,
        params.limit,
        params.outline,
        params.timeline,
        params.turn_id.as_deref(),
    )
    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(SessionHistoryPageResult {
        events: events.into_iter().map(session_event).collect(),
        has_more,
    })
}

pub(super) fn session_history_around(
    svc: &Service,
    params: SessionHistoryAroundParams,
) -> std::result::Result<SessionHistoryAroundResult, ErrorObjectOwned> {
    let before = params.before.unwrap_or(20);
    let after = params.after.unwrap_or(20);
    if params.seq < 1 {
        return Err(rpc_error(RpcErrorCode::Invalid, "seq must be at least 1"));
    }
    if !(0..=100).contains(&before) {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "before must be between 0 and 100",
        ));
    }
    if !(0..=100).contains(&after) {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "after must be between 0 and 100",
        ));
    }
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        None,
    )?;
    let history::EventWindow {
        events,
        links,
        before_truncated,
        after_truncated,
    } = history::read_around(&svc.state, &params.session_id, params.seq, before, after)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(SessionHistoryAroundResult {
        session_id: params.session_id,
        center_seq: params.seq,
        links,
        events: events.into_iter().map(session_event).collect(),
        before_truncated,
        after_truncated,
    })
}

pub(super) fn session_blob(
    svc: &Service,
    params: SessionBlobParams,
) -> std::result::Result<SessionBlobResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        None,
    )?;
    let image = history::session_image(&svc.state, &params.session_id, &params.sha256)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
        .ok_or_else(|| rpc_error(RpcErrorCode::NotFound, "no such image in the session"))?;
    let image: crate::images::ImageRef = serde_json::from_value(image)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let data = crate::images::load(&svc.state, &image)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(SessionBlobResult {
        mime: image.mime,
        data,
    })
}

const MAX_UPLOAD_CHUNK_BYTES: usize = 1024 * 1024;
const MAX_UPLOAD_FILE_BYTES: u64 = 512 * 1024 * 1024;

fn is_safe_upload_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 64
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn sanitize_upload_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\' && *c != '\0')
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return "upload.bin".to_owned();
    }
    if cleaned.len() <= 180 {
        return cleaned.to_owned();
    }
    if let Some((stem, ext)) = cleaned.rsplit_once('.')
        && !stem.is_empty()
        && ext.len() <= 24
    {
        let budget = 180usize.saturating_sub(ext.len() + 1);
        let mut end = 0;
        for (idx, ch) in stem.char_indices() {
            if idx + ch.len_utf8() > budget {
                break;
            }
            end = idx + ch.len_utf8();
        }
        if end > 0 {
            return format!("{}.{ext}", &stem[..end]);
        }
    }
    let mut end = 0;
    for (idx, ch) in cleaned.char_indices() {
        if idx + ch.len_utf8() > 180 {
            break;
        }
        end = idx + ch.len_utf8();
    }
    cleaned[..end].to_owned()
}

pub(super) fn session_upload_write(
    svc: &Service,
    params: SessionUploadWriteParams,
) -> std::result::Result<SessionUploadWriteResult, ErrorObjectOwned> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::io::{Seek, SeekFrom, Write};

    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        &params.session_id,
        None,
    )?;
    if !is_safe_upload_segment(&params.session_id) {
        return Err(rpc_error(RpcErrorCode::Invalid, "invalid session_id"));
    }
    if !is_safe_upload_segment(&params.upload_id) {
        return Err(rpc_error(RpcErrorCode::Invalid, "invalid upload_id"));
    }
    let bytes = STANDARD
        .decode(params.data.as_bytes())
        .map_err(|e| rpc_error(RpcErrorCode::Invalid, format!("invalid base64 chunk: {e}")))?;
    if bytes.len() > MAX_UPLOAD_CHUNK_BYTES {
        return Err(rpc_error(
            RpcErrorCode::Limit,
            format!("upload chunk exceeds {MAX_UPLOAD_CHUNK_BYTES} bytes"),
        ));
    }
    let new_end = params
        .offset
        .checked_add(bytes.len() as u64)
        .ok_or_else(|| rpc_error(RpcErrorCode::Limit, "upload offset overflow"))?;
    if new_end > MAX_UPLOAD_FILE_BYTES {
        return Err(rpc_error(
            RpcErrorCode::Limit,
            format!("uploaded file exceeds {MAX_UPLOAD_FILE_BYTES} bytes"),
        ));
    }

    let safe_name = sanitize_upload_filename(&params.name);
    let dir = std::env::temp_dir()
        .join("praxis-uploads")
        .join(&params.session_id)
        .join(&params.upload_id);
    let path = dir.join(&safe_name);

    let mut file = if params.offset == 0 {
        std::fs::create_dir_all(&dir)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("create upload dir: {e}")))?;
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(&path)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("create upload file: {e}")))?
    } else {
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| rpc_error(RpcErrorCode::NotFound, format!("open upload file: {e}")))?;
        let current_len = f
            .metadata()
            .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("stat upload file: {e}")))?
            .len();
        if current_len == new_end {
            use std::io::Read;
            f.seek(SeekFrom::Start(params.offset))
                .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("seek upload file: {e}")))?;
            let mut existing = vec![0u8; bytes.len()];
            f.read_exact(&mut existing)
                .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("read upload file: {e}")))?;
            if existing == bytes {
                return Ok(SessionUploadWriteResult {
                    path: path.to_string_lossy().into_owned(),
                    name: safe_name,
                    size: current_len,
                });
            }
        }
        if current_len != params.offset {
            return Err(rpc_error(
                RpcErrorCode::Invalid,
                format!(
                    "upload offset mismatch: expected {current_len}, got {}",
                    params.offset
                ),
            ));
        }
        f.seek(SeekFrom::Start(params.offset))
            .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("seek upload file: {e}")))?;
        f
    };

    if !bytes.is_empty() {
        file.write_all(&bytes)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("write upload file: {e}")))?;
    }
    let size = file
        .metadata()
        .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("stat upload file: {e}")))?
        .len();
    Ok(SessionUploadWriteResult {
        path: path.to_string_lossy().into_owned(),
        name: safe_name,
        size,
    })
}

pub(super) fn session_upload_status(
    svc: &Service,
    params: SessionUploadStatusParams,
) -> std::result::Result<SessionUploadStatusResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        &params.session_id,
        None,
    )?;
    if !is_safe_upload_segment(&params.session_id) {
        return Err(rpc_error(RpcErrorCode::Invalid, "invalid session_id"));
    }
    if !is_safe_upload_segment(&params.upload_id) {
        return Err(rpc_error(RpcErrorCode::Invalid, "invalid upload_id"));
    }
    let safe_name = sanitize_upload_filename(&params.name);
    let path = std::env::temp_dir()
        .join("praxis-uploads")
        .join(&params.session_id)
        .join(&params.upload_id)
        .join(&safe_name);

    match std::fs::metadata(&path) {
        Ok(meta) if meta.is_file() => Ok(SessionUploadStatusResult {
            exists: true,
            path: path.to_string_lossy().into_owned(),
            name: safe_name,
            size: meta.len(),
        }),
        Ok(_) => Ok(SessionUploadStatusResult {
            exists: false,
            path: String::new(),
            name: safe_name,
            size: 0,
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SessionUploadStatusResult {
            exists: false,
            path: String::new(),
            name: safe_name,
            size: 0,
        }),
        Err(e) => Err(rpc_error(
            RpcErrorCode::Failed,
            format!("stat upload file: {e}"),
        )),
    }
}

pub(super) fn models_list(
    svc: &Service,
    params: ModelsListParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    let ws = params.workspace.as_deref().map(expand_path);
    check_config_query(svc, params.origin.as_ref(), ws.as_deref())?;
    let options = build_options(
        svc,
        params.origin.as_ref(),
        ws,
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    if params.refresh.unwrap_or(false)
        && !Config::load(options.clone())
            .and_then(|cfg| cfg.refresh_models(true))
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
    {
        return Err(rpc_error(
            RpcErrorCode::Failed,
            "could not refresh any model catalog",
        ));
    }
    let config = Config::load_for(options, Some(CatalogUse::Listing))
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let mut result = config.models_json(config.model.as_deref());
    if let Some(obj) = result.as_object_mut() {
        obj.insert(
            "report".into(),
            Value::String(config.models_report(config.model.as_deref())),
        );
    }
    Ok(result)
}

/// The trusted projects of this machine. A remote needs `read` to see them.
pub(super) fn workspace_list(
    svc: &Service,
    params: WorkspaceListParams,
) -> std::result::Result<WorkspaceListResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    Ok(WorkspaceListResult {
        workspaces: daemon::workspaces(svc),
    })
}

pub(super) fn workspace_trust_default(
    svc: &Service,
    params: WorkspaceTrustDefaultParams,
) -> std::result::Result<WorkspaceTrustDefaultResult, ErrorObjectOwned> {
    let read = || {
        ProjectTrust::policy(&svc.state).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
    };
    let policy = read()?;
    if let Some(allow) = params.set
        && allow != policy.trust_all
    {
        ProjectTrust::set_default(&svc.state, allow)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
        let current = read()?;
        daemon::refresh_default_trust(svc, &policy, &current);
        return Ok(WorkspaceTrustDefaultResult {
            trust_all: current.trust_all,
        });
    }
    Ok(WorkspaceTrustDefaultResult {
        trust_all: policy.trust_all,
    })
}

pub(super) fn workspace_trust(
    svc: &Service,
    params: WorkspaceTrustParams,
) -> std::result::Result<WorkspaceTrustResult, ErrorObjectOwned> {
    let ws = expand_path(&params.workspace);
    let options = build_options(
        svc,
        params.origin.as_ref(),
        Some(ws.clone()),
        None,
        None,
        None,
        None,
    )?;
    if let Some(allow) = params.set {
        reject_remote(params.origin.as_ref(), "workspace/trust")?;
        let trust = ProjectTrust::from_options(&options)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
        trust
            .record(allow)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
        crate::daemon::refresh_sessions_for_project_root(svc, &trust.root);
        return Ok(WorkspaceTrustResult {
            trust: if allow {
                TrustStatusKind::Trusted
            } else {
                TrustStatusKind::Untrusted
            },
            root: trust.root.to_string_lossy().into_owned(),
        });
    }
    check_origin(svc, params.origin.as_ref(), Permission::Read, Some(&ws))?;
    let trust = ProjectTrust::from_options(&options)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let status = match trust.status {
        TrustStatus::Trusted => TrustStatusKind::Trusted,
        TrustStatus::Untrusted => TrustStatusKind::Untrusted,
        TrustStatus::Unset => TrustStatusKind::Unset,
        TrustStatus::Changed => TrustStatusKind::Changed,
    };
    Ok(WorkspaceTrustResult {
        trust: status,
        root: trust.root.to_string_lossy().into_owned(),
    })
}

pub(super) fn workspace_create(
    svc: &Service,
    params: WorkspaceCreateParams,
) -> std::result::Result<WorkspaceCreateResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "workspace/create")?;
    let raw = params.path.trim();
    if raw.is_empty() {
        return Err(rpc_error(RpcErrorCode::Invalid, "path cannot be empty"));
    }
    let ws = expand_path(raw);
    if !ws.is_absolute() {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "workspace path must be absolute",
        ));
    }
    let created = if ws.exists() {
        if !ws.is_dir() {
            return Err(rpc_error(
                RpcErrorCode::Invalid,
                format!("{} exists and is not a directory", ws.display()),
            ));
        }
        false
    } else {
        std::fs::create_dir_all(&ws).map_err(|e| {
            rpc_error(
                RpcErrorCode::Failed,
                format!("failed to create directory {}: {e}", ws.display()),
            )
        })?;
        true
    };
    let canonical = ws
        .canonicalize()
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;

    let mut git_initialized = false;
    if params.git_init.unwrap_or(false) {
        let is_repo_root = run_git_readonly(&canonical, &["rev-parse", "--show-toplevel"])
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| {
                let raw = String::from_utf8_lossy(&o.stdout)
                    .trim_end_matches(['\r', '\n'])
                    .to_owned();
                if raw.is_empty() {
                    None
                } else {
                    Path::new(&raw).canonicalize().ok()
                }
            })
            .is_some_and(|toplevel| toplevel == canonical);
        if !is_repo_root {
            let out = run_git_cmd(&canonical, &["init"], GIT_LOCAL_TIMEOUT).map_err(|e| {
                rpc_error(RpcErrorCode::Failed, format!("failed to run git init: {e}"))
            })?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                return Err(rpc_error(
                    RpcErrorCode::Failed,
                    format!("git init failed: {}", stderr.trim()),
                ));
            }
            git_initialized = true;
        }
    }

    let trust = ProjectTrust::resolve(canonical.clone(), svc.state.clone())
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let trusted = if let Some(set) = trust.status.on_add(params.trust) {
        trust
            .record(set)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
        crate::daemon::refresh_sessions_for_project_root(svc, &trust.root);
        set
    } else {
        trust.status.is_trusted()
    };
    if trusted {
        crate::daemon::record_custom_workspace(&svc.state, &canonical)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    }

    Ok(WorkspaceCreateResult {
        workspace: canonical.to_string_lossy().into_owned(),
        created,
        git_initialized,
        trusted,
    })
}

pub(super) fn workspace_git(
    svc: &Service,
    params: WorkspaceDiffParams,
) -> std::result::Result<WorkspaceGitResult, ErrorObjectOwned> {
    let ws = expand_path(&params.workspace);
    check_origin(svc, params.origin.as_ref(), Permission::Read, Some(&ws))?;
    Ok(git_summary(&ws))
}

const MAX_GIT_OUTPUT_BYTES: usize = 256 * 1024;
const GIT_LOCAL_TIMEOUT: Duration = Duration::from_secs(10);
const GIT_NETWORK_TIMEOUT: Duration = Duration::from_secs(30);
const GH_TIMEOUT: Duration = Duration::from_secs(30);
const GH_MAX_JSON_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
const GH_MAX_FAILED_LOG_READ_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy)]
enum OutputCap {
    Head(usize),
    Tail(usize),
}

fn read_capped(mut reader: impl std::io::Read, cap: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() < cap {
                    let take = n.min(cap - out.len());
                    out.extend_from_slice(&buf[..take]);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    out
}

fn read_tail_capped(mut reader: impl std::io::Read, cap: usize) -> Vec<u8> {
    if cap == 0 {
        let mut sink = std::io::sink();
        let _ = std::io::copy(&mut reader, &mut sink);
        return Vec::new();
    }
    let mut ring = std::collections::VecDeque::with_capacity(cap);
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let slice = if n >= cap {
                    ring.clear();
                    &buf[n - cap..n]
                } else {
                    let overflow = (ring.len() + n).saturating_sub(cap);
                    ring.drain(..overflow);
                    &buf[..n]
                };
                ring.extend(slice);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    Vec::from(ring)
}

fn read_output_capped(reader: impl std::io::Read, cap: OutputCap) -> Vec<u8> {
    match cap {
        OutputCap::Head(n) => read_capped(reader, n),
        OutputCap::Tail(n) => read_tail_capped(reader, n),
    }
}

fn run_cmd_bounded(
    mut cmd: std::process::Command,
    timeout: Duration,
    stdout_cap: OutputCap,
    stderr_cap: OutputCap,
    label: &str,
) -> std::io::Result<std::process::Output> {
    use std::process::Stdio;
    use std::time::Instant;

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) == -1 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }

    let mut child = cmd.spawn()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || {
        stdout_pipe.map_or_else(Vec::new, |r| read_output_capped(r, stdout_cap))
    });
    let stderr_handle = std::thread::spawn(move || {
        stderr_pipe.map_or_else(Vec::new, |r| read_output_capped(r, stderr_cap))
    });

    let deadline = Instant::now() + timeout;
    let mut poll = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let now = Instant::now();
        if now >= deadline {
            #[cfg(unix)]
            if let Ok(pgid) = libc::pid_t::try_from(child.id())
                && pgid > 0
            {
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("{label} command timed out after {}s", timeout.as_secs()),
            ));
        }
        std::thread::sleep((deadline - now).min(poll));
        poll = (poll * 2).min(Duration::from_millis(25));
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn run_git_cmd(
    workspace: &Path,
    args: &[&str],
    timeout: Duration,
) -> std::io::Result<std::process::Output> {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C")
        .arg(workspace)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args);
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    run_cmd_bounded(
        cmd,
        timeout,
        OutputCap::Head(MAX_GIT_OUTPUT_BYTES),
        OutputCap::Head(MAX_GIT_OUTPUT_BYTES),
        "git",
    )
}

fn run_git_readonly(workspace: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    let mut full = Vec::with_capacity(args.len() + 1);
    full.push("--no-optional-locks");
    full.extend_from_slice(args);
    run_git_cmd(workspace, &full, GIT_LOCAL_TIMEOUT)
}

fn git_repo_prefix(workspace: &Path) -> String {
    run_git_readonly(workspace, &["rev-parse", "--show-prefix"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim_end_matches(['\r', '\n'])
                .to_owned()
        })
        .unwrap_or_default()
}

fn strip_repo_prefix(path: &str, prefix: &str) -> Option<String> {
    if prefix.is_empty() {
        (!path.is_empty()).then(|| path.to_owned())
    } else {
        path.strip_prefix(prefix)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
    }
}

fn validate_git_rel_path(raw: &str) -> std::result::Result<&str, ErrorObjectOwned> {
    use std::path::Component;
    if raw.is_empty() || raw.contains('\0') {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "git path is empty or invalid",
        ));
    }
    if raw.starts_with(':') {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            format!("git path must not start with pathspec magic: {raw}"),
        ));
    }
    let mut has_normal = false;
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {
                return Err(rpc_error(
                    RpcErrorCode::Invalid,
                    format!("git path must be a normalized relative path: {raw}"),
                ));
            }
            _ => {
                return Err(rpc_error(
                    RpcErrorCode::Denied,
                    format!("git path escapes workspace: {raw}"),
                ));
            }
        }
    }
    if !has_normal {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            format!("git path is empty or invalid: {raw}"),
        ));
    }
    Ok(raw)
}

fn validate_git_branch(branch: &str) -> std::result::Result<&str, ErrorObjectOwned> {
    let trimmed = branch.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.contains("..")
        || trimmed.chars().any(|c| c.is_whitespace() || c == '\0')
    {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            format!("invalid git branch name: {branch}"),
        ));
    }
    Ok(trimmed)
}

pub(super) fn workspace_git_status(
    svc: &Service,
    params: WorkspaceGitStatusParams,
) -> std::result::Result<WorkspaceGitStatusResult, ErrorObjectOwned> {
    let ws = expand_path(&params.workspace);
    check_origin(svc, params.origin.as_ref(), Permission::Read, Some(&ws))?;
    Ok(collect_git_status(&ws))
}

fn collect_git_status(ws: &Path) -> WorkspaceGitStatusResult {
    let inside = run_git_readonly(ws, &["rev-parse", "--is-inside-work-tree"])
        .ok()
        .is_some_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true");
    if !inside {
        return WorkspaceGitStatusResult::default();
    }

    let prefix = git_repo_prefix(ws);

    let branch = run_git_readonly(ws, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());

    let upstream = run_git_readonly(
        ws,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .ok()
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());

    let (ahead, behind) = if upstream.is_some() {
        run_git_readonly(ws, &["rev-list", "--left-right", "--count", "HEAD...@{u}"])
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| {
                let s = String::from_utf8_lossy(&o.stdout);
                let mut parts = s.split_whitespace();
                let a = parts.next()?.parse::<u32>().ok()?;
                let b = parts.next()?.parse::<u32>().ok()?;
                Some((a, b))
            })
            .unwrap_or((0, 0))
    } else {
        (0, 0)
    };

    let head_info = run_git_readonly(ws, &["log", "-1", "--format=%h%x00%s", "HEAD", "--"])
        .ok()
        .filter(|o| o.status.success());
    let (head, subject) = head_info
        .as_ref()
        .and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            let (h, s) = text.trim_end().split_once('\0')?;
            Some((h.to_owned(), s.to_owned()))
        })
        .unzip();

    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut untracked = Vec::new();
    if let Ok(out) = run_git_readonly(ws, &["status", "--porcelain=v1", "-z", "-uall", "--", "."])
        && out.status.success()
    {
        let mut iter = out.stdout.split(|b| *b == 0);
        while let Some(raw) = iter.next() {
            if raw.len() < 4 {
                continue;
            }
            let x = raw[0] as char;
            let y = raw[1] as char;
            let raw_path = String::from_utf8_lossy(&raw[3..]);
            // Renames/copies emit an extra NUL-terminated source path we must
            // consume before any prefix filter so the iterator stays aligned.
            if matches!(x, 'R' | 'C') {
                let _ = iter.next();
            }
            let Some(path) = strip_repo_prefix(&raw_path, &prefix) else {
                continue;
            };
            if x == '?' && y == '?' {
                untracked.push(path);
                continue;
            }
            if x != ' ' && x != '?' {
                staged.push(GitStatusEntry {
                    path: path.clone(),
                    status: x.to_string(),
                });
            }
            if y != ' ' && y != '?' {
                unstaged.push(GitStatusEntry {
                    path,
                    status: y.to_string(),
                });
            }
        }
    }

    let staged_outside_workspace = if prefix.is_empty() {
        Vec::new()
    } else if let Ok(out) = run_git_readonly(
        ws,
        &["diff", "--cached", "--no-relative", "--name-only", "-z"],
    ) && out.status.success()
    {
        out.stdout
            .split(|b| *b == 0)
            .filter_map(|raw| {
                let path = String::from_utf8_lossy(raw);
                (!path.is_empty() && strip_repo_prefix(&path, &prefix).is_none())
                    .then(|| path.into_owned())
            })
            .collect()
    } else {
        Vec::new()
    };

    let branches = run_git_readonly(ws, &["branch", "--format=%(refname:short)"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_owned())
                .filter(|l| !l.is_empty() && !l.starts_with('('))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let commits = run_git_readonly(
        ws,
        &["log", "-n", "12", "--format=%h%x00%s%x00%an%x00%cr", "--"],
    )
    .ok()
    .filter(|o| o.status.success())
    .map(|o| {
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter_map(|line| {
                let mut parts = line.split('\0');
                Some(GitLogCommit {
                    hash: parts.next()?.to_owned(),
                    subject: parts.next()?.to_owned(),
                    author: parts.next()?.to_owned(),
                    relative_time: parts.next()?.to_owned(),
                })
            })
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();

    let stashes = run_git_readonly(ws, &["stash", "list", "-n", "15", "--format=%gd%x00%s"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|line| {
                    let (id, msg) = line.split_once('\0')?;
                    let id = id.trim();
                    let msg = msg.trim();
                    if id.is_empty() {
                        return None;
                    }
                    if msg.is_empty() {
                        Some(id.to_owned())
                    } else {
                        Some(format!("{id}: {msg}"))
                    }
                })
                .take(15)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    WorkspaceGitStatusResult {
        is_repo: true,
        branch,
        upstream,
        ahead,
        behind,
        head,
        subject,
        staged,
        staged_outside_workspace,
        unstaged,
        untracked,
        branches,
        commits,
        stashes,
    }
}

fn staged_rename_sources(root: &Path, targets: &[String]) -> Vec<String> {
    let prefix = git_repo_prefix(root);
    let Ok(out) = run_git_readonly(root, &["status", "--porcelain=v1", "-z", "--", "."]) else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let mut extra = Vec::new();
    let mut iter = out.stdout.split(|b| *b == 0);
    while let Some(raw) = iter.next() {
        if raw.len() < 4 {
            continue;
        }
        let x = raw[0] as char;
        if !matches!(x, 'R' | 'C') {
            continue;
        }
        let Some(src_raw) = iter.next() else {
            break;
        };
        if x != 'R' {
            continue;
        }
        let dst = String::from_utf8_lossy(&raw[3..]);
        let src = String::from_utf8_lossy(src_raw);
        let Some(dst_rel) = strip_repo_prefix(&dst, &prefix) else {
            continue;
        };
        if !targets.iter().any(|t| t == &dst_rel) {
            continue;
        }
        if let Some(src_rel) = strip_repo_prefix(&src, &prefix)
            && validate_git_rel_path(&src_rel).is_ok()
            && !targets.iter().any(|t| t == &src_rel)
            && !extra.iter().any(|t| t == &src_rel)
        {
            extra.push(src_rel);
        }
    }
    extra
}

fn resolve_push_remote(root: &Path, branch: &str) -> String {
    let key = format!("branch.{branch}.remote");
    if let Some(remote) = run_git_readonly(root, &["config", "--get", &key])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|r| !r.is_empty())
    {
        return remote;
    }
    if let Some(remote) = run_git_readonly(root, &["remote"])
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_owned)
        })
    {
        return remote;
    }
    "origin".to_owned()
}

pub(super) fn workspace_git_action(
    _svc: &Service,
    params: WorkspaceGitActionParams,
) -> std::result::Result<WorkspaceGitActionResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "workspace/gitAction")?;
    let ws = expand_path(&params.workspace);
    let root = ws
        .canonicalize()
        .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
    execute_git_action(&root, params.action)
}

fn execute_git_action(
    root: &Path,
    action: GitAction,
) -> std::result::Result<WorkspaceGitActionResult, ErrorObjectOwned> {
    let mut owned_args: Vec<String> = Vec::new();
    let mut timeout = GIT_LOCAL_TIMEOUT;
    let label: String;
    match action {
        GitAction::Stage { paths, all } => {
            if !all && paths.is_empty() {
                return Err(rpc_error(
                    RpcErrorCode::Invalid,
                    "no paths specified to stage",
                ));
            }
            owned_args.push("--literal-pathspecs".into());
            owned_args.push("add".into());
            if all {
                owned_args.push("-A".into());
                owned_args.push("--".into());
                owned_args.push(".".into());
                label = "git add -A".into();
            } else {
                owned_args.push("--".into());
                for p in &paths {
                    owned_args.push(validate_git_rel_path(p)?.to_owned());
                }
                label = format!("git add ({} files)", paths.len());
            }
        }
        GitAction::Unstage { paths, all } => {
            if !all && paths.is_empty() {
                return Err(rpc_error(
                    RpcErrorCode::Invalid,
                    "no paths specified to unstage",
                ));
            }
            let has_head = run_git_readonly(root, &["rev-parse", "--verify", "--quiet", "HEAD"])
                .ok()
                .is_some_and(|o| o.status.success());
            owned_args.push("--literal-pathspecs".into());
            if all {
                if has_head {
                    owned_args.push("reset".into());
                    owned_args.push("HEAD".into());
                    owned_args.push("--".into());
                    owned_args.push(".".into());
                    label = "git reset HEAD".into();
                } else {
                    owned_args.push("rm".into());
                    owned_args.push("-r".into());
                    owned_args.push("--cached".into());
                    owned_args.push("--ignore-unmatch".into());
                    owned_args.push("--".into());
                    owned_args.push(".".into());
                    label = "git rm -r --cached".into();
                }
            } else {
                let mut targets: Vec<String> = Vec::with_capacity(paths.len());
                for p in &paths {
                    targets.push(validate_git_rel_path(p)?.to_owned());
                }
                if has_head {
                    targets.extend(staged_rename_sources(root, &targets));
                    owned_args.push("reset".into());
                    owned_args.push("HEAD".into());
                    owned_args.push("--".into());
                    owned_args.extend(targets);
                    label = format!("git reset HEAD ({} files)", paths.len());
                } else {
                    owned_args.push("rm".into());
                    owned_args.push("--cached".into());
                    owned_args.push("--".into());
                    owned_args.extend(targets);
                    label = format!("git rm --cached ({} files)", paths.len());
                }
            }
        }
        GitAction::Commit { message, amend } => {
            let trimmed = message.trim();
            if trimmed.is_empty() && !amend {
                return Err(rpc_error(
                    RpcErrorCode::Invalid,
                    "commit message cannot be empty",
                ));
            }
            owned_args.push("commit".into());
            if amend {
                owned_args.push("--amend".into());
            }
            if !trimmed.is_empty() {
                owned_args.push("-m".into());
                owned_args.push(trimmed.to_owned());
            } else {
                owned_args.push("--no-edit".into());
            }
            label = if amend {
                "git commit --amend".into()
            } else {
                "git commit".into()
            };
        }
        GitAction::Pull { rebase } => {
            timeout = GIT_NETWORK_TIMEOUT;
            owned_args.push("pull".into());
            if rebase {
                owned_args.push("--rebase".into());
            } else {
                owned_args.push("--ff-only".into());
            }
            label = if rebase {
                "git pull --rebase".into()
            } else {
                "git pull --ff-only".into()
            };
        }
        GitAction::Push { set_upstream } => {
            timeout = GIT_NETWORK_TIMEOUT;
            owned_args.push("push".into());
            if set_upstream {
                let branch =
                    run_git_readonly(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])
                        .ok()
                        .filter(|o| o.status.success())
                        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                        .filter(|b| !b.is_empty())
                        .ok_or_else(|| {
                            rpc_error(RpcErrorCode::Invalid, "detached HEAD cannot set upstream")
                        })?;
                let remote = resolve_push_remote(root, &branch);
                owned_args.push("-u".into());
                owned_args.push(remote);
                owned_args.push(branch);
            }
            label = "git push".into();
        }
        GitAction::Checkout { branch, create } => {
            let b = validate_git_branch(&branch)?.to_owned();
            owned_args.push("switch".into());
            if create {
                owned_args.push("-c".into());
            }
            owned_args.push(b.clone());
            label = if create {
                format!("git switch -c {b}")
            } else {
                format!("git switch {b}")
            };
        }
        GitAction::Discard { path } => {
            let clean = validate_git_rel_path(&path)?.to_owned();
            owned_args.push("--literal-pathspecs".into());
            owned_args.push("checkout".into());
            owned_args.push("--".into());
            owned_args.push(clean.clone());
            label = format!("git checkout -- {clean}");
        }
        GitAction::Stash { pop, message } => {
            owned_args.push("stash".into());
            if pop {
                owned_args.push("pop".into());
                label = "git stash pop".into();
            } else {
                owned_args.push("push".into());
                owned_args.push("-u".into());
                if let Some(msg) = message.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                    owned_args.push("-m".into());
                    owned_args.push(msg.to_owned());
                }
                owned_args.push("--".into());
                owned_args.push(".".into());
                label = "git stash push".into();
            }
        }
    }

    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
    let out = run_git_cmd(root, &arg_refs, timeout)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("failed to run git: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if !out.status.success() {
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("{label} exited with status {}", out.status)
        };
        return Err(rpc_error(RpcErrorCode::Failed, detail));
    }
    let summary = if !stdout.is_empty() {
        stdout.lines().next().unwrap_or(&label).to_owned()
    } else if !stderr.is_empty() {
        stderr.lines().next().unwrap_or(&label).to_owned()
    } else {
        label
    };
    Ok(WorkspaceGitActionResult {
        ok: true,
        stdout,
        stderr,
        summary,
    })
}

const PR_VIEW_JSON_FIELDS: &str = "number,title,url,state,isDraft,mergeable,reviewDecision,headRefName,baseRefName,statusCheckRollup,reviews,comments";
const PR_MAX_REVIEW_COMMENTS: usize = 20;
const PR_MAX_COMMENT_CHARS: usize = 2000;
const PR_MAX_FAILED_LOG_BYTES: usize = 12_000;

fn validate_pr_branch(branch: &str) -> std::result::Result<&str, ErrorObjectOwned> {
    let trimmed = branch.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            format!("invalid branch name: {branch}"),
        ));
    }
    Ok(trimmed)
}

fn is_git_worktree(root: &Path) -> bool {
    root.join(".git").is_file()
}

fn non_empty_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => text[..idx].to_owned(),
        None => text.to_owned(),
    }
}

fn tail_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

fn parse_gh_pr_view_json(bytes: &[u8]) -> std::result::Result<PrDetails, String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let number = v
        .get("number")
        .and_then(Value::as_u64)
        .ok_or_else(|| "missing pr number".to_owned())?;
    let title = v
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let url = v
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let state = v
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let is_draft = v.get("isDraft").and_then(Value::as_bool).unwrap_or(false);
    let mergeable = non_empty_str(v.get("mergeable"));
    let review_decision = non_empty_str(v.get("reviewDecision"));
    let head_branch = v
        .get("headRefName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let base_branch = v
        .get("baseRefName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let checks = v
        .get("statusCheckRollup")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let is_status_context = item.get("__typename").and_then(Value::as_str)
                == Some("StatusContext")
                || (item.get("name").is_none() && item.get("context").is_some());
            if is_status_context {
                let name = non_empty_str(item.get("context"))?;
                let state = non_empty_str(item.get("state")).unwrap_or_default();
                let url = non_empty_str(item.get("targetUrl"));
                Some(PrCheckInfo {
                    name,
                    state,
                    conclusion: None,
                    url,
                    workflow: None,
                })
            } else {
                let name = non_empty_str(item.get("name"))
                    .or_else(|| non_empty_str(item.get("context")))?;
                let state = non_empty_str(item.get("status"))
                    .or_else(|| non_empty_str(item.get("state")))
                    .unwrap_or_default();
                let conclusion = non_empty_str(item.get("conclusion"));
                let url = non_empty_str(item.get("detailsUrl"))
                    .or_else(|| non_empty_str(item.get("targetUrl")));
                let workflow = non_empty_str(item.get("workflowName"));
                Some(PrCheckInfo {
                    name,
                    state,
                    conclusion,
                    url,
                    workflow,
                })
            }
        })
        .collect();

    let mut review_comments = Vec::new();
    for item in v
        .get("reviews")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let body_raw = item.get("body").and_then(Value::as_str).unwrap_or_default();
        let state = non_empty_str(item.get("state"));
        let keep = !body_raw.trim().is_empty()
            || matches!(state.as_deref(), Some("CHANGES_REQUESTED" | "COMMENTED"));
        if !keep {
            continue;
        }
        let author = item
            .pointer("/author/login")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown")
            .to_owned();
        let created_at =
            non_empty_str(item.get("submittedAt")).or_else(|| non_empty_str(item.get("createdAt")));
        review_comments.push(PrReviewComment {
            author,
            body: truncate_chars(body_raw, PR_MAX_COMMENT_CHARS),
            state,
            created_at,
        });
    }
    for item in v
        .get("comments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let body_raw = item.get("body").and_then(Value::as_str).unwrap_or_default();
        let author = item
            .pointer("/author/login")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown")
            .to_owned();
        let created_at = non_empty_str(item.get("createdAt"));
        review_comments.push(PrReviewComment {
            author,
            body: truncate_chars(body_raw, PR_MAX_COMMENT_CHARS),
            state: None,
            created_at,
        });
    }
    review_comments.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    if review_comments.len() > PR_MAX_REVIEW_COMMENTS {
        let drop_n = review_comments.len() - PR_MAX_REVIEW_COMMENTS;
        review_comments.drain(..drop_n);
    }

    Ok(PrDetails {
        number,
        title,
        url,
        state,
        is_draft,
        mergeable,
        review_decision,
        head_branch,
        base_branch,
        checks,
        review_comments,
    })
}

fn run_gh_cmd_capped(
    ws: &Path,
    args: &[&str],
    stdout_cap: OutputCap,
) -> std::io::Result<std::process::Output> {
    let mut cmd = std::process::Command::new("gh");
    cmd.current_dir(ws)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args);
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    run_cmd_bounded(
        cmd,
        GH_TIMEOUT,
        stdout_cap,
        OutputCap::Head(MAX_GIT_OUTPUT_BYTES),
        "gh",
    )
}

fn run_gh_cmd(ws: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    run_gh_cmd_capped(ws, args, OutputCap::Head(GH_MAX_JSON_OUTPUT_BYTES))
}

fn gh_output_error(out: &std::process::Output, label: &str) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if !stderr.is_empty() {
        return stderr;
    }
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !stdout.is_empty() {
        return stdout;
    }
    format!("{label} exited with status {}", out.status)
}

pub(super) fn workspace_pr_status(
    svc: &Service,
    params: WorkspacePrStatusParams,
) -> std::result::Result<WorkspacePrStatusResult, ErrorObjectOwned> {
    let ws = expand_path(&params.workspace);
    check_origin(svc, params.origin.as_ref(), Permission::Read, Some(&ws))?;
    if !ws.is_dir() {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            format!("workspace directory does not exist: {}", ws.display()),
        ));
    }
    let branch = params
        .branch
        .as_deref()
        .map(validate_pr_branch)
        .transpose()?;

    let mut args = vec!["pr", "view"];
    if let Some(b) = branch {
        args.push(b);
    }
    args.extend(["--json", PR_VIEW_JSON_FIELDS]);

    let out = match run_gh_cmd(&ws, &args) {
        Ok(out) => out,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(WorkspacePrStatusResult {
                gh_available: false,
                pr: None,
                error: Some("未检测到 gh CLI".to_owned()),
            });
        }
        Err(err) => {
            return Ok(WorkspacePrStatusResult {
                gh_available: true,
                pr: None,
                error: Some(err.to_string()),
            });
        }
    };

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        if stderr
            .to_ascii_lowercase()
            .contains("no pull requests found")
        {
            return Ok(WorkspacePrStatusResult {
                gh_available: true,
                pr: None,
                error: None,
            });
        }
        return Ok(WorkspacePrStatusResult {
            gh_available: true,
            pr: None,
            error: Some(gh_output_error(&out, "gh pr view")),
        });
    }

    match parse_gh_pr_view_json(&out.stdout) {
        Ok(pr) => Ok(WorkspacePrStatusResult {
            gh_available: true,
            pr: Some(pr),
            error: None,
        }),
        Err(err) => Ok(WorkspacePrStatusResult {
            gh_available: true,
            pr: None,
            error: Some(format!("解析 gh pr view 输出失败: {err}")),
        }),
    }
}

pub(super) fn workspace_pr_action(
    svc: &Service,
    params: WorkspacePrActionParams,
) -> std::result::Result<WorkspacePrActionResult, ErrorObjectOwned> {
    let ws = expand_path(&params.workspace);
    let needed = match params.action {
        WorkspacePrActionKind::FailedLogs => Permission::Read,
        WorkspacePrActionKind::Create | WorkspacePrActionKind::Merge => Permission::Control,
    };
    check_origin(svc, params.origin.as_ref(), needed, Some(&ws))?;
    let root = ws
        .canonicalize()
        .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;

    let run_gh_capped = |args: &[&str],
                         label: &str,
                         stdout_cap: OutputCap|
     -> std::result::Result<std::process::Output, ErrorObjectOwned> {
        let out = run_gh_cmd_capped(&root, args, stdout_cap).map_err(|e| {
            let msg = if e.kind() == std::io::ErrorKind::NotFound {
                "未检测到 gh CLI".to_owned()
            } else {
                format!("failed to run {label}: {e}")
            };
            rpc_error(RpcErrorCode::Failed, msg)
        })?;
        if !out.status.success() {
            return Err(rpc_error(
                RpcErrorCode::Failed,
                gh_output_error(&out, label),
            ));
        }
        Ok(out)
    };
    let run_gh = |args: &[&str], label: &str| {
        run_gh_capped(args, label, OutputCap::Head(GH_MAX_JSON_OUTPUT_BYTES))
    };

    match params.action {
        WorkspacePrActionKind::Create => {
            let base = params
                .base
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(validate_pr_branch)
                .transpose()?
                .filter(|b| {
                    !(b.len() == 40
                        && b.bytes().all(|c| c.is_ascii_hexdigit())
                        && !run_git_readonly(
                            &root,
                            &[
                                "show-ref",
                                "--verify",
                                "--quiet",
                                &format!("refs/heads/{b}"),
                            ],
                        )
                        .is_ok_and(|o| o.status.success()))
                });
            let branch = run_git_readonly(&root, &["symbolic-ref", "--quiet", "--short", "HEAD"])
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .filter(|b| !b.is_empty())
                .ok_or_else(|| {
                    rpc_error(RpcErrorCode::Invalid, "detached HEAD cannot set upstream")
                })?;
            let remote = resolve_push_remote(&root, &branch);
            let push_out =
                run_git_cmd(&root, &["push", "-u", &remote, "HEAD"], GIT_NETWORK_TIMEOUT)
                    .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("git push 失败: {e}")))?;
            if !push_out.status.success() {
                return Err(rpc_error(
                    RpcErrorCode::Failed,
                    gh_output_error(&push_out, "git push"),
                ));
            }

            let title = params
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let body = params
                .body
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let mut args = vec!["pr", "create"];
            if let Some(t) = title {
                args.extend(["--title", t]);
            }
            if let Some(b) = body {
                args.extend(["--body", b]);
            }
            if let Some(base) = base {
                args.extend(["--base", base]);
            }
            if title.is_none() || body.is_none() {
                args.push("--fill");
            }
            if params.draft == Some(true) {
                args.push("--draft");
            }

            let out = run_gh(&args, "gh pr create")?;
            let stdout = String::from_utf8_lossy(&out.stdout);
            let url = stdout
                .lines()
                .rev()
                .map(str::trim)
                .find(|l| l.starts_with("https://") || l.starts_with("http://"))
                .map(str::to_owned);
            Ok(WorkspacePrActionResult {
                ok: true,
                message: "PR 已创建".to_owned(),
                url,
                logs: None,
                worktree_removed: false,
            })
        }
        WorkspacePrActionKind::FailedLogs => {
            let pr_out = run_gh(&["pr", "view", "--json", "headRefName"], "gh pr view")?;
            let pr_json: Value = serde_json::from_slice(&pr_out.stdout).map_err(|e| {
                rpc_error(RpcErrorCode::Failed, format!("解析 gh pr view 失败: {e}"))
            })?;
            let head = pr_json
                .get("headRefName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| rpc_error(RpcErrorCode::Failed, "未能获取 PR headRefName"))?;
            validate_pr_branch(head)?;

            let run_list_out = run_gh(
                &[
                    "run",
                    "list",
                    "--branch",
                    head,
                    "--status",
                    "failure",
                    "--limit",
                    "1",
                    "--json",
                    "databaseId,name,url",
                ],
                "gh run list",
            )?;
            let runs: Vec<Value> = serde_json::from_slice(&run_list_out.stdout).map_err(|e| {
                rpc_error(RpcErrorCode::Failed, format!("解析 gh run list 失败: {e}"))
            })?;
            let Some(run) = runs.first() else {
                return Ok(WorkspacePrActionResult {
                    ok: false,
                    message: format!("分支 {head} 没有失败的 CI 运行"),
                    url: None,
                    logs: None,
                    worktree_removed: false,
                });
            };
            let run_id = run
                .get("databaseId")
                .and_then(Value::as_u64)
                .ok_or_else(|| rpc_error(RpcErrorCode::Failed, "CI 运行缺少 databaseId"))?;
            let run_url = non_empty_str(run.get("url"));
            let run_name = non_empty_str(run.get("name"));

            let run_id_str = run_id.to_string();
            let log_out = run_gh_capped(
                &["run", "view", &run_id_str, "--log-failed"],
                "gh run view",
                OutputCap::Tail(GH_MAX_FAILED_LOG_READ_BYTES),
            )?;
            let raw_logs = String::from_utf8_lossy(&log_out.stdout);
            let logs = tail_utf8_bytes(&raw_logs, PR_MAX_FAILED_LOG_BYTES);
            let message = match run_name {
                Some(name) => format!("已获取失败日志: {name} (#{run_id})"),
                None => format!("已获取失败日志 (#{run_id})"),
            };
            Ok(WorkspacePrActionResult {
                ok: true,
                message,
                url: run_url,
                logs: Some(logs),
                worktree_removed: false,
            })
        }
        WorkspacePrActionKind::Merge => {
            let method_flag = match params.merge_method.as_deref().unwrap_or("squash") {
                "squash" => "--squash",
                "merge" => "--merge",
                "rebase" => "--rebase",
                other => {
                    return Err(rpc_error(
                        RpcErrorCode::Invalid,
                        format!("invalid merge_method: {other}"),
                    ));
                }
            };
            let sid = params
                .session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let mut worktree_ws: Option<PathBuf> = None;
            let mut parent_dir: Option<PathBuf> = None;
            if params.remove_worktree == Some(true)
                && let Some(sid) = sid
            {
                let sid_ws =
                    authorize_session(svc, params.origin.as_ref(), Permission::Control, sid, None)?;
                let record = history::worktree_record(&svc.state, sid)
                    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
                let project = history::project(&svc.state, sid)
                    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
                let parent_ws = match record.as_ref().and_then(|r| r.parent.as_deref()) {
                    Some(parent) => history::workspace(&svc.state, parent)
                        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?,
                    None => None,
                };
                let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
                let matches_root = canon(&sid_ws) == root
                    || record
                        .as_ref()
                        .is_some_and(|r| canon(Path::new(&r.workspace)) == root)
                    || parent_ws
                        .as_deref()
                        .is_some_and(|p| canon(Path::new(p)) == root)
                    || project
                        .as_deref()
                        .is_some_and(|p| canon(Path::new(p)) == root);
                if !matches_root {
                    return Err(rpc_error(
                        RpcErrorCode::Invalid,
                        "session_id 不属于当前工作区",
                    ));
                }
                worktree_ws = record
                    .as_ref()
                    .filter(|r| r.branch.is_some())
                    .map(|r| PathBuf::from(&r.workspace));
                parent_dir = parent_ws
                    .as_deref()
                    .or(project.as_deref())
                    .map(PathBuf::from);
            }

            let in_worktree =
                is_git_worktree(&root) || (params.remove_worktree == Some(true) && sid.is_some());
            let remote_branch = if in_worktree && params.delete_branch != Some(false) {
                let branch_root = worktree_ws.as_deref().unwrap_or(&root);
                run_git_readonly(branch_root, &["symbolic-ref", "--quiet", "--short", "HEAD"])
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                    .filter(|b| !b.is_empty())
                    .map(|branch| {
                        let remote = resolve_push_remote(branch_root, &branch);
                        (remote, branch)
                    })
            } else {
                None
            };

            let mut args = vec!["pr", "merge", method_flag];
            if !in_worktree && params.delete_branch != Some(false) {
                args.push("--delete-branch");
            }
            run_gh(&args, "gh pr merge")?;

            let mut worktree_removed = false;
            let mut message = "PR 已合并".to_owned();
            if params.remove_worktree == Some(true)
                && let Some(sid) = sid
            {
                match history::worktree_record(&svc.state, sid) {
                    Ok(Some(record)) if record.branch.is_some() => {
                        let dest = PathBuf::from(&record.workspace);
                        match crate::worktree::dirty(&dest) {
                            Ok(true) => {
                                message = "PR 已合并，但 Worktree 存在未提交改动未清理".to_owned();
                            }
                            Ok(false) => match daemon::worktree_remove_op(svc, sid, true) {
                                Ok(()) => {
                                    worktree_removed = true;
                                    message = "PR 已合并，Worktree 已清理".to_owned();
                                }
                                Err(err) => {
                                    message =
                                        format!("PR 已合并，但 Worktree 清理失败: {}", err.message);
                                }
                            },
                            Err(err) => {
                                message = format!("PR 已合并，但 Worktree 清理失败: {err}");
                            }
                        }
                    }
                    Ok(_) => match daemon::worktree_remove_op(svc, sid, true) {
                        Ok(()) => {
                            worktree_removed = true;
                            message = "PR 已合并，Worktree 已清理".to_owned();
                        }
                        Err(err) => {
                            message = format!("PR 已合并，但 Worktree 清理失败: {}", err.message);
                        }
                    },
                    Err(err) => {
                        message = format!("PR 已合并，但 Worktree 清理失败: {err}");
                    }
                }
            }

            if let Some((remote, branch)) = remote_branch {
                let delete_dir = parent_dir
                    .as_deref()
                    .filter(|p| worktree_removed && p.exists())
                    .or_else(|| root.exists().then_some(root.as_path()));
                if let Some(dir) = delete_dir {
                    let _ = run_git_cmd(
                        dir,
                        &["push", &remote, "--delete", &branch],
                        GIT_NETWORK_TIMEOUT,
                    );
                }
            }

            Ok(WorkspacePrActionResult {
                ok: true,
                message,
                url: None,
                logs: None,
                worktree_removed,
            })
        }
    }
}

fn git_summary(workspace: &std::path::Path) -> WorkspaceGitResult {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(workspace)
            .args(args)
            .output()
            .ok()?;
        output.status.success().then_some(output.stdout)
    };
    let branch = git(&["symbolic-ref", "--quiet", "--short", "HEAD"])
        .map(|s| String::from_utf8_lossy(&s).trim().to_owned());
    let head = git(&["log", "-1", "--format=%h%x00%s", "HEAD", "--"]);
    let (commit, subject) = head
        .as_ref()
        .and_then(|s| {
            let text = String::from_utf8_lossy(s);
            let (hash, title) = text.trim_end().split_once('\0')?;
            Some((hash.to_owned(), title.to_owned()))
        })
        .unzip();
    if branch.is_none() && commit.is_none() {
        return WorkspaceGitResult::default();
    }
    let base = commit
        .as_deref()
        .unwrap_or("4b825dc642cb6eb9a060e54bf8d69288fbee4904");
    let (added, removed) = changed_lines(workspace, base, git).unwrap_or_default();
    WorkspaceGitResult {
        branch,
        commit,
        subject,
        added,
        removed,
    }
}

fn changed_lines(
    workspace: &std::path::Path,
    base: &str,
    git: impl Fn(&[&str]) -> Option<Vec<u8>>,
) -> Option<(u64, u64)> {
    use std::io::Read;
    let numstat = git(&[
        "diff",
        "--relative",
        "--no-ext-diff",
        "--numstat",
        base,
        "--",
        ".",
    ])?;
    let (mut added, removed) = String::from_utf8_lossy(&numstat)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .fold((0, 0), |(a, d), (x, y): (u64, u64)| (a + x, d + y));
    let untracked = git(&["ls-files", "--others", "--exclude-standard", "-z"])?;
    for name in untracked.split(|byte| *byte == 0).filter(|n| !n.is_empty()) {
        let path = workspace.join(String::from_utf8_lossy(name).as_ref());
        if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            continue;
        }
        // Read in chunks: an untracked file may be large.
        let Ok(mut file) = std::fs::File::open(path) else {
            continue;
        };
        let mut buffer = vec![0u8; 64 * 1024];
        let mut last = b'\n';
        while let Ok(read @ 1..) = file.read(&mut buffer) {
            added += buffer[..read].iter().filter(|byte| **byte == b'\n').count() as u64;
            last = buffer[read - 1];
        }
        added += u64::from(last != b'\n');
    }
    Some((added, removed))
}

pub(super) fn workspace_diff(
    svc: &Service,
    params: WorkspaceDiffParams,
) -> std::result::Result<WorkspaceDiffResult, ErrorObjectOwned> {
    let ws = expand_path(&params.workspace);
    check_origin(svc, params.origin.as_ref(), Permission::Read, Some(&ws))?;
    let options = build_options(
        svc,
        params.origin.as_ref(),
        Some(ws),
        None,
        None,
        None,
        None,
    )?;
    let config =
        Config::load(options).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    inspect::workspace_diff(
        &config.workspace,
        params.scope,
        params.revision.as_deref(),
        params.path.as_deref(),
    )
    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

fn has_git_component(path: &Path) -> bool {
    path.components()
        .any(|c| c.as_os_str() == std::ffi::OsStr::new(".git"))
}

fn normalize_rel_display(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn parse_owner_file_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
    {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    let host_ok = parsed
        .host_str()
        .is_none_or(|h| h.eq_ignore_ascii_case("localhost"));
    if host_ok {
        let path = parsed.path();
        if path == "/~" {
            return Some("~".to_owned());
        }
        if let Some(rest) = path.strip_prefix("/~/") {
            let decoded = percent_decode_utf8(rest)?;
            return Some(format!("~/{decoded}"));
        }
    }
    let path = parsed.to_file_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

pub(super) fn resolve_workspace_file(
    root: &Path,
    raw: &str,
    allow_symlinks: bool,
    allow_external_abs: bool,
) -> std::result::Result<(PathBuf, String), ErrorObjectOwned> {
    use std::path::Component;
    if raw.is_empty() || raw.contains('\0') {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "file path is empty or invalid",
        ));
    }
    let normalized_file_url = if allow_external_abs {
        parse_owner_file_url(raw)
    } else {
        None
    };
    let effective_raw = normalized_file_url.as_deref().unwrap_or(raw);
    if effective_raw.is_empty() || effective_raw.contains('\0') {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "file path is empty or invalid",
        ));
    }
    let expanded_cow = if allow_external_abs
        && (effective_raw == "~"
            || effective_raw.starts_with("~/")
            || (cfg!(windows) && effective_raw.starts_with("~\\")))
    {
        shellexpand::tilde(effective_raw)
    } else {
        std::borrow::Cow::Borrowed(effective_raw)
    };
    let raw_path = Path::new(expanded_cow.as_ref());
    let rel = if raw_path.is_absolute() {
        if let Ok(rel) = raw_path.strip_prefix(root) {
            rel
        } else if allow_external_abs {
            let resolved = raw_path.canonicalize().map_err(|e| {
                let code = if e.kind() == std::io::ErrorKind::NotFound {
                    RpcErrorCode::NotFound
                } else {
                    RpcErrorCode::Failed
                };
                rpc_error(code, format!("cannot open {raw}: {e}"))
            })?;
            let canon_rel = if let Ok(stripped) = resolved.strip_prefix(root) {
                let rel_display = normalize_rel_display(stripped);
                if rel_display.is_empty() {
                    return Err(rpc_error(RpcErrorCode::Invalid, "file path is empty"));
                }
                rel_display
            } else {
                resolved.to_string_lossy().replace('\\', "/")
            };
            return Ok((resolved, canon_rel));
        } else {
            return Err(rpc_error(
                RpcErrorCode::Denied,
                "file path must be relative to workspace",
            ));
        }
    } else {
        raw_path
    };
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !allow_symlinks || !clean.pop() {
                    return Err(rpc_error(
                        RpcErrorCode::Denied,
                        "file path escapes workspace",
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(rpc_error(
                    RpcErrorCode::Denied,
                    "file path escapes workspace",
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(rpc_error(RpcErrorCode::Invalid, "file path is empty"));
    }
    let resolved = root.join(&clean).canonicalize().map_err(|e| {
        let code = if e.kind() == std::io::ErrorKind::NotFound {
            RpcErrorCode::NotFound
        } else {
            RpcErrorCode::Failed
        };
        rpc_error(code, format!("cannot open {raw}: {e}"))
    })?;
    if let Ok(stripped) = resolved.strip_prefix(root) {
        let display = normalize_rel_display(stripped);
        return Ok((resolved, display));
    }
    if !allow_symlinks {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            "file path escapes workspace",
        ));
    }
    Ok((resolved, normalize_rel_display(&clean)))
}

fn resolve_and_stat_workspace_file(
    svc: &Service,
    origin: Option<&Origin>,
    workspace: &str,
    path: &str,
) -> std::result::Result<(PathBuf, String, std::fs::Metadata), ErrorObjectOwned> {
    let ws = expand_path(workspace);
    check_origin(svc, origin, Permission::Read, Some(&ws))?;
    let root = ws
        .canonicalize()
        .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
    let is_owner = origin.is_none();
    let (resolved, canon_rel) = resolve_workspace_file(&root, path, is_owner, is_owner)?;
    // Stat before open so FIFOs/pipes without a writer cannot block the RPC worker.
    let pre_meta = std::fs::metadata(&resolved).map_err(|e| {
        let code = if e.kind() == std::io::ErrorKind::NotFound {
            RpcErrorCode::NotFound
        } else {
            RpcErrorCode::Failed
        };
        rpc_error(code, format!("cannot stat {canon_rel}: {e}"))
    })?;
    if !pre_meta.is_file() {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            format!("{canon_rel} is not a regular file"),
        ));
    }
    Ok((resolved, canon_rel, pre_meta))
}

fn open_regular_after_stat(
    resolved: &Path,
    canon_rel: &str,
) -> std::result::Result<(std::fs::File, std::fs::Metadata), ErrorObjectOwned> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let file = opts.open(resolved).map_err(|e| {
        let code = if e.kind() == std::io::ErrorKind::NotFound {
            RpcErrorCode::NotFound
        } else {
            RpcErrorCode::Failed
        };
        rpc_error(code, format!("cannot read {canon_rel}: {e}"))
    })?;
    let meta = file.metadata().map_err(|e| {
        rpc_error(
            RpcErrorCode::Failed,
            format!("cannot stat {canon_rel}: {e}"),
        )
    })?;
    if !meta.is_file() {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            format!("{canon_rel} is not a regular file"),
        ));
    }
    Ok((file, meta))
}

pub(super) fn document_preview(
    svc: &Service,
    params: super::types::DocumentPreviewParams,
) -> std::result::Result<super::types::DocumentPreviewResult, ErrorObjectOwned> {
    use super::types::DocumentPreviewResult;
    use base64::Engine;
    use praxis_documents::Preview;
    let (path, _, meta) = resolve_and_stat_workspace_file(
        svc,
        params.origin.as_ref(),
        &params.workspace,
        &params.path,
    )?;
    if meta.len() > 128 * 1024 * 1024 {
        return Err(rpc_error(RpcErrorCode::Limit, "document exceeds 128 MiB"));
    }
    let view = praxis_documents::preview(
        &path,
        params.page,
        params.sheet.as_deref(),
        params.column.unwrap_or_default(),
    )
    .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
    let result = match view {
        Preview::Pdf(pages, data) => DocumentPreviewResult {
            pages,
            png: Some(base64::engine::general_purpose::STANDARD.encode(data)),
            content: None,
        },
        Preview::Office(data) => DocumentPreviewResult {
            pages: data["pages"].as_u64().unwrap_or(1) as usize,
            png: None,
            content: Some(data),
        },
    };
    if serde_json::to_vec(&result).unwrap().len() > MAX_FILE_RPC_BYTES {
        return Err(rpc_error(
            RpcErrorCode::Limit,
            "preview exceeds RPC size limit",
        ));
    }
    Ok(result)
}

pub(super) fn workspace_file_read(
    svc: &Service,
    params: WorkspaceFileReadParams,
) -> std::result::Result<WorkspaceFileReadResult, ErrorObjectOwned> {
    use base64::Engine as _;
    use std::io::Read as _;

    let (resolved, canon_rel, pre_meta) = resolve_and_stat_workspace_file(
        svc,
        params.origin.as_ref(),
        &params.workspace,
        &params.path,
    )?;
    if pre_meta.len() > MAX_FILE_RPC_BYTES as u64 {
        return Err(rpc_error(
            RpcErrorCode::Limit,
            format!(
                "file {canon_rel} is {} bytes (limit {MAX_FILE_RPC_BYTES} bytes)",
                pre_meta.len()
            ),
        ));
    }
    if let Some(wanted) = params.if_revision.as_deref() {
        let hit = file_hash_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&resolved)
            .is_some_and(|entry| entry.matches(&pre_meta) && entry.sha256 == wanted);
        if hit {
            return Ok(WorkspaceFileReadResult {
                path: canon_rel,
                revision: wanted.to_owned(),
                bytes_base64: None,
                unchanged: true,
            });
        }
    }
    let (file, meta) = open_regular_after_stat(&resolved, &canon_rel)?;
    if meta.len() > MAX_FILE_RPC_BYTES as u64 {
        return Err(rpc_error(
            RpcErrorCode::Limit,
            format!(
                "file {canon_rel} is {} bytes (limit {MAX_FILE_RPC_BYTES} bytes)",
                meta.len()
            ),
        ));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_FILE_RPC_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            rpc_error(
                RpcErrorCode::Failed,
                format!("cannot read {canon_rel}: {e}"),
            )
        })?;
    if bytes.len() > MAX_FILE_RPC_BYTES {
        return Err(rpc_error(
            RpcErrorCode::Limit,
            format!("file {canon_rel} exceeds RPC limit ({MAX_FILE_RPC_BYTES} bytes)"),
        ));
    }
    let revision = crate::sha256_hex(&bytes);
    if meta.len() == bytes.len() as u64
        && let Some(entry) = FileHashEntry::from_meta(&meta, revision.clone())
        && entry.matches(&pre_meta)
    {
        let mut cache = file_hash_cache().lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= FILE_HASH_CACHE_CAP
            && !cache.contains_key(&resolved)
            && let Some(evict_key) = cache.keys().next().cloned()
        {
            cache.remove(&evict_key);
        }
        cache.insert(resolved, entry);
    }
    if params.if_revision.as_deref() == Some(revision.as_str()) {
        return Ok(WorkspaceFileReadResult {
            path: canon_rel,
            revision,
            bytes_base64: None,
            unchanged: true,
        });
    }
    Ok(WorkspaceFileReadResult {
        path: canon_rel,
        revision,
        bytes_base64: Some(base64::engine::general_purpose::STANDARD.encode(&bytes)),
        unchanged: false,
    })
}

pub(super) fn workspace_file_read_chunk(
    svc: &Service,
    params: WorkspaceFileReadChunkParams,
) -> std::result::Result<WorkspaceFileReadChunkResult, ErrorObjectOwned> {
    use base64::Engine as _;
    use std::io::{Read as _, Seek as _, SeekFrom};

    let requested = params.limit.unwrap_or(MAX_FILE_READ_CHUNK_BYTES as u64);
    if requested == 0 {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "workspace/fileReadChunk limit must be positive",
        ));
    }
    let max_bytes = requested.min(MAX_FILE_READ_CHUNK_BYTES as u64);
    let (resolved, canon_rel, _pre_meta) = resolve_and_stat_workspace_file(
        svc,
        params.origin.as_ref(),
        &params.workspace,
        &params.path,
    )?;
    let (mut file, meta) = open_regular_after_stat(&resolved, &canon_rel)?;
    let size = meta.len();
    let start = params.offset.min(size);
    file.seek(SeekFrom::Start(start)).map_err(|e| {
        rpc_error(
            RpcErrorCode::Failed,
            format!("cannot seek {canon_rel}: {e}"),
        )
    })?;
    let mut bytes = Vec::with_capacity((size - start).min(max_bytes) as usize);
    (&mut file)
        .take(max_bytes)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            rpc_error(
                RpcErrorCode::Failed,
                format!("cannot read {canon_rel}: {e}"),
            )
        })?;
    let next_offset = start + bytes.len() as u64;
    let eof = next_offset >= size || bytes.is_empty();
    Ok(WorkspaceFileReadChunkResult {
        path: canon_rel,
        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        size,
        next_offset,
        eof,
    })
}

const FILE_HASH_CACHE_CAP: usize = 256;

struct FileHashEntry {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
    sha256: String,
}

impl FileHashEntry {
    fn from_meta(meta: &std::fs::Metadata, sha256: String) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            #[cfg(unix)]
            ino: meta.ino(),
            #[cfg(unix)]
            dev: meta.dev(),
            #[cfg(unix)]
            ctime: meta.ctime(),
            #[cfg(unix)]
            ctime_nsec: meta.ctime_nsec(),
            sha256,
        })
    }

    fn matches(&self, meta: &std::fs::Metadata) -> bool {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        if self.len != meta.len() || meta.modified().ok() != Some(self.modified) {
            return false;
        }
        #[cfg(unix)]
        if self.ino != meta.ino()
            || self.dev != meta.dev()
            || self.ctime != meta.ctime()
            || self.ctime_nsec != meta.ctime_nsec()
        {
            return false;
        }
        true
    }
}

fn file_hash_cache() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, FileHashEntry>>
{
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, FileHashEntry>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn file_write_lock(target: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex, OnceLock},
    };
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        guard
            .entry(target.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

fn resolve_workspace_new_file(
    root: &Path,
    raw: &str,
) -> std::result::Result<(PathBuf, String), ErrorObjectOwned> {
    use std::path::Component;
    if raw.is_empty() || raw.contains('\0') {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "file path is empty or invalid",
        ));
    }
    let raw_path = Path::new(raw);
    let rel = if raw_path.is_absolute() {
        raw_path.strip_prefix(root).map_err(|_| {
            rpc_error(
                RpcErrorCode::Denied,
                "file path must be relative to workspace",
            )
        })?
    } else {
        raw_path
    };
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !clean.pop() {
                    return Err(rpc_error(
                        RpcErrorCode::Denied,
                        "file path escapes workspace",
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(rpc_error(
                    RpcErrorCode::Denied,
                    "file path escapes workspace",
                ));
            }
        }
    }
    if has_git_component(&clean) {
        return Err(rpc_error(RpcErrorCode::Denied, "cannot write inside .git"));
    }
    let file_name = clean
        .file_name()
        .ok_or_else(|| rpc_error(RpcErrorCode::Invalid, "file path has no file name"))?
        .to_owned();
    let parent = clean
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| root.to_path_buf(), |p| root.join(p));
    let parent_canon = parent.canonicalize().map_err(|e| {
        let code = if e.kind() == std::io::ErrorKind::NotFound {
            RpcErrorCode::NotFound
        } else {
            RpcErrorCode::Failed
        };
        rpc_error(
            code,
            format!("cannot access parent directory for {raw}: {e}"),
        )
    })?;
    let target = parent_canon.join(&file_name);
    let canon_rel = if let Ok(stripped) = target.strip_prefix(root) {
        if has_git_component(stripped) {
            return Err(rpc_error(RpcErrorCode::Denied, "cannot write inside .git"));
        }
        normalize_rel_display(stripped)
    } else {
        normalize_rel_display(&clean)
    };
    Ok((target, canon_rel))
}

pub(super) fn workspace_file_write(
    svc: &Service,
    params: WorkspaceFileWriteParams,
) -> std::result::Result<WorkspaceFileWriteResult, ErrorObjectOwned> {
    use base64::Engine as _;
    use std::io::{Read as _, Write as _};

    // Bridge/remote origins stay read-only in v1.
    reject_remote(params.origin.as_ref(), "workspace/fileWrite")?;
    let _ = svc;
    let max_b64 = MAX_FILE_RPC_BYTES.div_ceil(3) * 4 + 4;
    if params.bytes_base64.len() > max_b64 {
        return Err(rpc_error(
            RpcErrorCode::Limit,
            format!("encoded payload exceeds RPC limit ({MAX_FILE_RPC_BYTES} raw bytes)"),
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(params.bytes_base64.as_bytes())
        .map_err(|e| {
            rpc_error(
                RpcErrorCode::Invalid,
                format!("invalid base64 payload: {e}"),
            )
        })?;
    if bytes.len() > MAX_FILE_RPC_BYTES {
        return Err(rpc_error(
            RpcErrorCode::Limit,
            format!("file exceeds RPC limit ({MAX_FILE_RPC_BYTES} bytes)"),
        ));
    }

    let ws = expand_path(&params.workspace);
    let root = ws
        .canonicalize()
        .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
    let (target, canon_rel) = if params.expected_revision.is_some() {
        resolve_workspace_file(&root, &params.path, true, false)?
    } else {
        resolve_workspace_new_file(&root, &params.path)?
    };
    if has_git_component(Path::new(&canon_rel))
        || target.strip_prefix(&root).is_ok_and(has_git_component)
    {
        return Err(rpc_error(RpcErrorCode::Denied, "cannot write inside .git"));
    }
    let parent = target
        .parent()
        .ok_or_else(|| rpc_error(RpcErrorCode::Invalid, "target has no parent directory"))?;

    let lock = file_write_lock(&target);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let existing_perms = if let Some(expected) = params.expected_revision.as_deref() {
        let pre_meta = std::fs::metadata(&target).map_err(|e| {
            let code = if e.kind() == std::io::ErrorKind::NotFound {
                RpcErrorCode::NotFound
            } else {
                RpcErrorCode::Failed
            };
            rpc_error(code, format!("cannot stat {canon_rel}: {e}"))
        })?;
        if !pre_meta.is_file() {
            return Err(rpc_error(
                RpcErrorCode::Invalid,
                format!("{canon_rel} is not a regular file"),
            ));
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.custom_flags(libc::O_NONBLOCK);
        }
        let file = opts.open(&target).map_err(|e| {
            let code = if e.kind() == std::io::ErrorKind::NotFound {
                RpcErrorCode::NotFound
            } else {
                RpcErrorCode::Failed
            };
            rpc_error(code, format!("cannot open {canon_rel}: {e}"))
        })?;
        let meta = file.metadata().map_err(|e| {
            rpc_error(
                RpcErrorCode::Failed,
                format!("cannot stat {canon_rel}: {e}"),
            )
        })?;
        if !meta.is_file() {
            return Err(rpc_error(
                RpcErrorCode::Invalid,
                format!("{canon_rel} is not a regular file"),
            ));
        }
        if meta.len() > MAX_FILE_RPC_BYTES as u64 {
            return Err(rpc_error(
                RpcErrorCode::Limit,
                format!(
                    "file {canon_rel} is {} bytes (limit {MAX_FILE_RPC_BYTES} bytes)",
                    meta.len()
                ),
            ));
        }
        let mut current = Vec::with_capacity(meta.len() as usize);
        file.take(MAX_FILE_RPC_BYTES as u64 + 1)
            .read_to_end(&mut current)
            .map_err(|e| {
                rpc_error(
                    RpcErrorCode::Failed,
                    format!("cannot read {canon_rel}: {e}"),
                )
            })?;
        if current.len() > MAX_FILE_RPC_BYTES {
            return Err(rpc_error(
                RpcErrorCode::Limit,
                format!("file {canon_rel} exceeds RPC limit ({MAX_FILE_RPC_BYTES} bytes)"),
            ));
        }
        let current_rev = crate::sha256_hex(&current);
        if current_rev != expected {
            return Err(rpc_error(
                RpcErrorCode::Conflict,
                format!(
                    "file {canon_rel} changed on disk (expected {}, found {})",
                    &expected[..expected.len().min(8)],
                    &current_rev[..current_rev.len().min(8)]
                ),
            ));
        }
        Some(meta.permissions())
    } else {
        if std::fs::symlink_metadata(&target).is_ok() {
            return Err(rpc_error(
                RpcErrorCode::Conflict,
                format!("target {canon_rel} already exists"),
            ));
        }
        None
    };

    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| {
        rpc_error(
            RpcErrorCode::Failed,
            format!("cannot create temp file for {canon_rel}: {e}"),
        )
    })?;
    tmp.write_all(&bytes).map_err(|e| {
        rpc_error(
            RpcErrorCode::Failed,
            format!("cannot write {canon_rel}: {e}"),
        )
    })?;
    if let Some(perms) = existing_perms {
        tmp.as_file().set_permissions(perms).map_err(|e| {
            rpc_error(
                RpcErrorCode::Failed,
                format!("cannot preserve permissions on {canon_rel}: {e}"),
            )
        })?;
    }
    tmp.as_file().sync_all().map_err(|e| {
        rpc_error(
            RpcErrorCode::Failed,
            format!("cannot sync {canon_rel}: {e}"),
        )
    })?;
    if params.expected_revision.is_none() {
        tmp.persist_noclobber(&target).map_err(|err| {
            let code = if err.error.kind() == std::io::ErrorKind::AlreadyExists {
                RpcErrorCode::Conflict
            } else {
                RpcErrorCode::Failed
            };
            rpc_error(code, format!("cannot save {canon_rel}: {}", err.error))
        })?;
    } else {
        tmp.persist(&target).map_err(|err| {
            rpc_error(
                RpcErrorCode::Failed,
                format!("cannot replace {canon_rel}: {}", err.error),
            )
        })?;
    }
    Ok(WorkspaceFileWriteResult {
        path: canon_rel,
        revision: crate::sha256_hex(&bytes),
    })
}

pub(super) fn workspace_complete(
    svc: &Service,
    params: WorkspaceCompleteParams,
) -> std::result::Result<WorkspaceCompleteResult, ErrorObjectOwned> {
    let ws = expand_path(&params.workspace);
    check_origin(svc, params.origin.as_ref(), Permission::Read, Some(&ws))?;
    let root = ws
        .canonicalize()
        .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
    if params.recursive == Some(true) {
        let mut entries = list_workspace_files(&root);
        if !params.prefix.is_empty() {
            entries.retain(|path| path.starts_with(&params.prefix));
        }
        return Ok(WorkspaceCompleteResult { entries });
    }
    let (dir, prefix) = params
        .prefix
        .rsplit_once('/')
        .map_or(("", params.prefix.as_str()), |(dir, rest)| (dir, rest));
    let base = if params.prefix.starts_with('/') {
        if params.origin.is_some() {
            return Err(rpc_error(
                RpcErrorCode::Denied,
                "absolute completion paths are not allowed for remote origins",
            ));
        }
        if dir.is_empty() {
            PathBuf::from("/")
        } else {
            PathBuf::from(dir)
        }
    } else {
        root.join(if dir.is_empty() { "." } else { dir })
    };
    // A remote gets the same empty answer for a missing directory and for one
    // outside the workspace, so it cannot probe what exists there.
    if params.origin.is_some()
        && !base
            .canonicalize()
            .is_ok_and(|resolved| resolved.starts_with(&root))
    {
        return Ok(WorkspaceCompleteResult {
            entries: Vec::new(),
        });
    }
    let Ok(entries) = std::fs::read_dir(&base) else {
        return Ok(WorkspaceCompleteResult {
            entries: Vec::new(),
        });
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            name.starts_with(prefix)
                .then(|| if is_dir { format!("{name}/") } else { name })
        })
        .collect();
    names.sort();
    Ok(WorkspaceCompleteResult { entries: names })
}

fn list_workspace_files(root: &Path) -> Vec<String> {
    const LIMIT: usize = 4000;
    const SKIP_DIRS: &[&str] = &[
        ".git",
        "target",
        "node_modules",
        ".venv",
        "__pycache__",
        "dist",
        "build",
    ];
    let mut files = Vec::new();
    let git_out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "-c",
            "core.quotePath=false",
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output();
    if let Ok(out) = git_out
        && out.status.success()
    {
        for raw in out.stdout.split(|&byte| byte == 0) {
            if raw.is_empty() {
                continue;
            }
            let entry = String::from_utf8_lossy(raw);
            let normalized = if cfg!(windows) {
                entry.replace('\\', "/")
            } else {
                entry.into_owned()
            };
            files.push(normalized);
            if files.len() >= LIMIT {
                break;
            }
        }
    } else {
        let walker = walkdir::WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }
                if entry.file_type().is_dir() {
                    let name = entry.file_name().to_string_lossy();
                    return !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_ref());
                }
                true
            });
        for entry in walker.flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            if let Ok(rel) = entry.path().strip_prefix(root) {
                let s = rel.to_string_lossy().replace('\\', "/");
                if !s.is_empty() {
                    files.push(s);
                    if files.len() >= LIMIT {
                        break;
                    }
                }
            }
        }
    }
    files.sort();
    files.dedup();
    files
}

pub(super) fn config_defaults(
    svc: &Service,
    params: super::types::DefaultsParams,
) -> std::result::Result<super::types::WorkbenchDefaults, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "config/defaults")?;
    config::global_config_path(svc.settings.config.as_deref())
        .and_then(|path| config::workbench_defaults(&path))
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn config_set_default(
    svc: &Service,
    params: super::types::SetDefaultParams,
) -> std::result::Result<super::types::WorkbenchDefaults, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "config/setDefault")?;
    config::global_config_path(svc.settings.config.as_deref())
        .and_then(|path| {
            config::set_workbench_default(&path, &svc.state, params.change)?;
            config::workbench_defaults(&path)
        })
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn models_images(
    svc: &Service,
    params: super::types::DefaultsParams,
) -> std::result::Result<Vec<String>, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "models/images")?;
    config::global_config_path(svc.settings.config.as_deref())
        .and_then(|path| {
            config::ModelCatalog::load(&path.with_file_name("models.json"), &svc.state)
        })
        .and_then(|(catalog, _)| {
            tokio::runtime::Handle::current()
                .block_on(crate::provider::images::list_models(&catalog))
        })
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn config_show(
    svc: &Service,
    params: ConfigShowParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    let ws = params.workspace.as_deref().map(expand_path);
    check_config_query(svc, params.origin.as_ref(), ws.as_deref())?;
    let options = build_options(
        svc,
        params.origin.as_ref(),
        ws,
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    let env_override = (params.state_dir_cli.is_some() || params.env.is_some()).then(|| {
        let env = params.env.as_ref();
        crate::config::ConfigEnv {
            config: env.and_then(|e| e.config.clone()),
            state_dir: env.and_then(|e| e.state_dir.clone()),
            model: env.and_then(|e| e.model.clone()),
            base_url: env.and_then(|e| e.base_url.clone()),
            log: env.and_then(|e| e.log.clone()),
            rust_log: env.and_then(|e| e.rust_log.clone()),
            log_file: env.and_then(|e| e.log_file.clone()),
            log_file_level: env.and_then(|e| e.log_file_level.clone()),
            log_stderr: env.and_then(|e| e.log_stderr.clone()),
            log_stdout: env.and_then(|e| e.log_stdout.clone()),
            state_dir_cli: params.state_dir_cli,
        }
    });
    if params.origin.is_some() && env_override.is_some() {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            "a remote origin may not override env or state_dir_cli",
        ));
    }
    let sources = params.sources.unwrap_or(false);
    let publication = svc.config_publication();
    let view_key = config_view_key(&options, env_override.as_ref());
    let queried_path =
        crate::config::query_config_path(options.config.as_deref(), env_override.as_ref()).ok();
    let queried_is_published =
        queried_path.is_some() && publication.path.as_ref() == queried_path.as_ref();
    match Config::load_for_env(options, None, env_override.as_ref()) {
        Ok(config) => {
            let mut view = config.view();
            let same_file = publication.path.as_deref() == Some(config.config_path.as_path());
            if same_file {
                publication.apply_runtime(&mut view, crate::logging::active_config());
            }
            // The daemon validates some sections (bridges) that a plain config
            // load does not; a published snapshot that rejected this file keeps
            // the previous values and the response reports it as stale.
            let degraded = same_file && publication.error.is_some();
            let error = if same_file {
                publication.error.clone()
            } else {
                None
            };
            if !degraded {
                svc.remember_config_view(view_key, view.clone());
            }
            let (version, stale) = if degraded {
                (publication.version.clone(), true)
            } else {
                (view.version.clone(), false)
            };
            Ok(json!({
                "fields": view.fields_json(),
                "report": view.report(sources),
                "version": version,
                "error": error,
                "stale": stale,
            }))
        }
        Err(error) => {
            let message = error.to_string();
            let same_file = queried_is_published;
            // Only the daemon's own file answers with the published error;
            // another queried file reports the error of this query.
            let error = if same_file {
                publication.error.clone().unwrap_or(message)
            } else {
                message
            };
            let active_log = crate::logging::active_config();
            // A broken file answers with the last valid snapshot and the
            // error, so the settings display can still show what is in effect.
            let cached = svc.config_view(&view_key);
            let stale = cached.is_some() || same_file;
            let view = match cached {
                Some(mut view) => {
                    if same_file {
                        publication.apply_runtime(&mut view, active_log);
                        view.version = publication.version.clone();
                    }
                    view
                }
                None if same_file => crate::config::ConfigView {
                    fields: publication.fields(active_log),
                    version: publication.version.clone(),
                },
                None => crate::config::ConfigView {
                    fields: Vec::new(),
                    version: String::new(),
                },
            };
            Ok(json!({
                "fields": view.fields_json(),
                "report": view.report(sources),
                "version": view.version,
                "error": error,
                "stale": stale,
            }))
        }
    }
}

fn config_view_key(options: &Options, env_override: Option<&crate::config::ConfigEnv>) -> String {
    format!(
        "ws={:?};config={:?};state={:?};model={:?};effort={:?};base={:?};env={env_override:?}",
        options.workspace,
        options.config,
        options.state_dir,
        options.model,
        options.effort,
        options.base_url,
    )
}

pub(super) fn skills_list(
    svc: &Service,
    params: WorkspaceConfigParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    let ws = params.workspace.as_deref().map(expand_path);
    check_config_query(svc, params.origin.as_ref(), ws.as_deref())?;
    let options = build_options(
        svc,
        params.origin.as_ref(),
        ws,
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    let config =
        Config::load(options).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(inspect::skills_json(&config))
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct SkillFrontmatter {
    name: Option<String>,
    description: String,
    #[serde(rename = "disable-model-invocation")]
    disable_model_invocation: Option<bool>,
}

fn parse_skill_frontmatter(text: &str) -> Option<SkillFrontmatter> {
    let text = text.trim_start_matches('\u{feff}');
    let rest = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))
        .or_else(|| text.strip_prefix("---\r"));
    let Some(rest) = rest else {
        return Some(SkillFrontmatter::default());
    };
    let mut start = 0;
    let yaml = loop {
        let rel = rest[start..].find("---")?;
        let pos = start + rel;
        if pos == 0 || matches!(rest.as_bytes()[pos - 1], b'\n' | b'\r') {
            let tail = &rest[pos + 3..];
            if !tail.is_empty() && !tail.starts_with('\n') && !tail.starts_with('\r') {
                return None;
            }
            break &rest[..pos];
        }
        start = pos + 3;
    };
    if yaml.trim().is_empty() {
        return None;
    }
    let yaml = if yaml.contains('\r') {
        std::borrow::Cow::Owned(yaml.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        std::borrow::Cow::Borrowed(yaml)
    };
    serde_saphyr::from_str(&yaml).ok()
}

fn try_read_direct_skill(
    root: &Path,
    name: &str,
    follow_links: bool,
) -> Option<std::result::Result<SkillsReadResult, ErrorObjectOwned>> {
    let dir = root.join(name);
    if !follow_links {
        let dir_meta = std::fs::symlink_metadata(&dir).ok()?;
        if !dir_meta.is_dir() || dir_meta.file_type().is_symlink() {
            return None;
        }
    }
    let skill_file = dir.join("SKILL.md");
    let file_meta = std::fs::symlink_metadata(&skill_file).ok()?;
    if !file_meta.is_file() && !(follow_links && file_meta.file_type().is_symlink()) {
        return None;
    }
    if follow_links && !skill_file.is_file() {
        return None;
    }
    let content = match std::fs::read_to_string(&skill_file) {
        Ok(content) => content,
        Err(err) => {
            return Some(Err(rpc_error(
                RpcErrorCode::Failed,
                format!("{}: {err}", skill_file.display()),
            )));
        }
    };
    let meta = parse_skill_frontmatter(&content)?;
    let effective_name = meta
        .name
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| name.to_owned());
    if effective_name != name {
        return None;
    }
    if meta.disable_model_invocation.unwrap_or(false) {
        return Some(Err(rpc_error(
            RpcErrorCode::NotFound,
            format!("unknown skill {name:?}"),
        )));
    }
    Some(Ok(SkillsReadResult {
        name: effective_name,
        description: meta.description,
        source: skill_file.display().to_string(),
        content,
    }))
}

pub(super) fn skills_read(
    svc: &Service,
    params: SkillsReadParams,
) -> std::result::Result<SkillsReadResult, ErrorObjectOwned> {
    let name = params.name.trim();
    if name.is_empty() {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "skill name must not be empty",
        ));
    }
    let ws = params.workspace.as_deref().map(expand_path);
    check_config_query(svc, params.origin.as_ref(), ws.as_deref())?;
    let options = build_options(
        svc,
        params.origin.as_ref(),
        ws,
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    let trust = ProjectTrust::from_options(&options)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let config_path = config::global_config_path(options.config.as_deref())
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;

    let safe_dir =
        !name.starts_with('.') && name != "node_modules" && !name.contains(['/', '\\', '\0']);
    if safe_dir {
        if trust.status.is_trusted()
            && let Some(res) = try_read_direct_skill(&trust.root.join(".agents/skills"), name, true)
        {
            return res;
        }
        if let Some(config_dir) = config_path.parent()
            && let Some(res) = try_read_direct_skill(&config_dir.join("skills"), name, true)
        {
            return res;
        }
        if let Some(home) = std::env::var_os("HOME")
            && let Some(res) =
                try_read_direct_skill(&PathBuf::from(home).join(".agents/skills"), name, true)
        {
            return res;
        }
    }

    if let Some(text) = crate::read_builtin_skill(name) {
        let description = parse_skill_frontmatter(text)
            .map(|meta| meta.description)
            .unwrap_or_default();
        return Ok(SkillsReadResult {
            name: name.to_owned(),
            description,
            source: format!("builtin:{name}"),
            content: text.to_owned(),
        });
    }

    let config = Config::load_with_trust(options, None, trust)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let report = inspect::skills_json(&config);
    if let Some(entry) = report["skills"]
        .as_array()
        .and_then(|list| list.iter().find(|s| s["name"].as_str() == Some(name)))
    {
        if entry["model_invocation"].as_bool() == Some(false) {
            return Err(rpc_error(
                RpcErrorCode::NotFound,
                format!("unknown skill {name:?}"),
            ));
        }
        let scope = entry["scope"].as_str().unwrap_or("builtin");
        let path_str = entry["path"].as_str().unwrap_or("");
        let description = entry["description"].as_str().unwrap_or("").to_owned();
        let content = if scope == "builtin" || path_str.starts_with("builtin:") {
            crate::read_builtin_skill(name)
                .ok_or_else(|| {
                    rpc_error(RpcErrorCode::NotFound, format!("unknown skill {name:?}"))
                })?
                .to_owned()
        } else {
            std::fs::read_to_string(path_str)
                .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("{path_str}: {e}")))?
        };
        let source = if path_str.is_empty() {
            scope.to_owned()
        } else {
            path_str.to_owned()
        };
        return Ok(SkillsReadResult {
            name: name.to_owned(),
            description,
            source,
            content,
        });
    }
    Err(rpc_error(
        RpcErrorCode::NotFound,
        format!("unknown skill {name:?}"),
    ))
}

pub(super) fn mcp_list(
    svc: &Service,
    params: WorkspaceConfigParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    let ws = params.workspace.as_deref().map(expand_path);
    check_config_query(svc, params.origin.as_ref(), ws.as_deref())?;
    let mut options = build_options(
        svc,
        params.origin.as_ref(),
        ws,
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    options.config = options.config.or_else(|| svc.settings.config.clone());
    let config =
        Config::load(options).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(inspect::mcp_json(&config))
}

pub(super) fn doctor_run(
    svc: &Service,
    params: DoctorRunParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    let ws = params.workspace.as_deref().map(expand_path);
    check_config_query(svc, params.origin.as_ref(), ws.as_deref())?;
    let options = build_options(
        svc,
        params.origin.as_ref(),
        ws,
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    let report = match params.session_id.as_deref() {
        Some(session) => {
            let config = Config::load(options)
                .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
            diagnostics::report(&config, Some(session))
        }
        None => diagnostics::run(options),
    };
    Ok(report.json())
}

pub(super) fn auth_status(
    svc: &Service,
    params: AuthStatusParams,
) -> std::result::Result<AuthStatusResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let options = build_options(
        svc,
        params.origin.as_ref(),
        None,
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    let config =
        Config::load(options).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let providers = config.auth_providers();
    let statuses = AuthStore::new(&config.config_path)
        .statuses(&providers)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let providers = providers
        .into_iter()
        .zip(statuses)
        .map(|(provider, status)| {
            let accounts = status
                .accounts
                .into_iter()
                .map(|entry| AuthAccountStatus {
                    name: entry.name,
                    active: entry.active,
                    account_id: entry.account_id,
                })
                .collect();
            AuthProviderStatus {
                id: provider.id,
                label: provider.label,
                logged_in: status.logged_in,
                account_id: status.account_id,
                accounts,
            }
        })
        .collect();
    Ok(AuthStatusResult {
        providers,
        quotas: crate::provider::quota::all(),
    })
}

pub(super) fn auth_use(
    svc: &Service,
    params: AuthUseParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "auth/use")?;
    let provider = params.provider.trim();
    if provider.is_empty() {
        return Err(rpc_error(RpcErrorCode::Invalid, "provider is required"));
    }
    let account = params
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let options = build_options(
        svc,
        params.origin.as_ref(),
        None,
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    let config =
        Config::load(options).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    AuthStore::new(&config.config_path)
        .set_active(provider, account)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(EmptyResult {})
}

pub(super) fn auth_logout(
    svc: &Service,
    params: AuthLogoutParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "auth/logout")?;
    let provider = params.provider.trim();
    if provider.is_empty() {
        return Err(rpc_error(RpcErrorCode::Invalid, "provider is required"));
    }
    let account = params
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let options = build_options(
        svc,
        params.origin.as_ref(),
        None,
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    let config =
        Config::load(options).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    AuthStore::new(&config.config_path)
        .logout(provider, account)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(EmptyResult {})
}

pub(super) fn mark_read(
    svc: &Service,
    params: super::types::MarkReadParams,
) -> std::result::Result<super::types::UnreadStatus, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "session/markRead")?;
    let (first_unread_seq, unread_count) =
        history::mark_read(&svc.state, &params.session_id, params.through_seq)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(super::types::UnreadStatus {
        first_unread_seq,
        unread_count,
    })
}

pub(super) fn session_resolve(
    svc: &Service,
    params: SessionResolveParams,
) -> std::result::Result<SessionResolveResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let id = history::resolve_session(&svc.state, &params.reference)
        .map_err(|e| rpc_error(RpcErrorCode::NotFound, e.to_string()))?;
    if params.origin.is_some() {
        authorize_session(svc, params.origin.as_ref(), Permission::Read, &id, None)?;
    }
    Ok(SessionResolveResult { session_id: id })
}

pub(super) fn session_name(
    svc: &Service,
    params: SessionNameParams,
) -> std::result::Result<SessionNameResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        &params.session_id,
        None,
    )?;
    history::rename_session(&svc.state, &params.session_id, &params.name)
        .map_err(|e| map_op_err(OpError::classify(e)))?;
    Ok(SessionNameResult { name: params.name })
}

pub(super) fn session_archive(
    svc: &Service,
    params: SessionArchiveParams,
) -> std::result::Result<SessionArchiveResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        &params.session_id,
        None,
    )?;
    let archived_at =
        history::set_session_archived(&svc.state, &params.session_id, params.archived)
            .map_err(|e| map_op_err(OpError::classify(e)))?;
    Ok(SessionArchiveResult {
        archived: params.archived,
        archived_at,
    })
}

/// Remove a session that never got a user message, such as one an editor
/// opened over ACP and closed unused.
pub(super) fn session_discard(
    svc: &Service,
    params: SessionIdParams,
) -> std::result::Result<SessionDiscardResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        &params.session_id,
        params.workspace.as_deref(),
    )?;
    let discarded = daemon::discard_unused(svc, &params.session_id)
        .map_err(|e| map_op_err(OpError::classify(e)))?;
    if discarded && is_safe_upload_segment(&params.session_id) {
        let _ = std::fs::remove_dir_all(
            std::env::temp_dir()
                .join("praxis-uploads")
                .join(&params.session_id),
        );
    }
    Ok(SessionDiscardResult { discarded })
}

pub(super) fn session_watches(
    svc: &Service,
    params: SessionWatchesParams,
) -> std::result::Result<SessionWatchesResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        None,
    )?;
    let watches = history::list_watches(&svc.state, &params.session_id)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
        .into_iter()
        .map(|row| SessionWatchInfo {
            id: row.id,
            target: row.target,
            on_kinds: row.on_kinds,
            wake: row.wake,
            once: row.once,
            source_id: row.source_id,
            prompt: row.prompt,
            scoped: row.scoped,
            inject: row.inject,
        })
        .collect();
    Ok(SessionWatchesResult { watches })
}

pub(super) fn session_unwatch(
    svc: &Service,
    params: SessionUnwatchParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    if params.origin.is_some() {
        authorize_session(
            svc,
            params.origin.as_ref(),
            Permission::Control,
            &params.session_id,
            None,
        )?;
    }
    match (params.watch.as_deref(), params.target.as_deref()) {
        (Some(watch), _) => history::delete_watch(&svc.state, &params.session_id, watch)
            .map_err(|e| map_op_err(OpError::classify(e)))?,
        (None, Some(target)) => {
            daemon::session_unwatch_target_op(svc, &params.session_id, target)
                .map_err(map_op_err)?;
        }
        (None, None) => {
            return Err(ErrorObjectOwned::owned(
                ErrorCode::InvalidParams.code(),
                "session/unwatch needs watch or target",
                None::<()>,
            ));
        }
    }
    Ok(EmptyResult {})
}

pub(super) fn session_worktree(
    svc: &Service,
    params: SessionIdParams,
) -> std::result::Result<Value, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        None,
    )?;
    crate::worktree::details(&svc.state, &params.session_id)
        .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))
}

pub(super) fn session_worktree_remove(
    svc: &Service,
    params: SessionWorktreeRemoveParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        &params.session_id,
        None,
    )?;
    daemon::worktree_remove_op(svc, &params.session_id, params.force.unwrap_or(false))
        .map_err(map_op_err)?;
    Ok(EmptyResult {})
}

pub(super) fn agent_spawn(
    svc: &Service,
    params: AgentSpawnParams,
) -> std::result::Result<AgentSpawnResult, ErrorObjectOwned> {
    let session_id = daemon::agent_spawn_op(svc, params).map_err(map_op_err)?;
    Ok(AgentSpawnResult { session_id })
}

pub(super) fn agents_profiles(
    svc: &Service,
    params: AgentsProfilesParams,
) -> std::result::Result<AgentsProfilesResult, ErrorObjectOwned> {
    let ws = params.workspace.as_deref().map(expand_path);
    check_config_query(svc, params.origin.as_ref(), ws.as_deref())?;
    let opts = build_options(
        svc,
        params.origin.as_ref(),
        ws,
        params.config.as_deref(),
        None,
        None,
        None,
    )?;
    let agents = config::Agents::load(opts.config.as_deref())
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(AgentsProfilesResult {
        profiles: agents.acp_profile_infos(),
    })
}

/// A remote group call acts as a session: it must name one, and that
/// session's project must be admitted with the needed permission.
fn group_caller(
    svc: &Service,
    origin: Option<&Origin>,
    caller: &str,
    mutate: bool,
) -> std::result::Result<(), ErrorObjectOwned> {
    let needed = if mutate {
        Permission::Control
    } else {
        Permission::Read
    };
    check_origin(svc, origin, needed, None)?;
    if origin.is_none() {
        return Ok(());
    }
    if caller.is_empty() {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            "a remote group call needs a calling session",
        ));
    }
    let ws = session_workspace(svc, caller, None)?;
    check_origin(svc, origin, needed, Some(&ws))
}

fn error_code(err: &ErrorObjectOwned) -> Option<RpcErrorCode> {
    err.data()
        .and_then(|raw| serde_json::from_str::<RpcErrorData>(raw.get()).ok())
        .map(|data| data.code)
}

/// A remote may use a group only when every member's project is admitted.
/// A group with no members has nothing to hide.
fn group_members_admitted(
    svc: &Service,
    origin: Option<&Origin>,
    needed: Permission,
    name: &str,
) -> std::result::Result<(), ErrorObjectOwned> {
    let Some(origin) = origin else {
        return Ok(());
    };
    let members = history::group_members(&svc.state, name)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    for member in members {
        let ws = session_workspace(svc, &member.id, None)?;
        check_origin(svc, Some(origin), needed, Some(&ws))?;
    }
    Ok(())
}

fn group_visible(
    svc: &Service,
    origin: Option<&Origin>,
    name: &str,
) -> std::result::Result<bool, ErrorObjectOwned> {
    match group_members_admitted(svc, origin, Permission::Read, name) {
        Ok(()) => Ok(true),
        Err(err) if error_code(&err) == Some(RpcErrorCode::Denied) => Ok(false),
        Err(err) => Err(err),
    }
}

pub(super) fn group_list(
    svc: &Service,
    params: GroupListParams,
) -> std::result::Result<GroupListResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let mut groups = Vec::new();
    for group in daemon::group_list_op(svc).map_err(map_op_err)? {
        if !group_visible(svc, params.origin.as_ref(), &group.name)? {
            continue;
        }
        groups.push(super::types::GroupInfo {
            name: group.name,
            creator: group.creator,
            members: group.members as usize,
        });
    }
    Ok(GroupListResult { groups })
}

pub(super) fn group_get(
    svc: &Service,
    params: GroupNameParams,
) -> std::result::Result<GroupGetResult, ErrorObjectOwned> {
    group_caller(svc, params.origin.as_ref(), &params.session_id, true)?;
    if history::group_creator(&svc.state, &params.name)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
        .is_some()
    {
        group_members_admitted(
            svc,
            params.origin.as_ref(),
            Permission::Control,
            &params.name,
        )?;
    }
    let (name, creator) =
        daemon::group_get_op(svc, &params.session_id, &params.name).map_err(map_op_err)?;
    Ok(GroupGetResult { name, creator })
}

pub(super) fn group_add(
    svc: &Service,
    params: GroupAddParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    group_caller(svc, params.origin.as_ref(), &params.session_id, true)?;
    group_members_admitted(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        &params.name,
    )?;
    if let Some(origin) = params.origin.as_ref() {
        let ws = session_workspace(svc, &params.session, None)?;
        check_origin(svc, Some(origin), Permission::Control, Some(&ws))?;
    }
    daemon::group_add_op(svc, &params.session_id, &params.name, &params.session)
        .map_err(map_op_err)?;
    Ok(EmptyResult {})
}

pub(super) fn group_members(
    svc: &Service,
    params: GroupNameParams,
) -> std::result::Result<GroupMembersResult, ErrorObjectOwned> {
    group_caller(svc, params.origin.as_ref(), &params.session_id, false)?;
    group_members_admitted(svc, params.origin.as_ref(), Permission::Read, &params.name)?;
    let members =
        daemon::group_members_op(svc, &params.session_id, &params.name).map_err(map_op_err)?;
    Ok(GroupMembersResult { members })
}

pub(super) fn group_send(
    svc: &Service,
    params: GroupSendParams,
) -> std::result::Result<GroupSendResult, ErrorObjectOwned> {
    group_caller(svc, params.origin.as_ref(), &params.session_id, true)?;
    group_members_admitted(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        &params.name,
    )?;
    let sent = daemon::group_send_op(
        svc,
        &params.session_id,
        &params.name,
        &params.to,
        &params.text,
        &params.how,
        params.notify,
        origin_json(params.origin.as_ref()),
    )
    .map_err(map_op_err)?
    .into_iter()
    .map(|item| GroupSent {
        session_id: item.session_id,
        seq: item.seq,
        duplicate: item.duplicate.then_some(true),
    })
    .collect();
    Ok(GroupSendResult { sent })
}

pub(super) fn prepare_group_wait(
    svc: &Service,
    origin: Option<&Origin>,
    caller: &str,
    name: &str,
) -> std::result::Result<(), ErrorObjectOwned> {
    group_caller(svc, origin, caller, false)?;
    group_members_admitted(svc, origin, Permission::Read, name)
}

pub(super) fn group_cancel(
    svc: &Service,
    params: GroupNameParams,
) -> std::result::Result<GroupCancelResult, ErrorObjectOwned> {
    group_caller(svc, params.origin.as_ref(), &params.session_id, true)?;
    group_members_admitted(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        &params.name,
    )?;
    let cancelled =
        daemon::group_cancel_op(svc, &params.session_id, &params.name).map_err(map_op_err)?;
    Ok(GroupCancelResult { cancelled })
}

pub(super) fn agent_list(
    svc: &Service,
    params: AgentCallerParams,
) -> std::result::Result<AgentListResult, ErrorObjectOwned> {
    let agents = daemon::agent_list_op(svc, &params.session_id).map_err(map_op_err)?;
    Ok(AgentListResult { agents })
}

pub(super) fn agent_status(
    svc: &Service,
    params: AgentTargetParams,
) -> std::result::Result<AgentStatusResult, ErrorObjectOwned> {
    let agent =
        daemon::agent_status_op(svc, &params.session_id, &params.target).map_err(map_op_err)?;
    Ok(AgentStatusResult { agent })
}

pub(super) fn inbox_delivery(
    svc: &Service,
    params: InboxDismissParams,
) -> std::result::Result<AgentSendResult, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        params.workspace.as_deref(),
    )?;
    daemon::delivery_op(svc, &params.session_id, params.seq, None).map_err(map_op_err)
}

pub(super) fn cancel_delivery(
    svc: &Service,
    params: super::types::CancelDeliveryParams,
) -> std::result::Result<AgentSendResult, ErrorObjectOwned> {
    let id =
        daemon::caller_target_op(svc, &params.session_id, &params.target).map_err(map_op_err)?;
    daemon::delivery_op(svc, &id, params.seq, Some(&params.session_id)).map_err(map_op_err)
}

fn to_send_result(
    svc: &Service,
    target: &str,
    posted: daemon::Posted,
) -> std::result::Result<AgentSendResult, ErrorObjectOwned> {
    let mut result = daemon::delivery_op(svc, target, posted.seq, None).map_err(map_op_err)?;
    result.duplicate = posted.duplicate;
    Ok(result)
}

pub(super) fn agent_reuse(
    svc: &Service,
    params: super::types::AgentReuseParams,
) -> std::result::Result<AgentSpawnResult, ErrorObjectOwned> {
    let session_id = daemon::agent_reuse_op(svc, params).map_err(map_op_err)?;
    Ok(AgentSpawnResult { session_id })
}

pub(super) fn agent_send(
    svc: &Service,
    params: AgentSendParams,
) -> std::result::Result<AgentSendResult, ErrorObjectOwned> {
    let (target, posted) = daemon::agent_send_op(
        svc,
        &params.session_id,
        &params.target,
        &params.text,
        &params.how,
        params.notify,
        params.turn_id.as_deref(),
    )
    .map_err(map_op_err)?;
    to_send_result(svc, &target, posted)
}

pub(super) fn agent_cancel(
    svc: &Service,
    params: super::types::AgentCancelParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    daemon::agent_cancel_op(
        svc,
        &params.session_id,
        &params.target,
        params.turn_id.as_deref(),
    )
    .map_err(map_op_err)?;
    Ok(EmptyResult {})
}

pub(super) fn session_peers(
    svc: &Service,
    params: AgentCallerParams,
) -> std::result::Result<SessionPeersResult, ErrorObjectOwned> {
    let sessions = daemon::session_peers_op(svc, &params.session_id).map_err(map_op_err)?;
    Ok(SessionPeersResult { sessions })
}

pub(super) fn session_peer_status(
    svc: &Service,
    params: AgentTargetParams,
) -> std::result::Result<SessionPeerStatusResult, ErrorObjectOwned> {
    let mut session = daemon::session_peer_status_op(svc, &params.session_id, &params.target)
        .map_err(map_op_err)?;
    if let Some(id) = session["session_id"].as_str()
        && let Some(progress) = daemon::active_progress(svc, id)
        && session["turn_id"] == progress.turn_id
    {
        session["progress"] = serde_json::json!(progress);
    }
    Ok(SessionPeerStatusResult { session })
}

pub(super) fn session_peer_history(
    svc: &Service,
    params: crate::rpc::types::PeerHistoryParams,
) -> std::result::Result<Vec<serde_json::Value>, ErrorObjectOwned> {
    if params.origin.is_some() {
        if !params.calls || params.full || params.diff.is_some() || params.view.is_some() {
            return Err(rpc_error(
                RpcErrorCode::Denied,
                "remote peer history requires call previews",
            ));
        }
        authorize_session(
            svc,
            params.origin.as_ref(),
            Permission::Read,
            &params.session_id,
            None,
        )?;
    }
    let id =
        daemon::caller_target_op(svc, &params.session_id, &params.target).map_err(map_op_err)?;
    if params.origin.is_some() {
        authorize_session(svc, params.origin.as_ref(), Permission::Read, &id, None)?;
    }
    if let Some(range) = params.diff {
        return crate::undo::peer_diff(&svc.state, &id, &range)
            .map(|v| vec![v])
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()));
    }
    if params.view.as_deref() == Some("worktree") {
        return crate::worktree::details(&svc.state, &id)
            .map(|v| vec![v])
            .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()));
    }
    if let Some(view) = params.view {
        return crate::history::open_state(&svc.state)
            .and_then(|db| {
                crate::history::recap::read(&db, &id, &view, params.before, params.limit)
            })
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()));
    }
    let rows = crate::runtime::peer_history(
        &svc.state,
        &id,
        params.after,
        params.before,
        params.limit,
        params.calls,
        params.failed,
        params.turn_id.as_deref(),
        params.full,
    )
    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    for row in &rows {
        if row["kind"] == "turn_finished"
            && let Some(turn) = row["turn_id"].as_str()
        {
            daemon::read_result(svc, &params.session_id, &id, turn);
        }
    }
    Ok(rows)
}

pub(super) fn session_call_output(
    svc: &Service,
    params: crate::rpc::types::CallOutputParams,
) -> std::result::Result<super::types::OutputPage, ErrorObjectOwned> {
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        None,
    )?;
    crate::runtime::call_output(&svc.state, params)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn session_question_reply(
    svc: &Service,
    params: SessionQuestionReplyParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    daemon::question_reply_op(svc, &params.session_id, &params.question_id, &params.text)
        .map_err(map_op_err)?;
    Ok(EmptyResult {})
}

pub(super) fn session_send(
    svc: &Service,
    params: AgentSendParams,
) -> std::result::Result<AgentSendResult, ErrorObjectOwned> {
    let (target, posted) = daemon::session_send_op(
        svc,
        &params.session_id,
        &params.target,
        &params.text,
        &params.how,
        params.notify,
        None,
        params.turn_id.as_deref(),
    )
    .map_err(map_op_err)?;
    to_send_result(svc, &target, posted)
}

pub(super) fn session_peer_cancel(
    svc: &Service,
    params: super::types::AgentCancelParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    daemon::session_peer_cancel_op(
        svc,
        &params.session_id,
        &params.target,
        params.turn_id.as_deref(),
    )
    .map_err(map_op_err)?;
    Ok(EmptyResult {})
}

pub(super) fn session_peer_control(
    svc: &Service,
    params: SessionPeerControlParams,
) -> std::result::Result<ControlApplyResult, ErrorObjectOwned> {
    let report =
        daemon::session_peer_control_op(svc, &params.session_id, &params.target, params.control)
            .map_err(map_op_err)?;
    Ok(ControlApplyResult { report })
}

pub(super) fn session_watch(
    svc: &Service,
    params: SessionWatchParams,
) -> std::result::Result<SessionWatchResult, ErrorObjectOwned> {
    let watch_id = daemon::session_watch_op(svc, &params).map_err(map_op_err)?;
    Ok(SessionWatchResult { watch_id })
}

fn reject_remote_caller(
    origin: Option<&Origin>,
    caller: Option<&str>,
) -> std::result::Result<(), ErrorObjectOwned> {
    praxis_policy::remote::reject_remote_caller(origin, caller)
        .map_err(|message| rpc_error(RpcErrorCode::Denied, message))
}

fn schedule_info(row: history::ScheduleRow) -> ScheduleInfo {
    ScheduleInfo {
        id: row.id,
        session_id: row.session_id,
        prompt: row.prompt,
        kind: row.kind,
        spec: row.spec,
        next_at: row.next_at,
        version: row.version,
        purpose: row.purpose,
        created_by: row.created_by,
        created_at: row.created_at,
        duplicate: None,
    }
}

pub(super) fn schedule_add(
    svc: &Service,
    params: ScheduleAddParams,
    _surface: Option<ClientSurfaceInfo>,
    principal: &praxis_policy::identity::Principal,
) -> std::result::Result<ScheduleInfo, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Control, None)?;
    let caller = params.caller.as_deref().unwrap_or("");
    let target = daemon::caller_target_op(svc, caller, &params.session_id).map_err(map_op_err)?;
    if !caller.is_empty() && target != caller {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            format!("session {caller} cannot start a job on session {target}"),
        ));
    }
    if params.origin.is_some() {
        let ws = session_workspace(svc, &target, None)?;
        check_origin(svc, params.origin.as_ref(), Permission::Control, Some(&ws))?;
    }
    let (claim, cached) = claim_id(svc, principal, params.client_msg_id.as_deref())?;
    if let Some(cached) = cached {
        return decode_cached(cached);
    }
    let row = daemon::schedule_add_op(
        svc,
        caller,
        &target,
        &params.prompt,
        params.kind,
        &params.spec,
    )
    .map_err(map_op_err)?;
    let info = schedule_info(row);
    daemon::answered(claim, &serde_json::to_value(&info).unwrap_or(Value::Null))
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(info)
}

pub(super) fn schedule_update(
    svc: &Service,
    params: ScheduleUpdateParams,
    _surface: Option<ClientSurfaceInfo>,
    principal: &praxis_policy::identity::Principal,
) -> std::result::Result<ScheduleInfo, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Control, None)?;
    let caller = params.caller.as_deref().unwrap_or("");
    if let Some(origin) = params.origin.as_ref()
        && let Some(row) = history::get_schedule(&svc.state, &params.id)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
    {
        let ws = session_workspace(svc, &row.session_id, None)?;
        check_origin(svc, Some(origin), Permission::Control, Some(&ws))?;
    }
    let (claim, cached) = claim_id(svc, principal, params.client_msg_id.as_deref())?;
    if let Some(cached) = cached {
        return decode_cached(cached);
    }
    let row = daemon::schedule_update_op(
        svc,
        caller,
        &params.id,
        params.version,
        params.prompt.as_deref(),
        params.kind,
        params.spec.as_deref(),
    )
    .map_err(map_op_err)?;
    let info = schedule_info(row);
    daemon::answered(claim, &serde_json::to_value(&info).unwrap_or(Value::Null))
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(info)
}

pub(super) fn schedule_runs(
    svc: &Service,
    params: ScheduleRunsParams,
) -> std::result::Result<ScheduleRunsResult, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    if let Some(origin) = params.origin.as_ref() {
        let id = params
            .session_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                rpc_error(RpcErrorCode::Invalid, "select a session for schedule runs")
            })?;
        authorize_session(svc, Some(origin), Permission::Read, id, None)?;
    }
    history::schedule_runs(&svc.state, &params)
        .map_err(|e| map_op_err(daemon::OpError::classify(e)))
}

pub(super) fn schedule_list(
    svc: &Service,
    params: ScheduleListParams,
) -> std::result::Result<ScheduleListResult, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let caller = params.caller.as_deref().unwrap_or("");
    let session_filter = params
        .session_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|raw| daemon::caller_target_op(svc, caller, raw))
        .transpose()
        .map_err(map_op_err)?;
    if let (Some(origin), Some(target)) = (params.origin.as_ref(), session_filter.as_deref()) {
        let ws = session_workspace(svc, target, None)?;
        check_origin(svc, Some(origin), Permission::Read, Some(&ws))?;
    }
    let mut rows = daemon::schedule_list_op(
        svc,
        caller,
        session_filter.as_deref(),
        params.include_system.unwrap_or(false),
    )
    .map_err(map_op_err)?;
    if let Some(origin) = params.origin.as_ref()
        && session_filter.is_none()
    {
        check_origin(svc, Some(origin), Permission::Read, None)?;
        let admitted = daemon::admitted(svc);
        rows.retain(|row| {
            history::project(&svc.state, &row.session_id)
                .ok()
                .flatten()
                .is_some_and(|proj| admitted.iter().any(|allowed| allowed == &proj))
        });
    }
    Ok(ScheduleListResult {
        schedules: rows.into_iter().map(schedule_info).collect(),
    })
}

pub(super) fn schedule_remove(
    svc: &Service,
    params: ScheduleRemoveParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Control, None)?;
    if let Some(origin) = params.origin.as_ref()
        && let Some(row) = history::get_schedule(&svc.state, &params.id)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
    {
        let ws = session_workspace(svc, &row.session_id, None)?;
        check_origin(svc, Some(origin), Permission::Control, Some(&ws))?;
    }
    daemon::schedule_remove_op(
        svc,
        params.caller.as_deref().unwrap_or(""),
        &params.id,
        params.version,
    )
    .map_err(map_op_err)?;
    Ok(EmptyResult {})
}

pub(super) fn schedule_cancel_wait(
    svc: &Service,
    params: ScheduleCancelWaitParams,
) -> std::result::Result<ScheduleCancelWaitResult, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Control, None)?;
    let caller = params.caller.as_deref().unwrap_or("");
    if let Some(origin) = params.origin.as_ref() {
        let ws = session_workspace(svc, &params.session_id, None)?;
        check_origin(svc, Some(origin), Permission::Control, Some(&ws))?;
    }
    let removed =
        daemon::schedule_cancel_wait_op(svc, caller, &params.session_id).map_err(map_op_err)?;
    Ok(ScheduleCancelWaitResult {
        cancelled: removed.is_some(),
        schedule_id: removed,
    })
}

fn job_info(row: history::JobRow) -> JobInfo {
    let running = matches!(row.state.as_str(), "starting" | "running");
    JobInfo {
        id: row.id,
        session_id: row.session_id,
        turn_id: row.turn_id,
        name: row.name,
        command: row.command,
        cwd: row.cwd,
        state: row.state,
        pid: row.pid,
        output_id: row.output_id,
        exit_code: row.exit_code,
        reason: row.reason,
        stopped_by: row.stopped_by,
        wake: row.wake,
        wake_status: row.wake_status,
        wake_seq: row.wake_seq,
        created_at: row.created_at,
        started_at: row.started_at,
        ended_at: row.ended_at,
        running,
    }
}

pub(super) fn jobs_start(
    svc: &Service,
    params: JobsStartParams,
) -> std::result::Result<JobInfo, ErrorObjectOwned> {
    if params.origin.is_some() {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            "starting a job from a remote origin is not allowed",
        ));
    }
    let caller = params.caller.as_deref().unwrap_or("");
    let target = daemon::caller_target_op(svc, caller, &params.session_id).map_err(map_op_err)?;
    if !caller.is_empty() && target != caller {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            format!("session {caller} cannot start a job on session {target}"),
        ));
    }
    let row = daemon::job_start_op(
        svc,
        &target,
        &params.turn_id,
        &params.command,
        params.name.as_deref(),
        params.wake,
    )
    .map_err(map_op_err)?;
    Ok(job_info(row))
}

pub(super) fn jobs_list(
    svc: &Service,
    params: JobsListParams,
) -> std::result::Result<JobsListResult, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let caller = params.caller.as_deref().unwrap_or("");
    let session_filter = params
        .session_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|raw| daemon::caller_target_op(svc, caller, raw))
        .transpose()
        .map_err(map_op_err)?;
    if let (Some(origin), Some(target)) = (params.origin.as_ref(), session_filter.as_deref()) {
        let ws = session_workspace(svc, target, None)?;
        check_origin(svc, Some(origin), Permission::Read, Some(&ws))?;
    }
    let mut rows = daemon::job_list_op(
        svc,
        session_filter.as_deref(),
        params.state.as_deref().filter(|s| !s.is_empty()),
    )
    .map_err(map_op_err)?;
    if let Some(origin) = params.origin.as_ref()
        && session_filter.is_none()
    {
        check_origin(svc, Some(origin), Permission::Read, None)?;
        let admitted = daemon::admitted(svc);
        rows.retain(|row| {
            history::project(&svc.state, &row.session_id)
                .ok()
                .flatten()
                .is_some_and(|proj| admitted.iter().any(|allowed| allowed == &proj))
        });
    }
    Ok(JobsListResult {
        jobs: rows.into_iter().map(job_info).collect(),
    })
}

pub(super) fn jobs_get(
    svc: &Service,
    params: JobsGetParams,
) -> std::result::Result<JobInfo, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let caller = params.caller.as_deref().unwrap_or("");
    let scope = params
        .session_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|raw| daemon::caller_target_op(svc, caller, raw))
        .transpose()
        .map_err(map_op_err)?;
    let row = daemon::job_get_op(svc, &params.job_id, scope.as_deref()).map_err(map_op_err)?;
    if let Some(origin) = params.origin.as_ref() {
        let ws = session_workspace(svc, &row.session_id, None)?;
        check_origin(svc, Some(origin), Permission::Read, Some(&ws))?;
    }
    Ok(job_info(row))
}

pub(super) fn jobs_read(
    svc: &Service,
    params: JobsReadParams,
) -> std::result::Result<JobsReadResult, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let caller = params.caller.as_deref().filter(|s| !s.is_empty());
    let row = daemon::job_get_op(svc, &params.job_id, caller).map_err(map_op_err)?;
    if let Some(caller) = caller
        && row.session_id != caller
    {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            format!("job {} belongs to another session", row.id),
        ));
    }
    if let Some(origin) = params.origin.as_ref() {
        let ws = session_workspace(svc, &row.session_id, None)?;
        check_origin(svc, Some(origin), Permission::Read, Some(&ws))?;
    }
    daemon::job_read_op(svc, &row.id, params.offset, params.limit, params.tail_bytes)
        .map_err(map_op_err)
}

pub(super) fn jobs_stop(
    svc: &Service,
    params: JobsStopParams,
) -> std::result::Result<JobInfo, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Control, None)?;
    let caller = params.caller.as_deref().filter(|s| !s.is_empty());
    let row = daemon::job_get_op(svc, &params.job_id, caller).map_err(map_op_err)?;
    if let Some(caller) = caller
        && row.session_id != caller
    {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            format!("job {} belongs to another session", row.id),
        ));
    }
    if let Some(origin) = params.origin.as_ref() {
        let ws = session_workspace(svc, &row.session_id, None)?;
        check_origin(svc, Some(origin), Permission::Control, Some(&ws))?;
    }
    let stopped_by = params.stopped_by.unwrap_or_else(|| {
        if let Some(origin) = &params.origin {
            format!("origin:{}:{}", origin.channel, origin.user)
        } else if let Some(caller) = caller {
            format!("model:{caller}")
        } else {
            "user".to_owned()
        }
    });
    let updated = daemon::job_stop_op(svc, &row.id, &stopped_by).map_err(map_op_err)?;
    Ok(job_info(updated))
}

fn artifact_info(row: history::ArtifactRow) -> ArtifactInfo {
    ArtifactInfo {
        id: row.id,
        session_id: row.session_id,
        turn_id: row.turn_id,
        name: row.name,
        mime: row.mime,
        size: row.size,
        sha256: row.sha256,
        created_at: row.created_at,
    }
}

pub(super) fn session_web_searches(
    svc: &Service,
    params: SessionWebSearchesParams,
) -> std::result::Result<SessionWebSearchesResult, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let caller = params.caller.as_deref().unwrap_or("");
    let target = daemon::caller_target_op(svc, caller, &params.session_id).map_err(map_op_err)?;
    if params.origin.is_some() {
        authorize_session(svc, params.origin.as_ref(), Permission::Read, &target, None)?;
    }
    let limit = params.limit.unwrap_or(20).clamp(1, 100) as usize;
    let (rows, has_more, next_before) =
        daemon::web_search_list_op(svc, &target, params.before, limit).map_err(map_op_err)?;
    Ok(SessionWebSearchesResult {
        items: rows
            .into_iter()
            .map(|row| WebSearchRecord {
                seq: row.seq,
                at: row.at,
                ok: row.ok,
                event: row.event,
            })
            .collect(),
        has_more,
        next_before,
    })
}

pub(super) fn artifacts_list(
    svc: &Service,
    params: ArtifactsListParams,
) -> std::result::Result<ArtifactsListResult, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let caller = params.caller.as_deref().unwrap_or("");
    let target = daemon::caller_target_op(svc, caller, &params.session_id).map_err(map_op_err)?;
    if params.origin.is_some() {
        authorize_session(svc, params.origin.as_ref(), Permission::Read, &target, None)?;
    }
    let rows = daemon::artifact_list_op(
        svc,
        &target,
        params.turn_id.as_deref().filter(|s| !s.is_empty()),
    )
    .map_err(map_op_err)?;
    Ok(ArtifactsListResult {
        artifacts: rows.into_iter().map(artifact_info).collect(),
    })
}

fn resolve_authorized_artifact(
    svc: &Service,
    origin: Option<&Origin>,
    caller: Option<&str>,
    session_id: Option<&str>,
    reference: &str,
) -> std::result::Result<history::ArtifactRow, ErrorObjectOwned> {
    reject_remote_caller(origin, caller)?;
    check_origin(svc, origin, Permission::Read, None)?;
    let scope = match session_id.filter(|s| !s.is_empty()) {
        Some(raw) => {
            Some(daemon::caller_target_op(svc, caller.unwrap_or(""), raw).map_err(map_op_err)?)
        }
        None => None,
    };
    if let (Some(origin), Some(target)) = (origin, scope.as_deref()) {
        authorize_session(svc, Some(origin), Permission::Read, target, None)?;
    }
    let row = daemon::artifact_get_op(svc, reference, scope.as_deref(), caller, origin.is_some())
        .map_err(map_op_err)?;
    if let Some(origin) = origin {
        authorize_session(svc, Some(origin), Permission::Read, &row.session_id, None)?;
    }
    Ok(row)
}

pub(super) fn artifacts_get(
    svc: &Service,
    params: ArtifactsGetParams,
) -> std::result::Result<ArtifactInfo, ErrorObjectOwned> {
    let row = resolve_authorized_artifact(
        svc,
        params.origin.as_ref(),
        params.caller.as_deref(),
        params.session_id.as_deref(),
        &params.reference,
    )?;
    Ok(artifact_info(row))
}

pub(super) fn artifacts_read(
    svc: &Service,
    params: ArtifactsReadParams,
) -> std::result::Result<ArtifactReadResult, ErrorObjectOwned> {
    let row = resolve_authorized_artifact(
        svc,
        params.origin.as_ref(),
        params.caller.as_deref(),
        params.session_id.as_deref(),
        &params.reference,
    )?;
    daemon::artifact_read_op(svc, row, params.offset, params.limit).map_err(map_op_err)
}

pub(super) fn ui_panels(
    svc: &Service,
    params: UiPanelsParams,
) -> std::result::Result<UiPanelsResult, ErrorObjectOwned> {
    reject_remote_caller(params.origin.as_ref(), params.caller.as_deref())?;
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let caller = params.caller.as_deref().unwrap_or("");
    let target = daemon::caller_target_op(svc, caller, &params.session_id).map_err(map_op_err)?;
    if params.origin.is_some() {
        authorize_session(svc, params.origin.as_ref(), Permission::Read, &target, None)?;
    }
    let rows = daemon::ui_panels_op(svc, &target).map_err(map_op_err)?;
    let panels = rows
        .into_iter()
        .filter_map(|row| serde_json::from_value::<UiPanelInfo>(row).ok())
        .collect();
    Ok(UiPanelsResult { panels })
}

pub(super) fn session_export(
    svc: &Service,
    params: SessionExportParams,
) -> std::result::Result<SessionExportResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "session/export")?;
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        params.workspace.as_deref(),
    )?;
    let output = expand_path(&params.output).display().to_string();
    let req = SessionExportParams { output, ..params };
    crate::portable::export_session(&svc.state, &req).map_err(|e| map_op_err(OpError::classify(e)))
}

pub(super) fn session_import_preview(
    svc: &Service,
    params: SessionImportPreviewParams,
) -> std::result::Result<SessionImportPreviewResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "session/importPreview")?;
    let ws = expand_path(&params.workspace);
    check_origin(svc, params.origin.as_ref(), Permission::Read, Some(&ws))?;
    let source = expand_path(&params.source);
    crate::portable::preview_import(&source, &ws).map_err(|e| map_op_err(OpError::classify(e)))
}

pub(super) fn session_import(
    svc: &Service,
    params: SessionImportParams,
) -> std::result::Result<SessionImportResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "session/import")?;
    let ws = expand_path(&params.workspace);
    check_origin(svc, params.origin.as_ref(), Permission::Message, Some(&ws))?;
    let source = expand_path(&params.source);
    let options = build_options(
        svc,
        params.origin.as_ref(),
        Some(ws),
        None,
        None,
        None,
        None,
    )?;
    let config = Config::load_for(options, Some(CatalogUse::Turn))
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    crate::portable::import_session(&config, &source).map_err(|e| map_op_err(OpError::classify(e)))
}

use super::types::{
    ExternalImportParams, ExternalImportResult, ExternalListParams, ExternalListResult,
    ExternalReadParams, ExternalReadResult,
};

pub(super) fn external_list(
    _svc: &Service,
    p: ExternalListParams,
) -> std::result::Result<ExternalListResult, ErrorObjectOwned> {
    reject_remote(p.origin.as_ref(), "external/list")?;
    let sessions =
        crate::external::list(&p.source).map_err(|e| map_op_err(OpError::classify(e)))?;
    Ok(ExternalListResult { sessions })
}
pub(super) fn external_read(
    _svc: &Service,
    p: ExternalReadParams,
) -> std::result::Result<ExternalReadResult, ErrorObjectOwned> {
    reject_remote(p.origin.as_ref(), "external/read")?;
    let (session, mut messages) =
        crate::external::read(&p.source, &p.id).map_err(|e| map_op_err(OpError::classify(e)))?;
    let total = messages.len();
    let end = p.before.unwrap_or(total).min(total);
    let before = end.saturating_sub(p.limit.unwrap_or(80).max(1));
    messages.truncate(end);
    Ok(ExternalReadResult {
        session,
        messages: messages.split_off(before),
        before,
        total,
    })
}
pub(super) fn external_import(
    svc: &Service,
    p: ExternalImportParams,
) -> std::result::Result<ExternalImportResult, ErrorObjectOwned> {
    reject_remote(p.origin.as_ref(), "external/import")?;
    let (session, messages) =
        crate::external::read(&p.source, &p.id).map_err(|e| map_op_err(OpError::classify(e)))?;
    let target = p.workspace.as_deref().unwrap_or(&session.workspace);
    if target.trim().is_empty() {
        return Err(rpc_error(RpcErrorCode::Failed, "请选择目标工作区"));
    }
    let ws = expand_path(target);
    if p.resume && ws != expand_path(&session.workspace) {
        return Err(rpc_error(
            RpcErrorCode::Failed,
            "继续原会话需要使用原工作区",
        ));
    }
    check_origin(svc, p.origin.as_ref(), Permission::Message, Some(&ws))?;
    let mut options = build_options(
        svc,
        p.origin.as_ref(),
        Some(ws),
        p.config.as_deref(),
        None,
        None,
        None,
    )?;
    if options.config.is_none() {
        options.config = svc.settings.config.clone();
    }
    let config = Config::load_for(options, Some(CatalogUse::Turn))
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    crate::daemon::import_external(svc, &config, session, messages, p.resume)
        .map_err(|e| map_op_err(OpError::classify(e)))
}

const WEB_RPC_TIMEOUT: Duration = Duration::from_secs(30);

struct WebRpcContext {
    config: Config,
    history: Option<history::History>,
    session_id: Option<String>,
    mcp: crate::mcp::Mcp,
    cancellation: crate::cancel::Cancellation,
    deadline: Option<std::time::Instant>,
}

fn prepare_web_rpc(
    svc: &Service,
    origin: Option<&Origin>,
    needed: Permission,
    workspace: &str,
    session_id: Option<&str>,
) -> std::result::Result<WebRpcContext, ErrorObjectOwned> {
    if workspace.trim().is_empty() {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "workspace must not be empty",
        ));
    }
    let ws = expand_path(workspace);
    check_origin(svc, origin, needed, Some(&ws))?;
    let (session_id, history) = match session_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sid) => {
            let session_ws = authorize_session(svc, origin, needed, sid, Some(workspace))?;
            let hist = history::History::open(&session_ws, &svc.state, sid, false)
                .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
            (Some(sid.to_owned()), Some(hist))
        }
        None => (None, None),
    };
    let mut options = build_options(svc, origin, Some(ws), None, None, None, None)?;
    options.config = options.config.or_else(|| svc.settings.config.clone());
    let config =
        Config::load(options).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let mut env_refs = config.env_references.clone();
    env_refs.extend(config.mcp_env_references.iter().cloned());
    let mcp = crate::mcp::Mcp::new(
        config.mcp.clone(),
        &config.workspace,
        &config.execution,
        &env_refs,
    )
    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let deadline = Some(std::time::Instant::now() + WEB_RPC_TIMEOUT);
    let (cancellation, deadline) =
        crate::cancel::Cancellation::new().follow_with_deadline(deadline);
    Ok(WebRpcContext {
        config,
        history,
        session_id,
        mcp,
        cancellation,
        deadline,
    })
}

impl WebRpcContext {
    fn exec_ctx(&self) -> crate::runtime::WebExecCtx<'_> {
        crate::runtime::WebExecCtx {
            web: &self.config.web,
            mcp: &self.mcp,
            result_bytes: self.config.execution.result_bytes,
            history: self.history.as_ref(),
            cancellation: &self.cancellation,
            deadline: self.deadline,
        }
    }
}

pub(super) fn mcp_tools(
    svc: &Service,
    params: McpToolsParams,
) -> std::result::Result<Vec<McpTool>, ErrorObjectOwned> {
    let ctx = prepare_web_rpc(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.workspace,
        None,
    )?;
    let tools = ctx
        .mcp
        .tools(&params.server, &ctx.cancellation, ctx.deadline)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    serde_json::from_value(tools).map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn web_search(
    svc: &Service,
    params: WebSearchParams,
) -> std::result::Result<WebSearchRpcResult, ErrorObjectOwned> {
    let ctx = prepare_web_rpc(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.workspace,
        params.session_id.as_deref(),
    )?;
    let limit = params.limit.unwrap_or(5).clamp(1, 20);
    let exec = ctx.exec_ctx();
    Ok(crate::runtime::run_web_search(
        &exec,
        &params.query,
        limit,
        params.backend.as_deref(),
        ctx.session_id.clone(),
    ))
}

pub(super) fn web_fetch(
    svc: &Service,
    params: WebFetchParams,
) -> std::result::Result<WebFetchResult, ErrorObjectOwned> {
    let ctx = prepare_web_rpc(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.workspace,
        params.session_id.as_deref(),
    )?;
    let exec = ctx.exec_ctx();
    crate::runtime::run_web_fetch(&exec, &params.url, params.raw)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn web_scrape(
    svc: &Service,
    params: WebScrapeParams,
) -> std::result::Result<crate::web::WebScrapeResult, ErrorObjectOwned> {
    let ctx = prepare_web_rpc(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.workspace,
        params.session_id.as_deref(),
    )?;
    let options = crate::web::WebScrapeOptions {
        formats: params.formats,
        only_main_content: params.only_main_content,
        include_tags: params.include_tags,
        exclude_tags: params.exclude_tags,
        max_length: params.max_length,
        backend: params.backend,
    };
    let exec = ctx.exec_ctx();
    crate::runtime::run_web_scrape(&exec, &params.url, &options)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

pub(super) fn web_map(
    svc: &Service,
    params: WebMapParams,
) -> std::result::Result<crate::web::WebMapResult, ErrorObjectOwned> {
    let ctx = prepare_web_rpc(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.workspace,
        params.session_id.as_deref(),
    )?;
    let options = crate::web::WebMapOptions {
        search: params.search,
        limit: params.limit.unwrap_or(100).clamp(1, 500),
        include_paths: params.include_paths,
        exclude_paths: params.exclude_paths,
        backend: params.backend,
    };
    let exec = ctx.exec_ctx();
    Ok(crate::runtime::run_web_map(&exec, &params.url, &options))
}

pub(super) fn web_crawl(
    svc: &Service,
    params: WebCrawlParams,
) -> std::result::Result<crate::web::WebCrawlResult, ErrorObjectOwned> {
    let has_url = params.url.as_deref().is_some_and(|s| !s.trim().is_empty());
    let has_job = params
        .job_id
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let needed = if has_url {
        Permission::Message
    } else {
        Permission::Read
    };
    let ctx = prepare_web_rpc(
        svc,
        params.origin.as_ref(),
        needed,
        &params.workspace,
        params.session_id.as_deref(),
    )?;
    if has_url && has_job {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "web/crawl accepts either url or job_id, not both",
        ));
    }
    if !has_url && !has_job {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "web/crawl requires either url or job_id",
        ));
    }
    let options = crate::web::WebCrawlOptions {
        url: params.url,
        job_id: params.job_id,
        limit: params.limit,
        max_depth: params.max_depth,
        include_paths: params.include_paths,
        exclude_paths: params.exclude_paths,
        backend: params.backend,
    };
    let exec = ctx.exec_ctx();
    crate::runtime::run_web_crawl(&exec, &options)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))
}

fn handoff_mime(path: &str) -> (&'static str, &'static str) {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("md" | "markdown") => ("md", "text/markdown"),
        Some("csv") => ("csv", "text/csv"),
        Some("json") => ("json", "application/json"),
        Some("toml") => ("toml", "application/toml"),
        Some("yaml" | "yml") => ("yaml", "application/yaml"),
        Some("png") => ("png", "image/png"),
        Some("jpg" | "jpeg") => ("jpg", "image/jpeg"),
        Some("svg") => ("svg", "image/svg+xml"),
        Some("rs" | "ts" | "tsx" | "js" | "mjs" | "py" | "sh" | "txt" | "log" | "sql") => {
            ("txt", "text/plain")
        }
        _ => ("bin", "application/octet-stream"),
    }
}

fn is_secret_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+' | b'/' | b'=')
}

const MAX_HANDOFF_FILES: usize = 16;

fn is_ident_boundary_before(out: &str) -> bool {
    !out.as_bytes()
        .last()
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn redact_secrets(input: &str) -> String {
    // Redact Bearer tokens (quoted or unquoted), explicit secret key-value / JSON assignments,
    // and known token prefixes with strict leading word boundaries.
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while !rest.is_empty() {
        let word_start = is_ident_boundary_before(&out);

        // Case-insensitive "Bearer <token>" or Bearer "<token>"
        if word_start
            && rest.len() >= 7
            && rest.is_char_boundary(7)
            && rest[..7].eq_ignore_ascii_case("bearer ")
        {
            let after_bearer = &rest[7..];
            let (quote, body) = match after_bearer.as_bytes().first().copied() {
                Some(q @ (b'"' | b'\'')) => (Some(q as char), &after_bearer[1..]),
                _ => (None, after_bearer),
            };
            let token_len = body
                .bytes()
                .take_while(|b| is_secret_token_char(*b))
                .count();
            if token_len >= 8 {
                out.push_str(&rest[..7]);
                if let Some(q) = quote {
                    out.push(q);
                    out.push_str("[REDACTED]");
                    rest = &body[token_len..];
                    if rest.starts_with(q) {
                        out.push(q);
                        rest = &rest[1..];
                    }
                } else {
                    out.push_str("[REDACTED]");
                    rest = &body[token_len..];
                }
                continue;
            }
        }

        // Known credential prefixes (must start on a non-identifier boundary so `task-20260401`,
        // `disk-space-check`, `flask-migrate` are never mangled).
        const PREFIXES: &[&str] = &[
            "github_pat_",
            "sk-ant-",
            "sk-proj-",
            "pk_live_",
            "sk_live_",
            "xoxb-",
            "xoxp-",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "AIza",
            "AKIA",
            "sk-",
        ];
        if word_start && let Some(prefix) = PREFIXES.iter().find(|p| rest.starts_with(**p)) {
            let token_len = rest
                .bytes()
                .take_while(|b| is_secret_token_char(*b))
                .count();
            if token_len >= prefix.len() + 8 {
                out.push_str("[REDACTED]");
                rest = &rest[token_len..];
                continue;
            }
        }

        // Key-value assignments like api_key=..., token: "...", {"api_key": "..."}, password=...
        const KV_KEYS: &[&str] = &[
            "client_secret",
            "refresh_token",
            "access_token",
            "auth_token",
            "api_secret",
            "api_key",
            "apikey",
            "password",
            "passwd",
            "secret",
            "token",
        ];
        let mut matched_kv = false;
        if word_start {
            for key in KV_KEYS {
                let klen = key.len();
                if rest.len() > klen
                    && rest.is_char_boundary(klen)
                    && rest[..klen].eq_ignore_ascii_case(key)
                {
                    let mut after_key = &rest[klen..];
                    // Allow optional closing quote on JSON/quoted keys like `"api_key": "..."`
                    if matches!(after_key.as_bytes().first().copied(), Some(b'"' | b'\'')) {
                        after_key = &after_key[1..];
                    }
                    let trimmed = after_key.trim_start_matches([' ', '\t']);
                    if let Some(sep) = trimmed.as_bytes().first().copied()
                        && (sep == b'=' || sep == b':')
                    {
                        let after_sep = &trimmed[1..];
                        let val_ws =
                            after_sep.len() - after_sep.trim_start_matches([' ', '\t']).len();
                        let val_start = &after_sep[val_ws..];
                        let (quote, val_body) = match val_start.as_bytes().first().copied() {
                            Some(q @ (b'"' | b'\'')) => (Some(q as char), &val_start[1..]),
                            _ => (None, val_start),
                        };
                        let val_len = val_body
                            .bytes()
                            .take_while(|b| is_secret_token_char(*b))
                            .count();
                        if val_len >= 6 {
                            let prefix_len = rest.len() - val_start.len();
                            out.push_str(&rest[..prefix_len]);
                            if let Some(q) = quote {
                                out.push(q);
                                out.push_str("[REDACTED]");
                                rest = &val_body[val_len..];
                                if rest.starts_with(q) {
                                    out.push(q);
                                    rest = &rest[1..];
                                }
                            } else {
                                out.push_str("[REDACTED]");
                                rest = &val_body[val_len..];
                            }
                            matched_kv = true;
                            break;
                        }
                    }
                }
            }
        }
        if matched_kv {
            continue;
        }

        let ch = rest.chars().next().unwrap();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn sanitize_handoff_text(raw: &str, ws_canon: &Path, ws_raw: &Path, limit: usize) -> String {
    let mut text = raw.trim().to_owned();
    for root in [ws_canon, ws_raw] {
        let s = root.display().to_string();
        if s.len() > 1 {
            text = text.replace(&s, "<workspace>");
            if let Some(alias) = s.strip_prefix("/private")
                && alias.len() > 1
            {
                text = text.replace(alias, "<workspace>");
            }
        }
    }
    if let Ok(home) = std::env::var("HOME")
        && home.len() > 1
    {
        text = text.replace(&home, "~");
    }
    text = redact_secrets(&text);
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (cut, truncated) = crate::web::truncate_utf8(&collapsed, limit);
    if truncated {
        format!("{cut}…")
    } else {
        cut.to_owned()
    }
}

fn workspace_display_label(ws: &Path) -> String {
    ws.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace")
        .to_owned()
}

pub(super) fn session_handoff(
    svc: &Service,
    params: SessionHandoffParams,
) -> std::result::Result<HandoffResult, ErrorObjectOwned> {
    use std::io::Read as _;

    // Creating a handoff writes a persistent snapshot and may read workspace files:
    // require both Message and Read permissions on the session's admitted workspace.
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    check_origin(svc, params.origin.as_ref(), Permission::Message, None)?;
    let ws = authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        &params.session_id,
        None,
    )?;
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &params.session_id,
        None,
    )?;

    let before = params.before.unwrap_or(20);
    let after = params.after.unwrap_or(20);
    if !(0..=100).contains(&before) || !(0..=100).contains(&after) {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "before and after must be between 0 and 100",
        ));
    }

    if params.files.len() > MAX_HANDOFF_FILES {
        return Err(rpc_error(
            RpcErrorCode::Limit,
            format!(
                "too many handoff files: {} (limit {MAX_HANDOFF_FILES})",
                params.files.len()
            ),
        ));
    }
    let format = match params.format {
        Some(HandoffFormat::Prompt) if !params.files.is_empty() => {
            return Err(rpc_error(
                RpcErrorCode::Invalid,
                "format=prompt does not accept files; use format=bundle",
            ));
        }
        Some(explicit) => explicit,
        None => {
            if params.files.is_empty() {
                HandoffFormat::Prompt
            } else {
                HandoffFormat::Bundle
            }
        }
    };

    let hist = history::History::open(&ws, &svc.state, &params.session_id, false)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let last_seq = hist.last_seq();
    let through_seq = match params.through_seq {
        Some(seq) => {
            if seq < 0 || (last_seq > 0 && seq == 0) || seq > last_seq {
                return Err(rpc_error(
                    RpcErrorCode::Invalid,
                    format!("through_seq {seq} is out of range (last_seq={last_seq})"),
                ));
            }
            seq
        }
        None => last_seq,
    };

    let ws_canon = ws
        .canonicalize()
        .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
    let mut artifacts = Vec::new();
    let mut seen_canon = std::collections::HashSet::new();
    if format == HandoffFormat::Bundle && !params.files.is_empty() {
        let is_owner = params.origin.is_none();
        for raw in &params.files {
            let (resolved, canon_rel) = resolve_workspace_file(&ws_canon, raw, is_owner, false)?;
            if !seen_canon.insert(canon_rel.clone()) {
                continue;
            }
            // Stat before open so FIFOs/pipes without a writer cannot block the RPC worker.
            let pre_meta = std::fs::metadata(&resolved).map_err(|e| {
                let code = if e.kind() == std::io::ErrorKind::NotFound {
                    RpcErrorCode::NotFound
                } else {
                    RpcErrorCode::Failed
                };
                rpc_error(code, format!("cannot stat {canon_rel}: {e}"))
            })?;
            if !pre_meta.is_file() {
                return Err(rpc_error(
                    RpcErrorCode::Invalid,
                    format!("{canon_rel} is not a regular file"),
                ));
            }
            if pre_meta.len() > MAX_FILE_RPC_BYTES as u64 {
                return Err(rpc_error(
                    RpcErrorCode::Limit,
                    format!(
                        "file {canon_rel} is {} bytes (limit {MAX_FILE_RPC_BYTES} bytes)",
                        pre_meta.len()
                    ),
                ));
            }
            let mut opts = std::fs::OpenOptions::new();
            opts.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                opts.custom_flags(libc::O_NONBLOCK);
            }
            let file = opts.open(&resolved).map_err(|e| {
                rpc_error(
                    RpcErrorCode::Failed,
                    format!("cannot open {canon_rel}: {e}"),
                )
            })?;
            let meta = file.metadata().map_err(|e| {
                rpc_error(
                    RpcErrorCode::Failed,
                    format!("cannot stat {canon_rel}: {e}"),
                )
            })?;
            if !meta.is_file() {
                return Err(rpc_error(
                    RpcErrorCode::Invalid,
                    format!("{canon_rel} is not a regular file"),
                ));
            }
            let mut bytes = Vec::new();
            file.take(MAX_FILE_RPC_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| {
                    rpc_error(
                        RpcErrorCode::Failed,
                        format!("cannot read {canon_rel}: {e}"),
                    )
                })?;
            if bytes.len() > MAX_FILE_RPC_BYTES {
                return Err(rpc_error(
                    RpcErrorCode::Limit,
                    format!("file {canon_rel} exceeds limit of {MAX_FILE_RPC_BYTES} bytes"),
                ));
            }
            let (ext, mime) = handoff_mime(&canon_rel);
            let row = hist
                .archive_artifact(ext, &canon_rel, mime, &bytes)
                .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
            artifacts.push(artifact_info(row));
        }
    }

    let summary = hist
        .handoff_summary(through_seq)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    let handoff_id = uuid::Uuid::new_v4().to_string();
    let created_at = crate::schedule::now_millis();
    let workspace_label = workspace_display_label(&ws_canon);
    let history_command = format!(
        "praxis history around {} {} --before {} --after {} --json",
        params.session_id, through_seq, before, after
    );

    let mut prompt = String::new();
    prompt.push_str(&format!("# Praxis Session Handoff ({handoff_id})\n\n"));
    if let Some(name) = summary.name.as_deref().filter(|s| !s.trim().is_empty()) {
        let clean_name = sanitize_handoff_text(name, &ws_canon, &ws, 120);
        prompt.push_str(&format!(
            "- Session: `{}` ({clean_name})\n",
            params.session_id
        ));
    } else {
        prompt.push_str(&format!("- Session: `{}`\n", params.session_id));
    }
    prompt.push_str(&format!("- Workspace: `{workspace_label}`\n"));
    prompt.push_str(&format!(
        "- Through seq: `{through_seq}` (window: before={before}, after={after})\n"
    ));
    prompt.push_str(&format!("- Format: `{}`\n", format.as_str()));

    if let Some(note) = params.note.as_deref().filter(|s| !s.trim().is_empty()) {
        let clean = sanitize_handoff_text(note, &ws_canon, &ws, 360);
        prompt.push_str(&format!("\n## Handoff Note\n{clean}\n"));
    }

    let has_summary = summary.compact_summary.is_some()
        || summary.goal_text.is_some()
        || !summary.todos.is_empty()
        || !summary.reports.is_empty()
        || !summary.published_results.is_empty()
        || !summary.decisions.is_empty()
        || !summary.recent_turns.is_empty()
        || summary.blocker.is_some()
        || !summary.key_files.is_empty()
        || summary.latest_user.is_some()
        || summary.latest_reply.is_some();

    if has_summary {
        prompt.push_str("\n## Summary\n");
        if let Some(goal) = summary.goal_text.as_deref() {
            let status = if summary.goal_done { "done" } else { "active" };
            let clean = sanitize_handoff_text(goal, &ws_canon, &ws, 240);
            if let Some(done_sum) = summary.goal_done_summary.as_deref() {
                let clean_done = sanitize_handoff_text(done_sum, &ws_canon, &ws, 200);
                prompt.push_str(&format!("- Goal ({status}): {clean} — {clean_done}\n"));
            } else {
                prompt.push_str(&format!("- Goal ({status}): {clean}\n"));
            }
        }
        if let Some(compact) = summary.compact_summary.as_deref() {
            let clean = sanitize_handoff_text(compact, &ws_canon, &ws, 480);
            if !clean.is_empty() {
                prompt.push_str(&format!("- Prior context summary: {clean}\n"));
            }
        }

        // Completed work: done todos + agent reports + published results (deduplicated, bounded).
        let mut completed_lines: Vec<String> = Vec::new();
        let push_unique = |list: &mut Vec<String>, item: String| {
            if !item.is_empty() && !list.iter().any(|existing| existing == &item) {
                list.push(item);
            }
        };
        for item in summary.todos.iter().filter(|t| t.status == "done").take(5) {
            push_unique(
                &mut completed_lines,
                sanitize_handoff_text(&item.text, &ws_canon, &ws, 160),
            );
        }
        for report in &summary.reports {
            if !report.summary.is_empty() {
                push_unique(
                    &mut completed_lines,
                    sanitize_handoff_text(&report.summary, &ws_canon, &ws, 200),
                );
            }
        }
        for pub_res in &summary.published_results {
            let entry = match (pub_res.title.is_empty(), pub_res.text.is_empty()) {
                (false, false) => format!(
                    "{}: {}",
                    sanitize_handoff_text(&pub_res.title, &ws_canon, &ws, 80),
                    sanitize_handoff_text(&pub_res.text, &ws_canon, &ws, 180)
                ),
                (false, true) => sanitize_handoff_text(&pub_res.title, &ws_canon, &ws, 160),
                (true, false) => sanitize_handoff_text(&pub_res.text, &ws_canon, &ws, 180),
                (true, true) => String::new(),
            };
            push_unique(&mut completed_lines, entry);
        }
        if !completed_lines.is_empty() {
            prompt.push_str("- Completed:\n");
            for line in completed_lines.iter().take(6) {
                prompt.push_str(&format!("  - {line}\n"));
            }
        }

        // Verification / validation notes from formal agent reports.
        let mut validations: Vec<String> = Vec::new();
        for report in &summary.reports {
            if let Some(val) = report.validation.as_deref() {
                push_unique(
                    &mut validations,
                    sanitize_handoff_text(val, &ws_canon, &ws, 200),
                );
            }
        }
        if !validations.is_empty() {
            prompt.push_str("- Verification:\n");
            for line in validations.iter().take(3) {
                prompt.push_str(&format!("  - {line}\n"));
            }
        }

        // Key decisions up to through_seq.
        if !summary.decisions.is_empty() {
            prompt.push_str("- Decisions:\n");
            for dec in &summary.decisions {
                let clean = sanitize_handoff_text(&dec.summary, &ws_canon, &ws, 160);
                prompt.push_str(&format!("  - [{}] {clean}\n", dec.status));
            }
        }

        let next_todos: Vec<_> = summary
            .todos
            .iter()
            .filter(|t| t.status != "done")
            .take(5)
            .collect();
        if !next_todos.is_empty() {
            prompt.push_str("- In progress / Next:\n");
            for item in next_todos {
                let clean = sanitize_handoff_text(&item.text, &ws_canon, &ws, 160);
                prompt.push_str(&format!("  - [{}] {clean}\n", item.status));
            }
        }
        if let Some(blocker) = summary.blocker.as_deref() {
            let clean = sanitize_handoff_text(blocker, &ws_canon, &ws, 240);
            prompt.push_str(&format!("- Blocker: {clean}\n"));
        }
        if !summary.key_files.is_empty() {
            let files: Vec<String> = summary
                .key_files
                .iter()
                .take(10)
                .map(|p| {
                    let clean = sanitize_handoff_text(p, &ws_canon, &ws, 160);
                    format!("`{clean}`")
                })
                .collect();
            prompt.push_str(&format!("- Key files: {}\n", files.join(", ")));
        }

        // Compact, deduplicated recent turn timeline (bounded to latest 4 turns).
        let mut turn_lines: Vec<String> = Vec::new();
        for turn in &summary.recent_turns {
            let req = turn
                .request
                .as_deref()
                .map(|s| sanitize_handoff_text(s, &ws_canon, &ws, 130));
            let det = turn
                .detail
                .as_deref()
                .map(|s| sanitize_handoff_text(s, &ws_canon, &ws, 180));
            let line = match (req, det) {
                (Some(r), Some(d)) => format!("`{}` {r} → {d}", turn.outcome),
                (Some(r), None) => format!("`{}` {r}", turn.outcome),
                (None, Some(d)) => format!("`{}` {d}", turn.outcome),
                (None, None) => String::new(),
            };
            push_unique(&mut turn_lines, line);
        }
        if !turn_lines.is_empty() {
            prompt.push_str("- Recent turns:\n");
            for line in &turn_lines {
                prompt.push_str(&format!("  - {line}\n"));
            }
        } else {
            if let Some(last_u) = summary.latest_user.as_deref() {
                let clean = sanitize_handoff_text(last_u, &ws_canon, &ws, 220);
                prompt.push_str(&format!("- Latest request: {clean}\n"));
            }
            if let Some(last_r) = summary.latest_reply.as_deref() {
                let clean = sanitize_handoff_text(last_r, &ws_canon, &ws, 280);
                prompt.push_str(&format!("- Latest status: {clean}\n"));
            }
        }
    }

    prompt.push_str("\n## Evidence & CLI Pointers\n");
    prompt.push_str(&format!(
        "- Inspect this handoff: `praxis handoff show {handoff_id} --json`\n"
    ));
    prompt.push_str(&format!("- Anchored history window: `{history_command}`\n"));
    prompt.push_str(&format!(
        "- Search thread history: `praxis search \"<query>\" --session {} --json`\n",
        params.session_id
    ));
    prompt.push_str("- Handoff guide skill: `praxis skill praxis-handoff`\n");

    if !artifacts.is_empty() {
        prompt.push_str("\n## Attached File Snapshots\n");
        for art in &artifacts {
            let name = art.name.as_deref().unwrap_or(&art.id);
            let mime = art.mime.as_deref().unwrap_or("application/octet-stream");
            prompt.push_str(&format!(
                "- `{name}` ({} B, `{mime}`, id=`{}`): `praxis artifacts read {}`\n",
                art.size, art.id, art.id
            ));
        }
    }

    prompt.push_str(
        "\n## Takeover Steps\n1. Read this summary first.\n2. Run the CLI pointers above in a plain shell to inspect the anchored history window and any attached file snapshots as needed.\n3. Verify current workspace state before editing; do not assume unverified changes beyond `through_seq`.\n",
    );

    let result = HandoffResult {
        handoff_id: handoff_id.clone(),
        session_id: params.session_id.clone(),
        workspace: ws.display().to_string(),
        workspace_label,
        through_seq,
        before,
        after,
        format,
        history_command,
        prompt,
        artifacts,
        created_at,
    };
    let payload = serde_json::to_string(&result)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    history::save_handoff(
        &svc.state,
        &history::HandoffRecord {
            id: &handoff_id,
            session_id: &params.session_id,
            through_seq,
            before_count: before,
            after_count: after,
            format: format.as_str(),
            payload: &payload,
            created_at,
        },
    )
    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(result)
}

pub(super) fn session_handoff_read(
    svc: &Service,
    params: SessionHandoffReadParams,
) -> std::result::Result<HandoffResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let id = params.handoff_id.trim();
    if id.is_empty() {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "handoff_id must not be empty",
        ));
    }
    let Some((owner_session, payload)) = history::load_handoff(&svc.state, id)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
    else {
        return Err(rpc_error(
            RpcErrorCode::NotFound,
            format!("unknown handoff {id}"),
        ));
    };
    if let Some(scoped) = params
        .session_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        && scoped != owner_session
    {
        return Err(rpc_error(
            RpcErrorCode::NotFound,
            format!("unknown handoff {id}"),
        ));
    }
    authorize_session(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        &owner_session,
        None,
    )?;
    serde_json::from_str(&payload).map_err(|e| {
        rpc_error(
            RpcErrorCode::Failed,
            format!("corrupt handoff payload: {e}"),
        )
    })
}

fn map_pty_err(err: crate::pty::PtyError) -> ErrorObjectOwned {
    match err {
        crate::pty::PtyError::NotFound(m) => rpc_error(RpcErrorCode::NotFound, m),
        crate::pty::PtyError::Limit(m) => rpc_error(RpcErrorCode::Limit, m),
        crate::pty::PtyError::Invalid(m) => rpc_error(RpcErrorCode::Invalid, m),
        crate::pty::PtyError::Failed(m) => rpc_error(RpcErrorCode::Failed, m),
    }
}

pub(super) fn terminal_create(
    svc: &Service,
    params: TerminalCreateParams,
) -> std::result::Result<TerminalInfo, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "terminal/create")?;
    let (ws, session_id) = match params.session_id.as_deref() {
        Some(raw) => {
            let sid = raw.trim();
            if sid.is_empty() {
                return Err(rpc_error(
                    RpcErrorCode::Invalid,
                    "session_id cannot be empty",
                ));
            }
            if history::worktree_removed(&svc.state, sid)
                .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
            {
                return Err(rpc_error(
                    RpcErrorCode::Invalid,
                    format!("session {sid} worktree was removed"),
                ));
            }
            let workspace = history::workspace(&svc.state, sid)
                .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
                .ok_or_else(|| {
                    rpc_error(RpcErrorCode::NotFound, format!("unknown session {sid}"))
                })?;
            (std::path::PathBuf::from(workspace), Some(sid.to_owned()))
        }
        None => {
            let raw = params
                .workspace
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    rpc_error(
                        RpcErrorCode::Invalid,
                        "terminal/create requires workspace or session_id",
                    )
                })?;
            (expand_path(raw), None)
        }
    };
    let root = ws
        .canonicalize()
        .map_err(|e| rpc_error(RpcErrorCode::Invalid, e.to_string()))?;
    if !root.is_dir() {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            format!("workspace is not a directory: {}", root.display()),
        ));
    }
    let options = build_options(
        svc,
        params.origin.as_ref(),
        Some(root.clone()),
        None,
        None,
        None,
        None,
    )?;
    let trust = ProjectTrust::from_options(&options)
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    if trust.status != TrustStatus::Trusted {
        return Err(rpc_error(
            RpcErrorCode::Denied,
            format!(
                "workspace {} is not trusted ({}); trust the project before opening a terminal",
                trust.root.display(),
                trust.status.as_str()
            ),
        ));
    }
    let cols = params.cols.unwrap_or(80);
    let rows = params.rows.unwrap_or(24);
    svc.pty
        .create_for_session(root, cols, rows, params.title, session_id)
        .map_err(map_pty_err)
}

pub(super) fn terminal_list(
    svc: &Service,
    params: TerminalListParams,
) -> std::result::Result<TerminalListResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "terminal/list")?;
    let ws = params.workspace.as_deref().map(expand_path);
    let terminals = svc.pty.list(ws.as_deref());
    Ok(TerminalListResult { terminals })
}

pub(super) fn terminal_write(
    svc: &Service,
    params: TerminalWriteParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    use base64::Engine as _;

    reject_remote(params.origin.as_ref(), "terminal/write")?;
    let max_b64 = crate::pty::MAX_WRITE_BYTES.div_ceil(3) * 4 + 4;
    if params.data_base64.len() > max_b64 {
        return Err(rpc_error(
            RpcErrorCode::Limit,
            format!(
                "encoded payload exceeds terminal write limit ({} raw bytes)",
                crate::pty::MAX_WRITE_BYTES
            ),
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(params.data_base64.as_bytes())
        .map_err(|e| {
            rpc_error(
                RpcErrorCode::Invalid,
                format!("invalid base64 payload: {e}"),
            )
        })?;
    svc.pty
        .write(&params.terminal_id, &bytes)
        .map_err(map_pty_err)?;
    Ok(EmptyResult {})
}

pub(super) fn terminal_resize(
    svc: &Service,
    params: TerminalResizeParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "terminal/resize")?;
    svc.pty
        .resize(&params.terminal_id, params.cols, params.rows)
        .map_err(map_pty_err)?;
    Ok(EmptyResult {})
}

pub(super) fn terminal_close(
    svc: &Service,
    params: TerminalCloseParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "terminal/close")?;
    svc.pty.close(&params.terminal_id).map_err(map_pty_err)?;
    Ok(EmptyResult {})
}

pub(super) fn prepare_terminal_subscribe(
    svc: &Service,
    params: &TerminalSubscribeParams,
) -> std::result::Result<crate::pty::PtySubscribeSnapshot, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "terminal/subscribe")?;
    svc.pty.subscribe(&params.terminal_id).map_err(map_pty_err)
}

pub(super) fn map_port_err(err: crate::ports::PortError) -> ErrorObjectOwned {
    match err {
        crate::ports::PortError::NotFound(m) => rpc_error(RpcErrorCode::NotFound, m),
        crate::ports::PortError::Limit(m) => rpc_error(RpcErrorCode::Limit, m),
        crate::ports::PortError::Invalid(m) => rpc_error(RpcErrorCode::Invalid, m),
        crate::ports::PortError::Failed(m) => rpc_error(RpcErrorCode::Failed, m),
    }
}

fn forwarded_port_info(p: crate::ports::ForwardedPort) -> ForwardedPortInfo {
    let proxy_path = p.proxy_path();
    ForwardedPortInfo {
        id: p.id,
        port: p.port,
        label: p.label,
        proxy_path,
        session_id: p.session_id,
        workspace: p.workspace,
        created_at: p.created_at,
    }
}

pub(super) fn ports_forward(
    svc: &Service,
    params: PortsForwardParams,
) -> std::result::Result<ForwardedPortInfo, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "ports/forward")?;
    let workspace = params
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|w| expand_path(w).to_string_lossy().into_owned());
    svc.ports
        .forward(params.port, params.label, params.session_id, workspace)
        .map(forwarded_port_info)
        .map_err(map_port_err)
}

pub(super) fn ports_list(
    svc: &Service,
    params: PortsListParams,
) -> std::result::Result<PortsListResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "ports/list")?;
    let ports = svc
        .ports
        .list(params.session_id.as_deref())
        .into_iter()
        .map(forwarded_port_info)
        .collect();
    Ok(PortsListResult { ports })
}

pub(super) fn ports_get(
    svc: &Service,
    params: PortsIdParams,
) -> std::result::Result<ForwardedPortInfo, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "ports/get")?;
    svc.ports
        .get(&params.id)
        .map(forwarded_port_info)
        .map_err(map_port_err)
}

pub(super) fn ports_close(
    svc: &Service,
    params: PortsIdParams,
) -> std::result::Result<ForwardedPortInfo, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "ports/close")?;
    svc.ports
        .close(&params.id)
        .map(forwarded_port_info)
        .map_err(map_port_err)
}

pub(super) fn ports_tunnel_close(
    svc: &Service,
    params: PortsTunnelCloseParams,
) -> std::result::Result<EmptyResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "ports/tunnelClose")?;
    svc.ports
        .close_tunnel(&params.conn_id)
        .map_err(map_port_err)?;
    Ok(EmptyResult {})
}

fn map_forum_err(err: Box<dyn std::error::Error>) -> ErrorObjectOwned {
    let msg = err.to_string();
    let code = if msg.starts_with("unknown forum post") || msg.starts_with("unknown parent reply") {
        RpcErrorCode::NotFound
    } else if msg.contains("cannot be empty")
        || msg.contains("must be at most")
        || msg.contains("exceeds maximum")
        || msg.contains("too many tags")
        || msg.starts_with("invalid ")
        || msg.starts_with("ambiguous forum post")
        || msg.contains("belongs to another post")
    {
        RpcErrorCode::Invalid
    } else {
        RpcErrorCode::Failed
    };
    rpc_error(code, msg)
}

fn forum_workspace_admitted(ws: &str, admitted: &[String]) -> bool {
    let trimmed = ws.trim();
    if trimmed.is_empty() {
        return true;
    }
    let Some(canon) = expand_path(trimmed).canonicalize().ok() else {
        return false;
    };
    praxis_policy::remote::admitted(config::project_root(&canon).ok().as_deref(), admitted)
}

pub(super) fn forum_list(
    svc: &Service,
    params: ForumListParams,
) -> std::result::Result<ForumListResult, ErrorObjectOwned> {
    let Some(origin) = params.origin.as_ref() else {
        return crate::forum::list_posts(&svc.state, &params).map_err(map_forum_err);
    };
    check_origin(svc, Some(origin), Permission::Read, None)?;
    if let Some(ws) = params
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        check_origin(svc, Some(origin), Permission::Read, Some(&expand_path(ws)))?;
    }
    let admitted = daemon::admitted(svc);
    let limit = params.limit.unwrap_or(50).min(200);
    let offset = params.offset.unwrap_or(0);
    let mut scan = params.clone();
    scan.limit = Some(200);
    let mut scan_offset = 0usize;
    let mut categories = Vec::new();
    let mut filtered = Vec::new();
    loop {
        scan.offset = Some(scan_offset);
        let page = crate::forum::list_posts(&svc.state, &scan).map_err(map_forum_err)?;
        if scan_offset == 0 {
            categories = page.categories;
        }
        let page_len = page.posts.len();
        for post in page.posts {
            let allowed = post
                .workspace
                .as_deref()
                .is_none_or(|ws| forum_workspace_admitted(ws, &admitted));
            if allowed {
                filtered.push(post);
            }
        }
        scan_offset += page_len;
        if page_len == 0 || scan_offset >= page.total {
            break;
        }
    }
    let total = filtered.len();
    let posts = filtered.into_iter().skip(offset).take(limit).collect();
    Ok(ForumListResult {
        posts,
        total,
        categories,
    })
}

pub(super) fn forum_get(
    svc: &Service,
    params: ForumGetParams,
) -> std::result::Result<ForumGetResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Read, None)?;
    let post_id =
        crate::forum::resolve_post_id(&svc.state, &params.post_id).map_err(map_forum_err)?;
    let res = crate::forum::get_post(&svc.state, &post_id).map_err(map_forum_err)?;
    if let Some(origin) = params.origin.as_ref()
        && let Some(ws) = res
            .post
            .workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        check_origin(svc, Some(origin), Permission::Read, Some(&expand_path(ws)))?;
    }
    Ok(res)
}

pub(super) fn forum_post(
    svc: &Service,
    mut params: ForumCreatePostParams,
) -> std::result::Result<ForumCreatePostResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Message, None)?;
    if let Some(origin) = params.origin.as_ref() {
        if let Some(ws) = params
            .workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let expanded = expand_path(ws);
            check_origin(svc, Some(origin), Permission::Message, Some(&expanded))?;
            let canon = expanded
                .canonicalize()
                .map_err(|e| rpc_error(RpcErrorCode::Invalid, format!("workspace {ws}: {e}")))?;
            params.workspace = Some(canon.to_string_lossy().into_owned());
        }
        params.author_kind = Some("user".into());
        params.author_session_id = None;
        params.author_name = Some(format!("{}:{}", origin.channel, origin.user));
    }
    let post = crate::forum::create_post(&svc.state, &params).map_err(map_forum_err)?;
    Ok(ForumCreatePostResult { post })
}

pub(super) fn forum_reply(
    svc: &Service,
    mut params: ForumCreateReplyParams,
) -> std::result::Result<ForumCreateReplyResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Message, None)?;
    params.post_id =
        crate::forum::resolve_post_id(&svc.state, &params.post_id).map_err(map_forum_err)?;
    if let Some(origin) = params.origin.as_ref() {
        let detail = crate::forum::get_post(&svc.state, &params.post_id).map_err(map_forum_err)?;
        if let Some(ws) = detail
            .post
            .workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            check_origin(
                svc,
                Some(origin),
                Permission::Message,
                Some(&expand_path(ws)),
            )?;
        }
        params.author_kind = Some("user".into());
        params.author_session_id = None;
        params.author_name = Some(format!("{}:{}", origin.channel, origin.user));
    }
    let reply = crate::forum::create_reply(&svc.state, &params).map_err(map_forum_err)?;
    Ok(ForumCreateReplyResult { reply })
}

pub(super) fn forum_update(
    svc: &Service,
    mut params: ForumUpdatePostParams,
) -> std::result::Result<ForumUpdatePostResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Control, None)?;
    params.post_id =
        crate::forum::resolve_post_id(&svc.state, &params.post_id).map_err(map_forum_err)?;
    let post = crate::forum::update_post(&svc.state, &params).map_err(map_forum_err)?;
    Ok(ForumUpdatePostResult { post })
}

pub(super) fn forum_delete(
    svc: &Service,
    params: ForumDeletePostParams,
) -> std::result::Result<ForumDeletePostResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Control, None)?;
    let post_id =
        crate::forum::resolve_post_id(&svc.state, &params.post_id).map_err(map_forum_err)?;
    let deleted = crate::forum::delete_post(&svc.state, &post_id).map_err(map_forum_err)?;
    Ok(ForumDeletePostResult { deleted })
}

pub(super) fn forum_favorite(
    svc: &Service,
    mut params: ForumFavoriteParams,
) -> std::result::Result<ForumFavoriteResult, ErrorObjectOwned> {
    check_origin(svc, params.origin.as_ref(), Permission::Message, None)?;
    let raw_ws = params.workspace.trim();
    if raw_ws.is_empty() {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "workspace cannot be empty",
        ));
    }
    let expanded_ws = expand_path(raw_ws);
    check_origin(
        svc,
        params.origin.as_ref(),
        Permission::Message,
        Some(&expanded_ws),
    )?;
    let mut resolved_ws = match expanded_ws.canonicalize() {
        Ok(canon) => canon.to_string_lossy().into_owned(),
        Err(e) if params.origin.is_some() => {
            return Err(rpc_error(
                RpcErrorCode::Invalid,
                format!("workspace {raw_ws}: {e}"),
            ));
        }
        Err(_) => expanded_ws.to_string_lossy().into_owned(),
    };
    if let Some(sid) = params
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if params.origin.is_some() {
            let _ = authorize_session(svc, params.origin.as_ref(), Permission::Message, sid, None)?;
        }
        if let Some(project) = history::project(&svc.state, sid)
            .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?
            .filter(|p| !p.trim().is_empty())
        {
            let proj_path = Path::new(&project);
            if params.origin.is_some() {
                check_origin(
                    svc,
                    params.origin.as_ref(),
                    Permission::Message,
                    Some(proj_path),
                )?;
            }
            resolved_ws = proj_path
                .canonicalize()
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or(project);
        }
    }
    params.workspace = resolved_ws;
    crate::forum::favorite_answer(&svc.state, &params).map_err(map_forum_err)
}

fn memory_context(
    svc: &Service,
    workspace: Option<&str>,
    config: Option<&str>,
) -> crate::memory::MemoryContext {
    let ws = workspace
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(expand_path);
    let explicit_cfg = config
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(expand_path)
        .or_else(|| svc.settings.config.clone());
    let cfg_path = explicit_cfg.clone().or_else(|| {
        Config::path(&Options {
            state_dir: Some(svc.state.clone()),
            ..Default::default()
        })
        .ok()
    });
    let trust = ws.as_deref().and_then(|ws_path| {
        let resolved = ws_path
            .canonicalize()
            .unwrap_or_else(|_| ws_path.to_path_buf());
        ProjectTrust::resolve(resolved, svc.state.clone()).ok()
    });
    let trusted = trust
        .as_ref()
        .is_some_and(|trust| trust.status == TrustStatus::Trusted);
    let memory_dir = if trusted {
        ws.as_deref().zip(trust).and_then(|(ws_path, trust)| {
            Config::load_with_trust(
                Options {
                    workspace: Some(ws_path.to_path_buf()),
                    config: explicit_cfg.clone(),
                    state_dir: Some(svc.state.clone()),
                    ..Default::default()
                },
                None,
                trust,
            )
            .ok()
            .and_then(|cfg| cfg.memory_dir.to_str().map(str::to_owned))
        })
    } else {
        None
    };
    let config_dir = cfg_path.as_deref().and_then(Path::parent);
    crate::memory::MemoryContext::from_paths(
        &svc.state,
        config_dir,
        ws.as_deref(),
        memory_dir.as_deref(),
        trusted,
    )
}

fn map_memory_err(err: Box<dyn std::error::Error>) -> ErrorObjectOwned {
    let msg = err.to_string();
    let code = if msg.starts_with("unknown memory ") || msg.starts_with("unknown session ") {
        RpcErrorCode::NotFound
    } else if msg.starts_with("invalid ") || msg.starts_with("ambiguous memory ") {
        RpcErrorCode::Invalid
    } else {
        RpcErrorCode::Failed
    };
    rpc_error(code, msg)
}

fn memory_info(record: crate::memory::MemoryRecord) -> MemoryInfo {
    MemoryInfo {
        id: record.id,
        scope: record.scope.as_str().to_owned(),
        workspace: record.workspace,
        kind: record.kind.as_str().to_owned(),
        title: record.title,
        content: record.content,
        tags: record.tags,
        importance: record.importance,
        pinned: record.pinned,
        auto_inject: record.auto_inject,
        source_session_id: record.source_session_id,
        file_path: record.file_path,
        is_overview: record.is_overview,
        created_at: record.created_at,
        updated_at: record.updated_at,
        last_accessed_at: record.last_accessed_at,
        access_count: record.access_count,
    }
}

fn memory_settings_info(settings: crate::memory::MemorySettings) -> MemorySettingsInfo {
    MemorySettingsInfo {
        mode: settings.mode.as_str().to_owned(),
        max_items: settings.max_items,
        max_chars: settings.max_chars,
    }
}

fn parse_opt_scope(
    raw: Option<&str>,
) -> std::result::Result<Option<crate::memory::MemoryScope>, ErrorObjectOwned> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::parse::<crate::memory::MemoryScope>)
        .transpose()
        .map_err(map_memory_err)
}

fn parse_opt_kind(
    raw: Option<&str>,
) -> std::result::Result<Option<crate::memory::MemoryKind>, ErrorObjectOwned> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::parse::<crate::memory::MemoryKind>)
        .transpose()
        .map_err(map_memory_err)
}

pub(super) fn memory_list(
    svc: &Service,
    params: MemoryListParams,
) -> std::result::Result<MemoryListResult, ErrorObjectOwned> {
    check_origin(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        params.workspace.as_deref().map(expand_path).as_deref(),
    )?;
    let ctx = memory_context(svc, params.workspace.as_deref(), None);
    let filter = crate::memory::MemoryListFilter {
        scope: parse_opt_scope(params.scope.as_deref())?,
        workspace: params
            .workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|w| expand_path(w).to_string_lossy().into_owned()),
        kind: parse_opt_kind(params.kind.as_deref())?,
        tag: params.tag,
        pinned: params.pinned,
        auto_inject: params.auto_inject,
        query: params.query,
        limit: params.limit,
        offset: params.offset,
    };
    let memories = crate::memory::list_memories(&ctx, &filter)
        .map_err(map_memory_err)?
        .into_iter()
        .map(memory_info)
        .collect();
    let settings = crate::memory::get_settings(&ctx).map_err(map_memory_err)?;
    Ok(MemoryListResult {
        memories,
        settings: memory_settings_info(settings),
    })
}

pub(super) fn memory_get(
    svc: &Service,
    params: MemoryIdParams,
) -> std::result::Result<MemoryInfo, ErrorObjectOwned> {
    check_origin(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        params.workspace.as_deref().map(expand_path).as_deref(),
    )?;
    let ctx = memory_context(svc, params.workspace.as_deref(), None);
    let record = crate::memory::get_memory(&ctx, &params.id).map_err(map_memory_err)?;
    Ok(memory_info(record))
}

pub(super) fn memory_create(
    svc: &Service,
    params: MemoryCreateParams,
) -> std::result::Result<MemoryInfo, ErrorObjectOwned> {
    check_origin(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        params.workspace.as_deref().map(expand_path).as_deref(),
    )?;
    if let (Some(origin), Some(id)) = (params.origin.as_ref(), params.source_session_id.as_deref())
    {
        authorize_session(svc, Some(origin), Permission::Read, id, None)?;
    }
    let ctx = memory_context(svc, params.workspace.as_deref(), None);
    let scope = params
        .scope
        .parse::<crate::memory::MemoryScope>()
        .map_err(map_memory_err)?;
    let kind = params
        .kind
        .parse::<crate::memory::MemoryKind>()
        .map_err(map_memory_err)?;
    let workspace = if scope == crate::memory::MemoryScope::Global {
        None
    } else {
        params
            .workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|w| expand_path(w).to_string_lossy().into_owned())
    };
    let input = crate::memory::CreateMemoryInput {
        scope,
        workspace,
        kind,
        title: params.title,
        content: params.content,
        tags: params.tags.unwrap_or_default(),
        importance: params.importance,
        pinned: params.pinned,
        auto_inject: params.auto_inject,
        source_session_id: params.source_session_id,
    };
    let record = crate::memory::create_memory(&ctx, &input).map_err(map_memory_err)?;
    Ok(memory_info(record))
}

pub(super) fn memory_update(
    svc: &Service,
    params: MemoryUpdateParams,
) -> std::result::Result<MemoryInfo, ErrorObjectOwned> {
    check_origin(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        params.workspace.as_deref().map(expand_path).as_deref(),
    )?;
    let ctx = memory_context(svc, params.workspace.as_deref(), None);
    let existing = crate::memory::get_memory(&ctx, &params.id).map_err(map_memory_err)?;
    let parsed_scope = parse_opt_scope(params.scope.as_deref())?;
    let parsed_kind = parse_opt_kind(params.kind.as_deref())?;
    let target_scope = parsed_scope.unwrap_or(existing.scope);
    // Allow UI callers to pass their active `workspace` for context when editing a global or overview memory.
    let workspace = if target_scope == crate::memory::MemoryScope::Global || existing.is_overview {
        None
    } else {
        params
            .workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|w| expand_path(w).to_string_lossy().into_owned())
    };
    let content = params
        .content
        .filter(|c| c.trim() != existing.content.trim());
    let input = crate::memory::UpdateMemoryInput {
        scope: parsed_scope,
        workspace,
        kind: parsed_kind,
        title: params.title,
        content,
        tags: params.tags,
        importance: params.importance,
        pinned: params.pinned,
        auto_inject: params.auto_inject,
    };
    let record = crate::memory::update_memory(&ctx, &params.id, &input).map_err(map_memory_err)?;
    Ok(memory_info(record))
}

pub(super) fn memory_delete(
    svc: &Service,
    params: MemoryIdParams,
) -> std::result::Result<MemoryDeleteResult, ErrorObjectOwned> {
    check_origin(
        svc,
        params.origin.as_ref(),
        Permission::Control,
        params.workspace.as_deref().map(expand_path).as_deref(),
    )?;
    let ctx = memory_context(svc, params.workspace.as_deref(), None);
    let deleted = crate::memory::delete_memory(&ctx, &params.id).map_err(map_memory_err)?;
    Ok(MemoryDeleteResult { deleted })
}

pub(super) fn memory_search(
    svc: &Service,
    params: MemorySearchParams,
) -> std::result::Result<MemorySearchResult, ErrorObjectOwned> {
    check_origin(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        params.workspace.as_deref().map(expand_path).as_deref(),
    )?;
    let ctx = memory_context(svc, params.workspace.as_deref(), None);
    let filter = crate::memory::MemoryListFilter {
        scope: parse_opt_scope(params.scope.as_deref())?,
        workspace: params
            .workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|w| expand_path(w).to_string_lossy().into_owned()),
        kind: parse_opt_kind(params.kind.as_deref())?,
        limit: params.limit,
        ..Default::default()
    };
    let hits = crate::memory::search_memories(&ctx, &params.query, &filter)
        .map_err(map_memory_err)?
        .into_iter()
        .map(|hit| MemoryHitInfo {
            memory: memory_info(hit.memory),
            reason: hit.reason,
            score: hit.score,
        })
        .collect();
    Ok(MemorySearchResult { hits })
}

pub(super) fn memory_settings(
    svc: &Service,
    params: MemorySettingsParams,
) -> std::result::Result<MemorySettingsInfo, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "memory/settings")?;
    let ctx = memory_context(svc, params.workspace.as_deref(), None);
    let settings = crate::memory::get_settings(&ctx).map_err(map_memory_err)?;
    Ok(memory_settings_info(settings))
}

pub(super) fn memory_set_settings(
    svc: &Service,
    params: MemorySetSettingsParams,
) -> std::result::Result<MemorySettingsInfo, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "memory/setSettings")?;
    let ctx = memory_context(svc, params.workspace.as_deref(), None);
    let current = crate::memory::get_settings(&ctx).map_err(map_memory_err)?;
    let mode = params
        .mode
        .parse::<crate::memory::MemoryMode>()
        .map_err(map_memory_err)?;
    let next = crate::memory::MemorySettings {
        mode,
        max_items: params.max_items.unwrap_or(current.max_items),
        max_chars: params.max_chars.unwrap_or(current.max_chars),
    };
    let saved = crate::memory::set_settings(&ctx, &next).map_err(map_memory_err)?;
    Ok(memory_settings_info(saved))
}

pub(super) fn memory_digest(
    svc: &Service,
    params: MemoryDigestParams,
) -> std::result::Result<MemoryDigestResult, ErrorObjectOwned> {
    check_origin(
        svc,
        params.origin.as_ref(),
        Permission::Read,
        params.workspace.as_deref().map(expand_path).as_deref(),
    )?;
    if let Some(origin) = params.origin.as_ref() {
        authorize_session(
            svc,
            Some(origin),
            if params.save == Some(true) {
                Permission::Control
            } else {
                Permission::Read
            },
            &params.session_id,
            params.workspace.as_deref(),
        )?;
    }
    let explicit_ws = params
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let ws_hint = match explicit_ws {
        Some(ws) => Some(ws),
        None => history::workspace(&svc.state, &params.session_id)
            .ok()
            .flatten(),
    };
    let ctx = memory_context(svc, ws_hint.as_deref(), None);
    let scope =
        parse_opt_scope(params.scope.as_deref())?.unwrap_or(crate::memory::MemoryScope::Project);
    let saved = params.save.unwrap_or(false);
    let records = crate::memory::digest_session(&ctx, &params.session_id, scope, saved)
        .map_err(map_memory_err)?;
    Ok(MemoryDigestResult {
        memories: records.into_iter().map(memory_info).collect(),
        saved,
    })
}

fn resolve_notify_kind(explicit: Option<&str>, parsed_url: &url::Url) -> &'static str {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return match raw.to_ascii_lowercase().as_str() {
            "feishu" | "lark" => "feishu",
            "wecom" => "wecom",
            "discord" => "discord",
            "slack" => "slack",
            "telegram" | "tg" => "telegram",
            _ => "webhook",
        };
    }
    let host = parsed_url
        .host_str()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if host == "feishu.cn"
        || host.ends_with(".feishu.cn")
        || host == "larksuite.com"
        || host.ends_with(".larksuite.com")
    {
        "feishu"
    } else if host == "qyapi.weixin.qq.com" {
        "wecom"
    } else if host == "discord.com"
        || host.ends_with(".discord.com")
        || host == "discordapp.com"
        || host.ends_with(".discordapp.com")
    {
        "discord"
    } else if host == "hooks.slack.com" {
        "slack"
    } else if host == "api.telegram.org" {
        "telegram"
    } else {
        "webhook"
    }
}

fn build_notify_payload(
    kind: &str,
    title: Option<&str>,
    text: &str,
    parsed_url: &url::Url,
) -> std::result::Result<serde_json::Value, ErrorObjectOwned> {
    let combined = match title {
        Some(t) => format!("**{t}**\n\n{text}"),
        None => text.to_owned(),
    };
    let payload = match kind {
        "feishu" => json!({
            "msg_type": "post",
            "content": {
                "post": {
                    "zh_cn": {
                        "title": title.unwrap_or(""),
                        "content": [[{ "tag": "text", "text": text }]]
                    }
                }
            }
        }),
        "wecom" => json!({
            "msgtype": "markdown",
            "markdown": { "content": combined }
        }),
        "discord" => json!({
            "content": combined.chars().take(1950).collect::<String>()
        }),
        "telegram" => {
            let chat_id = parsed_url
                .query_pairs()
                .find(|(k, _)| k == "chat_id")
                .map(|(_, v)| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    rpc_error(
                        RpcErrorCode::Invalid,
                        "telegram webhook url must include ?chat_id=...",
                    )
                })?;
            let tg_text = match title {
                Some(t) => format!("{t}\n\n{text}"),
                None => text.to_owned(),
            };
            json!({
                "chat_id": chat_id,
                "text": tg_text.chars().take(4096).collect::<String>(),
                "disable_web_page_preview": true,
            })
        }
        _ => json!({ "text": combined }),
    };
    Ok(payload)
}

fn redact_telegram_bot_token(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg;
    while let Some(pos) = rest.find("/bot") {
        let after_prefix = &rest[pos + 4..];
        let token_len = after_prefix
            .find(['/', '?', '#', ' ', '\t', '\r', '\n', ')', '"', '\''])
            .unwrap_or(after_prefix.len());
        out.push_str(&rest[..pos + 4]);
        if token_len > 0 {
            out.push_str("[REDACTED]");
            rest = &after_prefix[token_len..];
        } else {
            rest = after_prefix;
        }
    }
    out.push_str(rest);
    out
}

fn is_disallowed_notify_ip(ip: std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v4) => v4.is_link_local() || v4.is_unspecified(),
        std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80 || v6.is_unspecified(),
    }
}

async fn validate_notify_url(parsed_url: &url::Url) -> std::result::Result<(), ErrorObjectOwned> {
    let Some(host) = parsed_url.host() else {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "webhook url must include a host",
        ));
    };
    match host {
        url::Host::Ipv4(v4) => {
            if is_disallowed_notify_ip(std::net::IpAddr::V4(v4)) {
                return Err(rpc_error(
                    RpcErrorCode::Denied,
                    "webhook target IP is disallowed",
                ));
            }
        }
        url::Host::Ipv6(v6) => {
            if is_disallowed_notify_ip(std::net::IpAddr::V6(v6)) {
                return Err(rpc_error(
                    RpcErrorCode::Denied,
                    "webhook target IP is disallowed",
                ));
            }
        }
        url::Host::Domain(domain) => {
            if domain.eq_ignore_ascii_case("metadata.google.internal") {
                return Err(rpc_error(
                    RpcErrorCode::Denied,
                    "webhook target host is disallowed",
                ));
            }
            let port = parsed_url.port_or_known_default().unwrap_or(443);
            let addrs = tokio::net::lookup_host((domain, port)).await.map_err(|e| {
                rpc_error(
                    RpcErrorCode::Failed,
                    format!("resolve webhook host {domain}: {e}"),
                )
            })?;
            for addr in addrs {
                if is_disallowed_notify_ip(addr.ip()) {
                    return Err(rpc_error(
                        RpcErrorCode::Denied,
                        "webhook target resolves to a disallowed IP",
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(super) async fn notify_send(
    params: NotifySendParams,
) -> std::result::Result<NotifySendResult, ErrorObjectOwned> {
    reject_remote(params.origin.as_ref(), "notify/send")?;

    let url_raw = params.url.trim();
    if !(url_raw.starts_with("https://") || url_raw.starts_with("http://")) {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "webhook url must start with http:// or https://",
        ));
    }
    let parsed_url = url::Url::parse(url_raw)
        .map_err(|e| rpc_error(RpcErrorCode::Invalid, format!("invalid webhook url: {e}")))?;
    validate_notify_url(&parsed_url).await?;

    let text = params.text.trim();
    if text.is_empty() {
        return Err(rpc_error(
            RpcErrorCode::Invalid,
            "notification text cannot be empty",
        ));
    }

    let title = params
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let kind = resolve_notify_kind(params.kind.as_deref(), &parsed_url);
    let payload = build_notify_payload(kind, title, text, &parsed_url)?;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| rpc_error(RpcErrorCode::Failed, format!("build http client: {e}")))?;
    let resp = client
        .post(url_raw)
        .json(&payload)
        .send()
        .await
        .map_err(|e| {
            let msg = e.without_url().to_string();
            let safe_msg = if kind == "telegram"
                || parsed_url
                    .host_str()
                    .is_some_and(|h| h.eq_ignore_ascii_case("api.telegram.org"))
            {
                redact_telegram_bot_token(&msg)
            } else {
                msg
            };
            rpc_error(
                RpcErrorCode::Failed,
                format!("webhook request failed: {safe_msg}"),
            )
        })?;

    let status = resp.status().as_u16();
    let ok = resp.status().is_success();
    let raw_body = resp.text().await.unwrap_or_default();
    let body: String = raw_body.chars().take(512).collect();

    Ok(NotifySendResult { ok, status, body })
}

use super::types::{
    BotTemplates, BotTemplatesParams, SharedTask, TaskChange, TaskListParams, TaskListResult,
};
use praxis_policy::identity::Principal;

pub(super) fn bot_templates(
    svc: &Service,
    p: BotTemplatesParams,
    _: Option<ClientSurfaceInfo>,
    _: &Principal,
) -> std::result::Result<BotTemplates, ErrorObjectOwned> {
    check_origin(svc, p.origin.as_ref(), Permission::Read, None)?;
    let templates = serde_json::from_str(include_str!(
        "../../../../web/src/features/bots/templates.json"
    ))
    .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(BotTemplates { templates })
}

fn task_actor(principal: &Principal) -> &str {
    match principal {
        Principal::Agent { session, .. } => session,
        _ => "owner",
    }
}

pub(super) fn tasks_list(
    svc: &Service,
    mut p: TaskListParams,
    _: Option<ClientSurfaceInfo>,
    principal: &Principal,
) -> std::result::Result<TaskListResult, ErrorObjectOwned> {
    check_origin(svc, p.origin.as_ref(), Permission::Read, None)?;
    if p.assignee.as_deref() == Some("self") {
        p.assignee = Some(task_actor(principal).into());
    }
    let tasks = history::tasks::list(&svc.state, task_actor(principal), &p)
        .map_err(|e| map_op_err(OpError::classify(e)))?;
    Ok(TaskListResult { tasks })
}

pub(super) fn tasks_change(
    svc: &Service,
    mut p: TaskChange,
    _: Option<ClientSurfaceInfo>,
    principal: &Principal,
) -> std::result::Result<SharedTask, ErrorObjectOwned> {
    check_origin(svc, p.origin.as_ref(), Permission::Control, None)?;
    let actor = task_actor(principal);
    if let Some(target) = p.assignee.as_mut() {
        if target == "self" {
            *target = actor.into();
        }
        if !target.is_empty() && target != "owner" {
            *target =
                daemon::caller_target_op(svc, if actor == "owner" { "" } else { actor }, target)
                    .map_err(map_op_err)?;
            authorize_session(svc, p.origin.as_ref(), Permission::Control, target, None)?;
        }
    }
    let (claim, cached) = claim_id(svc, principal, p.client_msg_id.as_deref())?;
    if let Some(cached) = cached {
        return decode_cached(cached);
    }
    let task = history::tasks::change(&svc.state, actor, p)
        .map_err(|e| map_op_err(OpError::classify(e)))?;
    daemon::answered(claim, &json!(task))
        .map_err(|e| rpc_error(RpcErrorCode::Failed, e.to_string()))?;
    Ok(task)
}

#[cfg(test)]
mod tests {
    #[test]
    fn changed_lines_count_untracked_files_and_work_before_the_first_commit() {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        };
        run(&["init", "-q"]);
        let counts = || {
            let summary = super::git_summary(dir.path());
            (summary.added, summary.removed)
        };
        std::fs::write(dir.path().join("new.txt"), "a\nb\nc").unwrap();
        // No commit yet: the untracked file is all there is.
        assert_eq!(counts(), (3, 0));
        run(&["add", "new.txt"]);
        assert_eq!(counts(), (3, 0));
        run(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "x",
        ]);
        std::fs::write(dir.path().join("new.txt"), "a\n").unwrap();
        let summary = super::git_summary(dir.path());
        assert!(summary.branch.is_some());
        assert_eq!(summary.subject.as_deref(), Some("x"));
        run(&["checkout", "--detach", "-q"]);
        let detached = super::git_summary(dir.path());
        assert!(detached.branch.is_none());
        assert!(detached.commit.is_some());
        assert_eq!(detached.commit, summary.commit);
        std::fs::write(dir.path().join("other.txt"), "x\ny\n").unwrap();
        assert_eq!(counts(), (2, 2));
    }

    use super::list_workspace_files;

    #[test]
    fn list_workspace_files_preserves_utf8_paths_in_git_repo() {
        let root = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .arg("init")
            .status()
            .unwrap();
        assert!(status.success());
        let nested = root.path().join("文档");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("说明.md"), "hello").unwrap();

        let files = list_workspace_files(root.path());
        assert_eq!(files, vec!["文档/说明.md"]);
    }

    #[test]
    fn git_validators_reject_escapes_and_flags() {
        assert!(super::validate_git_rel_path("src/main.rs").is_ok());
        assert!(super::validate_git_rel_path(".").is_err());
        assert!(super::validate_git_rel_path("./").is_err());
        assert!(super::validate_git_rel_path("./src/main.rs").is_err());
        assert!(super::validate_git_rel_path(":/").is_err());
        assert!(super::validate_git_rel_path(":(top)src/main.rs").is_err());
        assert!(super::validate_git_rel_path("../secret").is_err());
        assert!(super::validate_git_rel_path("/etc/passwd").is_err());
        assert!(super::validate_git_rel_path("").is_err());

        assert!(super::validate_git_branch("feat/web-git").is_ok());
        assert!(super::validate_git_branch("--orphan").is_err());
        assert!(super::validate_git_branch("a..b").is_err());
        assert!(super::validate_git_branch("has space").is_err());

        // Flattened GitAction deserializes cleanly and still rejects unknown fields.
        let ok_stage: super::WorkspaceGitActionParams = serde_json::from_value(serde_json::json!({
            "workspace": "/tmp/ws",
            "action": "stage",
            "all": true,
            "paths": []
        }))
        .expect("stage params should deserialize");
        assert_eq!(ok_stage.workspace, "/tmp/ws");

        let ok_commit: super::WorkspaceGitActionParams =
            serde_json::from_value(serde_json::json!({
                "workspace": "/tmp/ws",
                "action": "commit",
                "message": "feat: test"
            }))
            .expect("commit params should deserialize");
        assert_eq!(ok_commit.workspace, "/tmp/ws");

        let ok_stash: super::WorkspaceGitActionParams = serde_json::from_value(serde_json::json!({
            "workspace": "/tmp/ws",
            "action": "stash",
            "pop": false,
            "message": "wip"
        }))
        .expect("stash params should deserialize");
        assert!(matches!(
            ok_stash.action,
            super::GitAction::Stash {
                pop: false,
                message: Some(ref m),
            } if m == "wip"
        ));
        let stash_json = serde_json::to_value(&ok_stash.action).expect("stash should serialize");
        assert_eq!(stash_json["action"], "stash");
        assert_eq!(stash_json["pop"], false);
        assert_eq!(stash_json["message"], "wip");

        let stash_pop: super::WorkspaceGitActionParams =
            serde_json::from_value(serde_json::json!({
                "workspace": "/tmp/ws",
                "action": "stash",
                "pop": true
            }))
            .expect("stash pop params should deserialize");
        assert!(matches!(
            stash_pop.action,
            super::GitAction::Stash {
                pop: true,
                message: None,
            }
        ));

        let bad: std::result::Result<super::WorkspaceGitActionParams, _> =
            serde_json::from_value(serde_json::json!({
                "workspace": "/tmp/ws",
                "action": "commit",
                "message": "feat: test",
                "unexpected_field": 1
            }));
        assert!(bad.is_err(), "unknown field must be rejected");
    }

    #[test]
    fn git_status_and_actions_handle_unborn_subdir_and_detached_head() {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-q"]);

        // Empty paths without `all: true` must be rejected.
        let stage_err = super::execute_git_action(
            dir.path(),
            super::GitAction::Stage {
                paths: vec![],
                all: false,
            },
        )
        .unwrap_err();
        assert!(stage_err.message().contains("no paths specified to stage"));

        let unstage_err = super::execute_git_action(
            dir.path(),
            super::GitAction::Unstage {
                paths: vec![],
                all: false,
            },
        )
        .unwrap_err();
        assert!(
            unstage_err
                .message()
                .contains("no paths specified to unstage")
        );

        // Subdirectory workspace reports workspace-relative paths only.
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.txt"), "hello\n").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "root\n").unwrap();
        let sub_status = super::collect_git_status(&sub);
        assert!(sub_status.is_repo);
        assert_eq!(sub_status.untracked, vec!["a.txt"]);

        // Unborn repo stage + unstage (single path and all).
        super::execute_git_action(
            dir.path(),
            super::GitAction::Stage {
                paths: vec!["outside.txt".into()],
                all: false,
            },
        )
        .unwrap();
        assert_eq!(super::collect_git_status(dir.path()).staged.len(), 1);
        super::execute_git_action(
            dir.path(),
            super::GitAction::Unstage {
                paths: vec!["outside.txt".into()],
                all: false,
            },
        )
        .unwrap();
        assert!(super::collect_git_status(dir.path()).staged.is_empty());

        super::execute_git_action(
            dir.path(),
            super::GitAction::Stage {
                paths: vec!["outside.txt".into()],
                all: false,
            },
        )
        .unwrap();
        super::execute_git_action(
            dir.path(),
            super::GitAction::Unstage {
                paths: vec![],
                all: true,
            },
        )
        .unwrap();
        assert!(super::collect_git_status(dir.path()).staged.is_empty());

        // Commit, rename unstage, and detached HEAD branch filtering.
        run(&["add", "outside.txt"]);
        run(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "init",
        ]);
        run(&["mv", "outside.txt", "renamed.txt"]);
        super::execute_git_action(
            dir.path(),
            super::GitAction::Unstage {
                paths: vec!["renamed.txt".into()],
                all: false,
            },
        )
        .unwrap();
        assert!(super::collect_git_status(dir.path()).staged.is_empty());

        run(&["checkout", "--detach", "-q"]);
        let detached = super::collect_git_status(dir.path());
        assert!(detached.branch.is_none());
        assert!(!detached.branches.is_empty());
        assert!(detached.branches.iter().all(|b| !b.starts_with('(')));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_workspace_paths_distinguish_owner_symlinks_and_remote_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let ext = dir.path().join("ext");
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        std::fs::create_dir_all(&ext).unwrap();
        std::fs::write(ext.join("shared.txt"), "shared").unwrap();
        std::os::unix::fs::symlink(&ext, ws.join("linked_dir")).unwrap();
        std::os::unix::fs::symlink(ext.join("shared.txt"), ws.join("linked.txt")).unwrap();
        let root = ws.canonicalize().unwrap();

        // Owner allows workspace symlinks pointing outside root and external abs read-only paths.
        let (resolved, rel) =
            super::resolve_workspace_file(&root, "linked.txt", true, false).unwrap();
        assert_eq!(resolved, ext.join("shared.txt").canonicalize().unwrap());
        assert_eq!(rel, "linked.txt");

        let (ext_resolved, ext_rel) = super::resolve_workspace_file(
            &root,
            ext.join("shared.txt").to_str().unwrap(),
            true,
            true,
        )
        .unwrap();
        assert_eq!(ext_resolved, ext.join("shared.txt").canonicalize().unwrap());
        assert!(ext_rel.ends_with("/ext/shared.txt"));

        // Owner also accepts `file:///` URLs (including `#L...` fragments), while remote denies them.
        let file_url = format!("file://{}#L10-L20", ext.join("shared.txt").display());
        let (url_resolved, _) =
            super::resolve_workspace_file(&root, &file_url, true, true).unwrap();
        assert_eq!(url_resolved, ext.join("shared.txt").canonicalize().unwrap());
        assert!(super::resolve_workspace_file(&root, &file_url, false, false).is_err());

        // `FILE:///~/...` strips `#fragment` / `?query` and percent-decodes UTF-8 paths.
        assert_eq!(
            super::parse_owner_file_url("FILE:///~/docs/my%20note.md#L10-L20").as_deref(),
            Some("~/docs/my note.md")
        );
        assert_eq!(
            super::parse_owner_file_url("file://localhost/~/docs/%E4%B8%AD%E6%96%87.md?raw=1#L5")
                .as_deref(),
            Some("~/docs/中文.md")
        );
        assert_eq!(
            super::parse_owner_file_url("FILE:///~#L1").as_deref(),
            Some("~")
        );
        let spaced_file = ext.join("my note.md");
        std::fs::write(&spaced_file, "note").unwrap();
        let spaced_url = format!(
            "FILE://{}#L10-L20",
            spaced_file.display().to_string().replace(' ', "%20")
        );
        let (spaced_resolved, _) =
            super::resolve_workspace_file(&root, &spaced_url, true, true).unwrap();
        assert_eq!(spaced_resolved, spaced_file.canonicalize().unwrap());

        // Owner relative `..` escaping workspace is still rejected.
        assert!(super::resolve_workspace_file(&root, "../ext/shared.txt", true, true).is_err());

        // Remote rejects both symlink escapes and external absolute paths.
        assert!(super::resolve_workspace_file(&root, "linked.txt", false, false).is_err());
        assert!(
            super::resolve_workspace_file(
                &root,
                ext.join("shared.txt").to_str().unwrap(),
                false,
                false,
            )
            .is_err()
        );

        // New file creation allows symlinked parent dir, but blocks `.git/` and `..` escape.
        let (new_target, new_rel) =
            super::resolve_workspace_new_file(&root, "linked_dir/created.txt").unwrap();
        assert_eq!(new_target, ext.canonicalize().unwrap().join("created.txt"));
        assert_eq!(new_rel, "linked_dir/created.txt");
        assert!(super::resolve_workspace_new_file(&root, ".git/config").is_err());
        assert!(super::resolve_workspace_new_file(&root, "../outside.txt").is_err());

        // Direct skill lookup follows symlinks when `follow_links` is true.
        let skills_root = ws.join(".agents/skills");
        let ext_skill = ext.join("my-skill");
        std::fs::create_dir_all(&skills_root).unwrap();
        std::fs::create_dir_all(&ext_skill).unwrap();
        std::fs::write(
            ext_skill.join("SKILL.md"),
            "---\nname: my-skill\ndescription: demo\n---\nbody\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&ext_skill, skills_root.join("my-skill")).unwrap();
        assert!(super::try_read_direct_skill(&skills_root, "my-skill", false).is_none());
        let skill = super::try_read_direct_skill(&skills_root, "my-skill", true)
            .expect("symlinked skill should be found")
            .unwrap();
        assert_eq!(skill.name, "my-skill");
    }

    #[test]
    fn notify_ssrf_blocks_link_local_and_unspecified_ips() {
        for blocked in [
            "169.254.169.254",
            "169.254.0.1",
            "0.0.0.0",
            "::",
            "fe80::1",
            "febf::1",
            "::ffff:169.254.169.254",
            "::ffff:0.0.0.0",
        ] {
            let ip: std::net::IpAddr = blocked.parse().unwrap();
            assert!(
                super::is_disallowed_notify_ip(ip),
                "{blocked} should be blocked"
            );
        }
        for allowed in ["127.0.0.1", "::1", "8.8.8.8", "2606:4700:4700::1111"] {
            let ip: std::net::IpAddr = allowed.parse().unwrap();
            assert!(
                !super::is_disallowed_notify_ip(ip),
                "{allowed} should be allowed"
            );
        }
    }

    #[test]
    fn notify_telegram_kind_payload_and_token_redaction() {
        let tg_url =
            url::Url::parse("https://api.telegram.org/bot123:abc/sendMessage?chat_id=42").unwrap();
        assert_eq!(super::resolve_notify_kind(None, &tg_url), "telegram");
        assert_eq!(
            super::resolve_notify_kind(Some("telegram"), &tg_url),
            "telegram"
        );
        assert_eq!(super::resolve_notify_kind(Some("tg"), &tg_url), "telegram");

        let payload =
            super::build_notify_payload("telegram", Some("Build"), "Passed", &tg_url).unwrap();
        assert_eq!(payload["chat_id"], "42");
        assert_eq!(payload["text"], "Build\n\nPassed");
        assert_eq!(payload["disable_web_page_preview"], true);

        let long_text = "a".repeat(4500);
        let long_payload =
            super::build_notify_payload("telegram", None, &long_text, &tg_url).unwrap();
        assert_eq!(long_payload["chat_id"], "42");
        assert_eq!(long_payload["text"].as_str().unwrap().chars().count(), 4096);
        assert_eq!(long_payload["disable_web_page_preview"], true);

        let no_chat_url =
            url::Url::parse("https://api.telegram.org/bot123:abc/sendMessage").unwrap();
        assert!(super::build_notify_payload("telegram", None, "hi", &no_chat_url).is_err());

        let raw_err = "error sending request for url (https://api.telegram.org/bot123456:SECRET_TOKEN/sendMessage?chat_id=42): connection closed";
        let redacted = super::redact_telegram_bot_token(raw_err);
        assert!(!redacted.contains("123456:SECRET_TOKEN"));
        assert!(redacted.contains("https://api.telegram.org/bot[REDACTED]/sendMessage?chat_id=42"));

        let feishu_url = "https://open.feishu.cn/open-apis/bot/v2/hook/abc";
        assert_eq!(super::redact_telegram_bot_token(feishu_url), feishu_url);
    }

    #[test]
    fn parse_gh_pr_view_json_handles_checks_reviews_and_limits() {
        let long_body = "x".repeat(2050);
        let mut reviews = Vec::new();
        // Empty APPROVED review should be ignored.
        reviews.push(serde_json::json!({
            "author": { "login": "alice" },
            "body": "",
            "state": "APPROVED",
            "submittedAt": "2026-01-01T00:00:00Z"
        }));
        // Empty CHANGES_REQUESTED review should be kept.
        reviews.push(serde_json::json!({
            "author": { "login": "bob" },
            "body": "",
            "state": "CHANGES_REQUESTED",
            "submittedAt": "2026-01-01T01:00:00Z"
        }));
        // 22 issue comments so total = 23 -> truncated to most recent 20.
        let mut comments = Vec::new();
        for i in 0..22 {
            comments.push(serde_json::json!({
                "author": { "login": format!("user{i}") },
                "body": if i == 21 { long_body.clone() } else { format!("c{i}") },
                "createdAt": format!("2026-01-02T{:02}:00:00Z", i)
            }));
        }

        let payload = serde_json::json!({
            "number": 42,
            "title": "feat: add pr rpc",
            "url": "https://github.com/org/repo/pull/42",
            "state": "OPEN",
            "isDraft": false,
            "mergeable": "MERGEABLE",
            "reviewDecision": "CHANGES_REQUESTED",
            "headRefName": "feat/pr-rpc",
            "baseRefName": "main",
            "statusCheckRollup": [
                {
                    "__typename": "CheckRun",
                    "name": "cargo test",
                    "status": "COMPLETED",
                    "conclusion": "SUCCESS",
                    "detailsUrl": "https://github.com/org/repo/actions/runs/1",
                    "workflowName": "CI"
                },
                {
                    "__typename": "StatusContext",
                    "context": "lint/clippy",
                    "state": "FAILURE",
                    "targetUrl": "https://ci.example.com/2"
                }
            ],
            "reviews": reviews,
            "comments": comments
        });

        let bytes = serde_json::to_vec(&payload).unwrap();
        let pr = super::parse_gh_pr_view_json(&bytes).unwrap();
        assert_eq!(pr.number, 42);
        assert_eq!(pr.head_branch, "feat/pr-rpc");
        assert_eq!(pr.base_branch, "main");
        assert_eq!(pr.checks.len(), 2);
        assert_eq!(pr.checks[0].name, "cargo test");
        assert_eq!(pr.checks[0].state, "COMPLETED");
        assert_eq!(pr.checks[0].conclusion.as_deref(), Some("SUCCESS"));
        assert_eq!(pr.checks[0].workflow.as_deref(), Some("CI"));
        assert_eq!(pr.checks[1].name, "lint/clippy");
        assert_eq!(pr.checks[1].state, "FAILURE");
        assert_eq!(pr.checks[1].conclusion, None);
        assert_eq!(
            pr.checks[1].url.as_deref(),
            Some("https://ci.example.com/2")
        );

        assert_eq!(pr.review_comments.len(), 20);
        // Oldest kept comment should be c2 (after dropping bob + c0 + c1).
        assert_eq!(pr.review_comments[0].body, "c2");
        assert_eq!(
            pr.review_comments.last().unwrap().body.chars().count(),
            2000
        );

        assert!(super::validate_pr_branch("feat/ok").is_ok());
        assert!(super::validate_pr_branch("-bad").is_err());
        assert!(super::validate_pr_branch("bad\nbranch").is_err());

        let tail = super::tail_utf8_bytes("你好世界abcdef", 8);
        assert_eq!(tail, "abcdef");
        let tail_exact = super::tail_utf8_bytes("你好世界abcdef", 9);
        assert_eq!(tail_exact, "界abcdef");

        let large_log = "prefix-line\n".repeat(10_000) + "FINAL_TAIL_MARKER\n";
        let tail_bytes = super::read_tail_capped(std::io::Cursor::new(large_log.as_bytes()), 64);
        let tail_str = String::from_utf8_lossy(&tail_bytes);
        let final_tail = super::tail_utf8_bytes(&tail_str, 32);
        assert!(final_tail.ends_with("FINAL_TAIL_MARKER\n"));
        assert!(final_tail.len() <= 32);

        let mut sleep_cmd = std::process::Command::new("sh");
        sleep_cmd.args(["-c", "sleep 5"]);
        let timed_out = super::run_cmd_bounded(
            sleep_cmd,
            std::time::Duration::from_millis(50),
            super::OutputCap::Head(1024),
            super::OutputCap::Head(1024),
            "gh",
        )
        .unwrap_err();
        assert_eq!(timed_out.kind(), std::io::ErrorKind::TimedOut);

        let ok_action: super::WorkspacePrActionParams = serde_json::from_value(serde_json::json!({
            "workspace": "/tmp/ws",
            "action": "failed_logs"
        }))
        .unwrap();
        assert_eq!(ok_action.action, super::WorkspacePrActionKind::FailedLogs);
        assert_eq!(ok_action.base, None);
        let create_with_base: super::WorkspacePrActionParams =
            serde_json::from_value(serde_json::json!({
                "workspace": "/tmp/ws",
                "action": "create",
                "base": "release/v1"
            }))
            .unwrap();
        assert_eq!(create_with_base.base.as_deref(), Some("release/v1"));

        let tmp = tempfile::tempdir().unwrap();
        let normal_repo = tmp.path().join("repo");
        std::fs::create_dir_all(normal_repo.join(".git")).unwrap();
        assert!(!super::is_git_worktree(&normal_repo));
        let linked_wt = tmp.path().join("wt");
        std::fs::create_dir_all(&linked_wt).unwrap();
        std::fs::write(
            linked_wt.join(".git"),
            "gitdir: /tmp/repo/.git/worktrees/wt\n",
        )
        .unwrap();
        assert!(super::is_git_worktree(&linked_wt));

        assert!(
            serde_json::from_value::<super::WorkspacePrActionParams>(serde_json::json!({
                "workspace": "/tmp/ws",
                "action": "merge",
                "extra": true
            }))
            .is_err()
        );
    }

    #[test]
    fn workspace_create_persists_subdir_in_workspace_list_until_deleted() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let repo = root.path().join("repo");
        let sub = repo.join("frontend");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(status.success());

        let svc = crate::daemon::test_service(&state, None);
        let create_params = || super::WorkspaceCreateParams {
            path: sub.to_string_lossy().into_owned(),
            git_init: Some(false),
            trust: Some(true),
            origin: None,
        };
        let created = super::workspace_create(&svc, create_params()).unwrap();
        assert!(!created.git_initialized);
        assert!(created.trusted);
        // Repeating creation deduplicates in custom_workspaces.json and list.
        super::workspace_create(&svc, create_params()).unwrap();

        let repo_canon = repo.canonicalize().unwrap().to_string_lossy().into_owned();
        let sub_canon = sub.canonicalize().unwrap().to_string_lossy().into_owned();
        let list = super::workspace_list(&svc, Default::default())
            .unwrap()
            .workspaces;
        assert!(list.contains(&repo_canon));
        assert_eq!(list.iter().filter(|p| *p == &sub_canon).count(), 1);

        std::fs::remove_dir_all(&sub).unwrap();
        let after_delete = super::workspace_list(&svc, Default::default())
            .unwrap()
            .workspaces;
        assert!(after_delete.contains(&repo_canon));
        assert!(!after_delete.contains(&sub_canon));
    }

    #[test]
    fn workspace_create_git_init_initializes_nested_repo_subdir() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let repo = root.path().join("repo");
        let sub = repo.join("new-project");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(status.success());

        let svc = crate::daemon::test_service(&state, None);
        let res = super::workspace_create(
            &svc,
            super::WorkspaceCreateParams {
                path: sub.to_string_lossy().into_owned(),
                git_init: Some(true),
                trust: Some(true),
                origin: None,
            },
        )
        .unwrap();
        assert!(res.created);
        assert!(res.git_initialized);
        assert!(res.trusted);
        assert!(sub.join(".git").exists());

        // Calling again on the new repo root skips git init.
        let second = super::workspace_create(
            &svc,
            super::WorkspaceCreateParams {
                path: sub.to_string_lossy().into_owned(),
                git_init: Some(true),
                trust: Some(true),
                origin: None,
            },
        )
        .unwrap();
        assert!(!second.created);
        assert!(!second.git_initialized);
    }

    #[test]
    fn config_show_keeps_last_published_version_and_reports_the_queried_file_error() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let ws = root.path().join("ws");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let cfg = root.path().join("config.toml");
        let other = root.path().join("other.toml");
        std::fs::write(&cfg, "[agents]\nmax_running = 2\n").unwrap();
        let svc = crate::daemon::test_service(&state, Some(cfg.clone()));
        let show = |path: &std::path::Path| {
            super::config_show(
                &svc,
                crate::rpc::types::ConfigShowParams {
                    workspace: Some(ws.display().to_string()),
                    config: Some(path.display().to_string()),
                    sources: Some(true),
                    state_dir_cli: None,
                    env: None,
                    origin: None,
                },
            )
            .unwrap()
        };
        let first = show(&cfg);
        let first_version = first["version"].as_str().unwrap().to_owned();
        assert_eq!(first["fields"]["agents.max_running"]["value"], "2");
        assert_eq!(first["stale"], false);
        assert!(first["error"].is_null());

        // A valid edit reaches the publisher; older cached views are dropped.
        std::fs::write(&cfg, "[agents]\nmax_running = 90\n").unwrap();
        assert_eq!(svc.agents().max_running, Some(90));
        std::fs::write(&cfg, "not valid toml = [").unwrap();
        let broken = show(&cfg);
        let publication = svc.config_publication();
        assert_eq!(broken["stale"], true);
        assert_eq!(broken["error"].as_str(), publication.error.as_deref());
        assert_eq!(
            broken["version"].as_str(),
            Some(publication.version.as_str())
        );
        assert_ne!(broken["version"].as_str(), Some(first_version.as_str()));
        assert_eq!(broken["fields"]["agents.max_running"]["value"], "90");

        // A different file reports its own error, not the daemon file's.
        std::fs::write(&other, "other invalid = [").unwrap();
        let other_shown = show(&other);
        let error = other_shown["error"].as_str().unwrap();
        assert!(error.contains("other.toml"), "{error}");
        assert!(!error.contains("config.toml"), "{error}");
        assert_eq!(other_shown["stale"], false);
        assert!(other_shown["fields"].as_object().unwrap().is_empty());
    }
}
