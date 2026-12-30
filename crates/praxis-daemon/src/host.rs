//! `praxis host`: the operations a program inside a turn can ask of its host.
//! The endpoint of the executing turn comes from `PRAXIS_HOST`: `fd:N`, a
//! datagram socket the interpreter inherited from the host. A client sends
//! one end of a fresh socket pair over it and talks on the other end, so no
//! program needs to open a Unix socket of its own; the sandbox forbids that.
use crate::Result;
use clap::{ArgGroup, Subcommand};
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, error, fmt,
    io::{self, BufRead, IoSlice, IoSliceMut, Read, Write},
    mem::MaybeUninit,
    net::Shutdown,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::{UnixDatagram, UnixStream},
    },
};

/// One host request. The `op` tag is the protocol. `praxis host` converts CLI
/// arguments into this enum; the Python library sends it directly.
#[derive(Debug, Serialize, Deserialize)]
pub struct PublishFileInput {
    #[serde(rename = "ref", default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub data: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub mime: Option<String>,
}

pub(crate) enum Access {
    Foreground,
    Daemon,
    Bridge { control: bool },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct WebCapabilities {
    pub search_backend: Option<String>,
    pub scrape_mcp: Option<String>,
    pub map_mcp: Option<String>,
    pub crawl_mcp: Option<String>,
}

/// Inspect `[web]` config and enabled MCP servers with the same discovery scope as runtime.
/// Uses cached tools only when `probe` is `None`.
pub(crate) fn web_capabilities(
    web: &crate::config::Web,
    mcp: &crate::mcp::Mcp,
    probe: Option<(&crate::cancel::Cancellation, Option<std::time::Instant>)>,
) -> WebCapabilities {
    let cfg = mcp.config();
    let pref = web
        .mcp_server
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|s| {
            cfg.servers
                .get(*s)
                .is_some_and(|srv| srv.enabled.unwrap_or(true))
        });
    let mut order: Vec<&str> = Vec::new();
    if let Some(p) = pref {
        order.push(p);
    }
    if cfg
        .servers
        .get("magpie")
        .is_some_and(|srv| srv.enabled.unwrap_or(true))
        && !order.contains(&"magpie")
    {
        order.push("magpie");
    }
    for (name, server) in &cfg.servers {
        if server.enabled.unwrap_or(true) && !order.contains(&name.as_str()) {
            order.push(name.as_str());
        }
    }

    let mut caps = WebCapabilities::default();
    let mut search_mcp: Option<String> = None;
    let mut checked = std::collections::HashSet::new();

    let mut inspect = |server: &str, allow_probe: bool| {
        if checked.contains(server)
            || (search_mcp.is_some()
                && caps.scrape_mcp.is_some()
                && caps.map_mcp.is_some()
                && caps.crawl_mcp.is_some())
        {
            return;
        }
        let tools = mcp.cached_tools(server).or_else(|| {
            if !allow_probe {
                return None;
            }
            let (cancellation, deadline) = probe?;
            mcp.tools(server, cancellation, deadline).ok()
        });
        let Some(tools) = tools else {
            return;
        };
        checked.insert(server.to_owned());
        if search_mcp.is_none() {
            search_mcp = crate::web_search::discover_mcp_tool(
                &tools,
                crate::web_search::is_mcp_search_tool,
                None,
            )
            .map(|inv| inv.backend_label(server));
        }
        if caps.scrape_mcp.is_none() {
            caps.scrape_mcp = crate::web_search::discover_mcp_tool(
                &tools,
                crate::web_search::is_mcp_scrape_tool,
                None,
            )
            .map(|inv| inv.backend_label(server));
        }
        if caps.map_mcp.is_none() {
            caps.map_mcp = crate::web_search::discover_mcp_tool(
                &tools,
                crate::web_search::is_mcp_map_tool,
                None,
            )
            .map(|inv| inv.backend_label(server));
        }
        if caps.crawl_mcp.is_none() {
            caps.crawl_mcp = crate::web_search::discover_mcp_tool(
                &tools,
                crate::web_search::is_mcp_crawl_tool,
                None,
            )
            .map(|inv| inv.backend_label(server));
        }
    };

    if let Some(p) = pref {
        inspect(p, true);
    }
    for server in &order {
        inspect(server, false);
    }
    for server in &order {
        inspect(server, true);
    }

    let praxis_backend = web
        .backend
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|b| format!("praxis:{b}"));
    caps.search_backend = match web.mode {
        crate::config::WebMode::Off => Some("off".into()),
        crate::config::WebMode::Hosted => Some("hosted".into()),
        crate::config::WebMode::Praxis => praxis_backend,
        crate::config::WebMode::Mcp => search_mcp,
        crate::config::WebMode::Auto => search_mcp
            .or(praxis_backend)
            .or_else(|| Some("auto".into())),
    };
    caps
}

pub(crate) fn capabilities(
    access: Access,
    sandbox: &crate::config::Sandbox,
    servers: &Value,
    web_caps: &WebCapabilities,
) -> Value {
    use crate::config::SandboxMode;
    let bridge = matches!(access, Access::Bridge { .. }).then_some("Bridge 不支持直接执行");
    let daemon = matches!(access, Access::Foreground).then_some("需要 daemon");
    let control = matches!(access, Access::Bridge { control: false }).then_some("未授权 control");
    let network = (sandbox.mode != SandboxMode::Off && !sandbox.network).then_some("沙箱禁止网络");
    let write = (sandbox.mode == SandboxMode::ReadOnly).then_some("工作区只读");
    let mcp = servers
        .as_array()
        .is_none_or(Vec::is_empty)
        .then_some("没有启用的 MCP 服务");
    let entry = |name: &str, help: &str, reason: Option<&str>| json!({"name": name, "available": reason.is_none(), "reason": reason, "help": help});
    let web_entry = |name: &str, help: &str, reason: Option<&str>, backend: Option<&str>| json!({"name": name, "available": reason.is_none(), "reason": reason, "help": help, "backend": backend});
    let search_reason = match web_caps.search_backend.as_deref() {
        Some("off") => Some("web.mode = off"),
        Some(_) => None,
        None => Some("未配置搜索后端"),
    };
    let scrape_backend = web_caps
        .scrape_mcp
        .as_deref()
        .map(|m| format!("local, {m}"))
        .unwrap_or_else(|| "local".into());
    let map_backend = web_caps
        .map_mcp
        .as_deref()
        .map(|m| format!("local, {m}"))
        .unwrap_or_else(|| "local".into());
    let crawl_reason = bridge.or_else(|| {
        web_caps
            .crawl_mcp
            .is_none()
            .then_some("需要配置 CRW/Firecrawl MCP")
    });
    json!([
        entry(
            "output.lines",
            "await praxis.output.lines(outputId, contains='error', limit=20) — archived output, byte cursor nextOffset",
            bridge
        ),
        entry(
            "progress",
            "await praxis.progress(label, current=n, total=count) — update progress in place",
            bridge
        ),
        entry(
            "notify",
            "await praxis.notify(text) — session notice without waking the model",
            bridge
        ),
        entry(
            "ask_user",
            "await praxis.ask_user(questions) — wait for a required user decision",
            bridge.or(daemon)
        ),
        entry(
            "ui.select",
            "await praxis.ui.select(title, options) — wait for selected values",
            bridge.or(daemon)
        ),
        entry(
            "ui.form",
            "await praxis.ui.form(title, fields) — wait for named fields",
            bridge.or(daemon)
        ),
        entry(
            "ui.table",
            "await praxis.ui.table(columns, rows) — display without asking",
            bridge
        ),
        entry(
            "ui.panel",
            "await praxis.ui.panel(title, body=text) — update with await panel.update(body=text)",
            bridge
        ),
        entry(
            "ui.open_file",
            "await praxis.ui.open_file(path, mode='source', line=1) — workspace file preview",
            bridge
        ),
        entry("process.start", "help(praxis.process.start)", bridge),
        entry("jobs.start", "help(praxis.jobs.start)", bridge.or(daemon)),
        entry(
            "jobs.list",
            "await praxis.jobs.list() — find a persistent job before resuming",
            daemon
        ),
        entry("jobs.get", "help(praxis.jobs.get)", daemon),
        entry("jobs.stop", "help(praxis.Job.stop)", daemon.or(control)),
        entry(
            "schedule.add",
            "help(praxis.schedule.add)",
            daemon.or(control)
        ),
        entry(
            "schedule.list",
            "await praxis.schedule.list() — existing scheduled tasks",
            daemon
        ),
        entry(
            "schedule.runs",
            "await praxis.schedule.runs(id) — check previous executions",
            daemon
        ),
        entry(
            "auto.start",
            "await praxis.auto.start(overnight=True, interval=\"10m\") — request approval for autonomous work",
            daemon.or(control)
        ),
        entry(
            "agents",
            "await praxis.agents() — find existing agents",
            bridge
        ),
        entry(
            "spawn",
            "await praxis.spawn(prompt) — delegate to a new agent",
            bridge
        ),
        entry("agent.reuse", "help(praxis.reuse)", daemon),
        entry("models", "await praxis.models()", None),
        entry(
            "show_image",
            "await praxis.show_image(source) — display an existing picture",
            bridge
        ),
        entry(
            "artifacts.add",
            "await praxis.artifacts.add(source) — archive a file or bytes",
            bridge
        ),
        entry(
            "artifacts.list",
            "await praxis.artifacts.list() — list session attachments",
            bridge
        ),
        entry(
            "artifacts.get",
            "await praxis.artifacts.get(ref) — retrieve an attachment by ID",
            bridge
        ),
        entry(
            "publish",
            "await praxis.publish(title, files=files) — publish session attachments",
            bridge
        ),
        entry(
            "history.search",
            "await praxis.history.search(query, since='7d', kinds=['answer']) — SearchPage.items, next_before. Filter by title, question, answer, report, error, tool or output",
            None
        ),
        entry(
            "history.around",
            "await praxis.history.around(hit, before=0, after=0) — original event, payload and links to source, replacement, execution and summary events",
            None,
        ),
        web_entry(
            "web.search",
            "await praxis.web.search(query)",
            bridge.or(search_reason),
            web_caps.search_backend.as_deref(),
        ),
        web_entry(
            "web.fetch",
            "await praxis.web.fetch(url, raw=False)",
            bridge,
            Some("local"),
        ),
        web_entry(
            "web.scrape",
            "await praxis.web.scrape(url)",
            bridge,
            Some(&scrape_backend),
        ),
        web_entry(
            "web.map",
            "await praxis.web.map(url)",
            bridge,
            Some(&map_backend),
        ),
        web_entry(
            "web.crawl",
            "await praxis.web.crawl(url)",
            crawl_reason,
            web_caps.crawl_mcp.as_deref(),
        ),
        entry(
            "history.read",
            "await praxis.history.read(after=seq) — current session event text",
            None
        ),
        entry(
            "sessions",
            "await praxis.sessions() — visible chats, parent IDs and workspaces",
            None
        ),
        entry(
            "Session.calls",
            "await praxis.session(id).calls(turn_id=turn) — commands, failures and archived output",
            None
        ),
        entry(
            "Session.history",
            "await praxis.session(id).history(turn_id=turn) — events in sequence order",
            None
        ),
        entry(
            "Session.compactions",
            "await praxis.session(id).compactions() — summary boundaries",
            daemon
        ),
        entry(
            "tasks.list",
            "await praxis.tasks.list(assignee='self') — shared tasks, subtasks and dates",
            daemon
        ),
        entry(
            "tasks.create",
            "await praxis.tasks.create(title, parent_id=id) — shared task or subtask",
            daemon
        ),
        entry(
            "tasks.claim",
            "await praxis.tasks.claim(id) — atomically claim as this Bot or Agent",
            daemon
        ),
        entry(
            "tasks.assign",
            "await praxis.tasks.assign(id, session_id) — assign without waking",
            daemon
        ),
        entry(
            "tasks.update",
            "await praxis.tasks.update(id, status='done', notes=result)",
            daemon
        ),
        entry(
            "todo.get",
            "await praxis.todo.get() — resume current tasks",
            None
        ),
        entry(
            "todo.set",
            "await praxis.todo.set(items) — replace the task list",
            None
        ),
        entry(
            "todo.update",
            "await praxis.todo.update(id, status='done') — report task progress",
            None
        ),
        entry(
            "goal.get",
            "await praxis.goal.get() — current objective and verification",
            None
        ),
        entry(
            "goal.set",
            "await praxis.goal.set(text) — set the objective",
            None
        ),
        entry(
            "goal.done",
            "await praxis.goal.done(summary) — verify completion",
            None
        ),
        entry(
            "context.fold",
            "await praxis.context.fold(through=seq) — hide verbose tool results",
            None
        ),
        entry(
            "context.compact",
            "await praxis.context.compact(instructions) — summarize long context",
            None
        ),
        entry(
            "skills.read",
            "await praxis.skills.read(name) — workflow instructions",
            None
        ),
        entry(
            "context.pin",
            "await praxis.context.pin(seq) — retain a user message through compaction",
            bridge
        ),
        entry("context.unpin", "await praxis.context.unpin(seq)", bridge),
        entry(
            "context.unfold",
            "await praxis.context.unfold() — restore folded output",
            bridge
        ),
        entry("context.status", "await praxis.context.status()", None),
        entry("skills.list", "await praxis.skills.list()", None),
        entry(
            "handoff.create",
            "praxis host handoff create [--file PATH]...",
            bridge.or(daemon),
        ),
        entry("handoff.read", "praxis host handoff show <ID>", daemon),
        entry(
            "forum.list",
            "await praxis.forum.list(search=topic) — matching posts and replies in the shared forum",
            None,
        ),
        entry(
            "forum.get",
            "await praxis.forum.get(post_id) — read a forum post and its replies",
            None,
        ),
        entry(
            "forum.post",
            "await praxis.forum.post(title, body, ...) — publish a new post to the global forum",
            None,
        ),
        entry(
            "forum.reply",
            "await praxis.forum.reply(post_id, body, ...) — reply to a forum post",
            None,
        ),
        entry(
            "forum.update",
            "await praxis.forum.update(post_id, ...) — update forum post status, pin, category, or tags",
            None,
        ),
        entry(
            "ports.forward",
            "await praxis.ports.forward(port, label=None)",
            daemon
        ),
        entry("ports.list", "await praxis.ports.list()", daemon),
        entry("ports.close", "await praxis.ports.close(id)", daemon),
        entry(
            "memory.get",
            "await praxis.memory.get(id) — full record and source_session_id",
            daemon
        ),
        entry("memory.list", "await praxis.memory.list(...)", daemon),
        entry(
            "memory.search",
            "await praxis.memory.search(query) — ranked MemoryItem list with source_session_id",
            daemon
        ),
        entry(
            "memory.create",
            "await praxis.memory.create(title, content, ...)",
            daemon
        ),
        entry(
            "memory.update",
            "await praxis.memory.update(id, ...)",
            daemon
        ),
        entry("memory.delete", "await praxis.memory.delete(id)", daemon),
        entry(
            "mcp.tools",
            "await praxis.mcp.tools(server)",
            bridge.or(mcp)
        ),
        entry(
            "mcp.search",
            "await praxis.mcp.search(query)",
            bridge.or(mcp)
        ),
        entry(
            "mcp.call",
            "await praxis.mcp.call(server, tool, **args) — use the selected tool's inputSchema",
            bridge.or(mcp)
        ),
        entry("process.network", "/permissions", bridge.or(network)),
        entry("workspace.write", "/permissions", bridge.or(write)),
    ])
}

