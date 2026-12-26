//! Schedule RPC values: user-managed plans and system quota-recovery wakes.

use crate::protocol::Origin;
use crate::values::ScheduleKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

/// Why a schedule exists. Only user plans are listed and edited through the
/// normal plan surface; quota recovery wakes belong to the quota use case.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SchedulePurpose {
    #[default]
    User,
    QuotaPark,
}

impl SchedulePurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::QuotaPark => "quota_park",
        }
    }
}

impl FromStr for SchedulePurpose {
    type Err = Box<dyn std::error::Error>;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "user" => Ok(Self::User),
            "quota_park" => Ok(Self::QuotaPark),
            "quota-park" => Ok(Self::QuotaPark),
            other => Err(format!("unknown schedule purpose {other:?}").into()),
        }
    }
}

/// Parameters for `schedule/add`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleAddParams {
    /// Target session id, name, prefix, or `"parent"`.
    pub session_id: String,
    pub prompt: String,
    pub kind: ScheduleKind,
    pub spec: String,
    /// Calling session id when invoked from a running turn (`None` for CLI/TUI).
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
    /// Optional idempotency key scoped by `origin`; retried adds reuse the
    /// original schedule instead of creating a duplicate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_msg_id: Option<String>,
}

/// One scheduled task returned by `schedule/add`, `schedule/list` and
/// `schedule/update`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleInfo {
    pub id: String,
    pub session_id: String,
    pub prompt: String,
    pub kind: ScheduleKind,
    pub spec: String,
    /// Next trigger time in Unix epoch milliseconds.
    pub next_at: i64,
    /// Optimistic concurrency revision. Every atomic update or claim advances it.
    pub version: u64,
    /// User-managed plan or system quota-recovery wake.
    #[serde(default)]
    pub purpose: SchedulePurpose,
    pub created_by: Option<String>,
    /// Creation time in Unix epoch milliseconds.
    pub created_at: i64,
    /// Set when a retried `schedule/add` or `schedule/update` matched an earlier
    /// `client_msg_id` and returned the original result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<bool>,
}

/// Parameters for `schedule/list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleListParams {
    #[serde(default)]
    pub session_id: Option<String>,
    /// Calling session id when invoked from a running turn.
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
    /// Include system quota-recovery wakes. Defaults to user plans only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_system: Option<bool>,
}

/// Result for `schedule/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleListResult {
    pub schedules: Vec<ScheduleInfo>,
}

/// Parameters for `schedule/update`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleUpdateParams {
    pub id: String,
    /// Revision the caller last saw. A mismatch returns a `conflict` error.
    pub version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ScheduleKind>,
    /// Must be supplied together with `kind` when the cadence changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<String>,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
    /// Optional idempotency key scoped by `origin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_msg_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleRunsParams {
    pub schedule_id: Option<String>,
    pub session_id: Option<String>,
    pub caller: Option<String>,
    pub before: Option<i64>,
    pub limit: Option<usize>,
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleRun {
    pub id: i64,
    pub schedule_id: String,
    pub session_id: String,
    pub prompt: String,
    pub scheduled_at: i64,
    pub queued_at: i64,
    pub seq: i64,
    pub delivered_at: Option<String>,
    pub turn_id: Option<String>,
    pub status: String,
    pub result: Option<String>,
    pub elapsed_seconds: Option<i64>,
    pub tokens: Option<i64>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleRunsResult {
    pub items: Vec<ScheduleRun>,
    pub next_before: Option<i64>,
}

/// Parameters for `schedule/remove`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleRemoveParams {
    pub id: String,
    /// Revision the caller last saw. A mismatch returns a `conflict` error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    /// Calling session id when invoked from a running turn.
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `schedule/cancelWait`: explicitly cancel a session's
/// quota-recovery wake without touching user-managed plans.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleCancelWaitParams {
    /// Session whose quota-recovery wake should be cancelled.
    pub session_id: String,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ScheduleCancelWaitResult {
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_id: Option<String>,
}
