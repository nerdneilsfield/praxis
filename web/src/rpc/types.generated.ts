/* eslint-disable */
// AUTO-GENERATED from `praxis daemon schema`. Run `bun run gen:types` to refresh.

/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TaskStatus".
 */
export type TaskStatus = "pending" | "in_progress" | "blocked" | "done" | "cancelled";
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TaskAction".
 */
export type TaskAction = "create" | "update" | "claim" | "assign";
/**
 * Execution state of a supervised bridge process.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "BridgeState".
 */
export type BridgeState = "running" | "exited" | "failed";
/**
 * Device management on the authenticated owner's current connection.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "RelayManageParams".
 */
export type RelayManageParams =
  | {
      op: "list";
    }
  | {
      op: "pair";
      site: string;
      app?: string | null;
    }
  | {
      op: "poll";
      invitation: string;
    }
  | {
      op: "confirm";
      invitation: string;
      device: string;
    }
  | {
      op: "cancel";
      invitation: string;
    }
  | {
      op: "revoke";
      device: string;
    };
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "RelayManageResult".
 */
export type RelayManageResult =
  | {
      state: "sites";
      sites: RelaySite[];
      errors: string[];
    }
  | {
      state: "invitation";
      invitation: string;
      url: string;
      qr?: string | null;
      ttl_secs: number;
    }
  | {
      state: "waiting";
    }
  | {
      state: "confirm";
      device: string;
    }
  | {
      state: "paired";
      device: string;
    }
  | {
      state: "cancelled";
    }
  | {
      state: "revoked";
    };
/**
 * An operation that opens a turn. The writer gives it a turn id.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TurnOp".
 */
export type TurnOp =
  | {
      message: string;
    }
  | {
      continue: {
        failed_seq?: number | null;
      };
    }
  | {
      compact: {
        instructions?: string | null;
      };
    }
  | {
      refine: {
        global: boolean;
      };
    }
  | {
      distill: {
        goal: string;
        global?: boolean;
      };
    }
  | {
      execute: {
        python: boolean;
        command: string;
      };
    };
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SenderAction".
 */
export type SenderAction =
  | {
      action: "list";
    }
  | {
      action: "edit";
      seq: number;
      text: string;
    }
  | {
      action: "move";
      seq: number;
      before?: number | null;
    }
  | {
      action: "remove";
      seq: number;
    };
/**
 * An operation the session writer runs without opening a turn.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ControlOp".
 */
export type ControlOp =
  | {
      set_model: string;
    }
  | {
      set_effort: string;
    }
  | {
      set_fast: boolean | null;
    }
  | {
      set_goal: {
        text: string;
        check?: string | null;
      };
    }
  | {
      clear_goal: {};
    }
  | {
      start_auto: {
        turns?: number | null;
        time_ms?: number | null;
        cost_usd?: number | null;
        goal?: string | null;
        unlimited?: boolean;
        overnight?: boolean;
        interval_ms?: number | null;
      };
    }
  | {
      stop_auto: {};
    }
  | {
      fold: {
        through?: number | null;
      };
    }
  | {
      unfold: {};
    }
  | {
      pin: number;
    }
  | {
      unpin: number;
    }
  | {
      reload: {};
    }
  | {
      set_todo: TodoInput[];
    }
  | {
      set_mode: Mode;
    }
  | {
      set_acp_config: {
        config_id: string;
        value: string;
      };
    }
  | {
      set_permissions: {
        sandbox: SandboxMode;
        approval: Approval;
        network?: boolean | null;
        gpu?: boolean | null;
        writable_roots?: string[] | null;
      };
    };
/**
 * One entry a caller supplies to `SetTodo` or `praxis.todo.set`: a plain
 * text, or an object with optional id and status.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TodoInput".
 */
export type TodoInput =
  | string
  | {
      id?: number | null;
      text?: string;
      status?: string | null;
      phase?: string | null;
      notes?: string | null;
    };
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "Mode".
 */
export type Mode = "build" | "plan";
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SandboxMode".
 */
export type SandboxMode = "off" | "workspace-write" | "read-only";
/**
 * How to handle a request to run outside the sandbox.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "Approval".
 */
export type Approval = "on-request" | "auto" | "never";
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForkBoundary".
 */
export type ForkBoundary = "before" | "after";
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "RewriteContext".
 */
export type RewriteContext = "draft" | "session" | "workspace";
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "BotScope".
 */
export type BotScope = "global" | "workspace";
/**
 * Execution state of a session.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionRunState".
 */
export type SessionRunState = "running" | "idle";
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SearchSort".
 */
export type SearchSort = "recent" | "relevance";
/**
 * Project trust state.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TrustStatusKind".
 */
export type TrustStatusKind = "trusted" | "untrusted" | "unset" | "changed";
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DiffScope".
 */
export type DiffScope = "head" | "staged" | "unstaged" | "untracked" | "commit";
/**
 * Status of `workspace/diff`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceDiffStatus".
 */
export type WorkspaceDiffStatus = "changes" | "clean" | "empty_repository" | "not_repository";
/**
 * Parameters for `workspace/gitAction`.
 *
 * Unknown fields are rejected by the flattened `GitAction` enum (`deny_unknown_fields`).
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceGitActionParams".
 */
export type WorkspaceGitActionParams = {
  workspace: string;
  origin?: Origin | null;
} & WorkspaceGitActionParams1;
export type WorkspaceGitActionParams1 =
  | {
      action: "stage";
      paths?: string[];
      all?: boolean;
    }
  | {
      action: "unstage";
      paths?: string[];
      all?: boolean;
    }
  | {
      action: "commit";
      message: string;
      amend?: boolean;
    }
  | {
      action: "pull";
      rebase?: boolean;
    }
  | {
      action: "push";
      set_upstream?: boolean;
    }
  | {
      action: "checkout";
      branch: string;
      create?: boolean;
    }
  | {
      action: "discard";
      path: string;
    }
  | {
      action: "stash";
      pop?: boolean;
      message?: string | null;
    };
/**
 * Action kind requested through `workspace/prAction`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspacePrActionKind".
 */
export type WorkspacePrActionKind = "create" | "failed_logs" | "merge";
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DefaultChange".
 */
export type DefaultChange =
  | {
      model: string | null;
    }
  | {
      effort: string | null;
    }
  | {
      fallback: string[];
    }
  | {
      image: string | null;
    }
  | {
      fast: {
        model: string;
        enabled?: boolean | null;
      };
    }
  | {
      timeouts: {
        [k: string]: number;
      };
    };
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ReuseCompact".
 */
export type ReuseCompact = "auto" | "always" | "never";
/**
 * How a scheduled prompt repeats.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleKind".
 */
export type ScheduleKind = "at" | "every" | "cron";
/**
 * Why a schedule exists. Only user plans are listed and edited through the
 * normal plan surface; quota recovery wakes belong to the quota use case.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SchedulePurpose".
 */
export type SchedulePurpose = "user" | "quota_park";
/**
 * Output format for `session/handoff`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "HandoffFormat".
 */
export type HandoffFormat = "prompt" | "bundle";
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "FingerprintAction".
 */
export type FingerprintAction =
  | {
      type: "update";
    }
  | {
      type: "acp_models";
      profile: string;
    }
  | {
      type: "detect";
      model: string;
      quick: boolean;
    }
  | {
      type: "acp";
      profile: string;
      model?: string | null;
      quick: boolean;
    };
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "FingerprintEvent".
 */
export type FingerprintEvent =
  | {
      type: "acp_models";
      current?: string | null;
      models: {
        [k: string]: string;
      };
    }
  | {
      type: "library";
      built_at: string;
    }
  | {
      type: "sample";
      model?: string | null;
      expected: number;
      received: number;
      elapsed_ms: number;
      tokens?: number | null;
      truncated: boolean;
    }
  | {
      type: "result";
      used: number;
      decision: string;
      matches: FingerprintMatch[];
    }
  | {
      type: "error";
      message: string;
    };
/**
 * Notification payload sent under `session/notification`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionNotification".
 */
export type SessionNotification =
  | {
      type: "event";
      seq: number;
      cursor: number;
      /**
       * When the event was written, as RFC 3339 local time; empty when
       * not recorded.
       */
      at?: string;
      turn_id: string;
      kind: string;
      payload: unknown;
    }
  | {
      type: "delta";
      turn_id?: string | null;
      delta: string;
    }
  | {
      type: "reasoning_delta";
      turn_id?: string | null;
      delta: string;
    }
  | {
      type: "tool_call_started";
      turn_id?: string | null;
    }
  | {
      type: "state";
      progress?: TurnProgress | null;
      caught_up: boolean;
      busy: boolean;
      turn_id?: string | null;
      model?: string | null;
      effort?: string | null;
      committed_text?: number | null;
      committed_reasoning?: number | null;
    };
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionBtwNotification".
 */
export type SessionBtwNotification =
  | {
      type: "delta";
      request_id?: string | null;
      text: string;
    }
  | {
      type: "reset";
      request_id?: string | null;
    }
  | {
      type: "done";
      request_id?: string | null;
      text: string;
    }
  | {
      type: "cancelled";
      request_id?: string | null;
    }
  | {
      type: "error";
      request_id?: string | null;
      message: string;
    };
/**
 * Notification payload sent under `events/notification`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WatchNotification".
 */
export type WatchNotification =
  | {
      type: "event";
      session_id: string;
      workspace: string;
      project: string;
      seq: number;
      cursor: number;
      /**
       * When the event was written, as RFC 3339 local time; empty when
       * not recorded.
       */
      at?: string;
      turn_id: string;
      kind: string;
      payload: unknown;
    }
  | {
      type: "state";
      caught_up: boolean;
    };
/**
 * Notification payload sent under `agent/wait/notification`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentWaitNotification".
 */
export type AgentWaitNotification =
  | {
      type: "event";
      event: unknown;
    }
  | {
      type: "done";
      finished: unknown[];
      timed_out: boolean;
    };
/**
 * Notification payload sent under `session/ask/notification`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionAskNotification".
 */
export type SessionAskNotification = {
  type: "done";
  text: string;
  timed_out: boolean;
};
/**
 * Notification payload sent under `group/wait/notification`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupWaitNotification".
 */
export type GroupWaitNotification = {
  type: "done";
  sessions: string[];
  timed_out: boolean;
};
/**
 * Application error codes carried in JSON-RPC `-32000` error `data.code`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "RpcErrorCode".
 */
export type RpcErrorCode =
  "not_found" | "busy" | "already_resolved" | "denied" | "limit" | "invalid" | "conflict" | "failed";

/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TaskListParams".
 */
export interface TaskListParams {
  origin?: Origin | null;
  assignee?: string | null;
  status?: TaskStatus | null;
  parent_id?: number | null;
  id?: number | null;
}
/**
 * Origin of a request from an external bridge or timeout.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "Origin".
 */