fn default_mcp_search_limit() -> usize {
    8
}

fn default_true() -> bool {
    true
}

fn default_memory_scope() -> String {
    "project".to_owned()
}

fn default_memory_kind() -> String {
    "fact".to_owned()
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum Request {
    #[serde(rename = "output.lines")]
    OutputLines {
        id: String,
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        contains: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    #[serde(rename = "history.search")]
    HistorySearch(crate::rpc::types::SessionSearchParams),
    #[serde(rename = "history.around")]
    HistoryAround {
        #[serde(default)]
        session_id: Option<String>,
        seq: i64,
        #[serde(default)]
        before: Option<i64>,
        #[serde(default)]
        after: Option<i64>,
    },
    #[serde(rename = "history.read")]
    HistoryRead {
        #[serde(default)]
        after: i64,
        #[serde(default)]
        limit: Option<i64>,
    },
    #[serde(rename = "skills.list")]
    SkillsList,
    #[serde(rename = "skills.read")]
    SkillsRead { name: String },
    #[serde(rename = "mcp.servers")]
    McpServers,
    #[serde(rename = "mcp.tools")]
    McpTools { server: String },
    #[serde(rename = "mcp.search")]
    McpSearch {
        query: String,
        #[serde(default = "default_mcp_search_limit")]
        limit: usize,
    },
    #[serde(rename = "mcp.call")]
    McpCall {
        server: String,
        tool: String,
        arguments: Value,
    },
    #[serde(rename = "agent.spawn")]
    AgentSpawn {
        prompt: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        /// Optional named external ACP agent profile from user configuration.
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        acp_connect_ms: Option<u64>,
        #[serde(default)]
        acp_idle_ms: Option<u64>,
        #[serde(default)]
        acp_commands_ms: Option<u64>,
        #[serde(default)]
        acp_compact_ms: Option<u64>,
        #[serde(default)]
        detach: bool,
        /// Queue the sender when this child turn ends, fails, or opens a decision.
        #[serde(default)]
        notify: Option<bool>,
        /// Create a git worktree for the child at `state/worktrees/<id>`.
        #[serde(default)]
        worktree: bool,
        /// Join this group. Omitted copies the caller's group, if it has one.
        #[serde(default)]
        group: Option<String>,
    },
    #[serde(rename = "agent.reuse")]
    AgentReuse {
        target: String,
        prompt: Option<String>,
        #[serde(default)]
        compact: crate::ops::ReuseCompact,
        instructions: Option<String>,
        notify: Option<bool>,
    },
    #[serde(rename = "agent.list")]
    AgentList,
    #[serde(rename = "agent.status")]
    AgentStatus { session_id: String },
    #[serde(rename = "agent.wait")]
    AgentWait {
        session_ids: Vec<String>,
        #[serde(default)]
        any: bool,
        /// Milliseconds. Absent waits until the requested children have ended.
        #[serde(default)]
        timeout: Option<u64>,
    },
    #[serde(rename = "agent.events")]
    AgentEvents {
        session_id: String,
        #[serde(default)]
        after: i64,
    },
    #[serde(rename = "agent.send")]
    AgentSend {
        session_id: String,
        turn_id: Option<String>,
        text: String,
        how: String,
        #[serde(default)]
        notify: Option<bool>,
    },
    #[serde(rename = "agent.cancel")]
    AgentCancel {
        session_id: String,
        turn_id: Option<String>,
    },
    #[serde(rename = "bot.delivery")]
    BotDelivery {
        action: String,
        grant_id: Option<String>,
        delivery_id: Option<String>,
        turn_id: Option<String>,
        parent_id: Option<String>,
        review_version: Option<i64>,
        text: Option<String>,
    },
    #[serde(rename = "bot.workspaces")]
    BotWorkspaces,
    #[serde(rename = "bot.createChat")]
    BotCreateChat { workspace: String },
    #[serde(rename = "session.list")]
    SessionList,
    #[serde(rename = "session.status")]
    SessionStatus { session: String },
    #[serde(rename = "session.history")]
    SessionHistory {
        diff: Option<crate::rpc::types::TurnRange>,
        session: String,
        after: Option<i64>,
        before: Option<i64>,
        limit: i64,
        calls: bool,
        view: Option<String>,
        failed: Option<bool>,
        turn_id: Option<String>,
        #[serde(default)]
        full: bool,
    },
    #[serde(rename = "session.callOutput")]
    SessionCallOutput(crate::rpc::types::CallOutputParams),
    #[serde(rename = "session.events")]
    SessionEvents {
        session: String,
        #[serde(default)]
        after: i64,
    },
    #[serde(rename = "session.send")]
    SessionSend {
        session: String,
        turn_id: Option<String>,
        #[serde(default)]
        tracked: bool,
        text: String,
        how: String,
        #[serde(default)]
        notify: Option<bool>,
    },
    /// Ask another session and wait for its answer. `timeout` is milliseconds.
    #[serde(rename = "session.ask")]
    SessionAsk {
        session: String,
        text: String,
        #[serde(default)]
        timeout: Option<u64>,
    },
    /// Answer a question this session was asked. Maps to `session/questionReply`.
    #[serde(rename = "session.reply")]
    SessionReply { question_id: String, text: String },
    #[serde(rename = "group.get")]
    GroupGet { name: String },
    #[serde(rename = "group.add")]
    GroupAdd { name: String, session: String },
    #[serde(rename = "group.members")]
    GroupMembers { name: String },
    #[serde(rename = "group.send")]
    GroupSend {
        name: String,
        to: String,
        text: String,
        how: String,
        #[serde(default)]
        notify: Option<bool>,
    },
    /// Wait until group members are idle. `timeout` is milliseconds.
    #[serde(rename = "group.wait")]
    GroupWait {
        name: String,
        #[serde(default)]
        any: bool,
        #[serde(default)]
        timeout: Option<u64>,
    },
    #[serde(rename = "group.cancel")]
    GroupCancel { name: String },
    /// Rest without using the model until `duration` milliseconds pass or a
    /// message arrives for this session.
    #[serde(rename = "sleep")]
    Sleep { duration: u64 },
    #[serde(rename = "session.inbox")]
    SessionInbox {
        session: String,
        operation: crate::rpc::types::SenderAction,
    },
    #[serde(rename = "session.delivery")]
    SessionDelivery {
        session: String,
        seq: i64,
        #[serde(default)]
        cancel: bool,
    },
    #[serde(rename = "session.cancel")]
    SessionCancel {
        session: String,
        turn_id: Option<String>,
    },
    #[serde(rename = "session.control")]
    SessionControl {
        session: String,
        control: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        through: Option<i64>,
        #[serde(default)]
        seq: Option<i64>,
    },
    #[serde(rename = "session.watch")]
    SessionWatch {
        session: String,
        on: Vec<String>,
        #[serde(default)]
        wake: bool,
        #[serde(default)]
        once: bool,
        #[serde(default)]
        source_id: Option<String>,
        #[serde(default)]
        prompt: Option<String>,
        #[serde(default)]
        inject: bool,
    },
    #[serde(rename = "session.unwatch")]
    SessionUnwatch {
        #[serde(default)]
        session: Option<String>,
        #[serde(default)]
        watch: Option<String>,
    },
    #[serde(rename = "session.watches")]
    SessionWatches,
    #[serde(rename = "process.start")]
    ProcessStart { command: String },
    #[serde(rename = "process.read")]
    ProcessRead {
        id: String,
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        limit: Option<u64>,
    },
    #[serde(rename = "process.stop")]
    ProcessStop { id: String },
    #[serde(rename = "jobs.start")]
    JobsStart {
        command: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        wake: bool,
    },
    #[serde(rename = "jobs.list")]
    JobsList {
        #[serde(default)]
        session: Option<String>,
        #[serde(default)]
        state: Option<String>,
    },
    #[serde(rename = "jobs.get")]
    JobsGet {
        id: String,
        #[serde(default)]
        session: Option<String>,
    },
    #[serde(rename = "jobs.read")]
    JobsRead {
        id: String,
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        limit: Option<u64>,
        #[serde(default)]
        tail_bytes: Option<u64>,
    },
    #[serde(rename = "jobs.stop")]
    JobsStop { id: String },
    #[serde(rename = "session.context")]
    SessionContext,
    #[serde(rename = "session.context.status")]
    SessionContextStatus,
    #[serde(rename = "session.fold")]
    SessionFold {
        #[serde(default)]
        through: Option<i64>,
    },
    #[serde(rename = "session.unfold")]
    SessionUnfold,
    /// Compact the context before the next model request of this turn.
    #[serde(rename = "session.compact")]
    SessionCompact {
        #[serde(default)]
        instructions: Option<String>,
    },
    #[serde(rename = "session.pin")]
    SessionPin { seq: i64 },
    #[serde(rename = "session.unpin")]
    SessionUnpin { seq: i64 },
    /// Put structured questions to the user and wait for the answers.
    #[serde(rename = "user.ask")]
    UserAsk { questions: Value },
    #[serde(rename = "capabilities")]
    Capabilities,
    #[serde(rename = "models.list")]
    ModelsList,
    #[serde(rename = "mode.get")]
    ModeGet,
    /// Enter plan mode. Leaving plan mode stays `plan.propose`.
    #[serde(rename = "mode.set")]
    ModeSet { mode: String },
    #[serde(rename = "plan.propose")]
    PlanPropose { summary: String },
    /// Start autonomous mode for this session after a user decision.
    #[serde(rename = "auto.start")]
    AutoStart {
        #[serde(default)]
        interval: Option<String>,
        #[serde(default)]
        overnight: bool,
        #[serde(default)]
        goal: Option<String>,
        #[serde(default)]
        check: Option<String>,
        #[serde(default)]
        turns: Option<u32>,
        #[serde(default)]
        time: Option<String>,
        #[serde(default)]
        cost: Option<f64>,
    },
    #[serde(rename = "auto.stop")]
    AutoStop,
    /// Fork this session's committed history into a new session and optionally send its first message.
    #[serde(rename = "session.fork")]
    SessionFork {
        turn_id: Option<String>,
        boundary: Option<crate::rpc::types::ForkBoundary>,
        #[serde(default)]
        prompt: Option<String>,
        #[serde(default)]
        name: Option<String>,
    },
    /// Queue a refine or distill turn after this turn.
    #[serde(rename = "session.refine")]
    Refine {
        #[serde(default)]
        global: bool,
    },
    #[serde(rename = "session.distill")]
    Distill {
        goal: String,
        #[serde(default)]
        global: bool,
    },
    /// Revert the latest recorded workspace changes after a user decision.
    #[serde(rename = "session.revert")]
    SessionRevert,
    #[serde(rename = "session.name")]
    SessionName { name: String },
    #[serde(rename = "session.reload")]
    SessionReload,
    #[serde(rename = "goal.get")]
    GoalGet,
    #[serde(rename = "goal.set")]
    GoalSet { text: String },
    #[serde(rename = "goal.done")]
    GoalDone {
        summary: String,
        timeout_ms: Option<u64>,
    },
    #[serde(rename = "goal.block")]
    GoalBlock {
        reason: String,
        #[serde(default)]
        category: Option<String>,
    },
    #[serde(rename = "report.submit")]
    SubmitReport {
        summary: String,
        validation: Option<String>,
        blockers: Option<String>,
        #[serde(default)]
        data: Option<Value>,
    },
    #[serde(rename = "progress")]
    Progress {
        label: String,
        #[serde(default)]
        current: Option<u64>,
        #[serde(default)]
        total: Option<u64>,
        #[serde(default)]
        key: Option<String>,
    },
    #[serde(rename = "notify")]
    Notify {
        text: String,
        #[serde(default)]
        level: Option<String>,
    },
    #[serde(rename = "artifacts.add")]
    ArtifactsAdd {
        data: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        mime: Option<String>,
    },
    #[serde(rename = "artifacts.list")]
    ArtifactsList {
        #[serde(default)]
        session: Option<String>,
        #[serde(default)]
        turn_id: Option<String>,
    },
    #[serde(rename = "artifacts.get")]
    ArtifactsGet {
        #[serde(rename = "ref")]
        reference: String,
        #[serde(default)]
        session: Option<String>,
    },
    #[serde(rename = "artifacts.read")]
    ArtifactsRead {
        #[serde(rename = "ref")]
        reference: String,
        #[serde(default)]
        session: Option<String>,
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        limit: Option<u64>,
    },
    #[serde(rename = "publish")]
    Publish {
        title: String,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        files: Vec<PublishFileInput>,
        #[serde(default)]
        data: Option<Value>,
    },
    #[serde(rename = "ui.table")]
    UiTable {
        #[serde(default)]
        title: Option<String>,
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
    },
    #[serde(rename = "ui.panel")]
    UiPanel {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        body: Option<String>,
        #[serde(default)]
        actions: Option<Vec<crate::rpc::types::UiAction>>,
    },
    #[serde(rename = "ui.open_file")]
    UiOpenFile {
        path: String,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        line: Option<usize>,
    },
    #[serde(rename = "images.generate")]
    ImagesGenerate {
        prompt: String,
        model: Option<String>,
        reference: Option<usize>,
    },
    #[serde(rename = "images.models")]
    ImagesModels,
    #[serde(rename = "image.show")]
    ImageShow {
        image: crate::rpc::types::ImageInput,
    },
    #[serde(rename = "tasks.list")]
    TasksList(crate::rpc::types::TaskListParams),
    #[serde(rename = "tasks.change")]
    TasksChange(crate::rpc::types::TaskChange),
    #[serde(rename = "todo.get")]
    TodoGet,
    #[serde(rename = "todo.set")]
    TodoSet { items: Vec<crate::todo::TodoInput> },
    #[serde(rename = "todo.update")]
    TodoUpdate {
        id: u32,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        notes: Option<String>,
    },
    #[serde(rename = "schedule.add")]
    ScheduleAdd {
        prompt: String,
        #[serde(default)]
        at: Option<String>,
        #[serde(default)]
        every: Option<String>,
        #[serde(default)]
        cron: Option<String>,
        #[serde(default)]
        session: Option<String>,
    },
    #[serde(rename = "schedule.list")]
    ScheduleList,
    #[serde(rename = "schedule.runs")]
    ScheduleRuns {
        schedule_id: String,
        before: Option<i64>,
        limit: Option<usize>,
    },
    #[serde(rename = "schedule.remove")]
    ScheduleRemove { id: String },
    /// Fetch a page over HTTP. The host makes the request, so a network
    /// sandbox around the interpreter does not apply to it.
    #[serde(rename = "web.fetch")]
    WebFetch {
        url: String,
        /// Return the response body as it is instead of converting HTML.
        #[serde(default)]
        raw: bool,
    },
    /// Scrape one page into structured metadata, Markdown, HTML, and/or links.
    #[serde(rename = "web.scrape")]
    WebScrape {
        url: String,
        #[serde(default)]
        formats: Vec<String>,
        #[serde(default = "default_true")]
        only_main_content: bool,
        #[serde(default)]
        include_tags: Vec<String>,
        #[serde(default)]
        exclude_tags: Vec<String>,
        #[serde(default)]
        max_length: Option<usize>,
        #[serde(default)]
        backend: Option<String>,
    },
    /// Discover normalized same-origin URLs from one page.
    #[serde(rename = "web.map")]
    WebMap {
        url: String,
        #[serde(default)]
        search: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        include_paths: Vec<String>,
        #[serde(default)]
        exclude_paths: Vec<String>,
        #[serde(default)]
        backend: Option<String>,
    },
    /// Start or poll a remote crawl job via MCP (CRW/Firecrawl passthrough).
    #[serde(rename = "web.crawl")]
    WebCrawl {
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        job_id: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        max_depth: Option<usize>,
        #[serde(default)]
        include_paths: Vec<String>,
        #[serde(default)]
        exclude_paths: Vec<String>,
        #[serde(default)]
        backend: Option<String>,
    },
    #[serde(rename = "handoff.create")]
    HandoffCreate {
        #[serde(default)]
        through_seq: Option<i64>,
        #[serde(default)]
        before: Option<i64>,
        #[serde(default)]
        after: Option<i64>,
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        format: Option<crate::rpc::types::HandoffFormat>,
        #[serde(default)]
        note: Option<String>,
    },
    #[serde(rename = "handoff.read")]
    HandoffRead {
        handoff_id: String,
        #[serde(default)]
        session_id: Option<String>,
    },
    /// Unified web search via MCP/Magpie or configured Praxis fallback backend.
    #[serde(rename = "web.search")]
    WebSearch {
        query: String,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        backend: Option<String>,
    },
    #[serde(rename = "forum_list")]
    ForumList {
        #[serde(default)]
        category: Option<String>,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        tag: Option<String>,
        #[serde(default)]
        workspace: Option<String>,
        #[serde(default)]
        search: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        offset: Option<usize>,
    },
    #[serde(rename = "forum_get")]
    ForumGet { post_id: String },
    #[serde(rename = "forum_post")]
    ForumPost {
        title: String,
        body: String,
        #[serde(default)]
        category: Option<String>,
        #[serde(default)]
        tags: Vec<String>,
    },
    #[serde(rename = "forum_reply")]
    ForumReply {
        post_id: String,
        body: String,
        #[serde(default)]
        parent_reply_id: Option<String>,
    },
    #[serde(rename = "forum_update")]
    ForumUpdate {
        post_id: String,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        pinned: Option<bool>,
        #[serde(default)]
        category: Option<String>,
        #[serde(default)]
        tags: Option<Vec<String>>,
    },
    #[serde(rename = "ports.forward")]
    PortsForward {
        port: u16,
        #[serde(default)]
        label: Option<String>,
    },
    #[serde(rename = "ports.list")]
    PortsList,
    #[serde(rename = "ports.close")]
    PortsClose { id: String },
    #[serde(rename = "memory.get")]
    MemoryGet { id: String },
    #[serde(rename = "memory.list")]
    MemoryList {
        #[serde(default)]
        scope: Option<String>,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    #[serde(rename = "memory.search")]
    MemorySearch {
        query: String,
        #[serde(default)]
        scope: Option<String>,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    #[serde(rename = "memory.create")]
    MemoryCreate {
        #[serde(default = "default_memory_scope")]
        scope: String,
        #[serde(default = "default_memory_kind")]
        kind: String,
        title: String,
        content: String,
        #[serde(default)]
        tags: Vec<String>,
        #[serde(default)]
        importance: Option<i64>,
        #[serde(default)]
        pinned: Option<bool>,
        #[serde(default)]
        auto_inject: Option<bool>,
    },
    #[serde(rename = "memory.update")]
    MemoryUpdate {
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        content: Option<String>,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        tags: Option<Vec<String>>,
        #[serde(default)]
        importance: Option<i64>,
        #[serde(default)]
        pinned: Option<bool>,
        #[serde(default)]
        auto_inject: Option<bool>,
    },
    #[serde(rename = "memory.delete")]
    MemoryDelete { id: String },
}

#[derive(Subcommand)]
pub enum Action {
    /// Inspect available runtime APIs, permissions and reasons for unavailable operations
    Capabilities,
    /// Generate one image, optionally editing an attachment from this turn (one-based).
    ImageGenerate {
        prompt: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        reference: Option<usize>,
    },
    /// List configured image routes and discover Magpie image models.
    ImageModels,
    /// Read the output of an earlier program by its outputId
    #[command(subcommand)]
    Output(Output),
    /// Read committed session events
    #[command(subcommand)]
    History(History),
    /// Start, read and stop background processes owned by this turn
    #[command(subcommand)]
    Process(Process),
    /// Start, inspect, read and stop daemon-managed persistent jobs
    #[command(subcommand)]
    Jobs(Jobs),
    /// List or read skills
    Skills {
        #[command(subcommand)]
        action: Option<Skill>,
    },
    /// List MCP servers and their tools, or call a tool
    #[command(subcommand)]
    Mcp(Mcp),
    /// Spawn, watch and message a child session of this turn
    #[command(subcommand)]
    Agent(Agent),
    /// Show, fold, or pin the context of this session
    #[command(subcommand)]
    Session(Session),
    /// Create or read immutable session handoffs
    #[command(subcommand)]
    Handoff(Handoff),
    /// Schedule prompts for this or another session
    #[command(subcommand)]
    Schedule(Schedule),
    /// Fetch a web page
    #[command(subcommand)]
    Web(Web),
    /// Forward local loopback ports for preview in Praxis Web/Desktop
    #[command(subcommand)]
    Ports(Ports),
    /// List, search, create, update, or delete persistent memories
    #[command(subcommand)]
    Memory(Memory),
    /// Rest for up to SECONDS (at most 12 hours); a new message for this session ends it early
    Sleep { seconds: f64 },
}
#[derive(Subcommand)]
pub enum Output {
    Lines {
        id: String,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long)]
        contains: Option<String>,
        #[arg(long, conflicts_with = "all")]
        limit: Option<usize>,
        #[arg(long)]
        all: bool,
    },
}
#[derive(clap::Args)]
pub struct HistorySearchArgs {
    #[arg(default_value = "")]
    query: String,
    #[arg(long)]
    workspace: Option<String>,
    #[arg(long)]
    exclude_bots: bool,
    #[arg(long)]
    session: Option<String>,
    #[arg(long)]
    project: Option<String>,
    #[arg(long)]
    group: Option<String>,
    #[arg(short = 'k', long)]
    kind: Vec<String>,
    #[arg(short = 'v', long)]
    exclude: Vec<String>,
    #[arg(long)]
    since: Option<String>,
    #[arg(long)]
    until: Option<String>,
    #[arg(long)]
    sort: Option<String>,
    #[arg(long)]
    before: Option<i64>,
    #[arg(short = 'n', long)]
    limit: Option<i64>,
}

#[derive(Subcommand)]
pub enum History {
    Read {
        #[arg(long, default_value_t = 0)]
        after: i64,
        #[arg(long, default_value_t = -1)]
        limit: i64,
    },
    /// Search committed history, including kind:tool, kind:output and contains:fragment
    Search(Box<HistorySearchArgs>),
    /// Read events surrounding a sequence number
    Around {
        seq: i64,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        before: Option<i64>,
        #[arg(long)]
        after: Option<i64>,
    },
}
#[derive(Subcommand)]
pub enum Process {
    Start {
        command: String,
    },
    Read {
        id: String,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        /// Maximum bytes to read (capped at 64 KiB)
        #[arg(long)]
        limit: Option<u64>,
    },
    Stop {
        id: String,
    },
}
#[derive(Subcommand)]
pub enum Jobs {
    Start {
        command: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value_t = false)]
        wake: bool,
    },
    List {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        state: Option<String>,
    },
    Get {
        id: String,
        #[arg(long)]
        session: Option<String>,
    },
    Read {
        id: String,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        /// Maximum bytes to read (capped at 64 KiB)
        #[arg(long)]
        limit: Option<u64>,
        /// Read up to this many bytes from the end of the log
        #[arg(long)]
        tail_bytes: Option<u64>,
    },
    Stop {
        id: String,
    },
}
#[derive(Subcommand)]
pub enum Skill {
    List,
    Read { name: String },
}
#[derive(Subcommand)]
pub enum Mcp {
    List,
    Search {
        query: String,
        #[arg(long, default_value_t = default_mcp_search_limit())]
        limit: usize,
    },
    Tools {
        server: String,
    },
    Call {
        server: String,
        tool: String,
        #[arg(default_value = "{}")]
        args: String,
    },
}
#[derive(Subcommand)]
pub enum Agent {
    /// Start a child session and return its id
    Spawn {
        prompt: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        /// Named external ACP agent profile from user configuration
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        acp_connect_ms: Option<u64>,
        #[arg(long)]
        acp_idle_ms: Option<u64>,
        #[arg(long)]
        acp_commands_ms: Option<u64>,
        #[arg(long)]
        acp_compact_ms: Option<u64>,
        /// Keep the child running after this turn ends
        #[arg(long)]
        detach: bool,
        /// Give the child its own git worktree and branch
        #[arg(long)]
        worktree: bool,
        /// Put the child in this group
        #[arg(long)]
        group: Option<String>,
    },
    /// List the child sessions of this turn's session
    List,
    /// Status of one child session
    Status { session_id: String },
    /// Wait until child turns end. `timeout` is milliseconds
    Wait {
        session_ids: Vec<String>,
        /// Return when any one of them ends
        #[arg(long)]
        any: bool,
        /// Stop waiting after this many milliseconds
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Stream one child session's events until this command is interrupted
    Events {
        session_id: String,
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
    /// Send a message to a child, or `parent` to steer this session's owner
    Send {
        session_id: String,
        text: String,
        /// `queue`, `steer`, `redirect` or `inject`
        #[arg(long)]
        how: String,
        /// Require this active turn for steer or redirect
        #[arg(long)]
        turn: Option<String>,
    },
    /// Cancel a child's active turn
    Cancel {
        session_id: String,
        #[arg(long)]
        turn: Option<String>,
    },
}
#[derive(Subcommand)]
pub enum Session {
    Context,
    /// Read detailed context window, budget, measured/estimated tokens, and last compaction.
    ContextStatus,
    Fold {
        #[arg(long)]
        through: Option<i64>,
    },
    Unfold,
    /// Compact the context before the next model request of this turn
    Compact {
        /// What the summary must keep
        #[arg(long)]
        instructions: Option<String>,
    },
    Pin {
        seq: i64,
    },
    Unpin {
        seq: i64,
    },
}

fn handoff_format_arg(raw: &str) -> std::result::Result<crate::rpc::types::HandoffFormat, String> {
    match raw {
        "prompt" => Ok(crate::rpc::types::HandoffFormat::Prompt),
        "bundle" => Ok(crate::rpc::types::HandoffFormat::Bundle),
        other => Err(format!(
            "invalid format {other:?}: expected prompt or bundle"
        )),
    }
}

#[derive(Subcommand)]
pub enum Handoff {
    /// Create an immutable handoff snapshot for this session
    Create {
        #[arg(long)]
        through_seq: Option<i64>,
        #[arg(long)]
        before: Option<i64>,
        #[arg(long)]
        after: Option<i64>,
        #[arg(long = "file")]
        files: Vec<String>,
        #[arg(long, value_parser = handoff_format_arg)]
        format: Option<crate::rpc::types::HandoffFormat>,
        #[arg(long)]
        note: Option<String>,
    },
    /// Read an immutable handoff snapshot by ID
    Show {
        id: String,
        #[arg(long)]
        session: Option<String>,
    },
}
#[derive(Subcommand)]
pub enum Schedule {
    #[command(group(ArgGroup::new("when").required(true)))]
    Add {
        #[arg(long, group = "when")]
        at: Option<String>,
        #[arg(long, group = "when")]
        every: Option<String>,
        #[arg(long, group = "when")]
        cron: Option<String>,
        #[arg(long)]
        session: Option<String>,
        prompt: String,
    },
    List,
    Rm {
        id: String,
    },
}

#[derive(Subcommand)]
pub enum Web {
    /// Fetch a URL and return the page as Markdown, with its outputId
    Fetch {
        url: String,
        /// Return the response body as it is instead of converting HTML
        #[arg(long)]
        raw: bool,
    },
    /// Scrape a URL into structured metadata, Markdown, HTML, and/or links
    Scrape {
        url: String,
        #[arg(long = "format")]
        formats: Vec<String>,
        /// Include header, nav, footer, and sidebar instead of selecting main content
        #[arg(long)]
        full_page: bool,
        #[arg(long = "include-tag")]
        include_tags: Vec<String>,
        #[arg(long = "exclude-tag")]
        exclude_tags: Vec<String>,
        #[arg(long)]
        max_length: Option<usize>,
        #[arg(long)]
        backend: Option<String>,
    },
    /// Discover normalized same-origin URLs from one page
    Map {
        url: String,
        #[arg(long)]
        search: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long = "include-path")]
        include_paths: Vec<String>,
        #[arg(long = "exclude-path")]
        exclude_paths: Vec<String>,
        #[arg(long)]
        backend: Option<String>,
    },
    /// Start or poll a crawl job via MCP (CRW/Firecrawl passthrough)
    Crawl {
        url: Option<String>,
        #[arg(long)]
        job_id: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        max_depth: Option<usize>,
        #[arg(long = "include-path")]
        include_paths: Vec<String>,
        #[arg(long = "exclude-path")]
        exclude_paths: Vec<String>,
        #[arg(long)]
        backend: Option<String>,
    },
    /// Search the web via MCP/Magpie or configured Praxis fallback backend
    Search {
        query: String,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        backend: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum Ports {
    /// Forward a local loopback port for preview in Praxis Web/Desktop
    Forward {
        port: u16,
        #[arg(long)]
        label: Option<String>,
    },
    /// List active forwarded ports for this session
    List,
    /// Close a forwarded port by ID or unique prefix
    Close { id: String },
}

#[derive(Subcommand)]
pub enum Memory {
    /// Read a memory and its source by ID or unique prefix
    Get { id: String },
    /// List persistent memories
    List {
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(short = 'n', long)]
        limit: Option<usize>,
    },
    /// Search persistent memories
    Search {
        query: String,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(short = 'n', long)]
        limit: Option<usize>,
    },
    /// Create a structured project or global memory
    Create {
        title: String,
        content: String,
        #[arg(long, default_value = "project")]
        scope: String,
        #[arg(long, default_value = "fact")]
        kind: String,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long)]
        importance: Option<i64>,
        #[arg(long)]
        pinned: bool,
        /// Disable automatic prompt injection for this memory
        #[arg(long)]
        no_auto_inject: bool,
    },
    /// Update an existing memory by ID or unique prefix
    Update {
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        content: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long = "tag")]
        tags: Option<Vec<String>>,
        #[arg(long)]
        importance: Option<i64>,
        #[arg(long)]
        pinned: Option<bool>,
        #[arg(long)]
        auto_inject: Option<bool>,
    },
    /// Delete a memory by ID or unique prefix
    Delete { id: String },
}

