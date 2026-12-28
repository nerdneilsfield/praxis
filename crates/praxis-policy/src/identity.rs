//! Identity comes from the trusted transport. Message provenance stays separate.
use praxis_protocol::protocol::Origin;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Principal {
    Owner { device: Option<String> },
    Bridge(Origin),
    Agent { session: String, mcp: bool },
}

impl Principal {
    pub fn message_scope(&self) -> String {
        match self {
            Self::Owner { device: None } => String::new(),
            Self::Owner { device: Some(id) } => format!("owner:{id}"),
            // Preserve the existing durable Bridge namespace across upgrades.
            Self::Bridge(origin) => {
                serde_json::json!({"channel":origin.channel,"user":origin.user}).to_string()
            }
            Self::Agent { session, .. } => format!("agent:{session}"),
        }
    }

    pub fn permits_rpc(&self, method: &str) -> bool {
        match self {
            Self::Owner { .. } => true,
            // These use caller-only parameter types with no Bridge policy hook.
            Self::Bridge(_) => {
                !method.starts_with("agent/")
                    && (!method.starts_with("bot/")
                        || matches!(method, "bot/create" | "bot/update" | "bot/templates"))
                    && method != "relay/manage"
                    && method != "workspace/trustDefault"
                    && !matches!(
                        method,
                        "session/inbox"
                            | "session/enqueue"
                            | "session/peers"
                            | "session/peerStatus"
                            | "session/send"
                            | "session/peerCancel"
                            | "session/peerControl"
                            | "session/events"
                            | "session/arm_auto"
                            | "session/ask"
                            | "session/questionReply"
                            | "session/watch"
                            | "session/cancelDelivery"
                    )
            }
            Self::Agent { mcp: true, .. } => matches!(
                method,
                "agent/list"
                    | "agent/spawn"
                    | "agent/wait"
                    | "agents/profiles"
                    | "artifacts/list"
                    | "artifacts/read"
                    | "control/apply"
                    | "daemon/status"
                    | "forum/get"
                    | "forum/list"
                    | "forum/post"
                    | "forum/reply"
                    | "tasks/list"
                    | "tasks/change"
                    | "memory/create"
                    | "memory/delete"
                    | "memory/list"
                    | "memory/search"
                    | "memory/update"
                    | "ports/close"
                    | "ports/forward"
                    | "ports/list"
                    | "session/askUser"
                    | "session/handoff"
                    | "session/historyAround"
                    | "session/peers"
                    | "session/resolve"
                    | "session/search"
                    | "session/send"
                    | "session/show"
                    | "sessions/list"
                    | "skills/list"
                    | "skills/read"
            ),
            // Interpreter host operations still pass through their caller/target checks.
            Self::Agent { mcp: false, .. } => matches!(
                method,
                "agent/cancel"
                    | "agent/events"
                    | "agent/list"
                    | "agent/reuse"
                    | "agent/send"
                    | "agent/spawn"
                    | "agent/status"
                    | "agent/wait"
                    | "artifacts/get"
                    | "artifacts/list"
                    | "artifacts/read"
                    | "group/add"
                    | "group/cancel"
                    | "group/get"
                    | "group/members"
                    | "group/send"
                    | "group/wait"
                    | "inbox/delivery"
                    | "jobs/get"
                    | "jobs/list"
                    | "jobs/read"
                    | "jobs/start"
                    | "jobs/stop"
                    | "memory/get"
                    | "memory/create"
                    | "memory/delete"
                    | "memory/list"
                    | "memory/search"
                    | "memory/update"
                    | "ports/close"
                    | "ports/forward"
                    | "ports/list"
                    | "tasks/list"
                    | "tasks/change"
                    | "schedule/add"
                    | "schedule/cancelWait"
                    | "schedule/list"
                    | "schedule/remove"
                    | "schedule/runs"
                    | "schedule/update"
                    | "session/ask"
                    | "session/arm_auto"
                    | "session/callOutput"
                    | "session/cancelDelivery"
                    | "session/create"
                    | "session/enqueue"
                    | "session/events"
                    | "session/fork"
                    | "session/handoff"
                    | "session/handoffRead"
                    | "session/historyAround"
                    | "session/inbox"
                    | "session/peerCancel"
                    | "session/peerControl"
                    | "session/peerHistory"
                    | "session/peers"
                    | "session/peerStatus"
                    | "session/questionReply"
                    | "session/search"
                    | "session/send"
                    | "session/unwatch"
                    | "session/watch"
                    | "session/watches"
                    | "workspace/list"
            ),
        }
    }
}