export interface Origin {
  channel: string;
  user: string;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TaskListResult".
 */
export interface TaskListResult {
  tasks: SharedTask[];
}
/**
 * Shared by the sessions of one daemon. `owner` denotes the human user.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SharedTask".
 */
export interface SharedTask {
  id: number;
  parent_id?: number | null;
  title: string;
  notes: string;
  creator: string;
  assignee?: string | null;
  status: TaskStatus;
  start_date?: string | null;
  due_date?: string | null;
  version: number;
  updated_at: number;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TaskChange".
 */
export interface TaskChange {
  client_msg_id?: string | null;
  origin?: Origin | null;
  action: TaskAction;
  id?: number | null;
  version?: number | null;
  parent_id?: number | null;
  title?: string | null;
  notes?: string | null;
  /**
   * An exact session, owner, self, or an empty string to unassign.
   */
  assignee?: string | null;
  status?: TaskStatus | null;
  /**
   * Calendar dates in YYYY-MM-DD, empty to clear.
   */
  start_date?: string | null;
  due_date?: string | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "BotTemplatesParams".
 */
export interface BotTemplatesParams {
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "BotTemplates".
 */
export interface BotTemplates {
  templates: BotTemplateInfo[];
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "BotTemplateInfo".
 */
export interface BotTemplateInfo {
  name: string;
  category: string;
  instructions: string;
  summary: string;
  firstTask: string;
  output: string;
}
/**
 * Parameters for `initialize`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InitializeParams".
 */
export interface InitializeParams {
  /**
   * Originating local interpreter or ACP session, independent of the RPC target.
   */
  agent_session?: string | null;
  client: ClientInfo;
  build?: string | null;
  surface?: ClientSurfaceInfo | null;
}
/**
 * Identifying information sent by the client in `initialize`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ClientInfo".
 */
export interface ClientInfo {
  name: string;
  version: string;
}
/**
 * Transient metadata describing the client surface attached to a connection.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ClientSurfaceInfo".
 */
export interface ClientSurfaceInfo {
  kind: string;
  url?: string | null;
}
/**
 * Result for `initialize`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InitializeResult".
 */
export interface InitializeResult {
  protocol: number;
  version: string;
  build: string;
  build_match: boolean;
  pid: number;
}
/**
 * Parameters for `daemon/status`. With an `origin` (a remote bridge) the
 * request needs `read`, and sessions, counts and usage cover only the
 * projects the origin is admitted to.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DaemonStatusParams".
 */
export interface DaemonStatusParams {
  origin?: Origin | null;
}
/**
 * Result for `daemon/status`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DaemonStatusResult".
 */
export interface DaemonStatusResult {
  pid: number;
  version: string;
  build: string;
  build_match: boolean;
  /**
   * Unix milliseconds.
   */
  started_at: number;
  uptime_ms: number;
  /**
   * Wall time summed over every turn since the daemon started.
   */
  busy_ms: number;
  /**
   * Unix milliseconds of the latest turn start or end; null before any.
   */
  last_activity_at?: number | null;
  process: DaemonProcess;
  counts: DaemonCounts;
  usage: UsageWindow[];
  sessions: ActiveSessionInfo[];
  bridges?: BridgeStatusInfo[];
  logs?: DaemonLogStats;
  system?: DaemonSystemStats;
  runtime?: DaemonRuntimeStats;
}
/**
 * The daemon process, and the descendants it owns: interpreters, background
 * processes, bridges and MCP servers.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DaemonProcess".
 */
export interface DaemonProcess {
  resident_bytes: number;
  virtual_bytes: number;
  cpu_time_ms: number;
  /**
   * CPU time over uptime, in percent of one core, averaged since start.
   */
  cpu_percent: number;
  children: ProcessStats;
}
/**
 * Memory and CPU time of a set of processes.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ProcessStats".
 */
export interface ProcessStats {
  count: number;
  resident_bytes: number;
  virtual_bytes: number;
  cpu_time_ms: number;
}
/**
 * What the daemon holds right now. For a remote origin the counts cover
 * only the projects it is admitted to.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DaemonCounts".
 */
export interface DaemonCounts {
  /**
   * Distinct workspaces of the sessions loaded in the daemon.
   */
  workspaces: number;
  /**
   * Projects trusted on this machine.
   */
  trusted_projects: number;
  sessions_loaded: number;
  sessions_running: number;
  sessions_auto: number;
  /**
   * Sessions waiting on a user decision or question.
   */
  sessions_waiting: number;
  schedules_pending: number;
  subscribers: number;
}
/**
 * Model usage over one time window. `window` is `1h`, `2h`, `5h`, `24h`,
 * `7d`, `31d` or `all`. Events written before `at` existed count only in
 * `all`. `cost_usd` is null when any counted request has no price.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "UsageWindow".
 */
export interface UsageWindow {
  window: string;
  requests: number;
  input_tokens: number;
  cached_input_tokens: number;
  cache_creation_tokens: number;
  output_tokens: number;
  cost_usd?: number | null;
}
/**
 * An active or subscribed session entry reported by `daemon/status`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ActiveSessionInfo".
 */
export interface ActiveSessionInfo {
  session_id: string;
  busy: boolean;
  turn_id?: string | null;
  subscribers: number;
  parent?: string | null;
  name?: string | null;
}
/**
 * Runtime status of a configured bridge reported by `daemon/status`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "BridgeStatusInfo".
 */
export interface BridgeStatusInfo {
  name: string;
  command: string;
  state: BridgeState;
  pid?: number | null;
  started_at?: number | null;
  exited_at?: number | null;
  detail?: string | null;
  log_path: string;
  log_bytes: number;
}
/**
 * Log configuration, disk footprint, and event counts reported by `daemon/status`.
 */
export interface DaemonLogStats {
  file: string;
  file_level: string;
  stderr_level: string;
  stdout_level: string;
  rotation: string;
  max_files: number;
  files: number;
  total_bytes: number;
  latest_file?: string | null;
  latest_bytes: number;
  daemon_stderr_bytes: number;
  counts: LogLevelCounts;
}
/**
 * Event counts per log level since daemon start.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "LogLevelCounts".
 */
export interface LogLevelCounts {
  error: number;
  warn: number;
  info: number;
  debug: number;
  trace: number;
}
/**
 * Host system statistics reported by `daemon/status`.
 */
export interface DaemonSystemStats {
  hostname?: string | null;
  os_name?: string | null;
  os_version?: string | null;
  kernel_version?: string | null;
  arch: string;
  cpu_brand?: string | null;
  physical_cores?: number | null;
  logical_cores: number;
  load_avg_1m: number;
  load_avg_5m: number;
  load_avg_15m: number;
  memory_total_bytes: number;
  memory_used_bytes: number;
  memory_available_bytes: number;
  swap_total_bytes: number;
  swap_used_bytes: number;
  host_uptime_secs: number;
  disk_state_total_bytes?: number | null;
  disk_state_available_bytes?: number | null;
}
/**
 * Daemon runtime resource statistics reported by `daemon/status`.
 */
export interface DaemonRuntimeStats {
  state_dir: string;
  db_bytes: number;
  open_fds?: number | null;
  terminals_active: number;
  terminals_total: number;
  ports_active: number;
  acp_sessions_active: number;
  watchers_active: number;
  worktrees_count: number;
  max_running_agents?: number | null;
  max_wake_depth?: number | null;
  max_unattended_wakes?: number | null;
}
/**
 * Log configuration, disk footprint, and event counts reported by `daemon/status`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DaemonLogStats".
 */
export interface DaemonLogStats1 {
  file: string;
  file_level: string;
  stderr_level: string;
  stdout_level: string;
  rotation: string;
  max_files: number;
  files: number;
  total_bytes: number;
  latest_file?: string | null;
  latest_bytes: number;
  daemon_stderr_bytes: number;
  counts: LogLevelCounts;
}
/**
 * Host system statistics reported by `daemon/status`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DaemonSystemStats".
 */
export interface DaemonSystemStats1 {
  hostname?: string | null;
  os_name?: string | null;
  os_version?: string | null;
  kernel_version?: string | null;
  arch: string;
  cpu_brand?: string | null;
  physical_cores?: number | null;
  logical_cores: number;
  load_avg_1m: number;
  load_avg_5m: number;
  load_avg_15m: number;
  memory_total_bytes: number;
  memory_used_bytes: number;
  memory_available_bytes: number;
  swap_total_bytes: number;
  swap_used_bytes: number;
  host_uptime_secs: number;
  disk_state_total_bytes?: number | null;
  disk_state_available_bytes?: number | null;
}
/**
 * Daemon runtime resource statistics reported by `daemon/status`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DaemonRuntimeStats".
 */
export interface DaemonRuntimeStats1 {
  state_dir: string;
  db_bytes: number;
  open_fds?: number | null;
  terminals_active: number;
  terminals_total: number;
  ports_active: number;
  acp_sessions_active: number;
  watchers_active: number;
  worktrees_count: number;
  max_running_agents?: number | null;
  max_wake_depth?: number | null;
  max_unattended_wakes?: number | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "RelaySite".
 */
export interface RelaySite {
  site: string;
  name: string;
  relay: string;
  app?: string | null;
  devices: string[];
}
/**
 * Empty result object for `daemon/stop`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DaemonStopResult".
 */
export interface DaemonStopResult {}
/**
 * Parameters for `daemon/logs`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DaemonLogsParams".
 */
export interface DaemonLogsParams {
  lines?: number | null;
  level?: string | null;
  bridge?: string | null;
  stderr?: boolean | null;
  grep?: string[];
  exclude?: string[];
  target?: string | null;
  since?: string | null;
  until?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `daemon/logs`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DaemonLogsResult".
 */
export interface DaemonLogsResult {
  path: string;
  exists: boolean;
  lines: string[];
}
/**
 * Parameters for `turn/start`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TurnStartParams".
 */
export interface TurnStartParams {
  workspace: string;
  turn: TurnOp;
  session_id?: string | null;
  model?: string | null;
  effort?: string | null;
  base_url?: string | null;
  config?: string | null;
  origin?: Origin | null;
  client_msg_id?: string | null;
  /**
   * Images of a `message` turn.
   */
  images?: ImageInput[];
}
/**
 * An image sent with a message: `png`, `jpeg`, `gif` or `webp` bytes in
 * base64. The daemon stores it once by content hash.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ImageInput".
 */
export interface ImageInput {
  /**
   * `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
   */
  mime: string;
  data: string;
  /**
   * The file name the image came from, shown next to it.
   */
  name?: string | null;
}
/**
 * Result for `turn/start`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TurnStartResult".
 */
export interface TurnStartResult {
  session_id: string;
  turn_id: string;
  created: boolean;
  model?: string | null;
  effort?: string | null;
  /**
   * The nickname, or the name set later. Absent when the session has none.
   */
  name?: string | null;
  duplicate?: boolean | null;
}
/**
 * Parameters for `turn/cancel`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TurnCancelParams".
 */
export interface TurnCancelParams {
  session_id: string;
  turn_id?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `turn/cancel`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TurnCancelResult".
 */
export interface TurnCancelResult {
  turn_id: string;
}
/**
 * Parameters for `inbox/queue`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InboxQueueParams".
 */
export interface InboxQueueParams {
  session_id: string;
  text: string;
  replaces?: number | null;
  preserve_paused?: boolean;
  replace_images?: boolean;
  workspace?: string | null;
  model?: string | null;
  base_url?: string | null;
  config?: string | null;
  origin?: Origin | null;
  client_msg_id?: string | null;
  /**
   * Images of the message.
   */
  images?: ImageInput[];
}
/**
 * Result for `inbox/queue`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InboxQueueResult".
 */
export interface InboxQueueResult {
  seq: number;
  turn_id?: string | null;
  replaces?: number | null;
  duplicate?: boolean | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SenderInboxParams".
 */
export interface SenderInboxParams {
  session_id: string;
  target: string;
  operation: SenderAction;
}
/**
 * Result for `session/pending`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionPendingResult".
 */
export interface SessionPendingResult {
  session_id: string;
  paused: boolean;
  pending: InboxEntry[];
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InboxEntry".
 */
export interface InboxEntry {
  seq: number;
  order_seq?: number;
  sender_managed?: boolean;
  retained?: boolean;
  kind: string;
  text: string;
  target_turn?: string | null;
  from?: string | null;
  from_name?: string | null;
  /**
   * The user may change delivery of this agent message without editing its content.
   */
  can_route?: boolean;
  images?: ImageRef[];
}
/**
 * An image a `user_message` event refers to. The bytes are in
 * `<state_dir>/blobs/<sha256>.<ext>`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ImageRef".
 */
export interface ImageRef {
  sha256: string;
  mime: string;
  width: number;
  height: number;
  name?: string | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InboxMoveParams".
 */
export interface InboxMoveParams {
  session_id: string;
  workspace?: string | null;
  origin?: Origin | null;
  seq: number;
  before?: number | null;
}
/**
 * Parameters for session-scoped queries and actions.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionIdParams".
 */
export interface SessionIdParams {
  session_id: string;
  workspace?: string | null;
  config?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `inbox/steer`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InboxSteerParams".
 */
export interface InboxSteerParams {
  session_id: string;
  text: string;
  turn_id?: string | null;
  replaces?: number | null;
  replace_images?: boolean;
  origin?: Origin | null;
  client_msg_id?: string | null;
  /**
   * Images of the message.
   */
  images?: ImageInput[];
}
/**
 * Result for `inbox/steer`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InboxSteerResult".
 */
export interface InboxSteerResult {
  seq: number;
  turn_id: string;
  retained: boolean;
  replaces?: number | null;
  duplicate?: boolean | null;
}
/**
 * Parameters for `inbox/redirect`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InboxRedirectParams".
 */
export interface InboxRedirectParams {
  session_id: string;
  text: string;
  turn_id?: string | null;
  replaces?: number | null;
  replace_images?: boolean;
  origin?: Origin | null;
  client_msg_id?: string | null;
  /**
   * Images of the message.
   */
  images?: ImageInput[];
}
/**
 * Result for `inbox/redirect`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InboxRedirectResult".
 */
export interface InboxRedirectResult {
  seq: number;
  turn_id: string;
  replaces?: number | null;
  duplicate?: boolean | null;
}
/**
 * Parameters for `inbox/dismiss` and `inbox/delivery`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InboxDismissParams".
 */
export interface InboxDismissParams {
  session_id: string;
  seq: number;
  workspace?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `inbox/dismiss`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "InboxDismissResult".
 */
export interface InboxDismissResult {
  seq: number;
}
/**
 * The receiving turn is known only after its user_message has been recorded.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentSendResult".
 */
export interface AgentSendResult {
  session_id: string;
  seq: number;
  duplicate: boolean;
  state: string;
  turn_id?: string | null;
  replaced_by?: number | null;
}
/**
 * Parameters for `session/cancelDelivery`. Only the sender can withdraw it.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "CancelDeliveryParams".
 */
export interface CancelDeliveryParams {
  session_id: string;
  target: string;
  seq: number;
}
/**
 * Parameters for `control/apply`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ControlApplyParams".
 */
export interface ControlApplyParams {
  session_id: string;
  control: ControlOp;
  workspace?: string | null;
  base_url?: string | null;
  config?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `control/apply`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ControlApplyResult".
 */
export interface ControlApplyResult {
  report: string;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DecisionGetParams".
 */
export interface DecisionGetParams {
  session_id: string;
  decision_id: string;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DecisionGetResult".
 */
export interface DecisionGetResult {
  /**
   * The committed decision_resolved payload, or null if unconfirmed.
   */
  resolution?: {
    [k: string]: unknown;
  };
}
/**
 * Parameters for `decision/answer`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DecisionAnswerParams".
 */
export interface DecisionAnswerParams {
  session_id: string;
  decision_id: string;
  accepted: boolean;
  /**
   * Remember an accepted escalation for this command and interpreter in this session.
   */
  remember?: boolean;
  /**
   * The answers to a `question` decision, one per question in order.
   */
  answers?: QuestionAnswer[] | null;
  origin?: Origin | null;
}
/**
 * The answer to one question of `praxis.ask_user` / `praxis.ui.select` / `praxis.ui.form`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "QuestionAnswer".
 */
export interface QuestionAnswer {
  choices?: string[];
  text?: string | null;
  /**
   * Keyed field values when answering a `type: "form"` question.
   */
  values?: {
    [k: string]: unknown;
  } | null;
}
/**
 * Result for `decision/answer`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DecisionAnswerResult".
 */
export interface DecisionAnswerResult {
  resolved: boolean;
}
/**
 * Parameters for `session/create`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionCreateParams".
 */
export interface SessionCreateParams {
  workspace: string;
  model?: string | null;
  effort?: string | null;
  base_url?: string | null;
  config?: string | null;
  /**
   * Optional session backend (`"native"` or `"acp"`). Defaults to `"native"`.
   */
  backend?: string | null;
  /**
   * Named ACP agent profile from `[agents.profiles.<name>]`. Setting `profile` selects `backend="acp"`.
   */
  profile?: string | null;
  /**
   * Create an isolated git worktree under `state/worktrees/<id>` on `branch` (or `praxis/<name>`).
   */
  worktree?: boolean | null;
  /**
   * Optional branch name when `worktree == true`.
   */
  branch?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `session/create`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionCreateResult".
 */
export interface SessionCreateResult {
  session_id: string;
  model?: string | null;
  effort?: string | null;
  /**
   * The nickname assigned at creation. Absent when every candidate was taken.
   */
  name?: string | null;
  backend?: string | null;
  backend_profile?: string | null;
  workspace?: string | null;
  branch?: string | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "BotCreateParams".
 */
export interface BotCreateParams {
  origin?: Origin | null;
  client_msg_id?: string | null;
  /**
   * A registered workspace. Omit for the shared global Bot directory.
   */
  workspace?: string | null;
  name: string;
  instructions?: string;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "BotUpdateParams".
 */
export interface BotUpdateParams {
  origin?: Origin | null;
  session_id: string;
  name: string;
  instructions: string;
}
/**
 * Empty acknowledgment result.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "EmptyResult".
 */
export interface EmptyResult {}
/**
 * Result for `session/revert`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionRevertResult".
 */
export interface SessionRevertResult {
  text: string;
}
/**
 * Parameters for `session/fork`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionForkParams".
 */
export interface SessionForkParams {
  expected_seq?: number | null;
  turn_id?: string | null;
  boundary?: ForkBoundary | null;
  session_id: string;
  workspace?: string | null;
  config?: string | null;
  origin?: Origin | null;
  /**
   * Send this as the first message of the fork.
   */
  prompt?: string | null;
  /**
   * Name the fork.
   */
  name?: string | null;
  /**
   * The model of `session_id` forks itself: the fork stays controllable by
   * it and a prompt is delivered as an agent message.
   */
  by_model?: boolean;
  /**
   * Optional completed `/btw` turns to promote into the forked session's history.
   */
  btw_turns?: BtwTurn[];
}
/**
 * One prior Q&A pair of an ephemeral `/btw` side conversation.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "BtwTurn".
 */
export interface BtwTurn {
  question: string;
  answer: string;
}
/**
 * Result for `session/fork`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionForkResult".
 */
export interface SessionForkResult {
  turn_id?: string | null;
  boundary?: ForkBoundary | null;
  through_seq: number;
  draft?: ForkDraft | null;
  session_id: string;
  workspace?: string;
  project?: string;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForkDraft".
 */
export interface ForkDraft {
  content: string;
  images?: ImageRef[];
}
/**
 * Parameters for `session/enqueue`: queue a refine or distill turn behind
 * the active turn of a session.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionEnqueueParams".
 */
export interface SessionEnqueueParams {
  session_id: string;
  op: TurnOp;
}
/**
 * Parameters for `session/btw`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionBtwParams".
 */
export interface SessionBtwParams {
  session_id: string;
  question: string;
  history?: BtwTurn[];
  request_id?: string | null;
  workspace?: string | null;
  config?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `session/btw`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionBtwResult".
 */
export interface SessionBtwResult {
  text: string;
}
/**
 * Rewrite a draft with a separate model. Reads are limited to the selected scope.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionRewriteParams".
 */
export interface SessionRewriteParams {
  context?: "draft" | "session" | "workspace";
  session_id: string;
  model: string;
  instructions: string;
  text: string;
  request_id: string;
  workspace?: string | null;
  config?: string | null;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionRewriteResult".
 */
export interface SessionRewriteResult {
  text: string;
  /**
   * Context supplied to the rewriter and lookups made during this request.
   */
  sources: string[];
}
/**
 * Parameters for `session/btwCancel`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionBtwCancelParams".
 */
export interface SessionBtwCancelParams {
  session_id: string;
  request_id?: string | null;
  workspace?: string | null;
  config?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `sessions/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionsListParams".
 */
export interface SessionsListParams {
  workspace?: string | null;
  all?: boolean | null;
  config?: string | null;
  origin?: Origin | null;
  /**
   * Include archived sessions in the returned list (defaults to false).
   */
  include_archived?: boolean | null;
}
/**
 * Result for `sessions/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionsListResult".
 */
export interface SessionsListResult {
  sessions: SessionSummary[];
}
/**
 * Summary row for a session in `sessions/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionSummary".
 */
export interface SessionSummary {
  /**
   * Explicitly named, including names that also occur in the nickname pool.
   */
  manual_name?: boolean;
  /**
   * Short activity preview for running descendants. No response or reasoning text.
   */
  activity?: string | null;
  bot_scope?: BotScope | null;
  /**
   * Present for both scopes, including bots with no custom instructions.
   */
  bot_instructions?: string | null;
  can_redo?: boolean;
  interrupted_seq?: number | null;
  /**
   * This session alone, excluding descendants. Unknown if any request is unpriced.
   */
  own_cost_usd?: number | null;
  first_unread_seq?: number | null;
  unread_count: number;
  session_id: string;
  workspace: string;
  /**
   * The project this session belongs to. A git worktree shares the main checkout.
   */
  project: string;
  last_seq: number;
  /**
   * Unix seconds of the last nonempty reply, or latest user message before any reply.
   */
  last_activity_at?: number | null;
  state: SessionRunState;
  turn_id?: string | null;
  pending: number;
  parent?: string | null;
  name?: string | null;
  group?: string | null;
  title: string;
  failed: boolean;
  children: number;
  waiting: boolean;
  /**
   * Depth of the latest turn. A session that has not started one is 0.
   */
  depth: number;
  /**
   * Wakes other sessions have started since the user's last message.
   */
  unattended: number;
  /**
   * The unattended cap was hit and has not been cleared.
   */
  limited: boolean;
  /**
   * Active goal block reason if the session's goal is currently blocked.
   */
  blocked?: GoalBlockInfo | null;
  /**
   * Session execution backend (`acp` for external ACP agent sessions; omitted for native).
   */
  backend?: string | null;
  /**
   * Configured ACP profile name when `backend == "acp"`.
   */
  backend_profile?: string | null;
  /**
   * The external agent accepts concurrent session/prompt for steering.
   */
  acp_steer?: boolean;
  /**
   * Unix epoch seconds when this session was archived, if archived.
   */
  archived_at?: number | null;
}
/**
 * Active goal block reason reported for a session.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GoalBlockInfo".
 */
export interface GoalBlockInfo {
  reason: string;
  category?: string | null;
}
/**
 * Parameters for session-scoped queries and actions.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionDiffParams".
 */
export interface SessionDiffParams {
  session_id: string;
  workspace?: string | null;
  config?: string | null;
  origin?: Origin | null;
  from_turn: string;
  to_turn?: string | null;
  path?: string | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionReviewParams".
 */
export interface SessionReviewParams {
  session_id: string;
  turn_id: string;
  version: number;
  note: string;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MarkReadParams".
 */
export interface MarkReadParams {
  session_id: string;
  through_seq: number;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "UnreadStatus".
 */
export interface UnreadStatus {
  first_unread_seq?: number | null;
  unread_count: number;
}
/**
 * Result for `session/reply`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionReplyResult".
 */
export interface SessionReplyResult {
  session_id: string;
  text: string;
}
/**
 * Parameters for `session/history`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionHistoryParams".
 */
export interface SessionHistoryParams {
  session_id: string;
  after: number;
  limit?: number | null;
  origin?: Origin | null;
}
/**
 * Result for `session/history`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionHistoryResult".
 */
export interface SessionHistoryResult {
  events: SessionEvent[];
}
/**
 * One committed event returned by `session/history`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionEvent".
 */
export interface SessionEvent {
  seq: number;
  cursor: number;
  /**
   * When the event was written, as RFC 3339 local time; empty when not
   * recorded.
   */
  at?: string;
  turn_id: string;
  kind: string;
  payload: unknown;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionSearchParams".
 */
export interface SessionSearchParams {
  query?: string;
  scope?: SearchScope;
  /**
   * title, question, answer, report, tool, output or error.
   */
  kinds?: string[] | null;
  /**
   * Exclusive global event cursor, not a session sequence.
   */
  before?: number | null;
  limit?: number | null;
  origin?: Origin | null;
  exclude?: string[];
  since?: string | null;
  until?: string | null;
  sort?: SearchSort | null;
}
/**
 * All constraints, when present, apply before pagination.
 */
export interface SearchScope {
  /**
   * Match this exact workspace, including within a larger project.
   */
  workspace?: string | null;
  /**
   * Omit Bot conversations when false.
   */
  include_bots?: boolean | null;
  /**
   * Restrict to this set of session IDs before ranking and pagination. An empty set matches nothing.
   */
  session_ids?: string[] | null;
  session_id?: string | null;
  project?: string | null;
  group?: string | null;
}
/**
 * All constraints, when present, apply before pagination.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SearchScope".
 */
export interface SearchScope1 {
  /**
   * Match this exact workspace, including within a larger project.
   */
  workspace?: string | null;
  /**
   * Omit Bot conversations when false.
   */
  include_bots?: boolean | null;
  /**
   * Restrict to this set of session IDs before ranking and pagination. An empty set matches nothing.
   */
  session_ids?: string[] | null;
  session_id?: string | null;
  project?: string | null;
  group?: string | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionSearchResult".
 */
export interface SessionSearchResult {
  items: SearchHit[];
  next_before?: number | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SearchHit".
 */
export interface SearchHit {
  project: string;
  session_id: string;
  name?: string | null;
  turn_id: string;
  seq: number;
  cursor: number;
  at: string;
  kind: string;
  snippet: string;
  /**
   * Sorted, non-overlapping UTF-8 byte ranges relative to `snippet`.
   */
  match_ranges?: [unknown, unknown][];
  /**
   * Relevance score (higher is better) when `sort=relevance` and positive terms exist.
   */
  score?: number | null;
}
/**
 * Parameters for `session/historyPage`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionHistoryPageParams".
 */
export interface SessionHistoryPageParams {
  /**
   * Include turn and tool starts and file changes for timeline navigation.
   */
  timeline?: boolean;
  session_id: string;
  /**
   * Exclusive sequence bound. Omit to start at the latest event.
   */
  before?: number | null;
  limit: number;
  /**
   * Return only completed answers for the reply picker.
   */
  outline?: boolean;
  /**
   * Restrict the page to this turn's model output and terminal events.
   */
  turn_id?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `session/historyPage`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionHistoryPageResult".
 */
export interface SessionHistoryPageResult {
  /**
   * Oldest first. Use the first sequence as the next page's before bound.
   */
  events: SessionEvent[];
  has_more: boolean;
}
/**
 * Parameters for `session/historyAround`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionHistoryAroundParams".
 */
export interface SessionHistoryAroundParams {
  session_id: string;
  seq: number;
  before?: number | null;
  after?: number | null;
  origin?: Origin | null;
}
/**
 * Result for `session/historyAround`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionHistoryAroundResult".
 */
export interface SessionHistoryAroundResult {
  session_id: string;
  center_seq: number;
  links: HistoryLink[];
  events: SessionEvent[];
  before_truncated: boolean;
  after_truncated: boolean;
}
/**
 * A direct reference in the same session. Follow `seq` with `session/historyAround`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "HistoryLink".
 */
export interface HistoryLink {
  relation: string;
  seq: number;
  kind: string;
}
/**
 * Parameters for `session/blob`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionBlobParams".
 */
export interface SessionBlobParams {
  session_id: string;
  /**
   * The `sha256` of an image an event of the session refers to; a queued
   * message's images work before delivery too.
   */
  sha256: string;
  origin?: Origin | null;
}
/**
 * Result for `session/blob`: the image as it was stored.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionBlobResult".
 */
export interface SessionBlobResult {
  mime: string;
  data: string;
}
/**
 * Parameters for `session/uploadWrite`: stream a chunk of an uploaded file into the
 * daemon host's temporary upload directory for a session.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionUploadWriteParams".
 */
export interface SessionUploadWriteParams {
  session_id: string;
  /**
   * Stable upload identifier (`[A-Za-z0-9_-]{1,64}`) grouping chunks into one temp folder.
   */
  upload_id: string;
  /**
   * Original file name (sanitized to a safe single filename component on the daemon).
   */
  name: string;
  /**
   * Byte offset for this chunk (`0` creates/truncates; `> 0` appends at exact offset).
   */
  offset?: number;
  /**
   * Base64-encoded chunk bytes (up to 1 MiB decoded per call).
   */
  data: string;
  origin?: Origin | null;
}
/**
 * Result for `session/uploadWrite`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionUploadWriteResult".
 */
export interface SessionUploadWriteResult {
  path: string;
  name: string;
  size: number;
}
/**
 * Parameters for `session/uploadStatus`: query an in-progress upload file's current size.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionUploadStatusParams".
 */
export interface SessionUploadStatusParams {
  session_id: string;
  upload_id: string;
  name: string;
  origin?: Origin | null;
}
/**
 * Result for `session/uploadStatus`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionUploadStatusResult".
 */
export interface SessionUploadStatusResult {
  exists: boolean;
  path: string;
  name: string;
  size: number;
}
/**
 * Parameters for `session/export`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionExportParams".
 */
export interface SessionExportParams {
  session_id: string;
  /**
   * Destination bundle path on the daemon host.
   */
  output: string;
  /**
   * Whether to embed reachable image and artifact bytes in the bundle.
   */
  include_artifacts?: boolean;
  /**
   * Optional turn id limiting export scope through that turn inclusive.
   */
  through_turn?: string | null;
  workspace?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `session/export`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionExportResult".
 */
export interface SessionExportResult {
  output: string;
  session_id: string;
  source_workspace: string;
  event_count: number;
  message_count: number;
  included_images: number;
  missing_images: string[];
  included_artifacts: number;
  missing_artifacts: string[];
  excluded: ExportExcludedCounts;
  sensitive_content_warning: string;
}
/**
 * Counts of live/non-portable items deliberately excluded from a portable export.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ExportExcludedCounts".
 */
export interface ExportExcludedCounts {
  pending_decisions?: number;
  active_jobs?: number;
  pending_inbox?: number;
  watches?: number;
  schedules?: number;
  permissions?: number;
}
/**
 * Parameters for `session/importPreview`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionImportPreviewParams".
 */
export interface SessionImportPreviewParams {
  /**
   * Source portable bundle path on the daemon host.
   */
  source: string;
  /**
   * Target workspace directory where the new session would be created.
   */
  workspace: string;
  origin?: Origin | null;
}
/**
 * Result for `session/importPreview`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionImportPreviewResult".
 */
export interface SessionImportPreviewResult {
  format: string;
  version: number;
  source_session_id: string;
  source_workspace: string;
  source_workspace_available: boolean;
  target_workspace: string;
  session_count: number;
  event_count: number;
  message_count: number;
  included_images: number;
  missing_images: string[];
  included_artifacts: number;
  missing_artifacts: string[];
  excluded: ExportExcludedCounts;
  sensitive_content_warning: string;
  unknown_fields_ignored?: string[];
}
/**
 * Parameters for `session/import`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionImportParams".
 */
export interface SessionImportParams {
  /**
   * Source portable bundle path on the daemon host.
   */
  source: string;
  /**
   * Target workspace directory where the new session is created.
   */
  workspace: string;
  origin?: Origin | null;
}
/**
 * Result for `session/import`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionImportResult".
 */
export interface SessionImportResult {
  session_id: string;
  source_session_id: string;
  source_workspace: string;
  target_workspace: string;
  event_count: number;
  imported_images: number;
  missing_images: string[];
  imported_artifacts: number;
  missing_artifacts: string[];
  excluded: ExportExcludedCounts;
  unknown_fields_ignored?: string[];
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ExternalImportParams".
 */
export interface ExternalImportParams {
  config?: string | null;
  source: string;
  id: string;
  workspace?: string | null;
  resume: boolean;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ExternalImportResult".
 */
export interface ExternalImportResult {
  session_id: string;
  workspace: string;
  reused: boolean;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ExternalReadParams".
 */
export interface ExternalReadParams {
  source: string;
  id: string;
  before?: number | null;
  limit?: number | null;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ExternalReadResult".
 */
export interface ExternalReadResult {
  session: ExternalSession;
  messages: ExternalMessage[];
  before: number;
  total: number;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ExternalSession".
 */
export interface ExternalSession {
  source: string;
  id: string;
  title: string;
  workspace: string;
  updated_at: number;
  child: boolean;
  available: boolean;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ExternalMessage".
 */
export interface ExternalMessage {
  role: string;
  text: string;
  at: string;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ExternalListParams".
 */
export interface ExternalListParams {
  source: string;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ExternalListResult".
 */
export interface ExternalListResult {
  sessions: ExternalSession[];
}
/**
 * Parameters for `models/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ModelsListParams".
 */
export interface ModelsListParams {
  refresh?: boolean | null;
  workspace?: string | null;
  config?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `workspace/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceListParams".
 */
export interface WorkspaceListParams {
  origin?: Origin | null;
}
/**
 * Result for `workspace/list`: the trusted projects that still exist.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceListResult".
 */
export interface WorkspaceListResult {
  workspaces: string[];
}
/**
 * Parameters for `workspace/trust`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceTrustParams".
 */
export interface WorkspaceTrustParams {
  workspace: string;
  set?: boolean | null;
  origin?: Origin | null;
}
/**
 * Result for `workspace/trust`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceTrustResult".
 */
export interface WorkspaceTrustResult {
  trust: TrustStatusKind;
  /**
   * The project root the decision is recorded for.
   */
  root: string;
}
/**
 * Owner-only default for projects without an explicit decision on this host.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceTrustDefaultParams".
 */
export interface WorkspaceTrustDefaultParams {
  set?: boolean | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceTrustDefaultResult".
 */
export interface WorkspaceTrustDefaultResult {
  trust_all: boolean;
}
/**
 * Parameters for `workspace/create`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceCreateParams".
 */
export interface WorkspaceCreateParams {
  path: string;
  git_init?: boolean | null;
  trust?: boolean | null;
  origin?: Origin | null;
}
/**
 * Result for `workspace/create`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceCreateResult".
 */
export interface WorkspaceCreateResult {
  workspace: string;
  created: boolean;
  git_initialized: boolean;
  trusted: boolean;
}
/**
 * Parameters for `workspace/diff`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceDiffParams".
 */
export interface WorkspaceDiffParams {
  scope?: "head" | "staged" | "unstaged" | "untracked" | "commit";
  revision?: string | null;
  path?: string | null;
  workspace: string;
  origin?: Origin | null;
}
/**
 * Result for `workspace/diff`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceDiffResult".
 */
export interface WorkspaceDiffResult {
  branch: string;
  base: string;
  target: string;
  files: DiffFile[];
  remaining_bytes: number;
  diff: string;
  status: WorkspaceDiffStatus;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DiffFile".
 */
export interface DiffFile {
  path: string;
  kind: string;
  added: number;
  removed: number;
  binary: boolean;
}
/**
 * Current HEAD and workspace line counts for `workspace/git`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceGitResult".
 */
export interface WorkspaceGitResult {
  branch?: string | null;
  commit?: string | null;
  subject?: string | null;
  added: number;
  removed: number;
}
/**
 * Parameters for `workspace/gitStatus`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceGitStatusParams".
 */
export interface WorkspaceGitStatusParams {
  workspace: string;
  origin?: Origin | null;
}
/**
 * Detailed repository status returned by `workspace/gitStatus`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceGitStatusResult".
 */
export interface WorkspaceGitStatusResult {
  is_repo: boolean;
  branch?: string | null;
  upstream?: string | null;
  ahead: number;
  behind: number;
  head?: string | null;
  subject?: string | null;
  staged: GitStatusEntry[];
  staged_outside_workspace?: string[];
  unstaged: GitStatusEntry[];
  untracked: string[];
  branches: string[];
  commits: GitLogCommit[];
  stashes?: string[];
}
/**
 * One changed file entry reported by `workspace/gitStatus`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GitStatusEntry".
 */
export interface GitStatusEntry {
  path: string;
  status: string;
}
/**
 * One recent commit summary reported by `workspace/gitStatus`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GitLogCommit".
 */
export interface GitLogCommit {
  hash: string;
  subject: string;
  author: string;
  relative_time: string;
}
/**
 * Result for `workspace/gitAction`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceGitActionResult".
 */
export interface WorkspaceGitActionResult {
  ok: boolean;
  stdout: string;
  stderr: string;
  summary: string;
}
/**
 * Parameters for `workspace/prStatus`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspacePrStatusParams".
 */
export interface WorkspacePrStatusParams {
  workspace: string;
  branch?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `workspace/prStatus`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspacePrStatusResult".
 */
export interface WorkspacePrStatusResult {
  gh_available: boolean;
  pr?: PrDetails | null;
  error?: string | null;
}
/**
 * Pull request status and CI details returned by `workspace/prStatus`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PrDetails".
 */
export interface PrDetails {
  number: number;
  title: string;
  url: string;
  state: string;
  is_draft: boolean;
  mergeable?: string | null;
  review_decision?: string | null;
  head_branch: string;
  base_branch: string;
  checks: PrCheckInfo[];
  review_comments: PrReviewComment[];
}
/**
 * One CI check item returned inside `PrDetails`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PrCheckInfo".
 */
export interface PrCheckInfo {
  name: string;
  state: string;
  conclusion?: string | null;
  url?: string | null;
  workflow?: string | null;
}
/**
 * One PR review or issue comment returned inside `PrDetails`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PrReviewComment".
 */
export interface PrReviewComment {
  author: string;
  body: string;
  state?: string | null;
  created_at?: string | null;
}
/**
 * Parameters for `workspace/prAction`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspacePrActionParams".
 */
export interface WorkspacePrActionParams {
  workspace: string;
  session_id?: string | null;
  action: WorkspacePrActionKind;
  title?: string | null;
  body?: string | null;
  base?: string | null;
  draft?: boolean | null;
  merge_method?: string | null;
  delete_branch?: boolean | null;
  remove_worktree?: boolean | null;
  origin?: Origin | null;
}
/**
 * Result for `workspace/prAction`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspacePrActionResult".
 */
export interface WorkspacePrActionResult {
  ok: boolean;
  message: string;
  url?: string | null;
  logs?: string | null;
  worktree_removed: boolean;
}
/**
 * Parameters for `workspace/complete`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceCompleteParams".
 */
export interface WorkspaceCompleteParams {
  workspace: string;
  prefix: string;
  recursive?: boolean | null;
  origin?: Origin | null;
}
/**
 * Result for `workspace/complete`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceCompleteResult".
 */
export interface WorkspaceCompleteResult {
  entries: string[];
}
/**
 * Parameters for `workspace/fileRead`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceFileReadParams".
 */
export interface WorkspaceFileReadParams {
  workspace: string;
  path: string;
  origin?: Origin | null;
  if_revision?: string | null;
}
/**
 * Result for `workspace/fileRead`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceFileReadResult".
 */
export interface WorkspaceFileReadResult {
  path: string;
  revision: string;
  bytes_base64?: string | null;
  unchanged?: boolean;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DocumentPreviewParams".
 */
export interface DocumentPreviewParams {
  workspace: string;
  path: string;
  origin?: Origin | null;
  page: number;
  sheet?: string | null;
  column?: number | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DocumentPreviewResult".
 */
export interface DocumentPreviewResult {
  pages: number;
  png?: string | null;
  content?: unknown;
}
/**
 * Parameters for `workspace/fileReadChunk`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceFileReadChunkParams".
 */
export interface WorkspaceFileReadChunkParams {
  workspace: string;
  path: string;
  offset?: number;
  limit?: number | null;
  origin?: Origin | null;
}
/**
 * Result for `workspace/fileReadChunk`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceFileReadChunkResult".
 */
export interface WorkspaceFileReadChunkResult {
  path: string;
  data: string;
  size: number;
  next_offset: number;
  eof: boolean;
}
/**
 * Parameters for `workspace/fileWrite`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceFileWriteParams".
 */
export interface WorkspaceFileWriteParams {
  workspace: string;
  path: string;
  /**
   * Expected SHA-256 revision of the existing file, or `null` to create a new file.
   */
  expected_revision?: string | null;
  bytes_base64: string;
  origin?: Origin | null;
}
/**
 * Result for `workspace/fileWrite`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceFileWriteResult".
 */
export interface WorkspaceFileWriteResult {
  path: string;
  revision: string;
}
/**
 * Parameters for `config/show`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ConfigShowParams".
 */
export interface ConfigShowParams {
  workspace?: string | null;
  config?: string | null;
  sources?: boolean | null;
  state_dir_cli?: boolean | null;
  env?: ConfigEnvParams | null;
  origin?: Origin | null;
}
/**
 * Client environment overrides forwarded for `config/show`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ConfigEnvParams".
 */
export interface ConfigEnvParams {
  config?: string | null;
  state_dir?: string | null;
  model?: string | null;
  base_url?: string | null;
  log?: string | null;
  rust_log?: string | null;
  log_file?: string | null;
  log_file_level?: string | null;
  log_stderr?: string | null;
  log_stdout?: string | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DefaultsParams".
 */
export interface DefaultsParams {
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkbenchDefaults".
 */
export interface WorkbenchDefaults {
  model?: string | null;
  effort?: string | null;
  fallback: string[];
  image?: string | null;
  fast: {
    [k: string]: boolean;
  };
  timeouts: {
    [k: string]: number;
  };
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SetDefaultParams".
 */
export interface SetDefaultParams {
  origin?: Origin | null;
  change: DefaultChange;
}
/**
 * Parameters for `skills/list` and `mcp/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WorkspaceConfigParams".
 */
export interface WorkspaceConfigParams {
  workspace?: string | null;
  config?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `skills/read`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SkillsReadParams".
 */
export interface SkillsReadParams {
  name: string;
  workspace?: string | null;
  config?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `skills/read`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SkillsReadResult".
 */
export interface SkillsReadResult {
  name: string;
  description: string;
  source: string;
  content: string;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "McpToolsParams".
 */
export interface McpToolsParams {
  workspace: string;
  server: string;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "McpTool".
 */
export interface McpTool {
  name: string;
  description?: string | null;
  inputSchema: unknown;
}
/**
 * Parameters for `doctor/run`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "DoctorRunParams".
 */
export interface DoctorRunParams {
  workspace?: string | null;
  config?: string | null;
  session_id?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `auth/status`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AuthStatusParams".
 */
export interface AuthStatusParams {
  config?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `auth/status`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AuthStatusResult".
 */
export interface AuthStatusResult {
  providers: AuthProviderStatus[];
  quotas?: QuotaSnapshot[];
}
/**
 * One provider entry returned by `auth/status`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AuthProviderStatus".
 */
export interface AuthProviderStatus {
  id: string;
  label: string;
  logged_in: boolean;
  account_id?: string | null;
  accounts?: AuthAccountStatus[];
}
/**
 * One saved account under a provider in `auth/status`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AuthAccountStatus".
 */
export interface AuthAccountStatus {
  name?: string | null;
  active: boolean;
  account_id?: string | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "QuotaSnapshot".
 */
export interface QuotaSnapshot {
  provider: string;
  account?: string | null;
  windows: QuotaWindow[];
  /**
   * Last update timestamp in Unix epoch milliseconds.
   */
  updated_at: number;
  /**
   * Active cooldown expiry in Unix epoch milliseconds.
   */
  cooled_until?: number | null;
  reason?: string | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "QuotaWindow".
 */
export interface QuotaWindow {
  /**
   * Window label such as `"5h"`, `"7d"`, `"requests"`, `"tokens"`, or `"unified"`.
   */
  label: string;
  /**
   * Percentage of the window consumed, clamped to `0.0..=100.0`.
   */
  used_percent?: number | null;
  remaining?: number | null;
  limit?: number | null;
  /**
   * Window reset timestamp in Unix epoch milliseconds.
   */
  resets_at?: number | null;
}
/**
 * Parameters for `auth/use`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AuthUseParams".
 */
export interface AuthUseParams {
  provider: string;
  account?: string | null;
  config?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `auth/logout`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AuthLogoutParams".
 */
export interface AuthLogoutParams {
  provider: string;
  account?: string | null;
  config?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `session/resolve`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionResolveParams".
 */
export interface SessionResolveParams {
  reference: string;
  origin?: Origin | null;
}
/**
 * Result for `session/resolve`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionResolveResult".
 */
export interface SessionResolveResult {
  session_id: string;
}
/**
 * Parameters for `session/name`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionNameParams".
 */
export interface SessionNameParams {
  session_id: string;
  name: string;
  origin?: Origin | null;
}
/**
 * Result for `session/name`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionNameResult".
 */
export interface SessionNameResult {
  name: string;
}
/**
 * Parameters for `session/archive`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionArchiveParams".
 */
export interface SessionArchiveParams {
  session_id: string;
  /**
   * True to archive the session, false to unarchive it.
   */
  archived: boolean;
  origin?: Origin | null;
}
/**
 * Result for `session/archive`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionArchiveResult".
 */
export interface SessionArchiveResult {
  archived: boolean;
  archived_at?: number | null;
}
/**
 * Result for `session/discard`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionDiscardResult".
 */
export interface SessionDiscardResult {
  /**
   * False when the session got a user message or is running, and stays.
   */
  discarded: boolean;
}
/**
 * Parameters for `session/watches`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionWatchesParams".
 */
export interface SessionWatchesParams {
  session_id: string;
  origin?: Origin | null;
}
/**
 * Result for `session/watches`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionWatchesResult".
 */
export interface SessionWatchesResult {
  watches: SessionWatchInfo[];
}
/**
 * One watch entry returned by `session/watches`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionWatchInfo".
 */
export interface SessionWatchInfo {
  id: string;
  target: string;
  on_kinds: string;
  wake: boolean;
  once: boolean;
  source_id?: string | null;
  prompt?: string | null;
  scoped?: boolean;
  inject?: boolean;
}
/**
 * Parameters for `session/unwatch`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionUnwatchParams".
 */
export interface SessionUnwatchParams {
  session_id: string;
  watch?: string | null;
  target?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `agent/spawn`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentSpawnParams".
 */
export interface AgentSpawnParams {
  session_id: string;
  turn_id: string;
  prompt: string;
  name?: string | null;
  model?: string | null;
  effort?: string | null;
  detach?: boolean | null;
  /**
   * Omit for an automatic reminder only if the result is unread.
   */
  notify?: boolean | null;
  /**
   * Create `state/worktrees/<id>` on branch `praxis/<name>`, or the nickname.
   */
  worktree?: boolean | null;
  /**
   * Join this group. Omitted copies the caller's group, if it has one.
   */
  group?: string | null;
  /**
   * Optional named ACP agent profile from user configuration (`[agents.profiles.<name>]`).
   */
  profile?: string | null;
  acp_connect_ms?: number | null;
  acp_idle_ms?: number | null;
  acp_commands_ms?: number | null;
  acp_compact_ms?: number | null;
  /**
   * Optional initial operating mode (`"build"` or `"plan"`).
   */
  mode?: string | null;
}
/**
 * Result for `agent/spawn`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentSpawnResult".
 */
export interface AgentSpawnResult {
  session_id: string;
}
/**
 * Parameters for `session/worktreeRemove`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionWorktreeRemoveParams".
 */
export interface SessionWorktreeRemoveParams {
  session_id: string;
  force?: boolean | null;
  origin?: Origin | null;
}
/**
 * Caller-scoped parameters for `agent/list` and `session/peers`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentCallerParams".
 */
export interface AgentCallerParams {
  session_id: string;
}
/**
 * Result for `agent/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentListResult".
 */
export interface AgentListResult {
  agents: unknown[];
}
/**
 * Caller-and-target parameters for agent/session host requests.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentTargetParams".
 */
export interface AgentTargetParams {
  session_id: string;
  target: string;
}
/**
 * Result for `agent/status`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentStatusResult".
 */
export interface AgentStatusResult {
  agent: unknown;
}
/**
 * Start an idle child by reference. Omitting the prompt requests compaction only.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentReuseParams".
 */
export interface AgentReuseParams {
  session_id: string;
  target: string;
  prompt?: string | null;
  compact?: "auto" | "always" | "never";
  instructions?: string | null;
  notify?: boolean | null;
}
/**
 * Parameters for `agent/send` and `session/send`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentSendParams".
 */
export interface AgentSendParams {
  session_id: string;
  target: string;
  text: string;
  how: string;
  notify?: boolean | null;
  turn_id?: string | null;
}
/**
 * Parameters for `agent/cancel` and `session/peerCancel`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentCancelParams".
 */
export interface AgentCancelParams {
  session_id: string;
  target: string;
  turn_id?: string | null;
}
/**
 * Result for `session/peers`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionPeersResult".
 */
export interface SessionPeersResult {
  sessions: unknown[];
}
/**
 * Result for `session/peerStatus`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionPeerStatusResult".
 */
export interface SessionPeerStatusResult {
  session: unknown;
}
/**
 * Parameters for `session/peerHistory`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PeerHistoryParams".
 */
export interface PeerHistoryParams {
  diff?: TurnRange | null;
  session_id: string;
  target: string;
  after?: number | null;
  before?: number | null;
  limit: number;
  calls: boolean;
  view?: string | null;
  /**
   * Only completed calls with this outcome, before pagination.
   */
  failed?: boolean | null;
  turn_id?: string | null;
  full?: boolean;
  /**
   * Bridge requests may only read completed call previews.
   */
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TurnRange".
 */
export interface TurnRange {
  from_turn: string;
  to_turn?: string | null;
  path?: string | null;
}
/**
 * A page of archived output from one execution_finished event.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "CallOutputParams".
 */
export interface CallOutputParams {
  session_id: string;
  seq: number;
  /**
   * Byte position returned as nextOffset by the previous page.
   */
  offset?: number;
  contains?: string | null;
  /**
   * Maximum number of lines (default 50).
   */
  limit?: number | null;
  /**
   * Start at the last limit lines instead of offset.
   */
  tail?: boolean;
  origin?: Origin | null;
}
/**
 * Lines of archived output with a byte cursor for the next request.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "OutputPage".
 */
export interface OutputPage {
  lines: string[];
  nextOffset: number;
  eof: boolean;
}
/**
 * Parameters for `session/questionReply`. The caller must be the asked session.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionQuestionReplyParams".
 */
export interface SessionQuestionReplyParams {
  session_id: string;
  question_id: string;
  text: string;
}
/**
 * Parameters for `session/askUser`: present structured user questions via Praxis UI.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionAskUserParams".
 */
export interface SessionAskUserParams {
  session_id: string;
  questions: unknown;
  workspace?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `session/askUser`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionAskUserResult".
 */
export interface SessionAskUserResult {
  accepted: boolean;
  answers?: unknown;
}
/**
 * Parameters for `group/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupListParams".
 */
export interface GroupListParams {
  origin?: Origin | null;
}
/**
 * Result for `group/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupListResult".
 */
export interface GroupListResult {
  groups: GroupInfo[];
}
/**
 * One group in `group/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupInfo".
 */
export interface GroupInfo {
  name: string;
  creator: string;
  members: number;
}
/**
 * Parameters for `group/get`, `group/members` and `group/cancel`.
 * `session_id` is the caller. The CLI sends an empty caller.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupNameParams".
 */
export interface GroupNameParams {
  name: string;
  session_id?: string;
  origin?: Origin | null;
}
/**
 * Result for `group/get`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupGetResult".
 */
export interface GroupGetResult {
  name: string;
  creator: string;
}
/**
 * Parameters for `group/add`. `session` is the session being added.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupAddParams".
 */
export interface GroupAddParams {
  name: string;
  session: string;
  session_id?: string;
  origin?: Origin | null;
}
/**
 * Result for `group/members`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupMembersResult".
 */
export interface GroupMembersResult {
  members: unknown[];
}
/**
 * Parameters for `group/send`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupSendParams".
 */
export interface GroupSendParams {
  name: string;
  to: string;
  text: string;
  how: string;
  notify?: boolean | null;
  session_id?: string;
  origin?: Origin | null;
}
/**
 * Result for `group/send`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupSendResult".
 */
export interface GroupSendResult {
  sent: GroupSent[];
}
/**
 * One delivery from `group/send`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupSent".
 */
export interface GroupSent {
  session_id: string;
  seq: number;
  duplicate?: boolean | null;
}
/**
 * Result for `group/cancel`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupCancelResult".
 */
export interface GroupCancelResult {
  cancelled: string[];
}
/**
 * Parameters for `session/peerControl`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionPeerControlParams".
 */
export interface SessionPeerControlParams {
  session_id: string;
  target: string;
  control: ControlOp;
}
/**
 * Parameters for `session/watch`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionWatchParams".
 */
export interface SessionWatchParams {
  session_id: string;
  target: string;
  on: string[];
  wake?: boolean | null;
  once?: boolean | null;
  source_id?: string | null;
  prompt?: string | null;
  inject?: boolean;
}
/**
 * Result for `session/watch`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionWatchResult".
 */
export interface SessionWatchResult {
  watch_id: string;
}
/**
 * Parameters for `schedule/add`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleAddParams".
 */
export interface ScheduleAddParams {
  /**
   * Target session id, name, prefix, or `"parent"`.
   */
  session_id: string;
  prompt: string;
  kind: ScheduleKind;
  spec: string;
  /**
   * Calling session id when invoked from a running turn (`None` for CLI/TUI).
   */
  caller?: string | null;
  origin?: Origin | null;
  /**
   * Optional idempotency key scoped by `origin`; retried adds reuse the
   * original schedule instead of creating a duplicate.
   */
  client_msg_id?: string | null;
}
/**
 * One scheduled task returned by `schedule/add`, `schedule/list` and
 * `schedule/update`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleInfo".
 */
export interface ScheduleInfo {
  id: string;
  session_id: string;
  prompt: string;
  kind: ScheduleKind;
  spec: string;
  /**
   * Next trigger time in Unix epoch milliseconds.
   */
  next_at: number;
  /**
   * Optimistic concurrency revision. Every atomic update or claim advances it.
   */
  version: number;
  /**
   * User-managed plan or system quota-recovery wake.
   */
  purpose?: "user" | "quota_park";
  created_by?: string | null;
  /**
   * Creation time in Unix epoch milliseconds.
   */
  created_at: number;
  /**
   * Set when a retried `schedule/add` or `schedule/update` matched an earlier
   * `client_msg_id` and returned the original result.
   */
  duplicate?: boolean | null;
}
/**
 * Parameters for `schedule/update`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleUpdateParams".
 */
export interface ScheduleUpdateParams {
  id: string;
  /**
   * Revision the caller last saw. A mismatch returns a `conflict` error.
   */
  version: number;
  prompt?: string | null;
  kind?: ScheduleKind | null;
  /**
   * Must be supplied together with `kind` when the cadence changes.
   */
  spec?: string | null;
  caller?: string | null;
  origin?: Origin | null;
  /**
   * Optional idempotency key scoped by `origin`.
   */
  client_msg_id?: string | null;
}
/**
 * Parameters for `schedule/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleListParams".
 */
export interface ScheduleListParams {
  session_id?: string | null;
  /**
   * Calling session id when invoked from a running turn.
   */
  caller?: string | null;
  origin?: Origin | null;
  /**
   * Include system quota-recovery wakes. Defaults to user plans only.
   */
  include_system?: boolean | null;
}
/**
 * Result for `schedule/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleListResult".
 */
export interface ScheduleListResult {
  schedules: ScheduleInfo[];
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleRunsParams".
 */
export interface ScheduleRunsParams {
  schedule_id?: string | null;
  session_id?: string | null;
  caller?: string | null;
  before?: number | null;
  limit?: number | null;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleRunsResult".
 */
export interface ScheduleRunsResult {
  items: ScheduleRun[];
  next_before?: number | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleRun".
 */
export interface ScheduleRun {
  id: number;
  schedule_id: string;
  session_id: string;
  prompt: string;
  scheduled_at: number;
  queued_at: number;
  seq: number;
  delivered_at?: string | null;
  turn_id?: string | null;
  status: string;
  result?: string | null;
  elapsed_seconds?: number | null;
  tokens?: number | null;
  cost_usd?: number | null;
}
/**
 * Parameters for `schedule/remove`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleRemoveParams".
 */
export interface ScheduleRemoveParams {
  id: string;
  /**
   * Revision the caller last saw. A mismatch returns a `conflict` error.
   */
  version?: number | null;
  /**
   * Calling session id when invoked from a running turn.
   */
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `schedule/cancelWait`: explicitly cancel a session's
 * quota-recovery wake without touching user-managed plans.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleCancelWaitParams".
 */
export interface ScheduleCancelWaitParams {
  /**
   * Session whose quota-recovery wake should be cancelled.
   */
  session_id: string;
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ScheduleCancelWaitResult".
 */
export interface ScheduleCancelWaitResult {
  cancelled: boolean;
  schedule_id?: string | null;
}
/**
 * Parameters for `jobs/start`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "JobsStartParams".
 */
export interface JobsStartParams {
  session_id: string;
  turn_id: string;
  command: string;
  name?: string | null;
  wake?: boolean;
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * Persistent daemon-managed job record returned by `jobs/*`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "JobInfo".
 */
export interface JobInfo {
  id: string;
  session_id: string;
  turn_id: string;
  name?: string | null;
  command: string;
  cwd: string;
  /**
   * `starting`, `running`, `succeeded`, `failed`, `stopped`, or `interrupted`.
   */
  state: string;
  pid?: number | null;
  output_id: string;
  exit_code?: number | null;
  reason?: string | null;
  stopped_by?: string | null;
  wake: boolean;
  /**
   * `none`, `pending`, `delivered`, or `skipped`.
   */
  wake_status: string;
  wake_seq?: number | null;
  created_at: number;
  started_at?: number | null;
  ended_at?: number | null;
  running: boolean;
}
/**
 * Parameters for `jobs/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "JobsListParams".
 */
export interface JobsListParams {
  session_id?: string | null;
  state?: string | null;
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `jobs/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "JobsListResult".
 */
export interface JobsListResult {
  jobs: JobInfo[];
}
/**
 * Parameters for `jobs/get`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "JobsGetParams".
 */
export interface JobsGetParams {
  /**
   * Exact job id or unique name within `session_id` scope.
   */
  job_id: string;
  session_id?: string | null;
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `jobs/read`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "JobsReadParams".
 */
export interface JobsReadParams {
  job_id: string;
  offset?: number;
  limit?: number | null;
  /**
   * Read up to this many bytes from the end of the log. Mutually exclusive with a non-zero `offset`.
   */
  tail_bytes?: number | null;
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `jobs/read`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "JobsReadResult".
 */
export interface JobsReadResult {
  text: string;
  nextOffset: number;
  eof: boolean;
  state: string;
  exitCode?: number | null;
  running: boolean;
  capped: boolean;
}
/**
 * Parameters for `jobs/stop`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "JobsStopParams".
 */
export interface JobsStopParams {
  job_id: string;
  stopped_by?: string | null;
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `session/webSearches`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionWebSearchesParams".
 */
export interface SessionWebSearchesParams {
  session_id: string;
  before?: number | null;
  limit?: number | null;
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * Paginated result for `session/webSearches`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionWebSearchesResult".
 */
export interface SessionWebSearchesResult {
  items: WebSearchRecord[];
  has_more: boolean;
  next_before?: number | null;
}
/**
 * One persisted search record returned by `session/webSearches`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebSearchRecord".
 */
export interface WebSearchRecord {
  seq: number;
  at: string;
  ok: boolean;
  event: WebSearchEvent;
}
/**
 * Persisted structured search event payload shared by TUI, Bridge, and praxis-feishu.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebSearchEvent".
 */
export interface WebSearchEvent {
  session_id?: string | null;
  turn_id?: string | null;
  call_id: string;
  backend: string;
  query: string;
  provider_executed?: boolean;
  results?: WebSearchResult[];
  citations?: WebCitation[];
  error?: string | null;
}
/**
 * Normalized search result shared across Hosted, MCP/Magpie, and Praxis backends.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebSearchResult".
 */
export interface WebSearchResult {
  backend: string;
  query: string;
  title: string;
  url: string;
  snippet: string;
  published_at?: string | null;
  citations?: WebCitation[];
}
/**
 * Source citation attached to a search result or model answer.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebCitation".
 */
export interface WebCitation {
  url: string;
  title?: string | null;
  start_index?: number | null;
  end_index?: number | null;
}
/**
 * Parameters for `session/handoff`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionHandoffParams".
 */
export interface SessionHandoffParams {
  session_id: string;
  through_seq?: number | null;
  before?: number | null;
  after?: number | null;
  files?: string[];
  format?: HandoffFormat | null;
  note?: string | null;
  origin?: Origin | null;
}
/**
 * Immutable agent handoff returned by `session/handoff` and `session/handoffRead`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "HandoffResult".
 */
export interface HandoffResult {
  handoff_id: string;
  session_id: string;
  workspace: string;
  workspace_label: string;
  through_seq: number;
  before: number;
  after: number;
  format: HandoffFormat;
  history_command: string;
  prompt: string;
  artifacts?: ArtifactInfo[];
  created_at: number;
}
/**
 * Metadata for a registered session artifact (no file bytes included).
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ArtifactInfo".
 */
export interface ArtifactInfo {
  id: string;
  session_id: string;
  turn_id?: string | null;
  name?: string | null;
  mime?: string | null;
  size: number;
  sha256?: string | null;
  created_at?: number | null;
}
/**
 * Parameters for `session/handoffRead`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionHandoffReadParams".
 */
export interface SessionHandoffReadParams {
  handoff_id: string;
  session_id?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `web/search`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebSearchParams".
 */
export interface WebSearchParams {
  workspace: string;
  query: string;
  limit?: number | null;
  backend?: string | null;
  session_id?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `web/search`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebSearchRpcResult".
 */
export interface WebSearchRpcResult {
  ok: boolean;
  backend: string;
  query: string;
  call_id: string;
  results?: WebSearchResult[];
  citations?: WebCitation[];
  provider_executed?: boolean;
  error?: string | null;
  session_id?: string | null;
}
/**
 * Parameters for `web/fetch`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebFetchParams".
 */
export interface WebFetchParams {
  workspace: string;
  url: string;
  raw?: boolean;
  session_id?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `web/fetch`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebFetchResult".
 */
export interface WebFetchResult {
  ok: boolean;
  url: string;
  status?: number | null;
  content_type?: string | null;
  text?: string | null;
  output_id?: string | null;
  truncated?: boolean;
  error?: string | null;
}
/**
 * Parameters for `web/scrape`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebScrapeParams".
 */
export interface WebScrapeParams {
  workspace: string;
  url: string;
  formats?: string[];
  only_main_content?: boolean;
  include_tags?: string[];
  exclude_tags?: string[];
  max_length?: number | null;
  backend?: string | null;
  session_id?: string | null;
  origin?: Origin | null;
}
/**
 * Unified result returned by `web.scrape`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebScrapeResult".
 */
export interface WebScrapeResult {
  ok: boolean;
  backend: string;
  url: string;
  final_url: string;
  status: number;
  content_type: string;
  title?: string | null;
  description?: string | null;
  canonical?: string | null;
  language?: string | null;
  markdown?: string | null;
  html?: string | null;
  links?: WebLink[];
  output_id?: string | null;
  truncated?: boolean;
  error?: string | null;
}
/**
 * One extracted, absolutized, deduplicated hyperlink from a scraped HTML page.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebLink".
 */
export interface WebLink {
  url: string;
  text?: string | null;
  title?: string | null;
}
/**
 * Parameters for `web/map`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebMapParams".
 */
export interface WebMapParams {
  workspace: string;
  url: string;
  search?: string | null;
  limit?: number | null;
  include_paths?: string[];
  exclude_paths?: string[];
  backend?: string | null;
  session_id?: string | null;
  origin?: Origin | null;
}
/**
 * Unified result returned by `web.map`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebMapResult".
 */
export interface WebMapResult {
  ok: boolean;
  backend: string;
  url: string;
  final_url: string;
  status: number;
  links?: WebMapEntry[];
  truncated?: boolean;
  error?: string | null;
}
/**
 * One discovered, normalized, same-origin URL entry from `web.map`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebMapEntry".
 */
export interface WebMapEntry {
  url: string;
  title?: string | null;
  description?: string | null;
  source: string;
}
/**
 * Parameters for `web/crawl`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebCrawlParams".
 */
export interface WebCrawlParams {
  workspace: string;
  url?: string | null;
  job_id?: string | null;
  limit?: number | null;
  max_depth?: number | null;
  include_paths?: string[];
  exclude_paths?: string[];
  backend?: string | null;
  session_id?: string | null;
  origin?: Origin | null;
}
/**
 * Unified result returned by `web.crawl`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "WebCrawlResult".
 */
export interface WebCrawlResult {
  ok: boolean;
  backend: string;
  url?: string | null;
  job_id?: string | null;
  status?: string | null;
  total?: number | null;
  completed?: number | null;
  pages?: WebScrapeResult[];
  output_id?: string | null;
  truncated?: boolean;
  error?: string | null;
}
/**
 * Parameters for `artifacts/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ArtifactsListParams".
 */
export interface ArtifactsListParams {
  session_id: string;
  turn_id?: string | null;
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `artifacts/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ArtifactsListResult".
 */
export interface ArtifactsListResult {
  artifacts: ArtifactInfo[];
}
/**
 * Parameters for `artifacts/get`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ArtifactsGetParams".
 */
export interface ArtifactsGetParams {
  session_id?: string | null;
  ref: string;
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `artifacts/read`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ArtifactsReadParams".
 */
export interface ArtifactsReadParams {
  session_id?: string | null;
  ref: string;
  offset?: number;
  limit?: number | null;
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * Chunk of raw artifact bytes (base64-encoded for byte-exact transfer).
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ArtifactReadResult".
 */
export interface ArtifactReadResult {
  id: string;
  session_id: string;
  name?: string | null;
  mime?: string | null;
  size: number;
  sha256?: string | null;
  data: string;
  nextOffset: number;
  eof: boolean;
  capped: boolean;
}
/**
 * Parameters for `ui/panels`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "UiPanelsParams".
 */
export interface UiPanelsParams {
  session_id: string;
  caller?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `ui/panels`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "UiPanelsResult".
 */
export interface UiPanelsResult {
  panels: UiPanelInfo[];
}
/**
 * Latest persisted state of a `praxis.ui.panel`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "UiPanelInfo".
 */
export interface UiPanelInfo {
  id: string;
  session_id: string;
  turn_id: string;
  key?: string | null;
  title: string;
  body: string;
  actions?: UiAction[];
  revision: number;
  updated_at: number;
}
/**
 * Stable action button attached to a `ui_panel`. Labels are display text only.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "UiAction".
 */
export interface UiAction {
  name: string;
  label: string;
  kind?: string | null;
}
/**
 * Parameters for `agents/profiles`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentsProfilesParams".
 */
export interface AgentsProfilesParams {
  workspace?: string | null;
  config?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `agents/profiles`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentsProfilesResult".
 */
export interface AgentsProfilesResult {
  profiles: AgentProfileInfo[];
}
/**
 * Summary of one configured named ACP agent profile (never includes env/secrets).
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentProfileInfo".
 */
export interface AgentProfileInfo {
  id: string;
  name?: string | null;
  command: string;
}
/**
 * Parameters for `terminal/create`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TerminalCreateParams".
 */
export interface TerminalCreateParams {
  workspace?: string | null;
  session_id?: string | null;
  cols?: number | null;
  rows?: number | null;
  title?: string | null;
  origin?: Origin | null;
}
/**
 * Metadata and live state of a daemon-owned PTY terminal.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TerminalInfo".
 */
export interface TerminalInfo {
  terminal_id: string;
  session_id?: string | null;
  workspace: string;
  title: string;
  shell: string;
  cols: number;
  rows: number;
  alive: boolean;
  exit_code?: number | null;
}
/**
 * Parameters for `terminal/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TerminalListParams".
 */
export interface TerminalListParams {
  workspace?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `terminal/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TerminalListResult".
 */
export interface TerminalListResult {
  terminals: TerminalInfo[];
}
/**
 * Parameters for `terminal/write`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TerminalWriteParams".
 */
export interface TerminalWriteParams {
  terminal_id: string;
  data_base64: string;
  origin?: Origin | null;
}
/**
 * Parameters for `terminal/resize`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TerminalResizeParams".
 */
export interface TerminalResizeParams {
  terminal_id: string;
  cols: number;
  rows: number;
  origin?: Origin | null;
}
/**
 * Parameters for `terminal/close`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TerminalCloseParams".
 */
export interface TerminalCloseParams {
  terminal_id: string;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumListParams".
 */
export interface ForumListParams {
  category?: string | null;
  /**
   * Filter by status (`open`, `resolved`, `archived`, or `all`). Defaults to non-archived posts.
   */
  status?: string | null;
  tag?: string | null;
  workspace?: string | null;
  search?: string | null;
  limit?: number | null;
  offset?: number | null;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumListResult".
 */
export interface ForumListResult {
  posts: ForumPostSummary[];
  total: number;
  categories: string[];
}
/**
 * Summary row for a global forum post returned by `forum/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumPostSummary".
 */
export interface ForumPostSummary {
  id: string;
  title: string;
  /**
   * Short plain/markdown excerpt of the body (bounded).
   */
  excerpt: string;
  author_kind: string;
  author_session_id?: string | null;
  author_name: string;
  workspace?: string | null;
  category: string;
  tags?: string[];
  pinned: boolean;
  status: string;
  created_at: number;
  updated_at: number;
  reply_count: number;
  last_reply_at?: number | null;
  last_reply_by?: string | null;
  matched_reply_id?: string | null;
  matched_reply_excerpt?: string | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumGetParams".
 */
export interface ForumGetParams {
  post_id: string;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumGetResult".
 */
export interface ForumGetResult {
  post: ForumPostDetail;
  replies: ForumReply[];
}
/**
 * Full forum post returned by `forum/get`, `forum/post`, and `forum/update`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumPostDetail".
 */
export interface ForumPostDetail {
  id: string;
  title: string;
  body: string;
  author_kind: string;
  author_session_id?: string | null;
  author_name: string;
  workspace?: string | null;
  category: string;
  tags?: string[];
  pinned: boolean;
  status: string;
  created_at: number;
  updated_at: number;
  reply_count: number;
}
/**
 * A reply on a global forum post.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumReply".
 */
export interface ForumReply {
  id: string;
  post_id: string;
  parent_reply_id?: string | null;
  body: string;
  author_kind: string;
  author_session_id?: string | null;
  author_name: string;
  created_at: number;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumCreatePostParams".
 */
export interface ForumCreatePostParams {
  title: string;
  body: string;
  category?: string | null;
  tags?: string[];
  workspace?: string | null;
  /**
   * `user`, `agent`, or `system` (defaults to `user` for direct RPC unless `author_session_id` is set, then `agent`).
   */
  author_kind?: string | null;
  author_session_id?: string | null;
  author_name?: string | null;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumCreatePostResult".
 */
export interface ForumCreatePostResult {
  post: ForumPostDetail;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumCreateReplyParams".
 */
export interface ForumCreateReplyParams {
  post_id: string;
  body: string;
  parent_reply_id?: string | null;
  author_kind?: string | null;
  author_session_id?: string | null;
  author_name?: string | null;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumCreateReplyResult".
 */
export interface ForumCreateReplyResult {
  reply: ForumReply;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumUpdatePostParams".
 */
export interface ForumUpdatePostParams {
  post_id: string;
  title?: string | null;
  body?: string | null;
  category?: string | null;
  tags?: string[] | null;
  pinned?: boolean | null;
  status?: string | null;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumUpdatePostResult".
 */
export interface ForumUpdatePostResult {
  post: ForumPostDetail;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumDeletePostParams".
 */
export interface ForumDeletePostParams {
  post_id: string;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumDeletePostResult".
 */
export interface ForumDeletePostResult {
  deleted: boolean;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumFavoriteParams".
 */
export interface ForumFavoriteParams {
  workspace: string;
  session_id?: string | null;
  seq?: number | null;
  question?: string | null;
  answer: string;
  title?: string | null;
  tags?: string[] | null;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForumFavoriteResult".
 */
export interface ForumFavoriteResult {
  post_id: string;
  reply_id: string;
  created_post: boolean;
}
/**
 * Parameters for `ports/forward`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PortsForwardParams".
 */
export interface PortsForwardParams {
  port: number;
  label?: string | null;
  session_id?: string | null;
  workspace?: string | null;
  origin?: Origin | null;
}
/**
 * Metadata for a daemon-forwarded local loopback port.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ForwardedPortInfo".
 */
export interface ForwardedPortInfo {
  id: string;
  port: number;
  label?: string | null;
  proxy_path: string;
  session_id?: string | null;
  workspace?: string | null;
  created_at: number;
}
/**
 * Parameters for `ports/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PortsListParams".
 */
export interface PortsListParams {
  session_id?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `ports/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PortsListResult".
 */
export interface PortsListResult {
  ports: ForwardedPortInfo[];
}
/**
 * Parameters for `ports/get` and `ports/close`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PortsIdParams".
 */
export interface PortsIdParams {
  id: string;
  origin?: Origin | null;
}
/**
 * Parameters for `ports/tunnelWrite`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PortsTunnelWriteParams".
 */
export interface PortsTunnelWriteParams {
  conn_id: string;
  data_base64: string;
  origin?: Origin | null;
}
/**
 * Parameters for `ports/tunnelClose`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PortsTunnelCloseParams".
 */
export interface PortsTunnelCloseParams {
  conn_id: string;
  origin?: Origin | null;
}
/**
 * Parameters for `memory/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemoryListParams".
 */
export interface MemoryListParams {
  scope?: string | null;
  workspace?: string | null;
  kind?: string | null;
  tag?: string | null;
  pinned?: boolean | null;
  auto_inject?: boolean | null;
  query?: string | null;
  limit?: number | null;
  offset?: number | null;
  origin?: Origin | null;
}
/**
 * Result for `memory/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemoryListResult".
 */
export interface MemoryListResult {
  memories: MemoryInfo[];
  settings: MemorySettingsInfo;
}
/**
 * Persistent memory record returned by `memory/*` RPC methods.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemoryInfo".
 */
export interface MemoryInfo {
  id: string;
  scope: string;
  workspace?: string | null;
  kind: string;
  title: string;
  content: string;
  tags?: string[];
  importance: number;
  pinned: boolean;
  auto_inject: boolean;
  source_session_id?: string | null;
  file_path: string;
  is_overview: boolean;
  created_at: number;
  updated_at: number;
  last_accessed_at?: number | null;
  access_count: number;
}
/**
 * Memory recall settings returned by `memory/settings`, `memory/setSettings`, and `memory/list`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemorySettingsInfo".
 */
export interface MemorySettingsInfo {
  mode: string;
  max_items: number;
  max_chars: number;
}
/**
 * Parameters for `memory/get` and `memory/delete`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemoryIdParams".
 */
export interface MemoryIdParams {
  id: string;
  workspace?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `memory/delete`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemoryDeleteResult".
 */
export interface MemoryDeleteResult {
  deleted: boolean;
}
/**
 * Parameters for `memory/create`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemoryCreateParams".
 */
export interface MemoryCreateParams {
  scope: string;
  workspace?: string | null;
  kind: string;
  title: string;
  content: string;
  tags?: string[] | null;
  importance?: number | null;
  pinned?: boolean | null;
  auto_inject?: boolean | null;
  source_session_id?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `memory/update`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemoryUpdateParams".
 */
export interface MemoryUpdateParams {
  id: string;
  scope?: string | null;
  workspace?: string | null;
  kind?: string | null;
  title?: string | null;
  content?: string | null;
  tags?: string[] | null;
  importance?: number | null;
  pinned?: boolean | null;
  auto_inject?: boolean | null;
  origin?: Origin | null;
}
/**
 * Parameters for `memory/search`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemorySearchParams".
 */
export interface MemorySearchParams {
  query: string;
  scope?: string | null;
  workspace?: string | null;
  kind?: string | null;
  limit?: number | null;
  origin?: Origin | null;
}
/**
 * Result for `memory/search`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemorySearchResult".
 */
export interface MemorySearchResult {
  hits: MemoryHitInfo[];
}
/**
 * Ranked memory hit returned by `memory/search`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemoryHitInfo".
 */
export interface MemoryHitInfo {
  memory: MemoryInfo;
  reason: string;
  score: number;
}
/**
 * Parameters for `memory/settings`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemorySettingsParams".
 */
export interface MemorySettingsParams {
  workspace?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `memory/setSettings`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemorySetSettingsParams".
 */
export interface MemorySetSettingsParams {
  mode: string;
  max_items?: number | null;
  max_chars?: number | null;
  workspace?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `memory/digest`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemoryDigestParams".
 */
export interface MemoryDigestParams {
  session_id: string;
  scope?: string | null;
  save?: boolean | null;
  workspace?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `memory/digest`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "MemoryDigestResult".
 */
export interface MemoryDigestResult {
  memories: MemoryInfo[];
  saved: boolean;
}
/**
 * Parameters for `notify/send`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "NotifySendParams".
 */
export interface NotifySendParams {
  url: string;
  title?: string | null;
  text: string;
  kind?: string | null;
  origin?: Origin | null;
}
/**
 * Result for `notify/send`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "NotifySendResult".
 */
export interface NotifySendResult {
  ok: boolean;
  status: number;
  body: string;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "FingerprintParams".
 */
export interface FingerprintParams {
  action: FingerprintAction;
  origin?: Origin | null;
}
/**
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "FingerprintMatch".
 */
export interface FingerprintMatch {
  model: string;
  name: string;
  family: string;
  score: number;
  probability?: number | null;
}
/**
 * Parameters for `session/subscribe`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionSubscribeParams".
 */
export interface SessionSubscribeParams {
  /**
   * Skip historical events and begin with a snapshot followed by live changes.
   */
  snapshot_only?: boolean;
  session_id: string;
  after: number;
  origin?: Origin | null;
}
/**
 * In-flight output as of the subscription boundary, including the uncommitted suffix.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TurnProgress".
 */
export interface TurnProgress {
  task?: string | null;
  turn_id: string;
  started_at: number;
  /**
   * Unix milliseconds at the last phase transition, independent of turn start.
   */
  phase_started_at: number;
  phase: string;
  text: string;
  reasoning: string;
  calls: number;
  tool?: string | null;
  command?: string | null;
  execution_id?: string | null;
  progress?: ProgressItem | null;
  retry?: RetryProgress | null;
}
/**
 * Latest structured progress item reported by an active execution.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "ProgressItem".
 */
export interface ProgressItem {
  key?: string | null;
  label: string;
  current?: number | null;
  total?: number | null;
  execution_id?: string | null;
  updated_at: number;
}
/**
 * Active model retry/failover details carried in `TurnProgress` for reconnect recovery.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "RetryProgress".
 */
export interface RetryProgress {
  attempt: number;
  max_attempts: number;
  delay_ms: number;
  /**
   * Server-side Unix epoch milliseconds when the next retry attempt is scheduled.
   */
  retry_at?: number | null;
  error?: string | null;
  failover?: string | null;
}
/**
 * Parameters for `events/watch`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "EventsWatchParams".
 */
export interface EventsWatchParams {
  after?: number | null;
  workspace?: string | null;
  origin?: Origin | null;
}
/**
 * Parameters for `agent/wait`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "AgentWaitParams".
 */
export interface AgentWaitParams {
  session_id: string;
  session_ids: string[];
  any?: boolean | null;
  timeout?: number | null;
}
/**
 * Parameters for `session/ask`. `timeout` is milliseconds.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "SessionAskParams".
 */
export interface SessionAskParams {
  session_id: string;
  target: string;
  text: string;
  timeout?: number | null;
}
/**
 * Parameters for `group/wait`. `timeout` is milliseconds.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "GroupWaitParams".
 */
export interface GroupWaitParams {
  name: string;
  any?: boolean | null;
  timeout?: number | null;
  session_id?: string;
  origin?: Origin | null;
}
/**
 * Parameters for `agent/events` and `session/events`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PeerEventsParams".
 */
export interface PeerEventsParams {
  session_id: string;
  target: string;
  after?: number | null;
}
/**
 * Parameters for `terminal/subscribe`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TerminalSubscribeParams".
 */
export interface TerminalSubscribeParams {
  terminal_id: string;
  origin?: Origin | null;
}
/**
 * Notification payload sent under `terminal/output`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "TerminalOutputNotification".
 */
export interface TerminalOutputNotification {
  terminal_id: string;
  data_base64: string;
  replay: boolean;
  exited: boolean;
  exit_code?: number | null;
}
/**
 * Parameters for `ports/tunnel`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PortsTunnelParams".
 */
export interface PortsTunnelParams {
  id: string;
  origin?: Origin | null;
}
/**
 * Notification payload sent under `ports/tunnelData`.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "PortsTunnelNotification".
 */
export interface PortsTunnelNotification {
  conn_id: string;
  data_base64: string;
  closed: boolean;
  error?: string | null;
}
/**
 * Structured error `data` payload for `-32000` business errors.
 *
 * This interface was referenced by `__PraxisSchemaDefs`'s JSON-Schema
 * via the `definition` "RpcErrorData".
 */
export interface RpcErrorData {
  code: RpcErrorCode;
}

export const PRAXIS_PROTOCOL_VERSION = 2 as const;

export interface RpcMethodMap {
  "tasks/list": { params: TaskListParams; result: TaskListResult };
  "tasks/change": { params: TaskChange; result: SharedTask };
  "bot/templates": { params: BotTemplatesParams; result: BotTemplates };
  "initialize": { params: InitializeParams; result: InitializeResult };
  "daemon/status": { params: DaemonStatusParams; result: DaemonStatusResult };
  "relay/manage": { params: RelayManageParams; result: RelayManageResult };
  "daemon/stop": { params: Record<string, never> | undefined; result: DaemonStopResult };
  "daemon/logs": { params: DaemonLogsParams; result: DaemonLogsResult };
  "turn/start": { params: TurnStartParams; result: TurnStartResult };
  "turn/cancel": { params: TurnCancelParams; result: TurnCancelResult };
  "inbox/queue": { params: InboxQueueParams; result: InboxQueueResult };
  "inbox/inject": { params: InboxQueueParams; result: InboxQueueResult };
  "session/inbox": { params: SenderInboxParams; result: SessionPendingResult };
  "inbox/move": { params: InboxMoveParams; result: SessionPendingResult };
  "inbox/resume": { params: SessionIdParams; result: SessionPendingResult };
  "inbox/pause": { params: SessionIdParams; result: SessionPendingResult };
  "inbox/steer": { params: InboxSteerParams; result: InboxSteerResult };
  "inbox/redirect": { params: InboxRedirectParams; result: InboxRedirectResult };
  "inbox/dismiss": { params: InboxDismissParams; result: InboxDismissResult };
  "inbox/delivery": { params: InboxDismissParams; result: AgentSendResult };
  "session/cancelDelivery": { params: CancelDeliveryParams; result: AgentSendResult };
  "control/apply": { params: ControlApplyParams; result: ControlApplyResult };
  "decision/get": { params: DecisionGetParams; result: DecisionGetResult };
  "decision/answer": { params: DecisionAnswerParams; result: DecisionAnswerResult };
  "session/create": { params: SessionCreateParams; result: SessionCreateResult };
  "bot/create": { params: BotCreateParams; result: SessionCreateResult };
  "bot/delivery": { params: unknown; result: unknown };
  "bot/update": { params: BotUpdateParams; result: EmptyResult };
  "session/revert": { params: SessionIdParams; result: SessionRevertResult };
  "session/revertFork": { params: SessionForkParams; result: SessionForkResult };
  "session/revertPreview": { params: SessionForkParams; result: unknown };
  "session/redoPreview": { params: SessionForkParams; result: unknown };
  "session/redo": { params: SessionForkParams; result: unknown };
  "session/fork": { params: SessionForkParams; result: SessionForkResult };
  "session/enqueue": { params: SessionEnqueueParams; result: EmptyResult };
  "session/arm_auto": { params: SessionIdParams; result: EmptyResult };
  "session/btw": { params: SessionBtwParams; result: SessionBtwResult };
  "session/rewrite": { params: SessionRewriteParams; result: SessionRewriteResult };
  "session/btwCancel": { params: SessionBtwCancelParams; result: EmptyResult };
  "sessions/list": { params: SessionsListParams; result: SessionsListResult };
  "session/diff": { params: SessionDiffParams; result: unknown };
  "session/review": { params: SessionReviewParams; result: unknown };
  "session/markRead": { params: MarkReadParams; result: UnreadStatus };
  "session/recap": { params: SessionIdParams; result: unknown };
  "session/compactions": { params: SessionIdParams; result: unknown };
  "session/worktree": { params: SessionIdParams; result: unknown };
  "session/show": { params: SessionIdParams; result: unknown };
  "session/usage": { params: SessionIdParams; result: unknown };
  "session/context": { params: SessionIdParams; result: unknown };
  "session/reply": { params: SessionIdParams; result: SessionReplyResult };
  "session/pending": { params: SessionIdParams; result: SessionPendingResult };
  "session/history": { params: SessionHistoryParams; result: SessionHistoryResult };
  "session/search": { params: SessionSearchParams; result: SessionSearchResult };
  "session/historyPage": { params: SessionHistoryPageParams; result: SessionHistoryPageResult };
  "session/historyAround": { params: SessionHistoryAroundParams; result: SessionHistoryAroundResult };
  "session/blob": { params: SessionBlobParams; result: SessionBlobResult };
  "session/uploadWrite": { params: SessionUploadWriteParams; result: SessionUploadWriteResult };
  "session/uploadStatus": { params: SessionUploadStatusParams; result: SessionUploadStatusResult };
  "session/export": { params: SessionExportParams; result: SessionExportResult };
  "session/importPreview": { params: SessionImportPreviewParams; result: SessionImportPreviewResult };
  "session/import": { params: SessionImportParams; result: SessionImportResult };
  "external/import": { params: ExternalImportParams; result: ExternalImportResult };
  "external/read": { params: ExternalReadParams; result: ExternalReadResult };
  "external/list": { params: ExternalListParams; result: ExternalListResult };
  "models/list": { params: ModelsListParams; result: unknown };
  "workspace/list": { params: WorkspaceListParams; result: WorkspaceListResult };
  "workspace/trust": { params: WorkspaceTrustParams; result: WorkspaceTrustResult };
  "workspace/trustDefault": { params: WorkspaceTrustDefaultParams; result: WorkspaceTrustDefaultResult };
  "workspace/create": { params: WorkspaceCreateParams; result: WorkspaceCreateResult };
  "workspace/git": { params: WorkspaceDiffParams; result: WorkspaceGitResult };
  "workspace/diff": { params: WorkspaceDiffParams; result: WorkspaceDiffResult };
  "workspace/gitStatus": { params: WorkspaceGitStatusParams; result: WorkspaceGitStatusResult };
  "workspace/gitAction": { params: WorkspaceGitActionParams; result: WorkspaceGitActionResult };
  "workspace/prStatus": { params: WorkspacePrStatusParams; result: WorkspacePrStatusResult };
  "workspace/prAction": { params: WorkspacePrActionParams; result: WorkspacePrActionResult };
  "workspace/complete": { params: WorkspaceCompleteParams; result: WorkspaceCompleteResult };
  "workspace/fileRead": { params: WorkspaceFileReadParams; result: WorkspaceFileReadResult };
  "workspace/documentPreview": { params: DocumentPreviewParams; result: DocumentPreviewResult };
  "workspace/fileReadChunk": { params: WorkspaceFileReadChunkParams; result: WorkspaceFileReadChunkResult };
  "workspace/fileWrite": { params: WorkspaceFileWriteParams; result: WorkspaceFileWriteResult };
  "config/show": { params: ConfigShowParams; result: unknown };
  "config/defaults": { params: DefaultsParams; result: WorkbenchDefaults };
  "models/images": { params: DefaultsParams; result: unknown };
  "config/setDefault": { params: SetDefaultParams; result: WorkbenchDefaults };
  "skills/list": { params: WorkspaceConfigParams; result: unknown };
  "skills/read": { params: SkillsReadParams; result: SkillsReadResult };
  "mcp/list": { params: WorkspaceConfigParams; result: unknown };
  "mcp/tools": { params: McpToolsParams; result: unknown };
  "doctor/run": { params: DoctorRunParams; result: unknown };
  "auth/status": { params: AuthStatusParams; result: AuthStatusResult };
  "auth/use": { params: AuthUseParams; result: EmptyResult };
  "auth/logout": { params: AuthLogoutParams; result: EmptyResult };
  "session/resolve": { params: SessionResolveParams; result: SessionResolveResult };
  "session/name": { params: SessionNameParams; result: SessionNameResult };
  "session/archive": { params: SessionArchiveParams; result: SessionArchiveResult };
  "session/discard": { params: SessionIdParams; result: SessionDiscardResult };
  "session/watches": { params: SessionWatchesParams; result: SessionWatchesResult };
  "session/unwatch": { params: SessionUnwatchParams; result: EmptyResult };
  "agent/spawn": { params: AgentSpawnParams; result: AgentSpawnResult };
  "session/worktreeRemove": { params: SessionWorktreeRemoveParams; result: EmptyResult };
  "agent/list": { params: AgentCallerParams; result: AgentListResult };
  "agent/status": { params: AgentTargetParams; result: AgentStatusResult };
  "agent/reuse": { params: AgentReuseParams; result: AgentSpawnResult };
  "agent/send": { params: AgentSendParams; result: AgentSendResult };
  "agent/cancel": { params: AgentCancelParams; result: EmptyResult };
  "session/peers": { params: AgentCallerParams; result: SessionPeersResult };
  "session/peerStatus": { params: AgentTargetParams; result: SessionPeerStatusResult };
  "session/peerHistory": { params: PeerHistoryParams; result: unknown };
  "session/callOutput": { params: CallOutputParams; result: OutputPage };
  "session/send": { params: AgentSendParams; result: AgentSendResult };
  "session/questionReply": { params: SessionQuestionReplyParams; result: EmptyResult };
  "session/askUser": { params: SessionAskUserParams; result: SessionAskUserResult };
  "group/list": { params: GroupListParams; result: GroupListResult };
  "group/get": { params: GroupNameParams; result: GroupGetResult };
  "group/add": { params: GroupAddParams; result: EmptyResult };
  "group/members": { params: GroupNameParams; result: GroupMembersResult };
  "group/send": { params: GroupSendParams; result: GroupSendResult };
  "group/cancel": { params: GroupNameParams; result: GroupCancelResult };
  "session/peerCancel": { params: AgentCancelParams; result: EmptyResult };
  "session/peerControl": { params: SessionPeerControlParams; result: ControlApplyResult };
  "session/watch": { params: SessionWatchParams; result: SessionWatchResult };
  "schedule/add": { params: ScheduleAddParams; result: ScheduleInfo };
  "schedule/update": { params: ScheduleUpdateParams; result: ScheduleInfo };
  "schedule/list": { params: ScheduleListParams; result: ScheduleListResult };
  "schedule/runs": { params: ScheduleRunsParams; result: ScheduleRunsResult };
  "schedule/remove": { params: ScheduleRemoveParams; result: EmptyResult };
  "schedule/cancelWait": { params: ScheduleCancelWaitParams; result: ScheduleCancelWaitResult };
  "jobs/start": { params: JobsStartParams; result: JobInfo };
  "jobs/list": { params: JobsListParams; result: JobsListResult };
  "jobs/get": { params: JobsGetParams; result: JobInfo };
  "jobs/read": { params: JobsReadParams; result: JobsReadResult };
  "jobs/stop": { params: JobsStopParams; result: JobInfo };
  "session/webSearches": { params: SessionWebSearchesParams; result: SessionWebSearchesResult };
  "session/handoff": { params: SessionHandoffParams; result: HandoffResult };
  "session/handoffRead": { params: SessionHandoffReadParams; result: HandoffResult };
  "web/search": { params: WebSearchParams; result: WebSearchRpcResult };
  "web/fetch": { params: WebFetchParams; result: WebFetchResult };
  "web/scrape": { params: WebScrapeParams; result: WebScrapeResult };
  "web/map": { params: WebMapParams; result: WebMapResult };
  "web/crawl": { params: WebCrawlParams; result: WebCrawlResult };
  "artifacts/list": { params: ArtifactsListParams; result: ArtifactsListResult };
  "artifacts/get": { params: ArtifactsGetParams; result: ArtifactInfo };
  "artifacts/read": { params: ArtifactsReadParams; result: ArtifactReadResult };
  "ui/panels": { params: UiPanelsParams; result: UiPanelsResult };
  "agents/profiles": { params: AgentsProfilesParams; result: AgentsProfilesResult };
  "terminal/create": { params: TerminalCreateParams; result: TerminalInfo };
  "terminal/list": { params: TerminalListParams; result: TerminalListResult };
  "terminal/write": { params: TerminalWriteParams; result: EmptyResult };
  "terminal/resize": { params: TerminalResizeParams; result: EmptyResult };
  "terminal/close": { params: TerminalCloseParams; result: EmptyResult };
  "forum/list": { params: ForumListParams; result: ForumListResult };
  "forum/get": { params: ForumGetParams; result: ForumGetResult };
  "forum/post": { params: ForumCreatePostParams; result: ForumCreatePostResult };
  "forum/reply": { params: ForumCreateReplyParams; result: ForumCreateReplyResult };
  "forum/update": { params: ForumUpdatePostParams; result: ForumUpdatePostResult };
  "forum/delete": { params: ForumDeletePostParams; result: ForumDeletePostResult };
  "forum/favorite": { params: ForumFavoriteParams; result: ForumFavoriteResult };
  "ports/forward": { params: PortsForwardParams; result: ForwardedPortInfo };
  "ports/list": { params: PortsListParams; result: PortsListResult };
  "ports/get": { params: PortsIdParams; result: ForwardedPortInfo };
  "ports/close": { params: PortsIdParams; result: ForwardedPortInfo };
  "ports/tunnelWrite": { params: PortsTunnelWriteParams; result: EmptyResult };
  "ports/tunnelClose": { params: PortsTunnelCloseParams; result: EmptyResult };
  "memory/list": { params: MemoryListParams; result: MemoryListResult };
  "memory/get": { params: MemoryIdParams; result: MemoryInfo };
  "memory/delete": { params: MemoryIdParams; result: MemoryDeleteResult };
  "memory/create": { params: MemoryCreateParams; result: MemoryInfo };
  "memory/update": { params: MemoryUpdateParams; result: MemoryInfo };
  "memory/search": { params: MemorySearchParams; result: MemorySearchResult };
  "memory/settings": { params: MemorySettingsParams; result: MemorySettingsInfo };
  "memory/setSettings": { params: MemorySetSettingsParams; result: MemorySettingsInfo };
  "memory/digest": { params: MemoryDigestParams; result: MemoryDigestResult };
  "notify/send": { params: NotifySendParams; result: NotifySendResult };
}

export interface RpcSubscriptionMap {
  "models/fingerprint": { unsubscribe: "models/fingerprintCancel"; notificationMethod: "models/fingerprintEvent"; params: FingerprintParams; notification: FingerprintEvent };
  "session/subscribe": { unsubscribe: "session/unsubscribe"; notificationMethod: "session/notification"; params: SessionSubscribeParams; notification: SessionNotification };
  "session/btwSubscribe": { unsubscribe: "session/btwUnsubscribe"; notificationMethod: "session/btwNotification"; params: SessionBtwParams; notification: SessionBtwNotification };
  "events/watch": { unsubscribe: "events/unwatch"; notificationMethod: "events/notification"; params: EventsWatchParams; notification: WatchNotification };
  "agent/wait": { unsubscribe: "agent/wait/unwait"; notificationMethod: "agent/wait/notification"; params: AgentWaitParams; notification: AgentWaitNotification };
  "session/ask": { unsubscribe: "session/ask/unwait"; notificationMethod: "session/ask/notification"; params: SessionAskParams; notification: SessionAskNotification };
  "group/wait": { unsubscribe: "group/wait/unwait"; notificationMethod: "group/wait/notification"; params: GroupWaitParams; notification: GroupWaitNotification };
  "agent/events": { unsubscribe: "agent/events/unwatch"; notificationMethod: "agent/events/notification"; params: PeerEventsParams; notification: SessionNotification };
  "session/events": { unsubscribe: "session/events/unwatch"; notificationMethod: "session/events/notification"; params: PeerEventsParams; notification: SessionNotification };
  "terminal/subscribe": { unsubscribe: "terminal/unsubscribe"; notificationMethod: "terminal/output"; params: TerminalSubscribeParams; notification: TerminalOutputNotification };
  "ports/tunnel": { unsubscribe: "ports/tunnelUnsubscribe"; notificationMethod: "ports/tunnelData"; params: PortsTunnelParams; notification: PortsTunnelNotification };
}

export const RPC_SUBSCRIPTIONS = {
  "models/fingerprint": { unsubscribe: "models/fingerprintCancel", notificationMethod: "models/fingerprintEvent" },
  "session/subscribe": { unsubscribe: "session/unsubscribe", notificationMethod: "session/notification" },
  "session/btwSubscribe": { unsubscribe: "session/btwUnsubscribe", notificationMethod: "session/btwNotification" },
  "events/watch": { unsubscribe: "events/unwatch", notificationMethod: "events/notification" },
  "agent/wait": { unsubscribe: "agent/wait/unwait", notificationMethod: "agent/wait/notification" },
  "session/ask": { unsubscribe: "session/ask/unwait", notificationMethod: "session/ask/notification" },
  "group/wait": { unsubscribe: "group/wait/unwait", notificationMethod: "group/wait/notification" },
  "agent/events": { unsubscribe: "agent/events/unwatch", notificationMethod: "agent/events/notification" },
  "session/events": { unsubscribe: "session/events/unwatch", notificationMethod: "session/events/notification" },
  "terminal/subscribe": { unsubscribe: "terminal/unsubscribe", notificationMethod: "terminal/output" },
  "ports/tunnel": { unsubscribe: "ports/tunnelUnsubscribe", notificationMethod: "ports/tunnelData" },
} as const;

export type RpcMethodName = keyof RpcMethodMap;
export type RpcSubscriptionName = keyof RpcSubscriptionMap;