pub const ENDPOINT: &str = "PRAXIS_HOST";
pub const TOKEN: &str = "PRAXIS_CALL_TOKEN";
/// The descriptor an interpreter holds its end of the host channel on. It is
/// high so that the programs' own redirections leave it alone.
pub(crate) const CHANNEL_FD: i32 = 99;

/// Hand the host one end of a new stream over the channel `endpoint` names
/// and return the other end.
fn connect(endpoint: &std::ffi::OsStr) -> Result<UnixStream> {
    let fd = endpoint
        .to_str()
        .and_then(|endpoint| endpoint.strip_prefix("fd:"))
        .and_then(|fd| fd.parse().ok())
        .ok_or("PRAXIS_HOST does not name a host channel")?;
    // The variable comes from the host, which keeps this descriptor open in
    // every program it starts.
    let channel = unsafe { BorrowedFd::borrow_raw(fd) };
    let (mut mine, theirs) = UnixStream::pair()?;
    let fds = [theirs.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    control.push(SendAncillaryMessage::ScmRights(&fds));
    rustix::net::sendmsg(
        channel,
        &[IoSlice::new(b"p")],
        &mut control,
        SendFlags::empty(),
    )?;
    mine.read_exact(&mut [0])?;
    Ok(mine)
}

/// The streams the interpreter's programs sent since the last call, each one
/// a connection that carries one request.
pub(crate) fn receive(channel: &UnixDatagram) -> Result<Vec<UnixStream>> {
    #[cfg(target_os = "linux")]
    let flags = RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = RecvFlags::DONTWAIT;
    let mut streams = Vec::new();
    loop {
        let mut byte = [0u8];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        match rustix::net::recvmsg(
            channel,
            &mut [IoSliceMut::new(&mut byte)],
            &mut control,
            flags,
        ) {
            Ok(message) if message.bytes > 0 => {}
            Ok(_) => break,
            Err(error) if error == rustix::io::Errno::AGAIN => break,
            Err(error) => return Err(error.into()),
        }
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                for fd in fds {
                    // macOS receives SCM_RIGHTS without close-on-exec. A kernel
                    // started by a child must not hold its parent's wait open.
                    #[cfg(not(target_os = "linux"))]
                    rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
                    let mut stream = UnixStream::from(fd);
                    // The client keeps the sent descriptor alive until we own it.
                    if byte[0] == b'p' && stream.write_all(b"+").is_err() {
                        continue;
                    }
                    streams.push(stream);
                }
            }
        }
    }
    Ok(streams)
}

