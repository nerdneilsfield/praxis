//! JSON Schema export for `praxis daemon schema`.

use crate::{PROTOCOL_VERSION, protocol as types, values};
use schemars::SchemaGenerator;
use serde_json::{Map, Value, json};

/// Build the complete JSON Schema document describing all RPC methods,
/// subscriptions, notifications, and error payloads.
pub fn document() -> Value {
    let mut generator = SchemaGenerator::default();

    let mut methods = Map::new();
    let mut add = |name: &str, params: Value, result: Value| {
        methods.insert(
            name.to_owned(),
            json!({ "params": params, "result": result }),
        );
    };

    add(
        "tasks/list",
        generator
            .subschema_for::<types::TaskListParams>()
            .to_value(),
        generator
            .subschema_for::<types::TaskListResult>()
            .to_value(),
    );
    add(
        "tasks/change",
        generator.subschema_for::<types::TaskChange>().to_value(),
        generator.subschema_for::<types::SharedTask>().to_value(),
    );
    add(
        "bot/templates",
        generator
            .subschema_for::<types::BotTemplatesParams>()
            .to_value(),
        generator.subschema_for::<types::BotTemplates>().to_value(),
    );
    let p = generator
        .subschema_for::<types::InitializeParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::InitializeResult>()
        .to_value();
    add("initialize", p, r);

    let p = generator
        .subschema_for::<types::DaemonStatusParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::DaemonStatusResult>()
        .to_value();
    add("daemon/status", p, r);
    add(
        "relay/manage",
        generator
            .subschema_for::<types::RelayManageParams>()
            .to_value(),
        generator
            .subschema_for::<types::RelayManageResult>()
            .to_value(),
    );

    let r = generator
        .subschema_for::<types::DaemonStopResult>()
        .to_value();
    add("daemon/stop", Value::Null, r);

    let p = generator
        .subschema_for::<types::DaemonLogsParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::DaemonLogsResult>()
        .to_value();
    add("daemon/logs", p, r);

    let p = generator
        .subschema_for::<types::TurnStartParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::TurnStartResult>()
        .to_value();
    add("turn/start", p, r);

    let p = generator
        .subschema_for::<types::TurnCancelParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::TurnCancelResult>()
        .to_value();
    add("turn/cancel", p, r);

    let p = generator
        .subschema_for::<types::InboxQueueParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::InboxQueueResult>()
        .to_value();
    add("inbox/queue", p.clone(), r.clone());
    add("inbox/inject", p, r);
    add(
        "session/inbox",
        generator
            .subschema_for::<types::SenderInboxParams>()
            .to_value(),
        generator
            .subschema_for::<types::SessionPendingResult>()
            .to_value(),
    );
    add(
        "inbox/move",
        generator
            .subschema_for::<types::InboxMoveParams>()
            .to_value(),
        generator
            .subschema_for::<types::SessionPendingResult>()
            .to_value(),
    );
    add(
        "inbox/resume",
        generator
            .subschema_for::<types::SessionIdParams>()
            .to_value(),
        generator
            .subschema_for::<types::SessionPendingResult>()
            .to_value(),
    );
    add(
        "inbox/pause",
        generator
            .subschema_for::<types::SessionIdParams>()
            .to_value(),
        generator
            .subschema_for::<types::SessionPendingResult>()
            .to_value(),
    );

    let p = generator
        .subschema_for::<types::InboxSteerParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::InboxSteerResult>()
        .to_value();
    add("inbox/steer", p, r);

    let p = generator
        .subschema_for::<types::InboxRedirectParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::InboxRedirectResult>()
        .to_value();
    add("inbox/redirect", p, r);

    let p = generator
        .subschema_for::<types::InboxDismissParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::InboxDismissResult>()
        .to_value();
    add("inbox/dismiss", p, r);

    let p = generator
        .subschema_for::<types::InboxDismissParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::AgentSendResult>()
        .to_value();
    add("inbox/delivery", p, r);

    let p = generator
        .subschema_for::<types::CancelDeliveryParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::AgentSendResult>()
        .to_value();
    add("session/cancelDelivery", p, r);

    let p = generator
        .subschema_for::<types::ControlApplyParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ControlApplyResult>()
        .to_value();
    add("control/apply", p, r);

    let p = generator
        .subschema_for::<types::DecisionGetParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::DecisionGetResult>()
        .to_value();
    add("decision/get", p, r);

    let p = generator
        .subschema_for::<types::DecisionAnswerParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::DecisionAnswerResult>()
        .to_value();
    add("decision/answer", p, r);

    let p = generator
        .subschema_for::<types::SessionCreateParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionCreateResult>()
        .to_value();
    add("session/create", p, r);
    add(
        "bot/create",
        generator
            .subschema_for::<types::BotCreateParams>()
            .to_value(),
        generator
            .subschema_for::<types::SessionCreateResult>()
            .to_value(),
    );
    let delivery = |op: &str, fields: &[&str]| {
        let mut properties = json!({"op": {"const": op}});
        for name in fields {
            properties[*name] = json!({"type": "string", "minLength": 1});
        }
        if op == "identity" {
            properties["bot_id"] = json!({"type": "string", "minLength": 1});
        }
        if op == "review" {
            properties["review_version"] = json!({"type":"integer", "minimum":1});
        }
        if op == "grant" {
            properties["scopes"] = json!({
                "type":"array", "uniqueItems":true, "minItems":1,
                "items":{"enum":["send", "steer", "stop", "review", "create"]},
                "if":{"contains":{"enum":["review", "create"]}},
                "then":{"contains":{"const":"send"}}
            });
        }
        let required: Vec<_> = std::iter::once("op")
            .chain(fields.iter().copied())
            .collect();
        json!({"type": "object", "properties": properties, "required": required})
    };
    add(
        "bot/delivery",
        json!({"oneOf": [
            delivery("identity", &[]), delivery("grants", &[]),
            delivery("grant", &["source_key", "bot_id", "session_id"]),
            delivery("revoke", &["grant_id"]),
            delivery("bind", &["bot_id", "grant_id", "target_key", "session_id", "address"]),
            delivery("send", &["bot_id", "grant_id", "delivery_id", "text"]),
            delivery("discover", &["bot_id", "grant_id", "delivery_id"]),
            delivery("create", &["bot_id", "grant_id", "delivery_id"]),
            delivery("steer", &["bot_id", "grant_id", "delivery_id", "turn_id", "text"]),
            delivery("stop", &["bot_id", "grant_id", "delivery_id", "turn_id"]),
            delivery("review", &["bot_id", "grant_id", "delivery_id", "parent_id", "review_version", "text"]),
            delivery("status", &["bot_id", "grant_id", "delivery_id", "parent_id"]),
            delivery("result", &["bot_id", "grant_id", "delivery_id", "parent_id"]),
            delivery("followup", &["bot_id", "grant_id", "delivery_id", "text"]),
            delivery("get", &["bot_id", "delivery_id"]), delivery("list", &["bot_id"])
        ]}),
        json!({"type": "object", "properties": {
            "public_key": {"type":"string"}, "grant_id": {"type":"string"},
            "delivery_id": {"type":"string"}, "status": {"type":"string"},
            "receipt": {"type":["object","null"]}, "grants": {"type":"array"},
            "targets": {"type":"array"}, "deliveries": {"type":"array"}
        }}),
    );
    add(
        "bot/update",
        generator
            .subschema_for::<types::BotUpdateParams>()
            .to_value(),
        generator.subschema_for::<types::EmptyResult>().to_value(),
    );

    let p = generator
        .subschema_for::<types::SessionIdParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionRevertResult>()
        .to_value();
    add("session/revert", p, r);

    let p = generator
        .subschema_for::<types::SessionForkParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionForkResult>()
        .to_value();
    add("session/revertFork", p.clone(), r.clone());
    let preview = generator.subschema_for::<serde_json::Value>().to_value();
    add("session/revertPreview", p.clone(), preview.clone());
    add("session/redoPreview", p.clone(), preview);
    add(
        "session/redo",
        p.clone(),
        serde_json::json!({
            "type": "object", "required": ["session_id"],
            "properties": {"session_id": {"type": "string"}}
        }),
    );
    add("session/fork", p, r);

    let p = generator
        .subschema_for::<types::SessionEnqueueParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("session/enqueue", p, r);

    let p = generator
        .subschema_for::<types::SessionIdParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("session/arm_auto", p, r);

    let p = generator
        .subschema_for::<types::SessionBtwParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionBtwResult>()
        .to_value();
    add("session/btw", p, r);
    let p = generator
        .subschema_for::<types::SessionRewriteParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionRewriteResult>()
        .to_value();
    add("session/rewrite", p, r);

    let p = generator
        .subschema_for::<types::SessionBtwCancelParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("session/btwCancel", p, r);

    let p = generator
        .subschema_for::<types::SessionsListParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionsListResult>()
        .to_value();
    add("sessions/list", p, r);

    let p = generator
        .subschema_for::<types::SessionDiffParams>()
        .to_value();
    add("session/diff", p, json!({"type":"object"}));
    let p = generator
        .subschema_for::<types::SessionReviewParams>()
        .to_value();
    add("session/review", p, json!({"type":"object"}));

    let p = generator
        .subschema_for::<types::MarkReadParams>()
        .to_value();
    let r = generator.subschema_for::<types::UnreadStatus>().to_value();
    add("session/markRead", p, r);

    for query in ["session/recap", "session/compactions"] {
        let p = generator
            .subschema_for::<types::SessionIdParams>()
            .to_value();
        add(query, p, json!({"type":"array","items":{"type":"object"}}));
    }

    for query in [
        "session/worktree",
        "session/show",
        "session/usage",
        "session/context",
    ] {
        let p = generator
            .subschema_for::<types::SessionIdParams>()
            .to_value();
        add(query, p, json!({ "type": "object" }));
    }

    let p = generator
        .subschema_for::<types::SessionIdParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionReplyResult>()
        .to_value();
    add("session/reply", p, r);

    let p = generator
        .subschema_for::<types::SessionIdParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionPendingResult>()
        .to_value();
    add("session/pending", p, r);

    let p = generator
        .subschema_for::<types::SessionHistoryParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionHistoryResult>()
        .to_value();
    add("session/history", p, r);

    let p = generator
        .subschema_for::<types::SessionSearchParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionSearchResult>()
        .to_value();
    add("session/search", p, r);

    let p = generator
        .subschema_for::<types::SessionHistoryPageParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionHistoryPageResult>()
        .to_value();
    add("session/historyPage", p, r);

    let p = generator
        .subschema_for::<types::SessionHistoryAroundParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionHistoryAroundResult>()
        .to_value();
    add("session/historyAround", p, r);

    let p = generator
        .subschema_for::<types::SessionBlobParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionBlobResult>()
        .to_value();
    add("session/blob", p, r);

    let p = generator
        .subschema_for::<types::SessionUploadWriteParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionUploadWriteResult>()
        .to_value();
    add("session/uploadWrite", p, r);

    let p = generator
        .subschema_for::<types::SessionUploadStatusParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionUploadStatusResult>()
        .to_value();
    add("session/uploadStatus", p, r);

    let p = generator
        .subschema_for::<types::SessionExportParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionExportResult>()
        .to_value();
    add("session/export", p, r);

    let p = generator
        .subschema_for::<types::SessionImportPreviewParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionImportPreviewResult>()
        .to_value();
    add("session/importPreview", p, r);

    let p = generator
        .subschema_for::<types::SessionImportParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionImportResult>()
        .to_value();
    add("session/import", p, r);
    let p = generator
        .subschema_for::<types::ExternalImportParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ExternalImportResult>()
        .to_value();
    add("external/import", p, r);
    let p = generator
        .subschema_for::<types::ExternalReadParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ExternalReadResult>()
        .to_value();
    add("external/read", p, r);
    let p = generator
        .subschema_for::<types::ExternalListParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ExternalListResult>()
        .to_value();
    add("external/list", p, r);

    let p = generator
        .subschema_for::<types::ModelsListParams>()
        .to_value();
    add("models/list", p, json!({ "type": "object" }));

    let p = generator
        .subschema_for::<types::WorkspaceListParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspaceListResult>()
        .to_value();
    add("workspace/list", p, r);

    let p = generator
        .subschema_for::<types::WorkspaceTrustParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspaceTrustResult>()
        .to_value();
    add("workspace/trust", p, r);
    let p = generator
        .subschema_for::<types::WorkspaceTrustDefaultParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspaceTrustDefaultResult>()
        .to_value();
    add("workspace/trustDefault", p, r);

    let p = generator
        .subschema_for::<types::WorkspaceCreateParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspaceCreateResult>()
        .to_value();
    add("workspace/create", p, r);

    let p = generator
        .subschema_for::<types::WorkspaceDiffParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspaceDiffResult>()
        .to_value();
    let git = generator
        .subschema_for::<types::WorkspaceGitResult>()
        .to_value();
    add("workspace/git", p.clone(), git);
    add("workspace/diff", p, r);

    let p = generator
        .subschema_for::<types::WorkspaceGitStatusParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspaceGitStatusResult>()
        .to_value();
    add("workspace/gitStatus", p, r);

    let p = generator
        .subschema_for::<types::WorkspaceGitActionParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspaceGitActionResult>()
        .to_value();
    add("workspace/gitAction", p, r);

    let p = generator
        .subschema_for::<types::WorkspacePrStatusParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspacePrStatusResult>()
        .to_value();
    add("workspace/prStatus", p, r);

    let p = generator
        .subschema_for::<types::WorkspacePrActionParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspacePrActionResult>()
        .to_value();
    add("workspace/prAction", p, r);

    let p = generator
        .subschema_for::<types::WorkspaceCompleteParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspaceCompleteResult>()
        .to_value();
    add("workspace/complete", p, r);

    let p = generator
        .subschema_for::<types::WorkspaceFileReadParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspaceFileReadResult>()
        .to_value();
    add("workspace/fileRead", p, r);
    add(
        "workspace/documentPreview",
        generator
            .subschema_for::<types::DocumentPreviewParams>()
            .to_value(),
        generator
            .subschema_for::<types::DocumentPreviewResult>()
            .to_value(),
    );

    let p = generator
        .subschema_for::<types::WorkspaceFileReadChunkParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspaceFileReadChunkResult>()
        .to_value();
    add("workspace/fileReadChunk", p, r);

    let p = generator
        .subschema_for::<types::WorkspaceFileWriteParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkspaceFileWriteResult>()
        .to_value();
    add("workspace/fileWrite", p, r);

    let p = generator
        .subschema_for::<types::ConfigShowParams>()
        .to_value();
    add("config/show", p, json!({ "type": "object" }));
    let p = generator
        .subschema_for::<types::DefaultsParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WorkbenchDefaults>()
        .to_value();
    add("config/defaults", p.clone(), r.clone());
    add(
        "models/images",
        p,
        generator.subschema_for::<Vec<String>>().to_value(),
    );
    add(
        "config/setDefault",
        generator
            .subschema_for::<types::SetDefaultParams>()
            .to_value(),
        r,
    );

    let p = generator
        .subschema_for::<types::WorkspaceConfigParams>()
        .to_value();
    add("skills/list", p, json!({ "type": "object" }));

    let p = generator
        .subschema_for::<types::SkillsReadParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SkillsReadResult>()
        .to_value();
    add("skills/read", p, r);

    let p = generator
        .subschema_for::<types::WorkspaceConfigParams>()
        .to_value();
    add("mcp/list", p, json!({ "type": "object" }));

    let p = generator
        .subschema_for::<types::McpToolsParams>()
        .to_value();
    let r = generator.subschema_for::<Vec<types::McpTool>>().to_value();
    add("mcp/tools", p, r);

    let p = generator
        .subschema_for::<types::DoctorRunParams>()
        .to_value();
    add("doctor/run", p, json!({ "type": "object" }));

    let p = generator
        .subschema_for::<types::AuthStatusParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::AuthStatusResult>()
        .to_value();
    add("auth/status", p, r);

    let r_empty = generator.subschema_for::<types::EmptyResult>().to_value();
    let p = generator.subschema_for::<types::AuthUseParams>().to_value();
    add("auth/use", p, r_empty.clone());

    let p = generator
        .subschema_for::<types::AuthLogoutParams>()
        .to_value();
    add("auth/logout", p, r_empty);

    let p = generator
        .subschema_for::<types::SessionResolveParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionResolveResult>()
        .to_value();
    add("session/resolve", p, r);

    let p = generator
        .subschema_for::<types::SessionNameParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionNameResult>()
        .to_value();
    add("session/name", p, r);

    let p = generator
        .subschema_for::<types::SessionArchiveParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionArchiveResult>()
        .to_value();
    add("session/archive", p, r);

    let p = generator
        .subschema_for::<types::SessionIdParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionDiscardResult>()
        .to_value();
    add("session/discard", p, r);

    let p = generator
        .subschema_for::<types::SessionWatchesParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionWatchesResult>()
        .to_value();
    add("session/watches", p, r);

    let p = generator
        .subschema_for::<types::SessionUnwatchParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("session/unwatch", p, r);

    let p = generator
        .subschema_for::<types::AgentSpawnParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::AgentSpawnResult>()
        .to_value();
    add("agent/spawn", p, r);

    let p = generator
        .subschema_for::<types::SessionWorktreeRemoveParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("session/worktreeRemove", p, r);

    let p = generator
        .subschema_for::<types::AgentCallerParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::AgentListResult>()
        .to_value();
    add("agent/list", p, r);

    let p = generator
        .subschema_for::<types::AgentTargetParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::AgentStatusResult>()
        .to_value();
    add("agent/status", p, r);

    let p = generator
        .subschema_for::<types::AgentReuseParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::AgentSpawnResult>()
        .to_value();
    add("agent/reuse", p, r);

    let p = generator
        .subschema_for::<types::AgentSendParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::AgentSendResult>()
        .to_value();
    add("agent/send", p, r);

    let p = generator
        .subschema_for::<types::AgentCancelParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("agent/cancel", p, r);

    let p = generator
        .subschema_for::<types::AgentCallerParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionPeersResult>()
        .to_value();
    add("session/peers", p, r);

    let p = generator
        .subschema_for::<types::AgentTargetParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionPeerStatusResult>()
        .to_value();
    add("session/peerStatus", p, r);

    let p = generator
        .subschema_for::<types::PeerHistoryParams>()
        .to_value();
    let r = generator
        .subschema_for::<Vec<serde_json::Value>>()
        .to_value();
    add("session/peerHistory", p, r);

    let p = generator
        .subschema_for::<types::CallOutputParams>()
        .to_value();
    let r = generator.subschema_for::<types::OutputPage>().to_value();
    add("session/callOutput", p, r);

    let p = generator
        .subschema_for::<types::AgentSendParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::AgentSendResult>()
        .to_value();
    add("session/send", p, r);

    let p = generator
        .subschema_for::<types::SessionQuestionReplyParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("session/questionReply", p, r);

    let p = generator
        .subschema_for::<types::SessionAskUserParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionAskUserResult>()
        .to_value();
    add("session/askUser", p, r);

    let p = generator
        .subschema_for::<types::GroupListParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::GroupListResult>()
        .to_value();
    add("group/list", p, r);

    let p = generator
        .subschema_for::<types::GroupNameParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::GroupGetResult>()
        .to_value();
    add("group/get", p, r);

    let p = generator
        .subschema_for::<types::GroupAddParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("group/add", p, r);

    let p = generator
        .subschema_for::<types::GroupNameParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::GroupMembersResult>()
        .to_value();
    add("group/members", p, r);

    let p = generator
        .subschema_for::<types::GroupSendParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::GroupSendResult>()
        .to_value();
    add("group/send", p, r);

    let p = generator
        .subschema_for::<types::GroupNameParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::GroupCancelResult>()
        .to_value();
    add("group/cancel", p, r);

    let p = generator
        .subschema_for::<types::AgentCancelParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("session/peerCancel", p, r);

    let p = generator
        .subschema_for::<types::SessionPeerControlParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ControlApplyResult>()
        .to_value();
    add("session/peerControl", p, r);

    let p = generator
        .subschema_for::<types::SessionWatchParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionWatchResult>()
        .to_value();
    add("session/watch", p, r);

    let p = generator
        .subschema_for::<types::ScheduleAddParams>()
        .to_value();
    let r = generator.subschema_for::<types::ScheduleInfo>().to_value();
    add("schedule/add", p, r);

    let p = generator
        .subschema_for::<types::ScheduleUpdateParams>()
        .to_value();
    let r = generator.subschema_for::<types::ScheduleInfo>().to_value();
    add("schedule/update", p, r);

    let p = generator
        .subschema_for::<types::ScheduleListParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ScheduleListResult>()
        .to_value();
    add("schedule/list", p, r);
    let p = generator
        .subschema_for::<types::ScheduleRunsParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ScheduleRunsResult>()
        .to_value();
    add("schedule/runs", p, r);

    let p = generator
        .subschema_for::<types::ScheduleRemoveParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("schedule/remove", p, r);

    let p = generator
        .subschema_for::<types::ScheduleCancelWaitParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ScheduleCancelWaitResult>()
        .to_value();
    add("schedule/cancelWait", p, r);

    let p = generator
        .subschema_for::<types::JobsStartParams>()
        .to_value();
    let r = generator.subschema_for::<types::JobInfo>().to_value();
    add("jobs/start", p, r);

    let p = generator
        .subschema_for::<types::JobsListParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::JobsListResult>()
        .to_value();
    add("jobs/list", p, r);

    let p = generator.subschema_for::<types::JobsGetParams>().to_value();
    let r = generator.subschema_for::<types::JobInfo>().to_value();
    add("jobs/get", p, r);

    let p = generator
        .subschema_for::<types::JobsReadParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::JobsReadResult>()
        .to_value();
    add("jobs/read", p, r);

    let p = generator
        .subschema_for::<types::JobsStopParams>()
        .to_value();
    let r = generator.subschema_for::<types::JobInfo>().to_value();
    add("jobs/stop", p, r);

    let p = generator
        .subschema_for::<types::SessionWebSearchesParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::SessionWebSearchesResult>()
        .to_value();
    add("session/webSearches", p, r);

    let p = generator
        .subschema_for::<types::SessionHandoffParams>()
        .to_value();
    let r = generator.subschema_for::<types::HandoffResult>().to_value();
    add("session/handoff", p, r);

    let p = generator
        .subschema_for::<types::SessionHandoffReadParams>()
        .to_value();
    let r = generator.subschema_for::<types::HandoffResult>().to_value();
    add("session/handoffRead", p, r);

    let p = generator
        .subschema_for::<types::WebSearchParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WebSearchRpcResult>()
        .to_value();
    add("web/search", p, r);

    let p = generator
        .subschema_for::<types::WebFetchParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::WebFetchResult>()
        .to_value();
    add("web/fetch", p, r);

    let p = generator
        .subschema_for::<types::WebScrapeParams>()
        .to_value();
    let r = generator
        .subschema_for::<values::WebScrapeResult>()
        .to_value();
    add("web/scrape", p, r);

    let p = generator.subschema_for::<types::WebMapParams>().to_value();
    let r = generator.subschema_for::<values::WebMapResult>().to_value();
    add("web/map", p, r);

    let p = generator
        .subschema_for::<types::WebCrawlParams>()
        .to_value();
    let r = generator
        .subschema_for::<values::WebCrawlResult>()
        .to_value();
    add("web/crawl", p, r);

    let p = generator
        .subschema_for::<types::ArtifactsListParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ArtifactsListResult>()
        .to_value();
    add("artifacts/list", p, r);

    let p = generator
        .subschema_for::<types::ArtifactsGetParams>()
        .to_value();
    let r = generator.subschema_for::<types::ArtifactInfo>().to_value();
    add("artifacts/get", p, r);

    let p = generator
        .subschema_for::<types::ArtifactsReadParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ArtifactReadResult>()
        .to_value();
    add("artifacts/read", p, r);

    let p = generator
        .subschema_for::<types::UiPanelsParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::UiPanelsResult>()
        .to_value();
    add("ui/panels", p, r);

    let p = generator
        .subschema_for::<types::AgentsProfilesParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::AgentsProfilesResult>()
        .to_value();
    add("agents/profiles", p, r);

    let p = generator
        .subschema_for::<types::TerminalCreateParams>()
        .to_value();
    let r = generator.subschema_for::<types::TerminalInfo>().to_value();
    add("terminal/create", p, r);

    let p = generator
        .subschema_for::<types::TerminalListParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::TerminalListResult>()
        .to_value();
    add("terminal/list", p, r);

    let p = generator
        .subschema_for::<types::TerminalWriteParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("terminal/write", p, r);

    let p = generator
        .subschema_for::<types::TerminalResizeParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("terminal/resize", p, r);

    let p = generator
        .subschema_for::<types::TerminalCloseParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("terminal/close", p, r);

    let p = generator
        .subschema_for::<types::ForumListParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ForumListResult>()
        .to_value();
    add("forum/list", p, r);

    let p = generator
        .subschema_for::<types::ForumGetParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ForumGetResult>()
        .to_value();
    add("forum/get", p, r);

    let p = generator
        .subschema_for::<types::ForumCreatePostParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ForumCreatePostResult>()
        .to_value();
    add("forum/post", p, r);

    let p = generator
        .subschema_for::<types::ForumCreateReplyParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ForumCreateReplyResult>()
        .to_value();
    add("forum/reply", p, r);

    let p = generator
        .subschema_for::<types::ForumUpdatePostParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ForumUpdatePostResult>()
        .to_value();
    add("forum/update", p, r);

    let p = generator
        .subschema_for::<types::ForumDeletePostParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ForumDeletePostResult>()
        .to_value();
    add("forum/delete", p, r);

    let p = generator
        .subschema_for::<types::ForumFavoriteParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ForumFavoriteResult>()
        .to_value();
    add("forum/favorite", p, r);

    let p = generator
        .subschema_for::<types::PortsForwardParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::ForwardedPortInfo>()
        .to_value();
    add("ports/forward", p, r);

    let p = generator
        .subschema_for::<types::PortsListParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::PortsListResult>()
        .to_value();
    add("ports/list", p, r);

    let p = generator.subschema_for::<types::PortsIdParams>().to_value();
    let r = generator
        .subschema_for::<types::ForwardedPortInfo>()
        .to_value();
    add("ports/get", p.clone(), r.clone());
    add("ports/close", p, r);

    let p = generator
        .subschema_for::<types::PortsTunnelWriteParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("ports/tunnelWrite", p, r);

    let p = generator
        .subschema_for::<types::PortsTunnelCloseParams>()
        .to_value();
    let r = generator.subschema_for::<types::EmptyResult>().to_value();
    add("ports/tunnelClose", p, r);

    let p = generator
        .subschema_for::<types::MemoryListParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::MemoryListResult>()
        .to_value();
    add("memory/list", p, r);

    let p = generator
        .subschema_for::<types::MemoryIdParams>()
        .to_value();
    let r = generator.subschema_for::<types::MemoryInfo>().to_value();
    add("memory/get", p.clone(), r.clone());

    let del_r = generator
        .subschema_for::<types::MemoryDeleteResult>()
        .to_value();
    add("memory/delete", p, del_r);

    let p = generator
        .subschema_for::<types::MemoryCreateParams>()
        .to_value();
    add("memory/create", p, r.clone());

    let p = generator
        .subschema_for::<types::MemoryUpdateParams>()
        .to_value();
    add("memory/update", p, r);

    let p = generator
        .subschema_for::<types::MemorySearchParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::MemorySearchResult>()
        .to_value();
    add("memory/search", p, r);

    let p = generator
        .subschema_for::<types::MemorySettingsParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::MemorySettingsInfo>()
        .to_value();
    add("memory/settings", p, r.clone());

    let p = generator
        .subschema_for::<types::MemorySetSettingsParams>()
        .to_value();
    add("memory/setSettings", p, r);

    let p = generator
        .subschema_for::<types::MemoryDigestParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::MemoryDigestResult>()
        .to_value();
    add("memory/digest", p, r);

    let p = generator
        .subschema_for::<types::NotifySendParams>()
        .to_value();
    let r = generator
        .subschema_for::<types::NotifySendResult>()
        .to_value();
    add("notify/send", p, r);

    let subscriptions = json!({
        "models/fingerprint": {
            "unsubscribe": "models/fingerprintCancel",
            "notification_method": "models/fingerprintEvent",
            "params": generator.subschema_for::<types::FingerprintParams>().to_value(),
            "notification": generator.subschema_for::<types::FingerprintEvent>().to_value(),
        },
        "session/subscribe": {
            "unsubscribe": "session/unsubscribe",
            "notification_method": "session/notification",
            "params": generator.subschema_for::<types::SessionSubscribeParams>().to_value(),
            "notification": generator.subschema_for::<types::SessionNotification>().to_value(),
        },
        "session/btwSubscribe": {
            "unsubscribe": "session/btwUnsubscribe",
            "notification_method": "session/btwNotification",
            "params": generator.subschema_for::<types::SessionBtwParams>().to_value(),
            "notification": generator.subschema_for::<types::SessionBtwNotification>().to_value(),
        },
        "events/watch": {
            "unsubscribe": "events/unwatch",
            "notification_method": "events/notification",
            "params": generator.subschema_for::<types::EventsWatchParams>().to_value(),
            "notification": generator.subschema_for::<types::WatchNotification>().to_value(),
        },
        "agent/wait": {
            "unsubscribe": "agent/wait/unwait",
            "notification_method": "agent/wait/notification",
            "params": generator.subschema_for::<types::AgentWaitParams>().to_value(),
            "notification": generator.subschema_for::<types::AgentWaitNotification>().to_value(),
        },
        "session/ask": {
            "unsubscribe": "session/ask/unwait",
            "notification_method": "session/ask/notification",
            "params": generator.subschema_for::<types::SessionAskParams>().to_value(),
            "notification": generator.subschema_for::<types::SessionAskNotification>().to_value(),
        },
        "group/wait": {
            "unsubscribe": "group/wait/unwait",
            "notification_method": "group/wait/notification",
            "params": generator.subschema_for::<types::GroupWaitParams>().to_value(),
            "notification": generator.subschema_for::<types::GroupWaitNotification>().to_value(),
        },
        "agent/events": {
            "unsubscribe": "agent/events/unwatch",
            "notification_method": "agent/events/notification",
            "params": generator.subschema_for::<types::PeerEventsParams>().to_value(),
            "notification": generator.subschema_for::<types::SessionNotification>().to_value(),
        },
        "session/events": {
            "unsubscribe": "session/events/unwatch",
            "notification_method": "session/events/notification",
            "params": generator.subschema_for::<types::PeerEventsParams>().to_value(),
            "notification": generator.subschema_for::<types::SessionNotification>().to_value(),
        },
        "terminal/subscribe": {
            "unsubscribe": "terminal/unsubscribe",
            "notification_method": "terminal/output",
            "params": generator.subschema_for::<types::TerminalSubscribeParams>().to_value(),
            "notification": generator.subschema_for::<types::TerminalOutputNotification>().to_value(),
        },
        "ports/tunnel": {
            "unsubscribe": "ports/tunnelUnsubscribe",
            "notification_method": "ports/tunnelData",
            "params": generator.subschema_for::<types::PortsTunnelParams>().to_value(),
            "notification": generator.subschema_for::<types::PortsTunnelNotification>().to_value(),
        }
    });

    let error_data = generator.subschema_for::<types::RpcErrorData>().to_value();
    let defs = generator.take_definitions(true);

    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "protocol": PROTOCOL_VERSION,
        "methods": methods,
        "subscriptions": subscriptions,
        "error": { "code": -32000, "data": error_data },
        "$defs": defs,
    })
}