#[derive(Debug)]
pub(crate) struct Failure {
    pub code: &'static str,
    pub message: String,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl error::Error for Failure {}

pub(crate) fn failure(code: &'static str, message: impl Into<String>) -> Box<dyn error::Error> {
    Box::new(Failure {
        code,
        message: message.into(),
    })
}

pub(crate) fn code_of(message: &str) -> &'static str {
    if message.starts_with("unknown skill ")
        || message.starts_with("unknown process task ")
        || message.starts_with("unknown job ")
        || message.starts_with("unknown artifact ")
        || message.starts_with("unknown panel ")
        || message.starts_with("unknown watch ")
        || message.starts_with("unknown MCP server ")
        || message.starts_with("unknown todo id ")
        || message.starts_with("unknown forum ")
        || message.starts_with("unknown parent reply ")
        || message.starts_with("unknown forwarded port ")
        || message.starts_with("unknown memory ")
        || message == "Query returned no rows"
    {
        "not_found"
    } else if message.starts_with("invalid todo ")
        || message.contains("plan.propose is only available in plan mode")
        || message.contains("is not a user message of this session")
        || message == "process.read limit must be positive"
        || message == "process.start requires a command string"
        || message == "jobs.read limit must be positive"
        || message.starts_with("jobs.read tail_bytes ")
        || message.starts_with("jobs.start requires ")
        || message.starts_with("artifacts.read ")
        || message.starts_with("artifacts ")
        || message.starts_with("publish ")
        || message.starts_with("ui ")
        || message.starts_with("invalid form ")
        || message.starts_with("ambiguous artifact id ")
        || message.starts_with("ambiguous forum ")
        || message.starts_with("invalid forum ")
        || message.starts_with("ambiguous forwarded port ")
        || message.starts_with("invalid port")
        || message.starts_with("ambiguous memory ")
        || message.starts_with("invalid memory ")
        || message.starts_with("invalid author_kind ")
        || message == "title cannot be empty"
        || message == "body cannot be empty"
        || message == "category cannot be empty"
        || message.starts_with("title must be at most ")
        || message.starts_with("body exceeds maximum size")
        || message.starts_with("category must be at most ")
        || message.starts_with("too many tags")
        || message.contains(" belongs to another post")
        || message.starts_with("progress ")
        || message.starts_with("notify ")
        || message.starts_with("ambiguous job name ")
        || message.starts_with("process task id must be")
        || message.starts_with("invalid host request: ")
        || message.starts_with("web.fetch ")
        || message.contains("arguments must be an object")
        || message.contains("unknown effort")
        || message.starts_with("invalid mode")
        || message.starts_with("auto ")
        || message.starts_with("name ")
        || message.starts_with("seq must be ")
        || message.starts_with("before must be ")
        || message.starts_with("after must be ")
        || message.starts_with("invalid sort ")
    {
        "invalid"
    } else if message.contains("max_running")
        || message.contains("max_wake_depth")
        || message.contains("max_unattended_wakes")
    {
        "limit"
    } else if message.contains("already in use")
        || message.contains("ambiguous session")
        || message.contains("not available without a daemon")
        || message.contains("watch on must be")
        || message.contains("control must be")
        || message.contains("needs a name")
        || message.contains("needs an effort")
        || message.contains("needs a seq")
        || message.contains("detach is not available")
        || message.contains("needs a prompt")
        || message.contains("needs text")
        || message.contains("needs a session id")
        || message.contains("needs session_ids")
        || message.starts_with("how must be")
        || message == "unknown reasoning effort"
        || message.contains("unknown model")
    {
        "invalid"
    } else if message.contains("not allowed")
        || message.contains("not a child")
        || message.contains("a turn cannot change")
        || message.contains("requires a daemon")
        || message.contains("belongs to another session")
    {
        "denied"
    } else if message.starts_with("unknown session") {
        "not_found"
    } else {
        "failed"
    }
}

/// MCP transport and tool failures use `mcp` unless the message is already a
/// more specific code, such as an unknown server.
pub(crate) fn mcp_failure(error: Box<dyn error::Error>) -> Box<dyn error::Error> {
    if error.downcast_ref::<Failure>().is_some() {
        return error;
    }
    let message = error.to_string();
    let code = code_of(&message);
    failure(if code == "failed" { "mcp" } else { code }, message)
}

fn to_request(action: Action) -> Result<Request> {
    Ok(match action {
        Action::Capabilities => Request::Capabilities,
        Action::ImageGenerate {
            prompt,
            model,
            reference,
        } => Request::ImagesGenerate {
            prompt,
            model,
            reference,
        },
        Action::ImageModels => Request::ImagesModels,
        Action::Output(Output::Lines {
            id,
            offset,
            contains,
            limit,
            all,
        }) => Request::OutputLines {
            id,
            offset,
            contains,
            limit: (!all).then_some(limit.unwrap_or(500)),
        },
        Action::History(History::Read { after, limit }) => Request::HistoryRead {
            after,
            limit: (limit >= 0).then_some(limit),
        },
        Action::History(History::Search(args)) => {
            let HistorySearchArgs {
                query,
                workspace,
                exclude_bots,
                session,
                project,
                group,
                kind,
                exclude,
                since,
                until,
                sort,
                before,
                limit,
            } = *args;
            let sort = match sort.as_deref() {
                None => None,
                Some("recent") => Some(crate::rpc::types::SearchSort::Recent),
                Some("relevance") => Some(crate::rpc::types::SearchSort::Relevance),
                Some(other) => {
                    return Err(
                        format!("invalid sort {other:?}: expected recent or relevance").into(),
                    );
                }
            };
            Request::HistorySearch(crate::rpc::types::SessionSearchParams {
                query,
                scope: crate::rpc::types::SearchScope {
                    workspace,
                    include_bots: exclude_bots.then_some(false),
                    session_ids: None,
                    session_id: session,
                    project,
                    group,
                },
                kinds: (!kind.is_empty()).then_some(kind),
                before,
                limit,
                origin: None,
                exclude,
                since,
                until,
                sort,
            })
        }
        Action::History(History::Around {
            seq,
            session,
            before,
            after,
        }) => Request::HistoryAround {
            session_id: session,
            seq,
            before,
            after,
        },
        Action::Process(Process::Start { command }) => Request::ProcessStart { command },
        Action::Process(Process::Read { id, offset, limit }) => {
            Request::ProcessRead { id, offset, limit }
        }
        Action::Process(Process::Stop { id }) => Request::ProcessStop { id },
        Action::Skills {
            action: Some(Skill::Read { name }),
        } => Request::SkillsRead { name },
        Action::Skills { .. } => Request::SkillsList,
        Action::Mcp(Mcp::List) => Request::McpServers,
        Action::Mcp(Mcp::Search { query, limit }) => Request::McpSearch { query, limit },
        Action::Mcp(Mcp::Tools { server }) => Request::McpTools { server },
        Action::Mcp(Mcp::Call {
            server,
            tool,
            mut args,
        }) => {
            if args == "-" {
                args.clear();
                io::stdin().read_to_string(&mut args)?;
            }
            Request::McpCall {
                server,
                tool,
                arguments: serde_json::from_str(&args)?,
            }
        }
        Action::Agent(Agent::Spawn {
            acp_connect_ms,
            acp_idle_ms,
            acp_commands_ms,
            acp_compact_ms,
            prompt,
            name,
            model,
            effort,
            profile,
            detach,
            worktree,
            group,
        }) => Request::AgentSpawn {
            acp_connect_ms,
            acp_idle_ms,
            acp_commands_ms,
            acp_compact_ms,
            prompt,
            name,
            model,
            effort,
            profile,
            detach,
            notify: None,
            worktree,
            group,
        },
        Action::Agent(Agent::List) => Request::AgentList,
        Action::Agent(Agent::Status { session_id }) => Request::AgentStatus { session_id },
        Action::Agent(Agent::Wait {
            session_ids,
            any,
            timeout,
        }) => Request::AgentWait {
            session_ids,
            any,
            timeout,
        },
        Action::Agent(Agent::Events { session_id, after }) => {
            Request::AgentEvents { session_id, after }
        }
        Action::Agent(Agent::Send {
            session_id,
            text,
            how,
            turn,
        }) => Request::AgentSend {
            turn_id: turn,
            session_id,
            text,
            how,
            notify: None,
        },
        Action::Agent(Agent::Cancel { session_id, turn }) => Request::AgentCancel {
            session_id,
            turn_id: turn,
        },
        Action::Session(Session::Context) => Request::SessionContext,
        Action::Session(Session::ContextStatus) => Request::SessionContextStatus,
        Action::Session(Session::Fold { through }) => Request::SessionFold { through },
        Action::Session(Session::Unfold) => Request::SessionUnfold,
        Action::Session(Session::Compact { instructions }) => {
            Request::SessionCompact { instructions }
        }
        Action::Session(Session::Pin { seq }) => Request::SessionPin { seq },
        Action::Session(Session::Unpin { seq }) => Request::SessionUnpin { seq },
        Action::Handoff(Handoff::Create {
            through_seq,
            before,
            after,
            files,
            format,
            note,
        }) => Request::HandoffCreate {
            through_seq,
            before,
            after,
            files,
            format,
            note,
        },
        Action::Handoff(Handoff::Show { id, session }) => Request::HandoffRead {
            handoff_id: id,
            session_id: session,
        },
        Action::Schedule(Schedule::Add {
            at,
            every,
            cron,
            session,
            prompt,
        }) => Request::ScheduleAdd {
            prompt,
            at,
            every,
            cron,
            session,
        },
        Action::Schedule(Schedule::List) => Request::ScheduleList,
        Action::Schedule(Schedule::Rm { id }) => Request::ScheduleRemove { id },
        Action::Jobs(Jobs::Start {
            command,
            name,
            wake,
        }) => Request::JobsStart {
            command,
            name,
            wake,
        },
        Action::Jobs(Jobs::List { session, state }) => Request::JobsList { session, state },
        Action::Jobs(Jobs::Get { id, session }) => Request::JobsGet { id, session },
        Action::Jobs(Jobs::Read {
            id,
            offset,
            limit,
            tail_bytes,
        }) => Request::JobsRead {
            id,
            offset,
            limit,
            tail_bytes,
        },
        Action::Jobs(Jobs::Stop { id }) => Request::JobsStop { id },
        Action::Web(Web::Fetch { url, raw }) => Request::WebFetch { url, raw },
        Action::Web(Web::Scrape {
            url,
            formats,
            full_page,
            include_tags,
            exclude_tags,
            max_length,
            backend,
        }) => Request::WebScrape {
            url,
            formats,
            only_main_content: !full_page,
            include_tags,
            exclude_tags,
            max_length,
            backend,
        },
        Action::Web(Web::Map {
            url,
            search,
            limit,
            include_paths,
            exclude_paths,
            backend,
        }) => Request::WebMap {
            url,
            search,
            limit,
            include_paths,
            exclude_paths,
            backend,
        },
        Action::Web(Web::Crawl {
            url,
            job_id,
            limit,
            max_depth,
            include_paths,
            exclude_paths,
            backend,
        }) => Request::WebCrawl {
            url,
            job_id,
            limit,
            max_depth,
            include_paths,
            exclude_paths,
            backend,
        },
        Action::Web(Web::Search {
            query,
            limit,
            backend,
        }) => Request::WebSearch {
            query,
            limit,
            backend,
        },
        Action::Ports(Ports::Forward { port, label }) => Request::PortsForward { port, label },
        Action::Ports(Ports::List) => Request::PortsList,
        Action::Ports(Ports::Close { id }) => Request::PortsClose { id },
        Action::Memory(Memory::Get { id }) => Request::MemoryGet { id },
        Action::Memory(Memory::List {
            scope,
            kind,
            query,
            limit,
        }) => Request::MemoryList {
            scope,
            kind,
            query,
            limit,
        },
        Action::Memory(Memory::Search {
            query,
            scope,
            kind,
            limit,
        }) => Request::MemorySearch {
            query,
            scope,
            kind,
            limit,
        },
        Action::Memory(Memory::Create {
            title,
            content,
            scope,
            kind,
            tags,
            importance,
            pinned,
            no_auto_inject,
        }) => Request::MemoryCreate {
            scope,
            kind,
            title,
            content,
            tags,
            importance,
            pinned: Some(pinned),
            auto_inject: Some(!no_auto_inject),
        },
        Action::Memory(Memory::Update {
            id,
            title,
            content,
            kind,
            tags,
            importance,
            pinned,
            auto_inject,
        }) => Request::MemoryUpdate {
            id,
            title,
            content,
            kind,
            tags,
            importance,
            pinned,
            auto_inject,
        },
        Action::Memory(Memory::Delete { id }) => Request::MemoryDelete { id },
        Action::Sleep { seconds } => Request::Sleep {
            duration: (seconds * 1000.0) as u64,
        },
    })
}

/// Send one host operation to the turn this program runs in.
pub fn run(action: Action) -> Result<()> {
    let endpoint = env::var_os(ENDPOINT)
        .ok_or("praxis host only works inside a program that Praxis is running in a turn")?;
    for reply in exchange(&endpoint, &to_request(action)?)? {
        if let Some(event) = reply.get("event") {
            println!("{event}");
        }
        if reply.get("result").is_some() {
            println!("{}", reply["result"]);
        }
    }
    Ok(())
}

fn exchange(endpoint: &std::ffi::OsStr, request: &Request) -> Result<Vec<Value>> {
    let mut stream = connect(endpoint)?;
    serde_json::to_writer(&mut stream, &(env::var(TOKEN)?, request))?;
    stream.shutdown(Shutdown::Write)?;
    let reader = io::BufReader::new(stream);
    let mut replies = Vec::new();
    for line in reader.lines() {
        let reply: Value = serde_json::from_str(&line?)?;
        if let Some(error) = reply.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("host error");
            return Err(message.into());
        }
        replies.push(reply);
    }
    Ok(replies)
}

pub(crate) fn respond(mut stream: UnixStream, result: Result<Value>) {
    let value = match result {
        Ok(v) => json!({"result": v}),
        Err(error) => {
            let code = error
                .downcast_ref::<Failure>()
                .map(|failure| failure.code)
                .unwrap_or_else(|| code_of(&error.to_string()));
            json!({"error": {"code": code, "message": error.to_string()}})
        }
    };
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
    let _ = writeln!(stream, "{value}");
}

#[cfg(test)]
mod tests {
    use super::code_of;

    #[test]
    fn classifies_known_host_messages() {
        assert_eq!(code_of("unknown skill \"x\""), "not_found");
        assert_eq!(code_of("unknown process task abc"), "not_found");
        assert_eq!(code_of("unknown MCP server \"echo\""), "not_found");
        assert_eq!(code_of("Query returned no rows"), "not_found");
        assert_eq!(
            code_of("seq 3 is not a user message of this session"),
            "invalid"
        );
        assert_eq!(code_of("process.read limit must be positive"), "invalid");
        assert_eq!(
            code_of("MCP tool \"echo\" arguments must be an object"),
            "invalid"
        );
        assert_eq!(code_of("nested delegation is not allowed"), "denied");
        assert_eq!(code_of("max_running 4 reached"), "limit");
        assert_eq!(code_of("name worker is already in use"), "invalid");
        assert_eq!(
            code_of("detach is not available without a daemon"),
            "invalid"
        );
        assert_eq!(
            code_of("session abc is not a child of this session"),
            "denied"
        );
        assert_eq!(code_of("unknown session abc"), "not_found");
        assert_eq!(code_of("ambiguous session abcdef"), "invalid");
        assert_eq!(code_of("max_wake_depth 3 reached"), "limit");
        assert_eq!(
            code_of("web.fetch accepts http and https urls, not ftp"),
            "invalid"
        );
        assert_eq!(code_of("Transport closed"), "failed");
        assert_eq!(code_of("seq must be at least 1"), "invalid");
        assert_eq!(code_of("before must be between 0 and 100"), "invalid");
        assert_eq!(code_of("after must be between 0 and 100"), "invalid");
        assert_eq!(code_of("invalid sort \"bad\""), "invalid");
        assert_eq!(code_of("unknown parent reply r1"), "not_found");
        assert_eq!(code_of("title cannot be empty"), "invalid");
        assert_eq!(code_of("unknown forwarded port p-123"), "not_found");
        assert_eq!(code_of("ambiguous forwarded port p-1"), "invalid");
        assert_eq!(code_of("invalid port: must be 1..=65535"), "invalid");
        assert_eq!(code_of("unknown memory m-123"), "not_found");
        assert_eq!(code_of("ambiguous memory m-1"), "invalid");
        assert_eq!(
            code_of("invalid memory scope bad: expected global or project"),
            "invalid"
        );
    }

    #[test]
    fn host_history_search_and_around_cli_and_capabilities() {
        use clap::{Parser, Subcommand};

        #[derive(Parser)]
        struct Wrapper {
            #[command(subcommand)]
            action: super::Action,
        }

        let caps = super::capabilities(
            super::Access::Foreground,
            &crate::config::Sandbox::default(),
            &serde_json::json!([]),
            &super::WebCapabilities {
                search_backend: Some("auto".into()),
                ..Default::default()
            },
        );
        let names: Vec<&str> = caps
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["name"].as_str())
            .collect();
        assert!(names.contains(&"history.search"));
        assert!(names.contains(&"history.around"));
        let find = |name: &str| {
            caps.as_array()
                .unwrap()
                .iter()
                .find(|v| v["name"] == name)
                .unwrap()
        };
        for name in [
            "output.lines",
            "progress",
            "ui.open_file",
            "ui.panel",
            "context.unfold",
        ] {
            assert_eq!(find(name)["available"], true, "{name}");
        }
        assert_eq!(find("mcp.call")["available"], false);
        for name in [
            "schedule.list",
            "schedule.runs",
            "auto.start",
            "ask_user",
            "ui.select",
            "ui.form",
            "jobs.list",
        ] {
            assert_eq!(find(name)["available"], false, "{name} requires the daemon");
        }
        assert_eq!(find("web.search")["available"], true);
        assert_eq!(find("web.search")["backend"], "auto");
        assert_eq!(find("web.fetch")["available"], true);
        assert_eq!(find("web.fetch")["backend"], "local");
        assert_eq!(find("web.scrape")["available"], true);
        assert_eq!(find("web.scrape")["backend"], "local");
        assert_eq!(find("web.map")["available"], true);
        assert_eq!(find("web.map")["backend"], "local");
        assert_eq!(find("web.crawl")["available"], false);
        assert_eq!(find("web.crawl")["reason"], "需要配置 CRW/Firecrawl MCP");
        assert!(find("web.crawl")["backend"].is_null());

        let crw_caps = super::capabilities(
            super::Access::Daemon,
            &crate::config::Sandbox::default(),
            &serde_json::json!(["crw"]),
            &super::WebCapabilities {
                search_backend: Some("off".into()),
                scrape_mcp: Some("mcp:crw:crw_scrape".into()),
                map_mcp: Some("mcp:crw:crw_map".into()),
                crawl_mcp: Some("mcp:crw:crw_crawl".into()),
            },
        );
        let find_crw = |name: &str| {
            crw_caps
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["name"] == name)
                .unwrap()
        };
        assert_eq!(find_crw("web.search")["available"], false);
        assert_eq!(find_crw("web.search")["backend"], "off");
        assert_eq!(find_crw("web.search")["reason"], "web.mode = off");
        assert_eq!(
            find_crw("web.scrape")["backend"],
            "local, mcp:crw:crw_scrape"
        );
        assert_eq!(find_crw("web.map")["backend"], "local, mcp:crw:crw_map");
        assert_eq!(find_crw("web.crawl")["available"], true);
        assert_eq!(find_crw("web.crawl")["backend"], "mcp:crw:crw_crawl");
        assert!(find_crw("web.crawl")["reason"].is_null());

        for (flags, expected) in [
            (vec![], Some(500)),
            (vec!["--limit", "7"], Some(7)),
            (vec!["--all"], None),
        ] {
            let args = ["host", "output", "lines", "id"].into_iter().chain(flags);
            let parsed = Wrapper::try_parse_from(args).unwrap();
            let super::Request::OutputLines { limit, .. } =
                super::to_request(parsed.action).unwrap()
            else {
                panic!("expected output.lines")
            };
            assert_eq!(limit, expected);
        }

        let parsed = Wrapper::try_parse_from([
            "host",
            "history",
            "search",
            "cache evict",
            "--session",
            "alpha",
            "--project",
            ".",
            "--group",
            "team",
            "-k",
            "answer",
            "-v",
            "noise",
            "--since",
            "7d",
            "--until",
            "1h",
            "--sort",
            "relevance",
            "--limit",
            "10",
        ])
        .unwrap();
        let req = super::to_request(parsed.action).unwrap();
        match req {
            super::Request::HistorySearch(p) => {
                assert_eq!(p.query, "cache evict");
                assert_eq!(p.scope.session_id.as_deref(), Some("alpha"));
                assert_eq!(p.scope.project.as_deref(), Some("."));
                assert_eq!(p.scope.group.as_deref(), Some("team"));
                assert_eq!(p.kinds.as_deref(), Some(&["answer".to_owned()][..]));
                assert_eq!(p.exclude, vec!["noise".to_owned()]);
                assert_eq!(p.since.as_deref(), Some("7d"));
                assert_eq!(p.until.as_deref(), Some("1h"));
                assert_eq!(p.sort, Some(crate::rpc::types::SearchSort::Relevance));
                assert_eq!(p.limit, Some(10));
            }
            other => panic!("unexpected request: {other:?}"),
        }

        let around = Wrapper::try_parse_from([
            "host",
            "history",
            "around",
            "42",
            "--session",
            "alpha",
            "--before",
            "5",
            "--after",
            "7",
        ])
        .unwrap();
        match super::to_request(around.action).unwrap() {
            super::Request::HistoryAround {
                session_id,
                seq,
                before,
                after,
            } => {
                assert_eq!(session_id.as_deref(), Some("alpha"));
                assert_eq!(seq, 42);
                assert_eq!(before, Some(5));
                assert_eq!(after, Some(7));
            }
            other => panic!("unexpected request: {other:?}"),
        }

        let _ = super::Action::augment_subcommands;
    }

    #[test]
    fn host_web_scrape_cli_parses_options() {
        use clap::Parser;

        #[derive(Parser)]
        struct Wrapper {
            #[command(subcommand)]
            action: super::Action,
        }

        let parsed = Wrapper::try_parse_from([
            "host",
            "web",
            "scrape",
            "https://example.com/page",
            "--format",
            "markdown",
            "--format",
            "links",
            "--full-page",
            "--include-tag",
            "article",
            "--exclude-tag",
            "aside",
            "--max-length",
            "512",
            "--backend",
            "local",
        ])
        .unwrap();
        match super::to_request(parsed.action).unwrap() {
            super::Request::WebScrape {
                url,
                formats,
                only_main_content,
                include_tags,
                exclude_tags,
                max_length,
                backend,
            } => {
                assert_eq!(url, "https://example.com/page");
                assert_eq!(formats, vec!["markdown", "links"]);
                assert!(!only_main_content);
                assert_eq!(include_tags, vec!["article"]);
                assert_eq!(exclude_tags, vec!["aside"]);
                assert_eq!(max_length, Some(512));
                assert_eq!(backend.as_deref(), Some("local"));
            }
            other => panic!("unexpected request: {other:?}"),
        }
    }

    #[test]
    fn host_web_map_cli_parses_options() {
        use clap::Parser;

        #[derive(Parser)]
        struct Wrapper {
            #[command(subcommand)]
            action: super::Action,
        }

        let parsed = Wrapper::try_parse_from([
            "host",
            "web",
            "map",
            "https://example.com/",
            "--search",
            "api guide",
            "--limit",
            "25",
            "--include-path",
            "/docs",
            "--include-path",
            "/api",
            "--exclude-path",
            "/docs/old",
            "--backend",
            "local",
        ])
        .unwrap();
        match super::to_request(parsed.action).unwrap() {
            super::Request::WebMap {
                url,
                search,
                limit,
                include_paths,
                exclude_paths,
                backend,
            } => {
                assert_eq!(url, "https://example.com/");
                assert_eq!(search.as_deref(), Some("api guide"));
                assert_eq!(limit, Some(25));
                assert_eq!(include_paths, vec!["/docs", "/api"]);
                assert_eq!(exclude_paths, vec!["/docs/old"]);
                assert_eq!(backend.as_deref(), Some("local"));
            }
            other => panic!("unexpected request: {other:?}"),
        }
    }

    #[test]
    fn host_web_crawl_cli_parses_options() {
        use clap::Parser;

        #[derive(Parser)]
        struct Wrapper {
            #[command(subcommand)]
            action: super::Action,
        }

        let start = Wrapper::try_parse_from([
            "host",
            "web",
            "crawl",
            "https://example.com/docs",
            "--limit",
            "10",
            "--max-depth",
            "2",
            "--include-path",
            "/docs",
            "--exclude-path",
            "/docs/old",
            "--backend",
            "crw",
        ])
        .unwrap();
        match super::to_request(start.action).unwrap() {
            super::Request::WebCrawl {
                url,
                job_id,
                limit,
                max_depth,
                include_paths,
                exclude_paths,
                backend,
            } => {
                assert_eq!(url.as_deref(), Some("https://example.com/docs"));
                assert_eq!(job_id, None);
                assert_eq!(limit, Some(10));
                assert_eq!(max_depth, Some(2));
                assert_eq!(include_paths, vec!["/docs"]);
                assert_eq!(exclude_paths, vec!["/docs/old"]);
                assert_eq!(backend.as_deref(), Some("crw"));
            }
            other => panic!("unexpected request: {other:?}"),
        }

        let poll = Wrapper::try_parse_from([
            "host",
            "web",
            "crawl",
            "--job-id",
            "job-42",
            "--backend",
            "firecrawl",
        ])
        .unwrap();
        match super::to_request(poll.action).unwrap() {
            super::Request::WebCrawl {
                url,
                job_id,
                backend,
                ..
            } => {
                assert_eq!(url, None);
                assert_eq!(job_id.as_deref(), Some("job-42"));
                assert_eq!(backend.as_deref(), Some("firecrawl"));
            }
            other => panic!("unexpected request: {other:?}"),
        }
    }

    #[test]
    fn host_handoff_cli_and_capabilities() {
        use clap::Parser;

        #[derive(Parser)]
        struct Wrapper {
            #[command(subcommand)]
            action: super::Action,
        }

        let fg_caps = super::capabilities(
            super::Access::Foreground,
            &crate::config::Sandbox::default(),
            &serde_json::json!([]),
            &super::WebCapabilities::default(),
        );
        fn find<'a>(caps: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
            caps.as_array()
                .unwrap()
                .iter()
                .find(|v| v["name"] == name)
                .unwrap()
        }
        assert_eq!(find(&fg_caps, "handoff.create")["available"], false);
        assert_eq!(find(&fg_caps, "handoff.create")["reason"], "需要 daemon");
        assert_eq!(find(&fg_caps, "handoff.read")["available"], false);
        assert_eq!(find(&fg_caps, "handoff.read")["reason"], "需要 daemon");

        let bridge_caps = super::capabilities(
            super::Access::Bridge { control: false },
            &crate::config::Sandbox::default(),
            &serde_json::json!([]),
            &super::WebCapabilities::default(),
        );
        assert_eq!(find(&bridge_caps, "handoff.create")["available"], false);
        assert_eq!(
            find(&bridge_caps, "handoff.create")["reason"],
            "Bridge 不支持直接执行"
        );
        assert_eq!(find(&bridge_caps, "handoff.read")["available"], true);

        let daemon_caps = super::capabilities(
            super::Access::Daemon,
            &crate::config::Sandbox::default(),
            &serde_json::json!([]),
            &super::WebCapabilities::default(),
        );
        assert_eq!(find(&daemon_caps, "handoff.create")["available"], true);
        assert_eq!(find(&daemon_caps, "handoff.read")["available"], true);
        for op in [
            "forum.list",
            "forum.get",
            "forum.post",
            "forum.reply",
            "forum.update",
        ] {
            assert_eq!(find(&fg_caps, op)["available"], true, "{op} foreground");
            assert_eq!(find(&bridge_caps, op)["available"], true, "{op} bridge");
            assert_eq!(find(&daemon_caps, op)["available"], true, "{op} daemon");
        }

        let created = Wrapper::try_parse_from([
            "host",
            "handoff",
            "create",
            "--through-seq",
            "12",
            "--before",
            "5",
            "--after",
            "7",
            "--file",
            "plan.md",
            "--file",
            "notes.md",
            "--format",
            "bundle",
            "--note",
            "continue here",
        ])
        .unwrap();
        match super::to_request(created.action).unwrap() {
            super::Request::HandoffCreate {
                through_seq,
                before,
                after,
                files,
                format,
                note,
            } => {
                assert_eq!(through_seq, Some(12));
                assert_eq!(before, Some(5));
                assert_eq!(after, Some(7));
                assert_eq!(files, vec!["plan.md", "notes.md"]);
                assert_eq!(format, Some(crate::rpc::types::HandoffFormat::Bundle));
                assert_eq!(note.as_deref(), Some("continue here"));
            }
            other => panic!("unexpected request: {other:?}"),
        }

        let shown =
            Wrapper::try_parse_from(["host", "handoff", "show", "h-123", "--session", "sess-1"])
                .unwrap();
        match super::to_request(shown.action).unwrap() {
            super::Request::HandoffRead {
                handoff_id,
                session_id,
            } => {
                assert_eq!(handoff_id, "h-123");
                assert_eq!(session_id.as_deref(), Some("sess-1"));
            }
            other => panic!("unexpected request: {other:?}"),
        }

        assert!(Wrapper::try_parse_from(["host", "handoff", "create", "--format", "bad"]).is_err());
    }

    #[test]
    fn parses_new_request_fields_with_backwards_compatible_defaults() {
        let watch: super::Request = serde_json::from_value(serde_json::json!({
            "op": "session.watch",
            "session": "s1",
            "on": ["turn_finished"]
        }))
        .unwrap();
        assert!(matches!(
            watch,
            super::Request::SessionWatch { inject: false, .. }
        ));

        let watch_inject: super::Request = serde_json::from_value(serde_json::json!({
            "op": "session.watch",
            "session": "s1",
            "on": ["turn_finished"],
            "inject": true
        }))
        .unwrap();
        assert!(matches!(
            watch_inject,
            super::Request::SessionWatch { inject: true, .. }
        ));

        let block: super::Request = serde_json::from_value(serde_json::json!({
            "op": "goal.block",
            "reason": "missing token",
            "category": "credential"
        }))
        .unwrap();
        assert!(matches!(
            block,
            super::Request::GoalBlock { reason, category: Some(cat) }
            if reason == "missing token" && cat == "credential"
        ));

        let report: super::Request = serde_json::from_value(serde_json::json!({
            "op": "report.submit",
            "summary": "ok",
            "data": {"passed": 3}
        }))
        .unwrap();
        assert!(matches!(
            report,
            super::Request::SubmitReport { data: Some(_), .. }
        ));

        let published: super::Request = serde_json::from_value(serde_json::json!({
            "op": "publish",
            "title": "done",
            "data": [1, 2]
        }))
        .unwrap();
        assert!(matches!(
            published,
            super::Request::Publish { data: Some(_), .. }
        ));

        let handoff_read: super::Request = serde_json::from_value(serde_json::json!({
            "op": "handoff.read",
            "handoff_id": "h1",
            "session_id": "s1"
        }))
        .unwrap();
        assert!(matches!(
            handoff_read,
            super::Request::HandoffRead { handoff_id, session_id: Some(sid) }
            if handoff_id == "h1" && sid == "s1"
        ));

        let forum_list: super::Request = serde_json::from_value(serde_json::json!({
            "op": "forum_list",
            "category": "findings",
            "limit": 10
        }))
        .unwrap();
        assert!(matches!(
            forum_list,
            super::Request::ForumList {
                category: Some(cat),
                limit: Some(10),
                offset: None,
                ..
            } if cat == "findings"
        ));

        let forum_post: super::Request = serde_json::from_value(serde_json::json!({
            "op": "forum_post",
            "title": "hello",
            "body": "world"
        }))
        .unwrap();
        assert!(matches!(
            forum_post,
            super::Request::ForumPost { title, body, category: None, tags }
            if title == "hello" && body == "world" && tags.is_empty()
        ));

        let forum_reply: super::Request = serde_json::from_value(serde_json::json!({
            "op": "forum_reply",
            "post_id": "p1",
            "body": "reply body",
            "parent_reply_id": "r0"
        }))
        .unwrap();
        assert!(matches!(
            forum_reply,
            super::Request::ForumReply { post_id, body, parent_reply_id: Some(p) }
            if post_id == "p1" && body == "reply body" && p == "r0"
        ));

        let distill_default: super::Request = serde_json::from_value(serde_json::json!({
            "op": "session.distill",
            "goal": "save check"
        }))
        .unwrap();
        assert!(matches!(
            distill_default,
            super::Request::Distill { goal, global: false } if goal == "save check"
        ));

        let distill_global: super::Request = serde_json::from_value(serde_json::json!({
            "op": "session.distill",
            "goal": "save global skill",
            "global": true
        }))
        .unwrap();
        assert!(matches!(
            distill_global,
            super::Request::Distill { goal, global: true } if goal == "save global skill"
        ));

        let forum_update: super::Request = serde_json::from_value(serde_json::json!({
            "op": "forum_update",
            "post_id": "p1",
            "status": "resolved",
            "pinned": true
        }))
        .unwrap();
        assert!(matches!(
            forum_update,
            super::Request::ForumUpdate {
                post_id,
                status: Some(st),
                pinned: Some(true),
                ..
            } if post_id == "p1" && st == "resolved"
        ));
    }

    #[test]
    fn host_ports_and_memory_cli_and_capabilities() {
        use clap::Parser;

        #[derive(Parser)]
        struct Wrapper {
            #[command(subcommand)]
            action: super::Action,
        }

        let fg_caps = super::capabilities(
            super::Access::Foreground,
            &crate::config::Sandbox::default(),
            &serde_json::json!([]),
            &super::WebCapabilities::default(),
        );
        let daemon_caps = super::capabilities(
            super::Access::Daemon,
            &crate::config::Sandbox::default(),
            &serde_json::json!([]),
            &super::WebCapabilities::default(),
        );
        fn find<'a>(caps: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
            caps.as_array()
                .unwrap()
                .iter()
                .find(|v| v["name"] == name)
                .unwrap()
        }
        for op in [
            "ports.forward",
            "ports.list",
            "ports.close",
            "memory.list",
            "memory.search",
            "memory.create",
            "memory.update",
            "memory.delete",
        ] {
            assert_eq!(find(&fg_caps, op)["available"], false, "{op} foreground");
            assert_eq!(find(&fg_caps, op)["reason"], "需要 daemon", "{op} reason");
            assert_eq!(find(&daemon_caps, op)["available"], true, "{op} daemon");
        }

        let fwd = Wrapper::try_parse_from(["host", "ports", "forward", "3000", "--label", "web"])
            .unwrap();
        assert!(matches!(
            super::to_request(fwd.action).unwrap(),
            super::Request::PortsForward {
                port: 3000,
                label: Some(lbl)
            } if lbl == "web"
        ));

        let mem_create = Wrapper::try_parse_from([
            "host",
            "memory",
            "create",
            "Auth flow",
            "Use token refresh",
            "--scope",
            "global",
            "--kind",
            "decision",
            "--tag",
            "auth",
            "--importance",
            "5",
            "--pinned",
            "--no-auto-inject",
        ])
        .unwrap();
        assert!(matches!(
            super::to_request(mem_create.action).unwrap(),
            super::Request::MemoryCreate {
                scope,
                kind,
                title,
                content,
                tags,
                importance: Some(5),
                pinned: Some(true),
                auto_inject: Some(false),
            } if scope == "global"
                && kind == "decision"
                && title == "Auth flow"
                && content == "Use token refresh"
                && tags == vec!["auth"]
        ));
    }
}
