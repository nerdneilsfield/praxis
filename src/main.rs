// On macOS, repeated short-lived turn threads retain substantially less memory
// with the system allocator under the mixed Native/ACP workload.
#[cfg(not(target_os = "macos"))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(feature = "local")]
use clap::ArgGroup;
use clap::{Args, CommandFactory, Parser, Subcommand, error::ErrorKind};
use praxis::rpc::types::{
    ExternalImportParams, ExternalImportResult, ExternalListParams, ExternalListResult,
    ExternalReadParams, ExternalReadResult,
};
#[cfg(feature = "local")]
use praxis::{
    ControlOp, Session,
    auth::{AuthCommand, AuthStore},
    config::{CatalogUse, Config, ProjectTrust, TrustStatus},
    daemon,
    mode::Mode,
    rpc::types::{
        AuthStatusParams, AuthStatusResult, ConfigEnvParams, DoctorRunParams, EmptyResult,
        GroupCancelResult, GroupGetResult, GroupListParams, GroupListResult, GroupMembersResult,
        GroupNameParams, GroupSendParams, GroupSendResult, InboxDismissParams, InboxDismissResult,
        InboxQueueParams, InboxQueueResult, InboxRedirectParams, InboxRedirectResult,
        InboxSteerParams, InboxSteerResult, ModelsListParams, ScheduleAddParams, ScheduleInfo,
        ScheduleListParams, ScheduleListResult, ScheduleRemoveParams, SessionArchiveParams,
        SessionArchiveResult, SessionForkResult, SessionHistoryParams, SessionHistoryResult,
        SessionNameParams, SessionNameResult, SessionPendingResult, SessionReplyResult,
        SessionUnwatchParams, SessionWatchesParams, SessionWatchesResult,
        SessionWorktreeRemoveParams, TurnCancelParams, TurnCancelResult, WorkspaceConfigParams,
        WorkspaceTrustDefaultResult,
    },
    schedule::{ScheduleKind, format_local},
    todo::{TodoInput, TodoItem},
};
use praxis::{
    Result, TurnOp, cli_style,
    config::{Options, Permissions, SandboxMode},
    exec::{self, Confirmer, Interrupt, Outcome, Printer},
    rpc::{
        client::{RpcClient, RpcTarget, SendResult, rpc_error, warn_remote_mismatch},
        format as rpc_format,
        types::{
            AgentsProfilesParams, AgentsProfilesResult, BotScope, ConfigShowParams,
            ControlApplyParams, ControlApplyResult, DaemonLogsParams, DaemonLogsResult,
            DaemonStatusResult, ForumCreatePostParams, ForumCreatePostResult,
            ForumCreateReplyParams, ForumCreateReplyResult, ForumDeletePostParams,
            ForumDeletePostResult, ForumGetParams, ForumGetResult, ForumListParams,
            ForumListResult, ForumUpdatePostParams, ForumUpdatePostResult, ForwardedPortInfo,
            HandoffFormat, HandoffResult, MemoryCreateParams, MemoryDeleteResult,
            MemoryDigestParams, MemoryDigestResult, MemoryIdParams, MemoryInfo, MemoryListParams,
            MemoryListResult, MemorySearchParams, MemorySearchResult, MemorySetSettingsParams,
            MemorySettingsInfo, MemoryUpdateParams, PortsForwardParams, PortsIdParams,
            PortsListParams, PortsListResult, SearchScope, SearchSort, SessionCreateParams,
            SessionCreateResult, SessionHandoffParams, SessionHandoffReadParams,
            SessionHistoryAroundParams, SessionHistoryAroundResult, SessionIdParams,
            SessionResolveParams, SessionResolveResult, SessionSearchParams, SessionSearchResult,
            SessionSummary, SessionsListParams, SessionsListResult, TrustStatusKind,
            WorkspaceListParams, WorkspaceListResult, WorkspaceTrustParams, WorkspaceTrustResult,
        },
    },
    tui::{RemoteChoice, WorkerConfig, pick_remote_target, resume_command, run as run_tui},
};
use serde_json::{Value, json};
use std::{
    fmt::Display,
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

fn out(text: impl Display) -> Result<()> {
    writeln!(io::stdout(), "{text}")?;
    Ok(())
}

fn out_json(value: &Value) -> Result<()> {
    out(serde_json::to_string_pretty(value)?)
}

#[cfg(feature = "local")]
fn prepare_trust_local(opts: &Options) -> Result<ProjectTrust> {
    let mut trust = ProjectTrust::from_options(opts)?;
    if matches!(trust.status, TrustStatus::Unset | TrustStatus::Changed)
        && io::stdin().is_terminal()
        && io::stderr().is_terminal()
        && prompt_trust(
            &trust.root.display().to_string(),
            trust.status == TrustStatus::Changed,
        )?
    {
        trust.record(true)?;
        trust.status = TrustStatus::Trusted;
    }
    if !trust.status.is_trusted() {
        eprintln!(
            "project files skipped for {}: trust is {}. User configuration and model shell access remain available; programs still run under the [sandbox] setting.",
            trust.root.display(),
            trust.status.as_str()
        );
    }
    Ok(trust)
}

async fn prepare_trust_rpc(client: &RpcClient, workspace: &str) -> Result<TrustStatusKind> {
    let mut res: WorkspaceTrustResult = client
        .request(
            "workspace/trust",
            WorkspaceTrustParams {
                workspace: workspace.to_owned(),
                set: None,
                origin: None,
            },
        )
        .await
        .map_err(rpc_error)?;
    if matches!(res.trust, TrustStatusKind::Unset | TrustStatusKind::Changed)
        && io::stdin().is_terminal()
        && io::stderr().is_terminal()
        && prompt_trust(&res.root, res.trust == TrustStatusKind::Changed)?
    {
        res = client
            .request(
                "workspace/trust",
                WorkspaceTrustParams {
                    workspace: workspace.to_owned(),
                    set: Some(true),
                    origin: None,
                },
            )
            .await
            .map_err(rpc_error)?;
    }
    if res.trust != TrustStatusKind::Trusted {
        eprintln!(
            "project files skipped for {workspace}: trust is {}. User configuration and model shell access remain available; programs still run under the [sandbox] setting.",
            rpc_format::trust_word(res.trust)
        );
    }
    Ok(res.trust)
}

fn prompt_trust(workspace: &str, changed: bool) -> Result<bool> {
    if changed {
        eprint!(
            "Project config of {workspace} changed since it was trusted (project.toml, mcp.json, hooks or skills). Trust it again? [y/N]: "
        );
    } else {
        eprint!("Trust project {workspace}? Load project instructions, memory and skills. [y/N]: ");
    }
    io::stderr().flush()?;
    let mut answer = String::new();
    match io::stdin().read_line(&mut answer) {
        Ok(_) => Ok(matches!(answer.trim(), "y" | "Y" | "yes" | "YES" | "Yes")),
        Err(error) => Err(error.into()),
    }
}

#[cfg(feature = "local")]
fn auth_action(opts: Options, command: AuthCommand) -> Result<()> {
    let config_path = Config::path(&opts)?;
    let store = AuthStore::new(&config_path).with_stdin_paste();
    let providers = Config::auth_providers_from(&config_path);
    runtime()?
        .block_on(command.execute(&config_path, &store, &providers, &|text| println!("{text}")))
        .and_then(out)
}

fn program_name() -> &'static str {
    #[cfg(not(feature = "local"))]
    {
        "praxis-remote"
    }
    #[cfg(feature = "local")]
    {
        static NAME: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
        NAME.get_or_init(|| {
            let stem = std::env::args_os().next().and_then(|arg| {
                Path::new(&arg)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_owned)
            });
            match stem.as_deref() {
                Some("praxis-local") => "praxis-local",
                _ => "praxis",
            }
        })
    }
}

struct LogShutdownGuard;

impl Drop for LogShutdownGuard {
    fn drop(&mut self) {
        praxis::logging::shutdown();
    }
}

fn main() -> ExitCode {
    let _log_guard = LogShutdownGuard;
    match cli() {
        Ok(code) => code,
        Err(err)
            if err
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe) =>
        {
            ExitCode::SUCCESS
        }
        Err(err) => {
            let s = cli_style::Style::stderr();
            eprintln!("{} {err}", s.error_bold(&format!("{}:", program_name())));
            ExitCode::FAILURE
        }
    }
}

#[derive(Parser)]
#[command(
    version,
    styles = cli_style::clap_styles(),
    about = "Praxis · a programmable coding agent. Run without a command to open the TUI.",
    args_conflicts_with_subcommands = false
)]
#[cfg_attr(
    not(feature = "local"),
    command(
        name = "praxis-remote",
        about = "Praxis remote thin client (SSH). Run without a command to open the TUI."
    )
)]
struct Cli {
    #[command(flatten)]
    global: Global,
    #[command(flatten)]
    start: Start,
    /// List sessions (across all workspaces unless --workspace is given) and exit
    #[arg(long, conflicts_with_all = ["list_workspaces", "session", "last", "prompt"])]
    list_sessions: bool,
    /// List workspaces known to the daemon and exit
    #[arg(long, conflicts_with_all = ["list_sessions", "session", "last", "prompt"])]
    list_workspaces: bool,
    /// First message of the TUI
    prompt: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

/// Where the workspace, the configuration and the state live.
#[derive(Args)]
struct Global {
    /// Project root
    #[arg(long, global = true, value_name = "DIR")]
    workspace: Option<PathBuf>,
    /// Global configuration
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    /// Session data and local service
    #[cfg(feature = "local")]
    #[arg(long, global = true, value_name = "DIR")]
    state_dir: Option<PathBuf>,
    /// Connect to a remote daemon over SSH via the remote default login shell
    /// (also read from `PRAXIS_REMOTE`)
    #[arg(long, global = true, value_name = "HOST")]
    remote: Option<String>,
    /// Permissions for sessions this command creates: read-only, default,
    /// auto or full-access
    #[arg(long, global = true, value_parser = permissions_arg, value_name = "PRESET")]
    permissions: Option<Permissions>,
}

fn permissions_arg(raw: &str) -> std::result::Result<Permissions, String> {
    Permissions::parse(raw).map_err(|error| error.to_string())
}

/// Which session a command continues, and the model of a new one.
#[derive(Args, Default)]
struct Start {
    /// Continue by nickname, full ID or unique ID prefix (at least 6 characters), including over SSH
    #[arg(long, value_name = "ID_OR_NAME", conflicts_with = "last")]
    session: Option<String>,
    /// Continue the most recent session of this workspace
    #[arg(long)]
    last: bool,
    /// Model of a new session
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// Reasoning effort of a new session
    #[arg(long, value_name = "LEVEL")]
    effort: Option<String>,
    /// Override the model endpoint of a new session
    #[arg(long, value_name = "URL")]
    base_url: Option<String>,
}

#[cfg(feature = "local")]
impl Start {
    fn merge(self, other: Self) -> Self {
        Self {
            session: self.session.or(other.session),
            last: self.last || other.last,
            model: self.model.or(other.model),
            effort: self.effort.or(other.effort),
            base_url: self.base_url.or(other.base_url),
        }
    }
}

#[derive(Subcommand)]
enum Action {
    /// Open or create a global bot or a bot for the current workspace
    Bots,
    /// Send a message, wait for the turn and print the answer
    Exec(Exec),
    /// List, read, import, or resume a Codex or Antigravity session
    External {
        #[command(subcommand)]
        op: ExternalOp,
    },
    /// List session groups
    #[cfg(feature = "local")]
    Groups,
    /// Create, show, message or cancel one session group
    #[cfg(feature = "local")]
    Group {
        name: String,
        #[command(subcommand)]
        op: GroupOp,
    },
    /// List the sessions of this workspace
    Sessions {
        /// Every workspace, with child sessions indented under their owner
        #[arg(long)]
        all: bool,
        /// Include archived sessions
        #[arg(long)]
        archived: bool,
        #[arg(long)]
        json: bool,
    },
    /// Read, follow or change one session
    #[cfg(feature = "local")]
    Session {
        id: String,
        #[command(subcommand)]
        op: SessionOp,
    },
    /// Preview importing a portable session bundle without creating a session
    #[cfg(feature = "local")]
    ImportPreview {
        source: std::path::PathBuf,
        #[arg(long)]
        workspace: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Import a portable session bundle as a new session
    #[cfg(feature = "local")]
    Import {
        source: std::path::PathBuf,
        #[arg(long)]
        workspace: Option<std::path::PathBuf>,
        /// Skip interactive preview confirmation
        #[arg(short = 'y', long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// List available models
    #[cfg(feature = "local")]
    Models {
        #[arg(long)]
        refresh: bool,
        #[arg(long)]
        json: bool,
    },
    /// Sign in, sign out or check provider accounts
    #[cfg(feature = "local")]
    #[command(subcommand)]
    Auth(AuthAction),
    /// List or read available skills
    #[cfg(feature = "local")]
    Skills {
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<SkillsAction>,
    },
    /// Read a skill's instructions without needing a daemon
    Skill {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// List MCP servers or serve Praxis tools over stdio
    #[cfg(feature = "local")]
    Mcp {
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        command: Option<McpAction>,
    },
    /// Show or decide the trust of this project
    #[cfg(feature = "local")]
    #[command(subcommand)]
    Trust(TrustAction),
    /// Show the effective configuration
    #[cfg(feature = "local")]
    #[command(subcommand)]
    Config(ConfigAction),
    /// Manage the local background service
    #[cfg_attr(
        not(feature = "local"),
        command(about = "Inspect or stop the remote daemon")
    )]
    #[command(subcommand)]
    Daemon(DaemonAction),
    /// Search session history (use contains:fragment for literal substrings)
    Search {
        /// Search query (multi-term, phrases, -exclude, inline filters)
        query: Vec<String>,
        /// Maximum number of hits to return (1..=100)
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: i64,
        /// Filter by kind (title, question, answer, report, tool, output, error; repeatable)
        #[arg(short = 'k', long, value_name = "KIND")]
        kind: Vec<String>,
        /// Restrict to one session (id, prefix, or nickname)
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Restrict to one project directory
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Omit Bot conversations from the results
        #[arg(long)]
        exclude_bots: bool,
        /// Restrict to one session group
        #[arg(long, value_name = "NAME")]
        group: Option<String>,
        /// Exclude matching text (repeatable)
        #[arg(short = 'v', long, value_name = "TEXT")]
        exclude: Vec<String>,
        /// Only show events at or after TIME
        #[arg(long, value_name = "TIME")]
        since: Option<String>,
        /// Only show events at or before TIME
        #[arg(long, value_name = "TIME")]
        until: Option<String>,
        /// Sort order: recent or relevance
        #[arg(long, value_parser = search_sort_arg, default_value = "recent")]
        sort: SearchSort,
        /// Exclusive global event cursor from a previous search
        #[arg(long, value_name = "CURSOR")]
        before: Option<i64>,
        /// Print the full SessionSearchResult as JSON
        #[arg(long, conflicts_with = "jsonl")]
        json: bool,
        /// Print one SearchHit JSON object per line
        #[arg(long, conflicts_with = "json")]
        jsonl: bool,
    },
    /// Read committed session history windows
    History {
        #[command(subcommand)]
        op: HistoryOp,
    },
    /// Create or read immutable session handoffs
    Handoff {
        #[command(subcommand)]
        op: HandoffOp,
    },
    /// Manage external ACP agent profiles and sessions
    Agent {
        #[command(subcommand)]
        op: AgentOp,
    },
    /// Read archived session artifacts
    Artifacts {
        #[command(subcommand)]
        op: ArtifactsOp,
    },
    /// Read and post on the global multi-agent forum
    Forum {
        #[command(subcommand)]
        op: ForumOp,
    },
    /// Manage persistent global and project memories
    Memory {
        #[command(subcommand)]
        op: MemoryOp,
    },
    /// Manage daemon-forwarded local loopback ports
    Ports {
        #[command(subcommand)]
        op: PortsOp,
    },
    /// Show and filter recent log entries
    #[command(visible_alias = "log")]
    Logs {
        /// Number of matching lines to show from the end
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: usize,
        /// Follow new matching log lines (local only)
        #[arg(short = 'f', long)]
        follow: bool,
        /// Filter by minimum level (error, warn, info, debug, trace)
        #[arg(short = 'l', long, value_name = "LEVEL")]
        level: Option<String>,
        /// Keep entries containing TEXT (case-insensitive; repeatable, all must match)
        #[arg(short = 'g', long, value_name = "TEXT")]
        grep: Vec<String>,
        /// Exclude entries containing TEXT (case-insensitive; repeatable)
        #[arg(short = 'v', long, value_name = "TEXT")]
        exclude: Vec<String>,
        /// Filter by tracing target module substring (e.g. `daemon`, `rpc`, `provider`)
        #[arg(short = 't', long, value_name = "MODULE")]
        target: Option<String>,
        /// Only show entries at or after TIME (`10m`, `2h`, RFC 3339, `YYYY-MM-DD HH:MM:SS`, `HH:MM`)
        #[arg(long, value_name = "TIME")]
        since: Option<String>,
        /// Only show entries at or before TIME (`10m`, `2h`, RFC 3339, `YYYY-MM-DD HH:MM:SS`, `HH:MM`)
        #[arg(long, value_name = "TIME")]
        until: Option<String>,
        /// Show a bridge's log (`bridge-<NAME>.log`) instead of the main log
        #[arg(short = 'b', long, value_name = "NAME", conflicts_with = "stderr")]
        bridge: Option<String>,
        /// Show `daemon.stderr` instead of the main log
        #[arg(long, conflicts_with = "bridge")]
        stderr: bool,
        /// Print the resolved log file path and exit
        #[arg(
            long,
            conflicts_with_all = ["follow", "level", "grep", "exclude", "target", "since", "until"]
        )]
        path: bool,
    },
    /// Check the workspace, the configuration and the tools Praxis needs
    #[cfg(feature = "local")]
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Create or update the configuration files
    #[cfg(feature = "local")]
    Init {
        /// Create or update the global files instead of this project's
        #[arg(long)]
        global: bool,
        /// Merge newly added default config sections/keys into existing files without overwriting your edits
        #[arg(long)]
        update: bool,
    },
    /// Serve the Agent Client Protocol on stdio for an editor
    Acp,
    /// Pair a remote browser through an encrypted relay
    #[cfg(feature = "local")]
    Relay(praxis::relay::Args),
    /// Serve the embedded Web UI over HTTP and WebSocket
    #[cfg(feature = "web")]
    Web(praxis::web_ui::WebArgs),
    /// Operations for a program that runs inside a turn
    #[cfg(feature = "local")]
    #[command(subcommand)]
    Host(praxis::host::Action),
    /// Open the TUI and have the model research, then question you on a topic
    #[cfg(feature = "local")]
    Grill {
        #[command(flatten)]
        start: Start,
        #[arg(required = true)]
        topic: Vec<String>,
    },
    /// Open an inline quick-chat session in the terminal scrollback
    #[cfg(feature = "local")]
    Chat {
        #[command(flatten)]
        start: Start,
        question: Vec<String>,
    },
    /// Open a workspace file directly without creating a session
    Open {
        /// File path with optional `:LINE`
        path: String,
        /// Start in quick-view peek mode (Enter promotes to a tab)
        #[arg(long)]
        preview: bool,
    },
    /// Manage scheduled prompts delivered to sessions
    #[cfg(feature = "local")]
    #[command(subcommand)]
    Schedule(ScheduleAction),
    #[cfg(feature = "local")]
    #[command(hide = true)]
    Document,
    /// Run a program in the sandbox the interpreters use
    #[cfg(feature = "local")]
    #[command(hide = true)]
    Sandbox(praxis::sandbox::Args),
}

#[derive(Args)]
struct Exec {
    #[command(flatten)]
    start: Start,
    /// Print JSONL events instead of the answer
    #[arg(long)]
    json: bool,
    /// Run the turn in this process instead of the daemon
    #[cfg(feature = "local")]
    #[arg(long)]
    foreground: bool,
    /// Accept every confirmation
    #[arg(long)]
    yes: bool,
    /// The message; `-` reads it from standard input
    prompt: String,
}

#[cfg(feature = "local")]
#[derive(Subcommand)]
enum AuthAction {
    /// Sign in, save a provider key, or connect a custom provider
    #[cfg(feature = "local")]
    Login {
        /// Provider id; with `--custom`, the id of the new provider
        #[arg(required_unless_present = "custom")]
        provider: Option<String>,
        /// Save credential under `provider@NAME` and make it active
        #[arg(long, value_name = "NAME")]
        account: Option<String>,
        /// Connect a custom provider (`baseUrl`, API format, API key) and sync models
        #[arg(long)]
        custom: bool,
        /// Provider endpoint base URL
        #[arg(long, requires = "custom")]
        base_url: Option<String>,
        /// API format: openai-responses, openai-completions, anthropic-messages, google-generative-ai, or google-interactions
        #[arg(long, requires = "custom")]
        api: Option<String>,
    },
    /// Switch the active account for a provider (omit `--account` for the default entry)
    #[cfg(feature = "local")]
    Use {
        provider: String,
        #[arg(long, value_name = "NAME")]
        account: Option<String>,
    },
    /// Remove a saved credential
    #[cfg(feature = "local")]
    Logout {
        provider: String,
        #[arg(long, value_name = "NAME")]
        account: Option<String>,
    },
    /// Show the sign-in state of every provider
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[cfg(feature = "local")]
#[derive(Subcommand)]
enum TrustAction {
    /// Set the default for all present and future projects on this host
    All {
        #[arg(value_parser = ["on", "off"])]
        value: Option<String>,
    },
    /// Show whether this project is trusted
    Status,
    /// Trust this project
    Allow,
    /// Do not trust this project
    Deny,
}

#[cfg(feature = "local")]
#[derive(Subcommand)]
enum ConfigAction {
    /// Print configuration and optionally its sources
    Show {
        #[arg(long)]
        sources: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum DaemonAction {
    /// Start in the background
    #[cfg(feature = "local")]
    Start,
    /// Stop the daemon (idle only unless forced)
    Stop {
        /// Interrupt active work and terminate an unresponsive local daemon
        #[arg(long)]
        force: bool,
    },
    /// Restart the daemon (idle only unless forced)
    #[cfg(feature = "local")]
    Restart {
        /// Interrupt active work and terminate an unresponsive local daemon
        #[arg(long)]
        force: bool,
    },
    /// Show process, activity, sessions and usage over time windows
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Serve in the foreground
    #[cfg(feature = "local")]
    Run,
    /// Bridge stdio and the local daemon socket
    #[cfg(feature = "local")]
    Proxy,
    /// Print the JSON-RPC schema
    #[cfg(feature = "local")]
    Schema,
}

#[cfg(feature = "local")]
#[derive(Subcommand)]
enum GroupOp {
    /// Create the group. The creator is the local user
    Create,
    /// List members and whether each one is in a turn
    Show,
    /// Send one message to a group address
    Send {
        text: String,
        /// `@all`, `@idle`, `@running` or `@<group>`
        #[arg(long, default_value = "@all")]
        to: String,
        /// `queue`, `steer` or `redirect`
        #[arg(long, default_value = "queue")]
        how: String,
    },
    /// Cancel the active turn of every member
    Cancel,
}

#[cfg(feature = "local")]
#[derive(Subcommand)]
enum SessionOp {
    /// Show the session
    Show {
        #[arg(long)]
        json: bool,
    },
    /// Show the context budget
    Context {
        #[arg(long)]
        json: bool,
    },
    /// Show token usage and cost
    Usage {
        #[arg(long)]
        json: bool,
    },
    /// Print the last answer as it is
    Reply {
        #[arg(long)]
        json: bool,
    },
    /// List artifacts, preview an ID or download it with --output
    Artifacts {
        #[arg(conflicts_with = "json")]
        reference: Option<String>,
        #[arg(short, long, requires = "reference")]
        output: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Export readable history to a portable bundle
    Export {
        #[arg(short, long)]
        output: std::path::PathBuf,
        /// Include reachable images and artifacts in the bundle
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        include_artifacts: bool,
        /// Exclude images and artifacts (metadata only)
        #[arg(long, conflicts_with = "include_artifacts")]
        no_artifacts: bool,
        /// Limit export scope through this turn id
        #[arg(long)]
        through_turn: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List the session's persistent jobs
    Jobs {
        #[arg(long)]
        json: bool,
    },
    /// Read a persistent job's log by ID or name
    JobLog {
        job: String,
        /// Continue reading until the job exits
        #[arg(long, short)]
        follow: bool,
        /// Begin at this byte offset
        #[arg(long, default_value_t = 0)]
        offset: u64,
    },
    /// Stop a persistent job by ID or name
    JobStop { job: String },
    /// List messages that are not yet delivered
    Pending {
        #[arg(long)]
        json: bool,
    },
    /// Look up a message by seq. Only delivered messages have a receiving turn.
    Delivery {
        seq: i64,
        #[arg(long)]
        json: bool,
    },
    /// Follow events after a sequence number
    Attach {
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
    /// Stop the active turn
    Cancel {
        /// The turn to stop; it must still be the active one
        #[arg(long)]
        turn: Option<String>,
    },
    /// Queue a message for the next turn
    Queue {
        text: String,
        /// Replace the pending message with this seq
        #[arg(long, value_name = "SEQ")]
        replace: Option<i64>,
    },
    /// Send a follow-up constraint to the active turn
    Steer {
        text: String,
        #[arg(long)]
        turn: Option<String>,
        /// Replace the pending message with this seq
        #[arg(long, value_name = "SEQ")]
        replace: Option<i64>,
    },
    /// Cancel the active turn and start a new direction
    Redirect {
        text: String,
        #[arg(long)]
        turn: Option<String>,
    },
    /// Drop a pending message
    Dismiss { seq: i64 },
    /// Fold tool outputs through an event sequence number
    Fold {
        #[arg(long)]
        through: Option<i64>,
    },
    /// Restore folded outputs
    Unfold,
    /// Keep one of your messages in the context
    Pin { seq: i64 },
    /// Stop keeping a message
    Unpin { seq: i64 },
    /// Reload instructions and memory
    Reload,
    /// Show or select the model of the session
    Model {
        name: Option<String>,
        #[arg(long, conflicts_with = "name")]
        json: bool,
    },
    /// Show or select the reasoning effort of the session
    Effort {
        level: Option<String>,
        #[arg(long, conflicts_with = "level")]
        json: bool,
    },
    /// Set the session permissions: read-only, low, auto or full-access
    Permissions {
        #[arg(value_parser = permissions_arg)]
        preset: Permissions,
    },
    /// Show, set or clear the goal of the session
    Goal {
        /// Goal text; omit to show the current goal, `clear` clears it
        text: Option<String>,
        /// Check command used by goal.done when the goal has no check
        #[arg(long, value_name = "COMMAND", conflicts_with = "clear")]
        check: Option<String>,
        /// Clear the current goal
        #[arg(long, conflicts_with = "text")]
        clear: bool,
        #[arg(long)]
        json: bool,
    },
    /// Start or stop autonomous mode on the session. It ends when the goal
    /// is done, or, when the goal has no check command, when every todo is done
    Auto {
        /// Pass `off` to stop autonomous mode
        mode: Option<String>,
        /// Continue across completed batches
        #[arg(long, conflicts_with = "off")]
        overnight: bool,
        /// Minimum time between automatic turn starts, e.g. 10m (0 to clear)
        #[arg(long, conflicts_with = "off")]
        interval: Option<String>,
        /// Maximum autonomous turns
        #[arg(long, conflicts_with = "off")]
        turns: Option<u32>,
        /// Wall-clock time budget, e.g. 1h or 30m
        #[arg(long, conflicts_with = "off")]
        time: Option<String>,
        /// Maximum spend in USD
        #[arg(long, conflicts_with = "off")]
        cost: Option<f64>,
        /// Stop autonomous mode
        #[arg(long, conflicts_with = "mode")]
        off: bool,
    },
    /// Compress earlier turns
    Compact {
        /// What to preserve in the summary
        instructions: Option<String>,
    },
    /// Propose memory edits for review
    Refine {
        #[arg(long)]
        global: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Extract a reusable script or skill
    Distill {
        #[arg(long)]
        global: bool,
        #[arg(long)]
        yes: bool,
        goal: String,
    },
    /// Start a new session from this one
    Fork,
    /// Revert the files of the last turn that changed some
    Revert {
        #[arg(long)]
        yes: bool,
    },
    /// Set this session's name. The name is unique across the daemon
    Name { name: String },
    /// Archive this session so default session lists hide it
    Archive {
        #[arg(long)]
        json: bool,
    },
    /// Restore an archived session to default session lists
    Unarchive {
        #[arg(long)]
        json: bool,
    },
    /// List the watches this session set
    Watches,
    /// Delete one watch of this session
    Unwatch { watch: String },
    /// Remove the git worktree of a spawned session. The branch is kept
    #[command(subcommand)]
    Worktree(WorktreeOp),
    /// Show or replace the session's todo list
    Todo {
        #[command(subcommand)]
        action: TodoAction,
    },
    /// Switch between build and plan mode; without a mode, toggle the current one
    Plan { mode: Option<String> },
}

#[cfg(feature = "local")]
#[derive(Subcommand)]
enum TodoAction {
    /// Show the todo list
    Show {
        #[arg(long)]
        json: bool,
    },
    /// Replace the list; every argument becomes a pending item
    Set { items: Vec<String> },
    /// Change one item's status, text or notes
    Update {
        id: u32,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        text: Option<String>,
        /// Acceptance notes. Pass an empty string to clear.
        #[arg(long)]
        notes: Option<String>,
    },
}

#[derive(Subcommand)]
enum AgentOp {
    /// List configured named ACP agent profiles
    List {
        /// Output structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Create a new ACP session from a configured profile
    Create {
        /// Configured profile name under [agents.profiles.<name>]
        profile: String,
        /// Output structured JSON
        #[arg(long)]
        json: bool,
    },
}

#[cfg(feature = "local")]
#[derive(Subcommand)]
enum WorktreeOp {
    /// Show the checkout, changes since creation, unmerged commits and active jobs
    Show,
    /// Delete the worktree directory. Refuses uncommitted or unmerged work
    Remove {
        #[arg(long)]
        force: bool,
    },
}

#[cfg(feature = "local")]
#[derive(Subcommand)]
enum ScheduleAction {
    /// Schedule a prompt with `--at`, `--every`, or `--cron`
    #[command(group(ArgGroup::new("when").required(true)))]
    Add {
        /// Run once after a duration (e.g. `10m`) or at an RFC3339 timestamp
        #[arg(long, value_name = "SPEC", group = "when")]
        at: Option<String>,
        /// Repeat at a fixed interval (e.g. `30m`)
        #[arg(long, value_name = "DURATION", group = "when")]
        every: Option<String>,
        /// Repeat on a cron expression (e.g. `"0 9 * * 1-5"`)
        #[arg(long, value_name = "EXPR", group = "when")]
        cron: Option<String>,
        /// Target session id, prefix, or name (defaults to the latest session of this workspace)
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Prompt to deliver when due; `-` reads it from stdin
        prompt: String,
    },
    /// List scheduled tasks
    List {
        /// Only show schedules for this session
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Remove a scheduled task
    Rm { id: String },
}

#[cfg(feature = "local")]
fn user_mutation() -> Result<()> {
    if std::env::var_os("PRAXIS_HOST").is_some() {
        return Err("a turn cannot change session names".into());
    }
    Ok(())
}

#[cfg(feature = "local")]
fn init_files(global: &Global, for_global: bool, update: bool) -> Result<ExitCode> {
    use praxis::config::InitFileStatus;
    let files = if for_global {
        praxis::config::init_global_files(global.config.as_deref(), update)?
    } else {
        let workspace = match global.workspace.as_deref() {
            Some(path) => absolutize(path)?,
            None => std::env::current_dir()?,
        };
        praxis::config::init_project_files(&workspace, update)?
    };
    let s = cli_style::Style::stdout();
    for report in files {
        let state = match report.status {
            InitFileStatus::Created => s.ok("已创建"),
            InitFileStatus::Updated(added) => s.ok(&format!(
                "已更新（新增 {} 项：{}）",
                added.len(),
                added.join(", ")
            )),
            InitFileStatus::Unchanged if update => s.dim("已是最新，未改动"),
            InitFileStatus::Unchanged => s.dim("已存在，未改动"),
        };
        out(format!("{} {state}", report.path.display()))?;
    }
    Ok(ExitCode::SUCCESS)
}

fn options(global: &Global, start: Option<&Start>) -> Options {
    #[cfg(feature = "local")]
    let state_dir = global.state_dir.clone();
    #[cfg(not(feature = "local"))]
    let state_dir = None;
    Options {
        workspace: global.workspace.clone(),
        config: global.config.clone(),
        state_dir,
        model: start.and_then(|start| start.model.clone()),
        effort: start.and_then(|start| start.effort.clone()),
        base_url: start.and_then(|start| start.base_url.clone()),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

/// A lightweight background runtime for RPC clients handed into the TUI loop.
fn tui_client_runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?)
}

fn absolutize(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn resolve_target(global: &Global) -> Result<RpcTarget> {
    let host = global
        .remote
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("PRAXIS_REMOTE")
                .ok()
                .filter(|s| !s.is_empty())
        });
    if let Some(host) = host {
        return Ok(RpcTarget::Remote { host });
    }
    #[cfg(feature = "local")]
    {
        let state_dir = praxis::config::resolve_state_dir(global.state_dir.as_deref())?;
        let config = global.config.as_deref().map(absolutize).transpose()?;
        Ok(RpcTarget::Local { state_dir, config })
    }
    #[cfg(not(feature = "local"))]
    usage_error("--remote HOST or PRAXIS_REMOTE is required")
}

fn config_arg(global: &Global, target: &RpcTarget) -> Result<Option<String>> {
    match (global.config.as_deref(), target.is_remote()) {
        (Some(p), true) => Ok(Some(p.to_string_lossy().into_owned())),
        (Some(p), false) => Ok(Some(absolutize(p)?.to_string_lossy().into_owned())),
        (None, true) => Ok(None),
        (None, false) => std::env::var("PRAXIS_CONFIG")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|p| absolutize(Path::new(&p)).map(|abs| abs.to_string_lossy().into_owned()))
            .transpose(),
    }
}

#[cfg(feature = "local")]
fn explicit_config_arg(global: &Global, target: &RpcTarget) -> Result<Option<String>> {
    match (global.config.as_deref(), target.is_remote()) {
        (Some(p), true) => Ok(Some(p.to_string_lossy().into_owned())),
        (Some(p), false) => Ok(Some(absolutize(p)?.to_string_lossy().into_owned())),
        (None, _) => Ok(None),
    }
}

fn workspace_arg(
    global: &Global,
    target: &RpcTarget,
    required_in_remote: bool,
) -> Result<Option<String>> {
    if target.is_remote() {
        match global.workspace.as_deref() {
            Some(p) => Ok(Some(p.to_string_lossy().into_owned())),
            None if required_in_remote => usage_error("--workspace is required with --remote"),
            None => Ok(None),
        }
    } else {
        let p = match global.workspace.as_deref() {
            Some(p) => absolutize(p)?,
            None => std::env::current_dir()?,
        };
        Ok(Some(p.to_string_lossy().into_owned()))
    }
}

#[cfg(feature = "local")]
async fn connect_rpc(target: &RpcTarget, auto_start: bool) -> SendResult<Option<Arc<RpcClient>>> {
    let Some(client) = target.connect(auto_start, "praxis").await? else {
        return Ok(None);
    };
    if target.is_remote() {
        warn_remote_mismatch(&client);
    }
    Ok(Some(Arc::new(client)))
}

async fn connect_required_rpc(target: &RpcTarget, auto_start: bool) -> SendResult<Arc<RpcClient>> {
    let client = target.connect_required(auto_start, "praxis").await?;
    if target.is_remote() {
        warn_remote_mismatch(&client);
    }
    Ok(Arc::new(client))
}

#[cfg(feature = "local")]
fn local_continued_session(config: &Config, start: &Start) -> Result<Option<String>> {
    if start.last {
        return Ok(Some(
            Session::list(config)?
                .pop()
                .ok_or("no sessions in this workspace")?,
        ));
    }
    Ok(start.session.clone())
}

async fn rpc_continued_session(
    client: &RpcClient,
    workspace: &str,
    start: &Start,
) -> Result<Option<String>> {
    if start.last {
        let listed: SessionsListResult = client
            .sessions_list(SessionsListParams {
                workspace: Some(workspace.to_owned()),
                all: Some(false),
                include_archived: None,
                config: None,
                origin: None,
            })
            .await
            .map_err(rpc_error)?;
        return Ok(Some(
            listed
                .sessions
                .into_iter()
                .rfind(|s| s.bot_instructions.is_none())
                .map(|s| s.session_id)
                .ok_or("no sessions in this workspace")?,
        ));
    }
    match start.session.as_deref() {
        Some(reference) => {
            let resolved: SessionResolveResult = client
                .request(
                    "session/resolve",
                    SessionResolveParams {
                        reference: reference.to_owned(),
                        origin: None,
                    },
                )
                .await
                .map_err(rpc_error)?;
            Ok(Some(resolved.session_id))
        }
        None => Ok(None),
    }
}

async fn pick_bot(
    client: &RpcClient,
    workspace: Option<String>,
) -> Result<Option<(String, String)>> {
    use std::io::{self, Write};

    fn prompt(label: &str) -> io::Result<Option<String>> {
        eprint!("{label}");
        io::stderr().flush()?;
        let mut line = String::new();
        if io::stdin().read_line(&mut line)? == 0 {
            return Ok(None);
        }
        Ok(Some(line.trim_end_matches(['\r', '\n']).to_owned()))
    }

    let registered: WorkspaceListResult = client
        .request("workspace/list", WorkspaceListParams { origin: None })
        .await
        .map_err(rpc_error)?;
    let workspace = workspace.filter(|ws| registered.workspaces.contains(ws));
    let bots = client
        .sessions_list(SessionsListParams {
            all: Some(true),
            ..Default::default()
        })
        .await
        .map_err(rpc_error)?
        .sessions
        .into_iter()
        .filter(|s| {
            s.bot_instructions.is_some()
                && (s.bot_scope != Some(BotScope::Workspace)
                    || workspace.as_ref() == Some(&s.workspace))
        })
        .collect::<Vec<_>>();

    loop {
        eprintln!("\nBots");
        for (index, bot) in bots.iter().enumerate() {
            let name = bot.name.as_deref().unwrap_or(&bot.session_id);
            let scope = if bot.bot_scope == Some(BotScope::Workspace) {
                "当前工作区"
            } else {
                "全局"
            };
            eprintln!("  {}. [{scope}] {}", index + 1, name);
        }
        eprintln!("  n. 新建全局 Bot（共用 bots/shared 工作区）");
        if let Some(ws) = &workspace {
            eprintln!("  w. 新建当前工作区 Bot（{ws}）");
        } else {
            eprintln!("  工作区 Bot 需要已登记的工作区，可用 --workspace 指定。");
        }
        eprintln!("  q. 退出");

        let Some(choice) = prompt("> ")? else {
            return Ok(None);
        };
        match choice.trim() {
            "q" | "Q" | "" => return Ok(None),
            "n" | "N" | "w" | "W" => {
                let bot_workspace = if choice.trim().eq_ignore_ascii_case("w") {
                    let Some(ws) = &workspace else { continue };
                    Some(ws)
                } else {
                    None
                };
                let Some(name) = prompt("名称（留空取消） ")? else {
                    return Ok(None);
                };
                let name = name.trim();
                if name.is_empty() {
                    continue;
                }

                eprintln!("长期职责（单独输入 . 结束）");
                let mut lines = Vec::new();
                loop {
                    let Some(line) = prompt("  ")? else {
                        return Ok(None);
                    };
                    if line == "." {
                        break;
                    }
                    lines.push(line);
                }

                let created = client
                    .request::<_, SessionCreateResult>(
                        "bot/create",
                        serde_json::json!({
                            "name": name,
                            "instructions": lines.join("\n"),
                            "workspace": bot_workspace,
                        }),
                    )
                    .await
                    .map_err(rpc_error)?;
                return Ok(Some((
                    created.workspace.ok_or("bot workspace missing")?,
                    created.session_id,
                )));
            }
            value => {
                if let Some(bot) = value
                    .parse::<usize>()
                    .ok()
                    .and_then(|number| number.checked_sub(1))
                    .and_then(|index| bots.get(index))
                {
                    return Ok(Some((bot.workspace.clone(), bot.session_id.clone())));
                }
                eprintln!("请选择编号或菜单中的字母。");
            }
        }
    }
}

async fn collect_workspaces(
    client: &RpcClient,
    cfg_arg: Option<&str>,
) -> Result<(Vec<(String, usize)>, Vec<SessionSummary>)> {
    let ws_list: WorkspaceListResult = client
        .request("workspace/list", WorkspaceListParams { origin: None })
        .await
        .map_err(rpc_error)?;
    let mut listed: SessionsListResult = client
        .sessions_list(SessionsListParams {
            workspace: None,
            all: Some(true),
            include_archived: None,
            config: cfg_arg.map(str::to_owned),
            origin: None,
        })
        .await
        .map_err(rpc_error)?;
    listed.sessions.retain(|s| s.bot_instructions.is_none());
    let mut workspaces: Vec<(String, usize)> = Vec::new();
    let mut index_by_path: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for s in listed.sessions.iter().rev() {
        if let Some(&idx) = index_by_path.get(&s.workspace) {
            workspaces[idx].1 += 1;
        } else {
            let idx = workspaces.len();
            index_by_path.insert(s.workspace.clone(), idx);
            workspaces.push((s.workspace.clone(), 1));
        }
    }
    let mut trusted = ws_list.workspaces;
    trusted.sort();
    for path in trusted {
        if !index_by_path.contains_key(&path) {
            index_by_path.insert(path.clone(), workspaces.len());
            workspaces.push((path, 0));
        }
    }
    Ok((workspaces, listed.sessions))
}

async fn resolve_target_workspace_and_session(
    client: &RpcClient,
    global: &Global,
    target: &RpcTarget,
    start: &Start,
    cfg_arg: Option<&str>,
) -> Result<(String, Option<String>)> {
    if global.workspace.is_none() {
        if let Some(reference) = start.session.as_deref() {
            let resolved: SessionResolveResult = client
                .request(
                    "session/resolve",
                    SessionResolveParams {
                        reference: reference.to_owned(),
                        origin: None,
                    },
                )
                .await
                .map_err(rpc_error)?;
            let shown: Value = client
                .request(
                    "session/show",
                    SessionIdParams {
                        session_id: resolved.session_id.clone(),
                        workspace: None,
                        config: cfg_arg.map(str::to_owned),
                        origin: None,
                    },
                )
                .await
                .map_err(rpc_error)?;
            let ws = shown["workspace"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("session has no workspace")?
                .to_owned();
            return Ok((ws, Some(resolved.session_id)));
        }
        if start.last && target.is_remote() {
            let listed: SessionsListResult = client
                .sessions_list(SessionsListParams {
                    workspace: None,
                    all: Some(true),
                    include_archived: None,
                    config: cfg_arg.map(str::to_owned),
                    origin: None,
                })
                .await
                .map_err(rpc_error)?;
            let last = listed
                .sessions
                .into_iter()
                .rfind(|s| s.parent.is_none() && s.bot_instructions.is_none())
                .ok_or("no sessions on remote daemon")?;
            return Ok((last.workspace, Some(last.session_id)));
        }
    }
    let ws = workspace_arg(global, target, true)?.unwrap();
    let session = rpc_continued_session(client, &ws, start).await?;
    Ok((ws, session))
}

fn usage_error(message: &str) -> ! {
    Cli::command()
        .error(ErrorKind::InvalidValue, message)
        .exit()
}

fn load_log_config(path: Option<&Path>, quiet_stderr: bool) -> praxis::config::Log {
    match praxis::config::load_log(path) {
        Ok(cfg) => cfg,
        Err(error) => {
            if !quiet_stderr {
                eprintln!(
                    "{} {} {error}",
                    cli_style::Style::stderr().bold(&format!("{}:", program_name())),
                    cli_style::Style::stderr().warn("warning:")
                );
            }
            praxis::config::Log::default()
        }
    }
}

fn action_forbids_stdout_logs(action: Option<&Action>, is_tui: bool) -> bool {
    if is_tui {
        return true;
    }
    match action {
        None => false,
        Some(Action::Exec(args)) => args.json,
        Some(Action::Sessions { json, .. }) => *json,
        Some(Action::Skill { json, .. }) => *json,
        Some(Action::Search { json, jsonl, .. }) => *json || *jsonl,
        Some(Action::History {
            op: HistoryOp::Around { json, .. },
        }) => *json,
        Some(Action::Handoff {
            op: HandoffOp::Create { json, .. } | HandoffOp::Show { json, .. },
        }) => *json,
        Some(Action::Agent {
            op: AgentOp::List { json } | AgentOp::Create { json, .. },
        }) => *json,
        Some(Action::Artifacts {
            op: ArtifactsOp::Read { json, .. },
        }) => *json,
        Some(Action::Forum { op }) => match op {
            ForumOp::List { json, .. }
            | ForumOp::Show { json, .. }
            | ForumOp::Post { json, .. }
            | ForumOp::Reply { json, .. }
            | ForumOp::Update { json, .. }
            | ForumOp::Delete { json, .. } => *json,
        },
        Some(Action::Logs { .. } | Action::Acp | Action::Open { .. } | Action::External { .. }) => {
            true
        }
        #[cfg(feature = "web")]
        Some(Action::Web(args)) => args.ready_json,
        Some(Action::Daemon(DaemonAction::Status { json })) => *json,
        #[cfg(feature = "local")]
        Some(Action::Daemon(DaemonAction::Proxy | DaemonAction::Schema)) => true,
        #[cfg(feature = "local")]
        Some(Action::Mcp { json, command }) => {
            *json || matches!(command, Some(McpAction::Serve { .. }))
        }
        #[cfg(feature = "local")]
        Some(Action::Session { op, .. }) => matches!(
            op,
            SessionOp::Show { json: true }
                | SessionOp::Context { json: true }
                | SessionOp::Usage { json: true }
                | SessionOp::Reply { json: true }
                | SessionOp::Artifacts { json: true, .. }
                | SessionOp::Export { json: true, .. }
                | SessionOp::Jobs { json: true }
                | SessionOp::Pending { json: true }
                | SessionOp::Delivery { json: true, .. }
                | SessionOp::Model { json: true, .. }
                | SessionOp::Effort { json: true, .. }
                | SessionOp::Goal { json: true, .. }
                | SessionOp::Archive { json: true }
                | SessionOp::Unarchive { json: true }
                | SessionOp::Todo {
                    action: TodoAction::Show { json: true },
                }
                | SessionOp::Worktree(WorktreeOp::Show)
        ),
        #[cfg(feature = "local")]
        Some(
            Action::ImportPreview { json, .. }
            | Action::Import { json, .. }
            | Action::Models { json, .. }
            | Action::Doctor { json }
            | Action::Auth(AuthAction::Status { json })
            | Action::Config(ConfigAction::Show { json, .. })
            | Action::Schedule(ScheduleAction::List { json, .. }),
        ) => *json,
        #[cfg(feature = "local")]
        Some(Action::Skills { json, action }) => {
            *json
                || matches!(
                    action,
                    Some(SkillsAction::List { json: true } | SkillsAction::Read { json: true, .. })
                )
        }
        _ => false,
    }
}

fn cli() -> Result<ExitCode> {
    let Cli {
        mut global,
        start,
        list_sessions,
        list_workspaces,
        prompt,
        action,
    } = Cli::parse();
    #[cfg(feature = "local")]
    if let Some(Action::Document) = action {
        let input = serde_json::from_reader(io::stdin().lock())?;
        let value = praxis_documents::execute(input)?;
        serde_json::to_writer(io::stdout().lock(), &value)?;
        return Ok(ExitCode::SUCCESS);
    }
    // The sandbox launcher reads no configuration and needs no HOME.
    #[cfg(feature = "local")]
    if let Some(Action::Sandbox(args)) = action {
        praxis::sandbox::run(args)?;
        return Ok(ExitCode::FAILURE);
    }
    if (list_sessions || list_workspaces) && action.is_some() {
        usage_error("--list-sessions and --list-workspaces cannot be used with a subcommand");
    }
    // `grill` and `chat` both open the TUI with their own start options merged
    // over the root command's.
    #[cfg(feature = "local")]
    let (mut start, prompt, inline, action) = match action {
        Some(Action::Grill { start: own, topic }) => (
            own.merge(start),
            Some(praxis::grill_prompt(&topic.join(" "))),
            false,
            None,
        ),
        Some(Action::Chat {
            start: own,
            question,
        }) => (
            own.merge(start),
            (!question.is_empty()).then(|| question.join(" ")),
            true,
            None,
        ),
        action => (start, prompt, false, action),
    };
    #[cfg(not(feature = "local"))]
    let inline = false;
    #[cfg(not(feature = "local"))]
    let mut start = start;
    if start.session.is_some() && start.last {
        usage_error("--session and --last cannot be used together");
    }
    let target = resolve_target(&global)?;
    #[cfg(feature = "local")]
    if let Some(Action::Init {
        global: for_global,
        update,
    }) = &action
    {
        return init_files(&global, *for_global, *update);
    }
    #[cfg(feature = "local")]
    let is_host = matches!(action, Some(Action::Host(_)));
    #[cfg(not(feature = "local"))]
    let is_host = false;
    #[cfg(feature = "local")]
    let is_mcp_serve = matches!(
        action,
        Some(Action::Mcp {
            command: Some(McpAction::Serve { .. }),
            ..
        })
    );
    let is_logs = matches!(action, Some(Action::Logs { .. }));
    let terminal = io::stdin().is_terminal() && io::stdout().is_terminal();
    let bots = matches!(action, Some(Action::Bots));
    let action = action.filter(|_| !bots);
    let is_tui = (matches!(action, None | Some(Action::Open { .. }))
        || terminal
            && matches!(
                action,
                Some(Action::External {
                    op: ExternalOp::Resume { .. }
                })
            ))
        && !list_sessions
        && !list_workspaces;
    let forbid_stdout_logs = action_forbids_stdout_logs(action.as_ref(), is_tui);
    if !is_host && !is_logs && std::env::var_os("PRAXIS_HOST").is_none() {
        let local_cfg = global.config.as_deref().filter(|_| !target.is_remote());
        let mut log_cfg = load_log_config(local_cfg, is_tui);
        if is_tui {
            log_cfg.stderr_level = Some("off".to_owned());
        }
        #[cfg(all(feature = "local", feature = "web"))]
        let default_stderr_level = if matches!(
            action,
            Some(Action::Daemon(DaemonAction::Run | DaemonAction::Proxy))
                | Some(Action::Mcp {
                    command: Some(McpAction::Serve { .. }),
                    ..
                })
                | Some(Action::Acp)
                | Some(Action::Web(_))
        ) {
            "warn"
        } else {
            "off"
        };
        #[cfg(all(feature = "local", not(feature = "web")))]
        let default_stderr_level = if matches!(
            action,
            Some(Action::Daemon(DaemonAction::Run | DaemonAction::Proxy))
                | Some(Action::Mcp {
                    command: Some(McpAction::Serve { .. }),
                    ..
                })
                | Some(Action::Acp)
        ) {
            "warn"
        } else {
            "off"
        };
        #[cfg(all(not(feature = "local"), feature = "web"))]
        let default_stderr_level = if matches!(action, Some(Action::Acp) | Some(Action::Web(_))) {
            "warn"
        } else {
            "off"
        };
        #[cfg(all(not(feature = "local"), not(feature = "web")))]
        let default_stderr_level = if matches!(action, Some(Action::Acp)) {
            "warn"
        } else {
            "off"
        };
        #[cfg(feature = "local")]
        let state_cli = global.state_dir.as_deref();
        #[cfg(not(feature = "local"))]
        let state_cli = None;
        let default_file = praxis::config::resolve_state_dir(state_cli)
            .ok()
            .map(|dir| praxis::logging::default_log_file(&dir));
        if forbid_stdout_logs {
            praxis::logging::init_no_stdout(&log_cfg, default_file, default_stderr_level)?;
        } else {
            praxis::logging::init(&log_cfg, default_file, default_stderr_level)?;
        }
        praxis::logging::install_panic_hook();
    }
    // One local startup creates the global files. `--remote` leaves that to
    // the daemon on the other machine. A turn's `praxis host` inherits
    // `PRAXIS_HOST` and runs in the sandbox, which cannot write the home
    // directory; the process that started the turn already created the files.
    #[cfg(feature = "local")]
    if !is_mcp_serve
        && !target.is_remote()
        && std::env::var_os("PRAXIS_HOST").is_none()
        && let Err(error) = praxis::config::create_global_files(global.config.as_deref())
    {
        eprintln!(
            "{} {} {error}",
            cli_style::Style::stderr().bold("praxis:"),
            cli_style::Style::stderr().warn("warning:")
        );
    }
    if list_sessions {
        sessions(&global, &target, global.workspace.is_none(), false, false)?;
        return Ok(ExitCode::SUCCESS);
    }
    if list_workspaces {
        list_workspaces_cmd(&global, &target)?;
        return Ok(ExitCode::SUCCESS);
    }
    let action = match action {
        Some(Action::External { op }) => match external_command(&global, &target, op)? {
            Some(res) if terminal => {
                global.workspace = Some(PathBuf::from(res.workspace));
                start.session = Some(res.session_id);
                start.last = false;
                None
            }
            Some(res) => {
                out(res.session_id)?;
                return Ok(ExitCode::SUCCESS);
            }
            None => return Ok(ExitCode::SUCCESS),
        },
        action => action,
    };
    if let Some(Action::Open { path, preview }) = &action {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            usage_error("`praxis open` needs a terminal");
        }
        let (ws, open_path) = if target.is_remote() {
            let ws = workspace_arg(&global, &target, true)?
                .ok_or("`praxis open --remote` requires `--workspace`")?;
            (PathBuf::from(ws), path.clone())
        } else {
            let (primary, line, fallback) = praxis::tui::split_path_line(path);
            let candidate = if fallback
                .as_deref()
                .is_some_and(|full| Path::new(full).is_file())
            {
                (fallback.unwrap_or(primary), None)
            } else {
                (primary, line)
            };
            let explicit_ws = global.workspace.as_deref().map(absolutize).transpose()?;
            let abs =
                absolutize(Path::new(&candidate.0)).unwrap_or_else(|_| PathBuf::from(&candidate.0));
            let canon = abs.canonicalize().unwrap_or(abs);
            let cwd = std::env::current_dir()
                .ok()
                .and_then(|d| d.canonicalize().ok());
            let ws = explicit_ws
                .and_then(|w| w.canonicalize().ok().or(Some(w)))
                .or_else(|| cwd.as_ref().filter(|dir| canon.starts_with(dir)).cloned())
                .or_else(|| canon.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from("."));
            let rel = canon
                .strip_prefix(&ws)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(candidate.0);
            let with_line = match candidate.1 {
                Some(line) => format!("{rel}:{line}"),
                None => rel,
            };
            (ws, with_line)
        };
        let tui =
            praxis::config::Tui::load(global.config.as_deref().filter(|_| !target.is_remote()))
                .unwrap_or_default();
        #[cfg(feature = "local")]
        let state_dir = praxis::config::resolve_state_dir(global.state_dir.as_deref())
            .unwrap_or_else(|_| ws.join(".praxis-state"));
        #[cfg(not(feature = "local"))]
        let state_dir = PathBuf::from(".");
        let cfg_path = global
            .config
            .clone()
            .unwrap_or_else(|| state_dir.join("config.toml"));
        let _open_rt = tui_client_runtime()?;
        let client = _open_rt.block_on(connect_required_rpc(&target, true))?;
        let worker_cfg = WorkerConfig {
            workspace: ws,
            tabs_dir: None,
            state_dir,
            config_path: cfg_path,
            config_explicit: global.config.is_some(),
            model: None,
            base_url: None,
            effort: None,
            context_window: 0,
            remote: target.remote_host().map(str::to_owned),
            permissions: praxis::config::Permissions::default(),
            new_permissions: None,
            fullscreen: true,
            quick: false,
            theme: tui.theme,
            images: tui.images,
            max_width: tui.max_width,
        };
        praxis::tui::run_open(target, worker_cfg, tui.density, client, open_path, *preview)?;
        return Ok(ExitCode::SUCCESS);
    }
    let Some(action) = action else {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            usage_error("the TUI needs a terminal; use `praxis exec` in a script");
        }
        #[cfg(feature = "local")]
        if !bots && !target.is_remote() && start.session.is_none() && !start.last {
            let opts = options(&global, Some(&start));
            let trust = prepare_trust_local(&opts)?;
            let config = Config::load_with_trust(opts, None, trust)?;
            let tui = config.tui;
            let worker_cfg = WorkerConfig {
                workspace: config.workspace.clone(),
                tabs_dir: (!inline).then(|| config.state_dir.join("tui-tabs")),
                state_dir: config.state_dir.clone(),
                config_path: config.config_path.clone(),
                config_explicit: config.config_explicit,
                model: config.model.clone(),
                base_url: config.base_url.clone(),
                effort: config.effort.clone(),
                context_window: config.context_window,
                remote: None,
                permissions: config.sandbox.permissions(),
                new_permissions: global.permissions,
                fullscreen: !inline && tui.fullscreen,
                quick: inline,
                theme: tui.theme,
                images: tui.images,
                max_width: tui.max_width,
            };
            let resume_ws = worker_cfg.workspace.clone();
            let resume_cfg = worker_cfg
                .config_explicit
                .then(|| worker_cfg.config_path.clone());
            let resume_state = global.state_dir.as_deref().map(absolutize).transpose()?;
            let (session_id, busy) = run_tui(target, worker_cfg, tui.density, None, None, prompt)?;
            let cmd = session_id.as_deref().and_then(|id| {
                resume_command(
                    program_name(),
                    inline,
                    id,
                    &resume_ws,
                    None,
                    resume_cfg.as_deref(),
                    resume_state.as_deref(),
                    start.model.as_deref(),
                )
            });
            if let Some(block) =
                cli_style::format_resume_exit(busy, cmd.as_deref(), cli_style::Style::stderr())
            {
                eprintln!("{block}");
            }
            return Ok(ExitCode::SUCCESS);
        }
        let cfg_arg = config_arg(&global, &target)?;
        // A remote `--config` names a file over there; this one is local.
        let tui =
            praxis::config::Tui::load(global.config.as_deref().filter(|_| !target.is_remote()))?;
        let rt = tui_client_runtime()?;
        #[cfg(feature = "local")]
        let state_dir_cli = (!target.is_remote()).then_some(global.state_dir.is_some());
        #[cfg(not(feature = "local"))]
        let state_dir_cli = None;
        let (client, ws, session) = if bots {
            let client = rt.block_on(connect_required_rpc(&target, true))?;
            let workspace = if target.is_remote() {
                workspace_arg(&global, &target, false)?
            } else {
                let path = global
                    .workspace
                    .as_deref()
                    .unwrap_or(std::path::Path::new("."));
                path.canonicalize()
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned())
            };
            let Some((ws, id)) = rt.block_on(pick_bot(&client, workspace))? else {
                return Ok(ExitCode::SUCCESS);
            };
            (client, ws, Some(id))
        } else if target.is_remote()
            && global.workspace.is_none()
            && start.session.is_none()
            && !start.last
        {
            let host = target.remote_host().unwrap_or_default().to_owned();
            let (client, workspaces, all_sessions) = rt.block_on(async {
                let client = connect_required_rpc(&target, true).await?;
                let (workspaces, all_sessions) =
                    collect_workspaces(&client, cfg_arg.as_deref()).await?;
                Ok::<_, Box<dyn std::error::Error>>((client, workspaces, all_sessions))
            })?;
            let Some(choice) = pick_remote_target(&host, &workspaces, &all_sessions, tui.theme)?
            else {
                return Ok(ExitCode::SUCCESS);
            };
            match choice {
                RemoteChoice::Workspace(ws) => (client, ws, None),
                RemoteChoice::Session {
                    workspace,
                    session_id,
                } => (client, workspace, Some(session_id)),
            }
        } else {
            rt.block_on(async {
                let client = connect_required_rpc(&target, true).await?;
                let (ws, session) = resolve_target_workspace_and_session(
                    &client,
                    &global,
                    &target,
                    &start,
                    cfg_arg.as_deref(),
                )
                .await?;
                Ok::<_, Box<dyn std::error::Error>>((client, ws, session))
            })?
        };
        let (show_cfg, tabs_dir) = rt.block_on(async {
            if !bots {
                prepare_trust_rpc(&client, &ws).await?;
            }
            let show_cfg: Value = client
                .request(
                    "config/show",
                    ConfigShowParams {
                        workspace: Some(ws.clone()),
                        config: cfg_arg.clone(),
                        sources: Some(false),
                        state_dir_cli,
                        env: None,
                        origin: None,
                    },
                )
                .await
                .map_err(rpc_error)?;
            if let Some(error) = show_cfg["error"].as_str().filter(|error| !error.is_empty()) {
                return Err(error.to_owned().into());
            }
            let resolved_ws = rpc_format::config_field(&show_cfg, "workspace");
            if global.workspace.is_some()
                && let Some(id) = &session
            {
                let _shown: Value = client
                    .request(
                        "session/show",
                        SessionIdParams {
                            session_id: id.clone(),
                            workspace: Some(resolved_ws.to_owned()),
                            config: cfg_arg.clone(),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
            }
            let tabs_dir = match &target {
                #[cfg(feature = "local")]
                RpcTarget::Local { state_dir, .. } => state_dir.join("tui-tabs"),
                RpcTarget::Remote { .. } => {
                    praxis::config::resolve_state_dir(None)?.join("tui-tabs")
                }
            };
            Ok::<_, Box<dyn std::error::Error>>((show_cfg, tabs_dir))
        })?;
        let default_model = match rpc_format::config_field(&show_cfg, "model.name") {
            "" => None,
            s => Some(s.to_owned()),
        };
        let default_effort = match rpc_format::config_field(&show_cfg, "model.effort") {
            "" | "default" => None,
            s => Some(s.to_owned()),
        };
        let context_window = rpc_format::config_field(&show_cfg, "model.context_window")
            .parse::<usize>()
            .unwrap_or(272_000);
        let resolved_ws = rpc_format::config_field(&show_cfg, "workspace");
        let resolved_state = rpc_format::config_field(&show_cfg, "state_dir");
        let resolved_cfg = rpc_format::config_field(&show_cfg, "config");
        let explicit_model = start.model.clone();
        let model = start.model.or(default_model);
        let effort = start.effort.or(default_effort);
        let resume_ws = PathBuf::from(resolved_ws);
        let resume_cfg = cfg_arg.as_deref().map(PathBuf::from);
        #[cfg(feature = "local")]
        let resume_state = if target.is_remote() {
            None
        } else {
            global.state_dir.as_deref().map(absolutize).transpose()?
        };
        #[cfg(not(feature = "local"))]
        let resume_state: Option<PathBuf> = None;
        let resume_remote = target.remote_host().map(str::to_owned);
        let worker_cfg = WorkerConfig {
            workspace: PathBuf::from(resolved_ws),
            state_dir: PathBuf::from(resolved_state),
            tabs_dir: (!inline).then_some(tabs_dir),
            config_path: PathBuf::from(resolved_cfg),
            config_explicit: cfg_arg.is_some(),
            model,
            base_url: start.base_url,
            effort,
            context_window,
            remote: target.remote_host().map(str::to_owned),
            permissions: Permissions {
                sandbox: SandboxMode::parse(rpc_format::config_field(&show_cfg, "sandbox.mode"))
                    .unwrap_or_default(),
                approval: serde_json::from_value(
                    rpc_format::config_field(&show_cfg, "sandbox.approval").into(),
                )
                .unwrap_or_default(),
                network: rpc_format::config_field(&show_cfg, "sandbox.network")
                    .parse::<bool>()
                    .ok(),
                gpu: rpc_format::config_field(&show_cfg, "sandbox.gpu")
                    .parse::<bool>()
                    .ok(),
                writable_roots: serde_json::from_str(rpc_format::config_field(
                    &show_cfg,
                    "sandbox.writable_roots",
                ))
                .ok(),
            },
            new_permissions: global.permissions,
            fullscreen: !inline && tui.fullscreen,
            quick: inline,
            theme: tui.theme,
            images: tui.images,
            max_width: tui.max_width,
        };
        let (session_id, busy) = run_tui(
            target,
            worker_cfg,
            tui.density,
            Some(client),
            session,
            prompt,
        )?;
        let cmd = session_id.as_deref().and_then(|id| {
            resume_command(
                program_name(),
                inline,
                id,
                &resume_ws,
                resume_remote.as_deref(),
                resume_cfg.as_deref(),
                resume_state.as_deref(),
                explicit_model.as_deref(),
            )
        });
        if let Some(block) =
            cli_style::format_resume_exit(busy, cmd.as_deref(), cli_style::Style::stderr())
        {
            eprintln!("{block}");
        }
        return Ok(ExitCode::SUCCESS);
    };

    let opts = options(&global, None);
    #[cfg(feature = "local")]
    let cfg_arg = config_arg(&global, &target)?;
    match action {
        Action::Bots | Action::Open { .. } => unreachable!("handled before session startup"),
        Action::External { .. } => unreachable!("handled before session startup"),
        Action::Exec(args) => return exec_command(&global, &target, args),
        #[cfg(feature = "local")]
        Action::Session { id, op } => return session_command(&global, &target, &id, op),
        #[cfg(feature = "local")]
        Action::ImportPreview {
            source,
            workspace,
            json,
        } => {
            return import_preview_command(&global, &target, &source, workspace.as_deref(), json);
        }
        #[cfg(feature = "local")]
        Action::Import {
            source,
            workspace,
            yes,
            json,
        } => {
            return import_command(&global, &target, &source, workspace.as_deref(), yes, json);
        }
        Action::Sessions {
            all,
            archived,
            json,
        } => sessions(&global, &target, all, archived, json)?,
        Action::Agent { op } => agent_command(&global, &target, op)?,
        #[cfg(feature = "local")]
        Action::Groups => groups(&global, &target)?,
        #[cfg(feature = "local")]
        Action::Group { name, op } => return group_command(&global, &target, &name, op),
        #[cfg(feature = "local")]
        Action::Models { refresh, json } => {
            let ws = workspace_arg(&global, &target, false)?;
            let mut res: Value = runtime()?.block_on(async {
                let client = connect_required_rpc(&target, true).await?;
                client
                    .request(
                        "models/list",
                        ModelsListParams {
                            refresh: Some(refresh),
                            workspace: ws,
                            config: cfg_arg,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                if let Some(obj) = res.as_object_mut() {
                    obj.remove("report");
                }
                out_json(&res)?;
            } else {
                out(cli_style::style_key_value_lines(
                    res["report"].as_str().unwrap_or_default(),
                    cli_style::Style::stdout(),
                ))?;
            }
        }
        #[cfg(feature = "local")]
        Action::Auth(AuthAction::Login {
            provider,
            account,
            custom,
            base_url,
            api,
        }) => {
            if let Some(host) = target.remote_host() {
                usage_error(&format!(
                    "remote login is not supported; run `praxis auth login` directly on {host}"
                ));
            }
            let command = match provider {
                _ if custom => AuthCommand::LoginCustom {
                    provider,
                    account,
                    base_url,
                    api,
                },
                Some(provider) => AuthCommand::Login { provider, account },
                None => unreachable!("clap requires <PROVIDER> without --custom"),
            };
            auth_action(opts, command)?;
        }
        #[cfg(feature = "local")]
        Action::Auth(AuthAction::Use { provider, account }) => {
            if let Some(host) = target.remote_host() {
                usage_error(&format!(
                    "remote auth use is not supported; run `praxis auth use {provider}` directly on {host}"
                ));
            }
            auth_action(opts, AuthCommand::Use { provider, account })?;
        }
        #[cfg(feature = "local")]
        Action::Auth(AuthAction::Logout { provider, account }) => {
            if let Some(host) = target.remote_host() {
                usage_error(&format!(
                    "remote logout is not supported; run `praxis auth logout {provider}` directly on {host}"
                ));
            }
            auth_action(opts, AuthCommand::Logout { provider, account })?;
        }
        #[cfg(feature = "local")]
        Action::Auth(AuthAction::Status { json }) => {
            let res: AuthStatusResult = runtime()?.block_on(async {
                let client = connect_required_rpc(&target, true).await?;
                client
                    .request(
                        "auth/status",
                        AuthStatusParams {
                            config: cfg_arg,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                out_json(&serde_json::to_value(&res)?)?;
            } else {
                out(cli_style::style_key_value_lines(
                    &rpc_format::auth_report(&res),
                    cli_style::Style::stdout(),
                ))?;
            }
        }
        #[cfg(feature = "local")]
        Action::Skills { json, action } => match action {
            Some(SkillsAction::Read {
                name,
                json: read_json,
            }) => skill_read_command(&global, &target, &name, json || read_json)?,
            Some(SkillsAction::List { json: list_json }) => {
                skills_list_command(&global, &target, cfg_arg, json || list_json)?
            }
            None => skills_list_command(&global, &target, cfg_arg, json)?,
        },
        Action::Skill { name, json } => skill_read_command(&global, &target, &name, json)?,
        #[cfg(feature = "local")]
        Action::Mcp {
            command: Some(McpAction::Serve { session }),
            ..
        } => {
            if global.remote.is_some() {
                usage_error("--remote cannot run `mcp serve`");
            }
            let state_dir = praxis::config::resolve_state_dir(global.state_dir.as_deref())?;
            let workspace = global.workspace.as_deref().map(absolutize).transpose()?;
            runtime()?.block_on(praxis::mcp_server::serve(state_dir, session, workspace))?;
        }
        #[cfg(feature = "local")]
        Action::Mcp {
            json,
            command: None,
        } => {
            let ws = workspace_arg(&global, &target, false)?;
            let res: Value = runtime()?.block_on(async {
                let client = connect_required_rpc(&target, true).await?;
                client
                    .request(
                        "mcp/list",
                        WorkspaceConfigParams {
                            workspace: ws,
                            config: cfg_arg,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                out_json(&res)?;
            } else {
                out(cli_style::style_key_value_lines(
                    &rpc_format::mcp_report(&res),
                    cli_style::Style::stdout(),
                ))?;
            }
        }
        #[cfg(feature = "local")]
        Action::Trust(action) => {
            let set = match action {
                TrustAction::All { value } => {
                    let result: WorkspaceTrustDefaultResult = runtime()?.block_on(async {
                        let client = connect_required_rpc(&target, true).await?;
                        client
                            .request(
                                "workspace/trustDefault",
                                json!({"set": value.map(|v|v=="on")}),
                            )
                            .await
                            .map_err(rpc_error)
                    })?;
                    out(format!(
                        "trust all: {} (explicit project decisions take precedence)",
                        if result.trust_all { "on" } else { "off" }
                    ))?;
                    return Ok(ExitCode::SUCCESS);
                }
                TrustAction::Status => None,
                TrustAction::Allow => Some(true),
                TrustAction::Deny => Some(false),
            };
            let ws = workspace_arg(&global, &target, true)?.unwrap();
            let res: WorkspaceTrustResult = runtime()?.block_on(async {
                let client = connect_required_rpc(&target, true).await?;
                client
                    .request(
                        "workspace/trust",
                        WorkspaceTrustParams {
                            workspace: ws.clone(),
                            set,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            let word = rpc_format::trust_word(res.trust);
            out(format!("{}: {ws}", cli_style::Style::stdout().status(word)))?;
        }
        #[cfg(feature = "local")]
        Action::Config(ConfigAction::Show { sources, json }) => {
            let ws = workspace_arg(&global, &target, false)?;
            let explicit_cfg = explicit_config_arg(&global, &target)?;
            let env = if target.is_remote() {
                None
            } else {
                let env_cfg = std::env::var("PRAXIS_CONFIG")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .map(|p| {
                        absolutize(Path::new(&p)).map(|abs| abs.to_string_lossy().into_owned())
                    })
                    .transpose()?;
                let env_non_empty =
                    |var: &str| std::env::var(var).ok().filter(|s| !s.trim().is_empty());
                Some(ConfigEnvParams {
                    config: env_cfg,
                    state_dir: std::env::var("PRAXIS_STATE_DIR").ok(),
                    model: std::env::var("PRAXIS_MODEL").ok(),
                    base_url: std::env::var("PRAXIS_BASE_URL").ok(),
                    log: env_non_empty("PRAXIS_LOG"),
                    rust_log: env_non_empty("RUST_LOG"),
                    log_file: env_non_empty("PRAXIS_LOG_FILE"),
                    log_file_level: env_non_empty("PRAXIS_LOG_FILE_LEVEL"),
                    log_stderr: env_non_empty("PRAXIS_LOG_STDERR"),
                    log_stdout: env_non_empty("PRAXIS_LOG_STDOUT"),
                })
            };
            #[cfg(feature = "local")]
            let state_dir_cli = (!target.is_remote()).then_some(global.state_dir.is_some());
            #[cfg(not(feature = "local"))]
            let state_dir_cli = None;
            let res: Value = runtime()?.block_on(async {
                let client = connect_required_rpc(&target, true).await?;
                client
                    .request(
                        "config/show",
                        ConfigShowParams {
                            workspace: ws,
                            config: explicit_cfg,
                            sources: Some(sources),
                            state_dir_cli,
                            env,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if let Some(error) = res["error"].as_str().filter(|error| !error.is_empty()) {
                return Err(error.to_owned().into());
            }
            if json {
                out_json(&res["fields"])?;
            } else {
                out(cli_style::style_key_value_lines(
                    res["report"].as_str().unwrap_or_default(),
                    cli_style::Style::stdout(),
                ))?;
            }
        }
        #[cfg(feature = "local")]
        Action::Daemon(DaemonAction::Schema) => {
            out_json(&praxis::rpc::schema::document())?;
        }
        #[cfg(feature = "local")]
        Action::Daemon(DaemonAction::Proxy) => {
            if target.is_remote() {
                usage_error("--remote cannot run `daemon proxy`");
            }
            let state = praxis::config::resolve_state_dir(opts.state_dir.as_deref())?;
            praxis::rpc::proxy::run(&state, global.config.as_deref())?;
        }
        Action::Daemon(DaemonAction::Status { json }) => {
            #[cfg(feature = "local")]
            let status: Option<DaemonStatusResult> = if target.is_remote() {
                Some(runtime()?.block_on(async {
                    let client = connect_required_rpc(&target, false).await?;
                    client.daemon_status().await.map_err(rpc_error)
                })?)
            } else {
                let state = praxis::config::resolve_state_dir(opts.state_dir.as_deref())?;
                runtime()?.block_on(praxis::rpc::client::status_local(&state))?
            };
            #[cfg(not(feature = "local"))]
            let status: Option<DaemonStatusResult> = Some(runtime()?.block_on(async {
                let client = connect_required_rpc(&target, false).await?;
                client.daemon_status().await.map_err(rpc_error)
            })?);
            match status {
                Some(status) if json => out_json(&serde_json::to_value(&status)?)?,
                Some(status) => out(cli_style::style_daemon_status(
                    &rpc_format::daemon_status_report(&status),
                    cli_style::Style::stdout(),
                ))?,
                None if json => out_json(&Value::Null)?,
                None => out(cli_style::Style::stdout().warn("daemon is not running"))?,
            }
        }
        Action::Daemon(op) => {
            if target.is_remote() {
                match op {
                    DaemonAction::Stop { force } => {
                        if force {
                            usage_error("daemon stop --force is local only");
                        }
                        runtime()?.block_on(async {
                            let client = connect_required_rpc(&target, false).await?;
                            client.daemon_stop().await.map_err(rpc_error)
                        })?;
                        out(cli_style::Style::stdout().ok("daemon stopped"))?;
                    }
                    #[cfg(feature = "local")]
                    DaemonAction::Status { .. }
                    | DaemonAction::Start
                    | DaemonAction::Restart { .. }
                    | DaemonAction::Run
                    | DaemonAction::Proxy
                    | DaemonAction::Schema => {
                        usage_error("--remote only supports `daemon status` and `daemon stop`");
                    }
                    #[cfg(not(feature = "local"))]
                    DaemonAction::Status { .. } => {
                        unreachable!()
                    }
                }
            } else {
                #[cfg(feature = "local")]
                {
                    let state = praxis::config::resolve_state_dir(opts.state_dir.as_deref())?;
                    let (op, force) = match op {
                        DaemonAction::Run => {
                            return daemon::serve(&state, global.config.as_deref())
                                .map(|()| ExitCode::SUCCESS);
                        }
                        DaemonAction::Start => ("start", false),
                        DaemonAction::Stop { force } => ("stop", force),
                        DaemonAction::Restart { force } => ("restart", force),
                        DaemonAction::Status { .. }
                        | DaemonAction::Proxy
                        | DaemonAction::Schema => {
                            unreachable!()
                        }
                    };
                    let msg = daemon::manage(&state, op, global.config.as_deref(), force)?;
                    out(cli_style::style_daemon_manage(
                        &msg,
                        cli_style::Style::stdout(),
                    ))?;
                }
                #[cfg(not(feature = "local"))]
                unreachable!("non-local build requires --remote");
            }
        }
        Action::Search {
            query,
            exclude_bots,
            limit,
            kind,
            session,
            project,
            group,
            exclude,
            since,
            until,
            sort,
            before,
            json,
            jsonl,
        } => search_command(
            &target,
            SearchArgs {
                query: query.join(" "),
                workspace: if global.workspace.is_some() {
                    workspace_arg(&global, &target, false)?
                } else {
                    None
                },
                exclude_bots,
                limit,
                kind,
                session,
                project,
                group,
                exclude,
                since,
                until,
                sort,
                before,
                json,
                jsonl,
            },
        )?,
        Action::History { op } => match op {
            HistoryOp::Around {
                session,
                seq,
                before,
                after,
                json,
            } => history_around_command(&target, &session, seq, before, after, json)?,
        },
        Action::Handoff { op } => match op {
            HandoffOp::Create {
                session,
                through_seq,
                before,
                after,
                files,
                format,
                note,
                output,
                json,
            } => handoff_create_command(
                &global,
                &target,
                HandoffCreateArgs {
                    session,
                    through_seq,
                    before,
                    after,
                    files,
                    format,
                    note,
                    output,
                    json,
                },
            )?,
            HandoffOp::Show { id, session, json } => {
                handoff_show_command(&target, &id, session.as_deref(), json)?
            }
        },
        Action::Artifacts { op } => match op {
            ArtifactsOp::Read {
                reference,
                session,
                output,
                json,
            } => artifacts_read_command(
                &target,
                &reference,
                session.as_deref(),
                output.as_deref(),
                json,
            )?,
        },
        Action::Forum { op } => forum_command(&global, &target, op)?,
        Action::Memory { op } => memory_command(&global, &target, op)?,
        Action::Ports { op } => ports_command(&global, &target, op)?,
        Action::Logs {
            lines,
            follow,
            level,
            grep,
            exclude,
            target: log_target,
            since,
            until,
            bridge,
            stderr,
            path,
        } => {
            logs_command(
                &global,
                &target,
                LogsArgs {
                    lines,
                    follow,
                    level,
                    grep,
                    exclude,
                    target: log_target,
                    since,
                    until,
                    bridge,
                    stderr,
                    path_only: path,
                },
            )?;
        }
        #[cfg(feature = "local")]
        Action::Init { .. } => unreachable!("init returns before the command match"),
        #[cfg(feature = "local")]
        Action::Doctor { json } => {
            let ws = workspace_arg(&global, &target, false)?;
            let remote = target.is_remote();
            let rt = runtime()?;
            let rpc_result = rt.block_on(async {
                let client = if remote {
                    Some(connect_required_rpc(&target, false).await?)
                } else {
                    connect_rpc(&target, false).await?
                };
                match client {
                    Some(client) => {
                        let value: Value = client
                            .request(
                                "doctor/run",
                                DoctorRunParams {
                                    workspace: ws,
                                    config: cfg_arg,
                                    session_id: None,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(rpc_error)?;
                        Ok::<_, praxis::rpc::client::ClientTransportError>(Some(value))
                    }
                    None => Ok(None),
                }
            })?;
            let (value, failed) = match rpc_result {
                Some(value) => {
                    let failed = !value["ok"].as_bool().unwrap_or(false);
                    (value, failed)
                }
                #[cfg(feature = "local")]
                None => {
                    let report = praxis::diagnostics::run(opts);
                    (report.json(), report.failed())
                }
                #[cfg(not(feature = "local"))]
                None => unreachable!("remote target always connects or errors"),
            };
            if json {
                out_json(&value)?;
            } else {
                out(cli_style::style_doctor(
                    &rpc_format::doctor_report(&value),
                    cli_style::Style::stdout(),
                ))?;
            }
            if failed {
                return Ok(ExitCode::FAILURE);
            }
        }
        #[cfg(feature = "local")]
        Action::Relay(action) => {
            let RpcTarget::Local { state_dir, config } = target else {
                return Err("manage the relay on the daemon host".into());
            };
            runtime()?.block_on(praxis::relay::run(action, &state_dir, config.as_deref()))?;
        }
        Action::Acp => praxis::acp::run(target, opts)?,
        #[cfg(feature = "web")]
        Action::Web(args) => {
            let default_workspace = global
                .workspace
                .as_ref()
                .map(|p| {
                    if target.is_remote() {
                        p.display().to_string()
                    } else {
                        std::fs::canonicalize(p)
                            .unwrap_or_else(|_| p.clone())
                            .display()
                            .to_string()
                    }
                })
                .or_else(|| {
                    (!target.is_remote())
                        .then(|| {
                            std::env::current_dir().ok().map(|p| {
                                std::fs::canonicalize(&p).unwrap_or(p).display().to_string()
                            })
                        })
                        .flatten()
                });
            runtime()?.block_on(praxis::web_ui::run(args, target, default_workspace))?;
        }
        #[cfg(feature = "local")]
        Action::Host(action) => praxis::host::run(action)?,
        #[cfg(feature = "local")]
        Action::Grill { .. } | Action::Chat { .. } => unreachable!(),
        #[cfg(feature = "local")]
        Action::Schedule(op) => schedule_command(&global, &target, op)?,
        #[cfg(feature = "local")]
        Action::Sandbox(_) | Action::Document => unreachable!("handled before the target"),
    }
    Ok(ExitCode::SUCCESS)
}

fn exit_code(outcome: Outcome) -> ExitCode {
    let bin = program_name();
    let s = cli_style::Style::stderr();
    match outcome {
        Outcome::Completed => ExitCode::SUCCESS,
        Outcome::Failed(reason) => {
            eprintln!("{} {reason}", s.error_bold(&format!("{bin}:")));
            ExitCode::FAILURE
        }
        Outcome::Cancelled(reason) => {
            eprintln!("{} {reason}", s.warn(&format!("{bin}:")));
            ExitCode::from(3)
        }
    }
}

fn exec_command(global: &Global, target: &RpcTarget, args: Exec) -> Result<ExitCode> {
    #[cfg(feature = "local")]
    if args.foreground && target.is_remote() {
        usage_error("--remote cannot be combined with --foreground");
    }
    let text = if args.prompt == "-" {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text)?;
        text
    } else {
        args.prompt
    };
    let op = TurnOp::Message(text);
    if op.check().is_err() {
        usage_error("the message is empty");
    }
    let interrupt = Interrupt::install()?;
    let mut printer = Printer::new(args.json, !args.json);
    let mut confirm = Confirmer::new(args.yes);
    #[cfg(feature = "local")]
    let foreground = args.foreground;
    #[cfg(not(feature = "local"))]
    let foreground = false;
    let run = if foreground {
        #[cfg(feature = "local")]
        {
            let opts = options(global, Some(&args.start));
            let trust = prepare_trust_local(&opts)?;
            let config = Config::load_with_trust(opts, Some(CatalogUse::Turn), trust)?;
            let session = local_continued_session(&config, &args.start)?;
            exec::foreground(
                &config,
                session.as_deref(),
                op,
                &mut printer,
                &mut confirm,
                Some(&interrupt),
                global.permissions.clone(),
            )
        }
        #[cfg(not(feature = "local"))]
        unreachable!()
    } else {
        let cfg_path = config_arg(global, target)?;
        let cfg_ref = cfg_path.as_deref().map(Path::new);
        let rt = runtime()?;
        rt.block_on(async {
            let client = connect_required_rpc(target, true).await?;
            let (ws, mut session) = resolve_target_workspace_and_session(
                &client,
                global,
                target,
                &args.start,
                cfg_path.as_deref(),
            )
            .await?;
            prepare_trust_rpc(&client, &ws).await?;
            if session.is_none()
                && let Some(ref permissions) = global.permissions
            {
                let created: SessionCreateResult = client
                    .request(
                        "session/create",
                        SessionCreateParams {
                            workspace: ws.clone(),
                            model: args.start.model.clone(),
                            effort: args.start.effort.clone(),
                            base_url: args.start.base_url.clone(),
                            config: cfg_path.clone(),
                            backend: None,
                            profile: None,
                            worktree: None,
                            branch: None,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                let id = created.session_id;
                let _: ControlApplyResult = client
                    .request(
                        "control/apply",
                        ControlApplyParams {
                            session_id: id.clone(),
                            control: permissions.clone().into(),
                            workspace: Some(ws.clone()),
                            base_url: args.start.base_url.clone(),
                            config: cfg_path.clone(),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                session = Some(id);
            }
            exec::run_turn_rpc(
                target,
                client,
                Path::new(&ws),
                session.as_deref(),
                op,
                args.start.model,
                args.start.effort,
                args.start.base_url,
                cfg_ref,
                &mut printer,
                &mut confirm,
                Some(&interrupt),
            )
            .await
        })
    };
    if interrupt.fired() {
        return Ok(ExitCode::from(130));
    }
    run?;
    Ok(exit_code(printer.finish()?))
}

fn list_workspaces_cmd(global: &Global, target: &RpcTarget) -> Result<()> {
    let cfg_arg = config_arg(global, target)?;
    let (workspaces, _) = runtime()?.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        collect_workspaces(&client, cfg_arg.as_deref()).await
    })?;
    let s = cli_style::Style::stdout();
    if s.enabled() {
        let rows: Vec<Vec<cli_style::TableCell>> = workspaces
            .into_iter()
            .map(|(path, count)| {
                vec![
                    (
                        path,
                        cli_style::accent_cell as fn(cli_style::Style, &str) -> String,
                    ),
                    (format!("{count}"), cli_style::dim_cell),
                ]
            })
            .collect();
        if !rows.is_empty() {
            out(cli_style::table_lines(&["WORKSPACE", "SESSIONS"], &rows, s))?;
        }
    } else {
        for (path, count) in workspaces {
            out(format!("{path}\t{count} sessions"))?;
        }
    }
    Ok(())
}

#[cfg(feature = "local")]
#[derive(Subcommand)]
enum McpAction {
    /// Serve Praxis collaboration tools and skills as a stdio MCP server for external ACP agents
    Serve {
        /// Praxis session ID bound as caller identity
        #[arg(long, value_name = "SESSION_ID")]
        session: String,
    },
}

#[cfg(feature = "local")]
#[derive(Subcommand)]
enum SkillsAction {
    /// List available skills
    List {
        #[arg(long)]
        json: bool,
    },
    /// Read a skill's instructions without needing a daemon
    Read {
        name: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum HistoryOp {
    /// Read events surrounding a sequence number (read-only)
    Around {
        session: String,
        seq: i64,
        #[arg(long, default_value_t = 20)]
        before: i64,
        #[arg(long, default_value_t = 20)]
        after: i64,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ExternalOp {
    /// List external sessions
    List {
        #[arg(value_parser = ["codex", "agy"])]
        source: String,
    },
    /// Read a page of the transcript, starting with the newest messages by default
    Open {
        #[arg(value_parser = ["codex", "agy"])]
        source: String,
        id: String,
        /// Cursor printed by the previous page
        #[arg(long)]
        before: Option<usize>,
        /// Maximum number of messages to show
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Create an independent copy, optionally in --workspace
    Import {
        #[arg(value_parser = ["codex", "agy"])]
        source: String,
        id: String,
    },
    /// Continue the original conversation in the TUI
    Resume {
        #[arg(value_parser = ["codex", "agy"])]
        source: String,
        id: String,
    },
}

fn external_command(
    global: &Global,
    target: &RpcTarget,
    op: ExternalOp,
) -> Result<Option<ExternalImportResult>> {
    let resume = matches!(&op, ExternalOp::Resume { .. });
    runtime()?.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        match op {
            ExternalOp::List { source } => {
                let res: ExternalListResult = client
                    .request(
                        "external/list",
                        ExternalListParams {
                            source,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                for session in res.sessions {
                    let child = if session.child { " [child]" } else { "" };
                    let unavailable = if session.available {
                        ""
                    } else {
                        " [unavailable]"
                    };
                    out(format!(
                        "{}\t{}\t{}{}{}",
                        external_terminal_text(&session.id),
                        external_terminal_text(&session.workspace),
                        external_terminal_text(&session.title),
                        child,
                        unavailable,
                    ))?;
                }
            }
            ExternalOp::Open {
                source,
                id,
                before,
                limit,
            } => {
                let res: ExternalReadResult = client
                    .request(
                        "external/read",
                        ExternalReadParams {
                            source,
                            id,
                            before,
                            limit,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                for message in res.messages {
                    out(format!(
                        "[{}] {}\n{}\n",
                        external_terminal_text(&message.at),
                        external_terminal_text(&message.role),
                        external_terminal_text(&message.text),
                    ))?;
                }
                if res.before > 0 {
                    eprintln!("Show older messages with --before {}.", res.before);
                }
            }
            ExternalOp::Import { source, id } | ExternalOp::Resume { source, id } => {
                let workspace = if !resume && global.workspace.is_some() {
                    workspace_arg(global, target, false)?
                } else {
                    None
                };
                let res: ExternalImportResult = client
                    .request(
                        "external/import",
                        ExternalImportParams {
                            config: config_arg(global, target)?,
                            source,
                            id,
                            workspace,
                            resume,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                if resume {
                    return Ok(Some(res));
                }
                out(res.session_id)?;
            }
        }
        Ok(None)
    })
}

fn external_terminal_text(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\t' | '\n'))
        .collect()
}

fn handoff_format_arg(raw: &str) -> std::result::Result<HandoffFormat, String> {
    match raw {
        "prompt" => Ok(HandoffFormat::Prompt),
        "bundle" => Ok(HandoffFormat::Bundle),
        other => Err(format!(
            "invalid format {other:?}: expected prompt or bundle"
        )),
    }
}

#[derive(Subcommand)]
enum HandoffOp {
    /// Create an immutable handoff snapshot for a session (defaults to latest in this workspace)
    Create {
        /// Session id, prefix, or nickname
        session: Option<String>,
        #[arg(long)]
        through_seq: Option<i64>,
        #[arg(long)]
        before: Option<i64>,
        #[arg(long)]
        after: Option<i64>,
        #[arg(long = "file")]
        files: Vec<String>,
        #[arg(long, value_parser = handoff_format_arg)]
        format: Option<HandoffFormat>,
        #[arg(long)]
        note: Option<String>,
        /// Write the ready-to-paste handoff prompt to a file
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Inspect an immutable handoff snapshot by ID
    Show {
        id: String,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ArtifactsOp {
    /// Read an archived artifact by ID or reference (no truncation)
    Read {
        reference: String,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ForumOp {
    /// List posts on the global forum
    List {
        #[arg(long)]
        category: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        search: Option<String>,
        #[arg(short = 'n', long)]
        limit: Option<usize>,
        #[arg(long)]
        json: bool,
    },
    /// Show a forum post and its replies
    Show {
        post_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Create a new forum post (reads stdin if --body and --body-file are omitted)
    Post {
        title: String,
        #[arg(long, conflicts_with = "body_file")]
        body: Option<String>,
        #[arg(long, value_name = "PATH", conflicts_with = "body")]
        body_file: Option<PathBuf>,
        #[arg(long)]
        category: Option<String>,
        #[arg(long = "tag", value_name = "TAG")]
        tag: Vec<String>,
        #[arg(long)]
        author_name: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Reply to a forum post (reads stdin if --body and --body-file are omitted)
    Reply {
        post_id: String,
        #[arg(long, conflicts_with = "body_file")]
        body: Option<String>,
        #[arg(long, value_name = "PATH", conflicts_with = "body")]
        body_file: Option<PathBuf>,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        author_name: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Update a forum post's status, pin state, or category
    Update {
        post_id: String,
        #[arg(long)]
        status: Option<String>,
        #[arg(long, conflicts_with = "unpin")]
        pin: bool,
        #[arg(long, conflicts_with = "pin")]
        unpin: bool,
        #[arg(long)]
        category: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Delete a forum post
    Delete {
        post_id: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum MemoryOp {
    /// List active memories and recall settings
    List {
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(short = 'n', long)]
        limit: Option<usize>,
        #[arg(long)]
        json: bool,
    },
    /// Search memories by query
    Search {
        #[arg(required = true)]
        query: Vec<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(short = 'n', long)]
        limit: Option<usize>,
        #[arg(long)]
        json: bool,
    },
    /// Create a new memory record
    Add {
        title: String,
        content: String,
        #[arg(long, default_value = "project")]
        scope: String,
        #[arg(long, default_value = "fact")]
        kind: String,
        #[arg(long)]
        pin: bool,
        #[arg(long = "tag", value_name = "TAG")]
        tag: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Set memory recall mode (auto, pinned, or off)
    Mode {
        mode: String,
        #[arg(long)]
        json: bool,
    },
    /// Pin a memory by ID
    Pin {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Unpin a memory by ID
    Unpin {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Delete a memory by ID
    Delete {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Distill memories from a session's committed history
    Digest {
        session_id: String,
        #[arg(long)]
        global: bool,
        #[arg(long)]
        preview: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum PortsOp {
    /// Forward a local loopback port through the daemon
    Forward {
        port: u16,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List active forwarded ports
    List {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Close a forwarded port by ID
    Close {
        id: String,
        #[arg(long)]
        json: bool,
    },
}

fn search_sort_arg(raw: &str) -> std::result::Result<SearchSort, String> {
    match raw {
        "recent" => Ok(SearchSort::Recent),
        "relevance" => Ok(SearchSort::Relevance),
        other => Err(format!(
            "invalid sort {other:?}: expected recent or relevance"
        )),
    }
}

struct SearchArgs {
    workspace: Option<String>,
    exclude_bots: bool,
    query: String,
    limit: i64,
    kind: Vec<String>,
    session: Option<String>,
    project: Option<String>,
    group: Option<String>,
    exclude: Vec<String>,
    since: Option<String>,
    until: Option<String>,
    sort: SearchSort,
    before: Option<i64>,
    json: bool,
    jsonl: bool,
}

fn search_command(target: &RpcTarget, args: SearchArgs) -> Result<()> {
    let style = cli_style::Style::stdout();
    let res: SessionSearchResult = runtime()?.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        let session_id = match args.session {
            Some(reference) => {
                let resolved: SessionResolveResult = client
                    .request(
                        "session/resolve",
                        SessionResolveParams {
                            reference,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                Some(resolved.session_id)
            }
            None => None,
        };
        let params = SessionSearchParams {
            query: args.query,
            scope: SearchScope {
                workspace: args.workspace,
                include_bots: args.exclude_bots.then_some(false),
                session_ids: None,
                session_id,
                project: args.project,
                group: args.group,
            },
            kinds: (!args.kind.is_empty()).then_some(args.kind),
            before: args.before,
            limit: Some(args.limit),
            origin: None,
            exclude: args.exclude,
            since: args.since,
            until: args.until,
            sort: Some(args.sort),
        };
        client
            .request("session/search", params)
            .await
            .map_err(rpc_error)
    })?;
    if args.json {
        out_json(&serde_json::to_value(&res)?)?;
        return Ok(());
    }
    if args.jsonl {
        for hit in &res.items {
            out(serde_json::to_string(hit)?)?;
        }
        return Ok(());
    }
    if res.items.is_empty() {
        out(style.dim("no matches"))?;
        return Ok(());
    }
    for (i, hit) in res.items.iter().enumerate() {
        if i > 0 {
            out("")?;
        }
        out(cli_style::style_search_hit(hit, style))?;
    }
    if let Some(next) = res.next_before {
        out(style.dim(&format!("more results: --before {next}")))?;
    }
    Ok(())
}

fn history_around_command(
    target: &RpcTarget,
    raw_session: &str,
    seq: i64,
    before: i64,
    after: i64,
    json: bool,
) -> Result<()> {
    let style = cli_style::Style::stdout();
    let res: SessionHistoryAroundResult = runtime()?.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        let resolved: SessionResolveResult = client
            .request(
                "session/resolve",
                SessionResolveParams {
                    reference: raw_session.to_owned(),
                    origin: None,
                },
            )
            .await
            .map_err(rpc_error)?;
        client
            .request(
                "session/historyAround",
                SessionHistoryAroundParams {
                    session_id: resolved.session_id,
                    seq,
                    before: Some(before),
                    after: Some(after),
                    origin: None,
                },
            )
            .await
            .map_err(rpc_error)
    })?;
    if json {
        out_json(&serde_json::to_value(&res)?)?;
    } else {
        out(cli_style::style_history_window(&res, style))?;
    }
    Ok(())
}

#[cfg(feature = "local")]
fn skills_list_command(
    global: &Global,
    target: &RpcTarget,
    cfg_arg: Option<String>,
    json: bool,
) -> Result<()> {
    let ws = workspace_arg(global, target, false)?;
    let res: Value = runtime()?.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        client
            .request(
                "skills/list",
                WorkspaceConfigParams {
                    workspace: ws,
                    config: cfg_arg,
                    origin: None,
                },
            )
            .await
            .map_err(rpc_error)
    })?;
    if json {
        out_json(&res)?;
    } else {
        out(cli_style::style_key_value_lines(
            &rpc_format::skills_report(&res),
            cli_style::Style::stdout(),
        ))?;
    }
    Ok(())
}

fn write_exact_text(text: &str) -> Result<()> {
    let mut stdout = io::stdout();
    stdout.write_all(text.as_bytes())?;
    if !text.ends_with('\n') {
        stdout.write_all(b"\n")?;
    }
    Ok(())
}

fn skill_read_command(global: &Global, target: &RpcTarget, name: &str, json: bool) -> Result<()> {
    if let Some(text) = praxis::read_builtin_skill(name) {
        if json {
            out_json(&json!({
                "name": name,
                "scope": "builtin",
                "path": format!("builtin:{name}"),
                "text": text,
            }))?;
        } else {
            write_exact_text(text)?;
        }
        return Ok(());
    }
    #[cfg(feature = "local")]
    {
        if target.is_remote() {
            usage_error("reading non-builtin skills is not supported with --remote");
        }
        let opts = options(global, None);
        let trust = prepare_trust_local(&opts)?;
        let config = Config::load_with_trust(opts, None, trust)?;
        let value = praxis::skills::Skills::from_config(&config).read(name)?;
        if json {
            out_json(&value)?;
        } else {
            write_exact_text(value["text"].as_str().unwrap_or_default())?;
        }
        Ok(())
    }
    #[cfg(not(feature = "local"))]
    {
        let _ = (global, target);
        Err(format!("unknown built-in skill: {name}").into())
    }
}

struct HandoffCreateArgs {
    session: Option<String>,
    through_seq: Option<i64>,
    before: Option<i64>,
    after: Option<i64>,
    files: Vec<String>,
    format: Option<HandoffFormat>,
    note: Option<String>,
    output: Option<PathBuf>,
    json: bool,
}

fn write_atomic_noclobber(path: &Path, content: &str, handoff_id: &str) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(content.as_bytes())?;
    file.persist_noclobber(path).map_err(|e| {
        format!(
            "handoff {handoff_id} was created, but failed to write {} (existing files are not overwritten): {}",
            path.display(),
            e.error
        )
    })?;
    Ok(())
}

fn handoff_create_command(
    global: &Global,
    target: &RpcTarget,
    args: HandoffCreateArgs,
) -> Result<()> {
    let ws = if args.session.is_none() {
        Some(workspace_arg(global, target, true)?.unwrap())
    } else {
        None
    };
    let res: HandoffResult = runtime()?.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        let session_id = match args.session {
            Some(reference) => {
                let resolved: SessionResolveResult = client
                    .request(
                        "session/resolve",
                        SessionResolveParams {
                            reference,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                resolved.session_id
            }
            None => rpc_continued_session(
                &client,
                ws.as_deref().unwrap(),
                &Start {
                    last: true,
                    ..Default::default()
                },
            )
            .await?
            .ok_or("no sessions in this workspace")?,
        };
        let created: HandoffResult = client
            .request(
                "session/handoff",
                SessionHandoffParams {
                    session_id,
                    through_seq: args.through_seq,
                    before: args.before,
                    after: args.after,
                    files: args.files,
                    format: args.format,
                    note: args.note,
                    origin: None,
                },
            )
            .await
            .map_err(rpc_error)?;
        Ok::<_, Box<dyn std::error::Error>>(created)
    })?;
    if let Some(path) = args.output.as_deref() {
        write_atomic_noclobber(path, &res.prompt, &res.handoff_id)?;
    }
    if args.json {
        out_json(&serde_json::to_value(&res)?)?;
    } else if let Some(path) = args.output.as_deref() {
        out(format!(
            "handoff {} saved to {} ({} artifacts)",
            res.handoff_id,
            path.display(),
            res.artifacts.len()
        ))?;
    } else {
        let mut stdout = io::stdout();
        stdout.write_all(res.prompt.as_bytes())?;
        if !res.prompt.ends_with('\n') {
            stdout.write_all(b"\n")?;
        }
    }
    Ok(())
}

fn handoff_show_command(
    target: &RpcTarget,
    id: &str,
    raw_session: Option<&str>,
    json: bool,
) -> Result<()> {
    let res: HandoffResult = runtime()?.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        let session_id = match raw_session {
            Some(reference) => {
                let resolved: SessionResolveResult = client
                    .request(
                        "session/resolve",
                        SessionResolveParams {
                            reference: reference.to_owned(),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                Some(resolved.session_id)
            }
            None => None,
        };
        client
            .request(
                "session/handoffRead",
                SessionHandoffReadParams {
                    handoff_id: id.to_owned(),
                    session_id,
                    origin: None,
                },
            )
            .await
            .map_err(rpc_error)
    })?;
    if json {
        out_json(&serde_json::to_value(&res)?)?;
    } else {
        let mut stdout = io::stdout();
        stdout.write_all(res.prompt.as_bytes())?;
        if !res.prompt.ends_with('\n') {
            stdout.write_all(b"\n")?;
        }
    }
    Ok(())
}

fn artifacts_read_command(
    target: &RpcTarget,
    reference: &str,
    raw_session: Option<&str>,
    output: Option<&Path>,
    json: bool,
) -> Result<()> {
    let content = runtime()?.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        let session_id = match raw_session {
            Some(raw) => {
                let resolved: SessionResolveResult = client
                    .request(
                        "session/resolve",
                        SessionResolveParams {
                            reference: raw.to_owned(),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                Some(resolved.session_id)
            }
            None => None,
        };
        exec::artifacts::read_all(&client, session_id.as_deref(), reference, output, json).await
    })?;
    let mut stdout = io::stdout();
    stdout.write_all(content.as_bytes())?;
    if json && !content.ends_with('\n') {
        stdout.write_all(b"\n")?;
    }
    Ok(())
}

fn read_forum_body(body: Option<String>, body_file: Option<PathBuf>) -> Result<String> {
    if let Some(path) = body_file {
        return Ok(std::fs::read_to_string(&path)?);
    }
    match body {
        Some(text) if text != "-" => Ok(text),
        _ => {
            let mut text = String::new();
            io::stdin().read_to_string(&mut text)?;
            Ok(text)
        }
    }
}

fn forum_cli_author() -> (&'static str, Option<String>) {
    match std::env::var("PRAXIS_SESSION") {
        Ok(id) if !id.trim().is_empty() => ("agent", Some(id.trim().to_owned())),
        _ => ("user", None),
    }
}

fn forum_author_label(author_name: &str, author_session_id: Option<&str>) -> String {
    match author_session_id.filter(|s| !s.is_empty()) {
        Some(sid) if author_name != sid => format!("{author_name} ({sid})"),
        _ => author_name.to_owned(),
    }
}

fn forum_command(global: &Global, target: &RpcTarget, op: ForumOp) -> Result<()> {
    let style = cli_style::Style::stdout();
    match op {
        ForumOp::List {
            category,
            status,
            tag,
            search,
            limit,
            json,
        } => {
            let res: ForumListResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .forum_list(ForumListParams {
                        category,
                        status,
                        tag,
                        workspace: None,
                        search,
                        limit,
                        offset: None,
                        origin: None,
                    })
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            if res.posts.is_empty() {
                out(style.dim("no forum posts"))?;
                return Ok(());
            }
            if style.enabled() {
                let rows: Vec<Vec<cli_style::TableCell>> = res
                    .posts
                    .iter()
                    .map(|p| {
                        let author =
                            forum_author_label(&p.author_name, p.author_session_id.as_deref());
                        let title = if p.pinned {
                            format!("[pin] {}", p.title)
                        } else {
                            p.title.clone()
                        };
                        vec![
                            (
                                p.id.clone(),
                                cli_style::accent_cell as fn(cli_style::Style, &str) -> String,
                            ),
                            (p.category.clone(), cli_style::dim_cell),
                            (p.status.clone(), cli_style::status_cell),
                            (p.reply_count.to_string(), cli_style::dim_cell),
                            (author, cli_style::dim_cell),
                            (title, cli_style::plain_cell),
                        ]
                    })
                    .collect();
                out(cli_style::table_lines(
                    &["ID", "CATEGORY", "STATUS", "REPLIES", "AUTHOR", "TITLE"],
                    &rows,
                    style,
                ))?;
            } else {
                for p in &res.posts {
                    let author = forum_author_label(&p.author_name, p.author_session_id.as_deref());
                    out(format!(
                        "{}\t{}\t{}\t{}\t{}\t{}",
                        p.id, p.category, p.status, p.reply_count, author, p.title
                    ))?;
                }
            }
        }
        ForumOp::Show { post_id, json } => {
            let res: ForumGetResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .forum_get(ForumGetParams {
                        post_id,
                        origin: None,
                    })
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            let post = &res.post;
            let author = forum_author_label(&post.author_name, post.author_session_id.as_deref());
            out(format!(
                "{} {}",
                style.bold(&post.title),
                style.dim(&format!("({})", post.id))
            ))?;
            out(format!(
                "category: {}  status: {}  author: {author}",
                post.category,
                style.status(&post.status)
            ))?;
            if !post.tags.is_empty() {
                out(format!("tags: {}", post.tags.join(", ")))?;
            }
            if let Some(ws) = post.workspace.as_deref().filter(|s| !s.is_empty()) {
                out(format!("workspace: {ws}"))?;
            }
            if !post.body.is_empty() {
                out(format!("\n{}", post.body))?;
            }
            if !res.replies.is_empty() {
                out(format!("\n--- Replies ({}) ---", res.replies.len()))?;
                for r in &res.replies {
                    let r_author =
                        forum_author_label(&r.author_name, r.author_session_id.as_deref());
                    let parent = r
                        .parent_reply_id
                        .as_deref()
                        .map(|p| format!(" -> {p}"))
                        .unwrap_or_default();
                    out(format!(
                        "\n[{}] {r_author}{parent}:\n{}",
                        style.accent(&r.id),
                        r.body
                    ))?;
                }
            }
        }
        ForumOp::Post {
            title,
            body,
            body_file,
            category,
            tag,
            author_name,
            json,
        } => {
            let body = read_forum_body(body, body_file)?;
            let (author_kind, author_session_id) = forum_cli_author();
            let workspace = workspace_arg(global, target, false)?;
            let res: ForumCreatePostResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .forum_post(ForumCreatePostParams {
                        title,
                        body,
                        category,
                        tags: tag,
                        workspace,
                        author_kind: Some(author_kind.to_owned()),
                        author_session_id,
                        author_name,
                        origin: None,
                    })
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            out(&res.post.id)?;
        }
        ForumOp::Reply {
            post_id,
            body,
            body_file,
            parent,
            author_name,
            json,
        } => {
            let body = read_forum_body(body, body_file)?;
            let (author_kind, author_session_id) = forum_cli_author();
            let res: ForumCreateReplyResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .forum_reply(ForumCreateReplyParams {
                        post_id,
                        body,
                        parent_reply_id: parent,
                        author_kind: Some(author_kind.to_owned()),
                        author_session_id,
                        author_name,
                        origin: None,
                    })
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            out(&res.reply.id)?;
        }
        ForumOp::Update {
            post_id,
            status,
            pin,
            unpin,
            category,
            json,
        } => {
            let pinned = if pin {
                Some(true)
            } else if unpin {
                Some(false)
            } else {
                None
            };
            let res: ForumUpdatePostResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .forum_update(ForumUpdatePostParams {
                        post_id,
                        title: None,
                        body: None,
                        category,
                        tags: None,
                        pinned,
                        status,
                        origin: None,
                    })
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            out(format!("updated {} ({})", res.post.id, res.post.status))?;
        }
        ForumOp::Delete { post_id, json } => {
            let res: ForumDeletePostResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .forum_delete(ForumDeletePostParams {
                        post_id: post_id.clone(),
                        origin: None,
                    })
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            if res.deleted {
                out(format!("deleted {post_id}"))?;
            } else {
                out(format!("not found: {post_id}"))?;
            }
        }
    }
    Ok(())
}

async fn resolve_session_arg(client: &RpcClient, reference: &str) -> Result<String> {
    let resolved: SessionResolveResult = client
        .request(
            "session/resolve",
            SessionResolveParams {
                reference: reference.to_owned(),
                origin: None,
            },
        )
        .await
        .map_err(rpc_error)?;
    Ok(resolved.session_id)
}

fn memory_command(global: &Global, target: &RpcTarget, op: MemoryOp) -> Result<()> {
    let style = cli_style::Style::stdout();
    let workspace = workspace_arg(global, target, false)?;
    match op {
        MemoryOp::List {
            scope,
            kind,
            query,
            limit,
            json,
        } => {
            let res: MemoryListResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .request(
                        "memory/list",
                        MemoryListParams {
                            scope,
                            workspace,
                            kind,
                            tag: None,
                            pinned: None,
                            auto_inject: None,
                            query,
                            limit,
                            offset: None,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            out(style.dim(&format!(
                "mode: {}  max_items: {}  max_chars: {}",
                res.settings.mode, res.settings.max_items, res.settings.max_chars
            )))?;
            if res.memories.is_empty() {
                out(style.dim("no memories"))?;
                return Ok(());
            }
            if style.enabled() {
                let rows: Vec<Vec<cli_style::TableCell>> = res
                    .memories
                    .iter()
                    .map(|m| -> Vec<cli_style::TableCell> {
                        let pin = if m.pinned { "★" } else { "" }.to_owned();
                        vec![
                            (m.id.clone(), cli_style::accent_cell),
                            (m.scope.clone(), cli_style::dim_cell),
                            (m.kind.clone(), cli_style::dim_cell),
                            (pin, cli_style::status_cell),
                            (m.title.clone(), cli_style::plain_cell),
                            (m.file_path.clone(), cli_style::dim_cell),
                        ]
                    })
                    .collect();
                out(cli_style::table_lines(
                    &["ID", "SCOPE", "KIND", "PIN", "TITLE", "PATH"],
                    &rows,
                    style,
                ))?;
            } else {
                for m in &res.memories {
                    let pin = if m.pinned { "*" } else { "-" };
                    out(format!(
                        "{}\t{}\t{}\t{}\t{}\t{}",
                        m.id, m.scope, m.kind, pin, m.title, m.file_path
                    ))?;
                }
            }
        }
        MemoryOp::Search {
            query,
            scope,
            kind,
            limit,
            json,
        } => {
            let query = query.join(" ");
            let res: MemorySearchResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .request(
                        "memory/search",
                        MemorySearchParams {
                            query,
                            scope,
                            workspace,
                            kind,
                            limit,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            if res.hits.is_empty() {
                out(style.dim("no matching memories"))?;
                return Ok(());
            }
            if style.enabled() {
                let rows: Vec<Vec<cli_style::TableCell>> = res
                    .hits
                    .iter()
                    .map(|hit| -> Vec<cli_style::TableCell> {
                        let m = &hit.memory;
                        vec![
                            (m.id.clone(), cli_style::accent_cell),
                            (m.scope.clone(), cli_style::dim_cell),
                            (m.kind.clone(), cli_style::dim_cell),
                            (format!("{:.2}", hit.score), cli_style::dim_cell),
                            (m.title.clone(), cli_style::plain_cell),
                            (hit.reason.clone(), cli_style::dim_cell),
                        ]
                    })
                    .collect();
                out(cli_style::table_lines(
                    &["ID", "SCOPE", "KIND", "SCORE", "TITLE", "REASON"],
                    &rows,
                    style,
                ))?;
            } else {
                for hit in &res.hits {
                    let m = &hit.memory;
                    out(format!(
                        "{}\t{}\t{}\t{:.2}\t{}\t{}\t{}",
                        m.id, m.scope, m.kind, hit.score, m.title, hit.reason, m.file_path
                    ))?;
                }
            }
        }
        MemoryOp::Add {
            title,
            content,
            scope,
            kind,
            pin,
            tag,
            json,
        } => {
            let res: MemoryInfo = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                let workspace = if scope.eq_ignore_ascii_case("global") {
                    None
                } else {
                    workspace
                };
                client
                    .request(
                        "memory/create",
                        MemoryCreateParams {
                            scope,
                            workspace,
                            kind,
                            title,
                            content,
                            tags: (!tag.is_empty()).then_some(tag),
                            importance: None,
                            pinned: pin.then_some(true),
                            auto_inject: None,
                            source_session_id: std::env::var("PRAXIS_SESSION")
                                .ok()
                                .filter(|s| !s.trim().is_empty()),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            out(format!("{}  {}  {}", res.id, res.title, res.file_path))?;
        }
        MemoryOp::Mode { mode, json } => {
            let res: MemorySettingsInfo = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .request(
                        "memory/setSettings",
                        MemorySetSettingsParams {
                            mode,
                            max_items: None,
                            max_chars: None,
                            workspace,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            out(format!(
                "mode: {}  max_items: {}  max_chars: {}",
                res.mode, res.max_items, res.max_chars
            ))?;
        }
        MemoryOp::Pin { ref id, json } | MemoryOp::Unpin { ref id, json } => {
            let pinned = matches!(op, MemoryOp::Pin { .. });
            let id = id.clone();
            let res: MemoryInfo = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .request(
                        "memory/update",
                        MemoryUpdateParams {
                            id,
                            scope: None,
                            workspace,
                            kind: None,
                            title: None,
                            content: None,
                            tags: None,
                            importance: None,
                            pinned: Some(pinned),
                            auto_inject: None,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            out(format!(
                "{}  pinned={}  {}",
                res.id, res.pinned, res.file_path
            ))?;
        }
        MemoryOp::Delete { id, json } => {
            let res: MemoryDeleteResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .request(
                        "memory/delete",
                        MemoryIdParams {
                            id: id.clone(),
                            workspace,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            if res.deleted {
                out(format!("deleted {id}"))?;
            } else {
                out(format!("not found: {id}"))?;
            }
        }
        MemoryOp::Digest {
            session_id,
            global: is_global,
            preview,
            json,
        } => {
            let scope = if is_global { "global" } else { "project" }.to_owned();
            let digest_workspace = if !is_global && global.workspace.is_none() {
                None
            } else {
                workspace
            };
            let res: MemoryDigestResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                let session_id = resolve_session_arg(&client, &session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                client
                    .request(
                        "memory/digest",
                        MemoryDigestParams {
                            session_id,
                            scope: Some(scope),
                            save: Some(!preview),
                            workspace: digest_workspace,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            if res.memories.is_empty() {
                out(style.dim("no memories distilled"))?;
                return Ok(());
            }
            let status = if res.saved { "saved" } else { "preview" };
            for m in &res.memories {
                out(format!("[{status}] {}  {}  {}", m.id, m.title, m.file_path))?;
            }
        }
    }
    Ok(())
}

fn ports_command(global: &Global, target: &RpcTarget, op: PortsOp) -> Result<()> {
    let style = cli_style::Style::stdout();
    let workspace = workspace_arg(global, target, false)?;
    match op {
        PortsOp::Forward {
            port,
            label,
            session,
            json,
        } => {
            let res: ForwardedPortInfo = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                let session_id = match session {
                    Some(raw) => Some(
                        resolve_session_arg(&client, &raw)
                            .await
                            .map_err(|e| e.to_string())?,
                    ),
                    None => None,
                };
                client
                    .request(
                        "ports/forward",
                        PortsForwardParams {
                            port,
                            label,
                            session_id,
                            workspace,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            let label = res.label.as_deref().unwrap_or("-");
            out(format!(
                "{}  127.0.0.1:{}  {}  {}",
                res.id, res.port, label, res.proxy_path
            ))?;
        }
        PortsOp::List { session, json } => {
            let res: PortsListResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                let session_id = match session {
                    Some(raw) => Some(
                        resolve_session_arg(&client, &raw)
                            .await
                            .map_err(|e| e.to_string())?,
                    ),
                    None => None,
                };
                client
                    .request(
                        "ports/list",
                        PortsListParams {
                            session_id,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            if res.ports.is_empty() {
                out(style.dim("no forwarded ports"))?;
                return Ok(());
            }
            if style.enabled() {
                let rows: Vec<Vec<cli_style::TableCell>> = res
                    .ports
                    .iter()
                    .map(|p| -> Vec<cli_style::TableCell> {
                        vec![
                            (p.id.clone(), cli_style::accent_cell),
                            (format!("127.0.0.1:{}", p.port), cli_style::plain_cell),
                            (
                                p.label.as_deref().unwrap_or("-").to_owned(),
                                cli_style::dim_cell,
                            ),
                            (p.proxy_path.clone(), cli_style::dim_cell),
                        ]
                    })
                    .collect();
                out(cli_style::table_lines(
                    &["ID", "ADDR", "LABEL", "PROXY_PATH"],
                    &rows,
                    style,
                ))?;
            } else {
                for p in &res.ports {
                    let label = p.label.as_deref().unwrap_or("-");
                    out(format!(
                        "{}\t127.0.0.1:{}\t{}\t{}",
                        p.id, p.port, label, p.proxy_path
                    ))?;
                }
            }
        }
        PortsOp::Close { id, json } => {
            let res: ForwardedPortInfo = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .request("ports/close", PortsIdParams { id, origin: None })
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            out(format!("closed {} (127.0.0.1:{})", res.id, res.port))?;
        }
    }
    Ok(())
}

struct LogsArgs {
    lines: usize,
    follow: bool,
    level: Option<String>,
    grep: Vec<String>,
    exclude: Vec<String>,
    target: Option<String>,
    since: Option<String>,
    until: Option<String>,
    bridge: Option<String>,
    stderr: bool,
    path_only: bool,
}

fn logs_command(global: &Global, rpc_target: &RpcTarget, args: LogsArgs) -> Result<()> {
    let style = cli_style::Style::stdout();
    let filter = praxis::logging::LogFilter::build(
        args.level.as_deref(),
        args.target.as_deref(),
        &args.grep,
        &args.exclude,
        args.since.as_deref(),
        args.until.as_deref(),
    )?;
    if rpc_target.is_remote() {
        if args.follow {
            usage_error("--follow is not supported with --remote");
        }
        let res: DaemonLogsResult = runtime()?.block_on(async {
            let client = connect_required_rpc(rpc_target, false).await?;
            client
                .request(
                    "daemon/logs",
                    DaemonLogsParams {
                        lines: (!args.path_only).then_some(args.lines),
                        level: args.level.clone(),
                        bridge: args.bridge.clone(),
                        stderr: args.stderr.then_some(true),
                        grep: args.grep.clone(),
                        exclude: args.exclude.clone(),
                        target: args.target.clone(),
                        since: args.since.clone(),
                        until: args.until.clone(),
                        origin: None,
                    },
                )
                .await
                .map_err(rpc_error)
        })?;
        if args.path_only {
            out(res.path)?;
            return Ok(());
        }
        if !res.exists {
            out(style.warn(&format!("no log file at {}", res.path)))?;
            return Ok(());
        }
        for line in res.lines {
            out(cli_style::style_log_line_with_highlights(
                &line, style, &args.grep,
            ))?;
        }
        return Ok(());
    }
    #[cfg(feature = "local")]
    {
        let state_dir = praxis::config::resolve_state_dir(global.state_dir.as_deref())?;
        let log_cfg = load_log_config(global.config.as_deref(), false);
        let (display_path, files) = praxis::logging::resolve_target_files(
            &state_dir,
            &log_cfg,
            args.bridge.as_deref(),
            args.stderr,
        )?;
        if args.path_only {
            out(display_path.display())?;
            return Ok(());
        }
        if files.is_empty() && !args.follow {
            out(style.warn(&format!("no log file at {}", display_path.display())))?;
            return Ok(());
        }
        let (initial, mut offset, mut filter_state) =
            praxis::logging::read_tail_lines_filtered_with_state(&files, args.lines, &filter)?;
        for line in initial {
            out(cli_style::style_log_line_with_highlights(
                &line, style, &args.grep,
            ))?;
        }
        if !args.follow {
            return Ok(());
        }
        let mut current_path = files.last().cloned();
        let mut pending = Vec::new();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let (_, latest_files) = praxis::logging::resolve_target_files(
                &state_dir,
                &log_cfg,
                args.bridge.as_deref(),
                args.stderr,
            )?;
            let next_path = latest_files.last().cloned();
            if next_path != current_path {
                if let Some(ref prev_path) = current_path {
                    drain_follow_file(
                        prev_path,
                        &mut offset,
                        &mut pending,
                        &filter,
                        &mut filter_state,
                        style,
                        &args.grep,
                    )?;
                    if !pending.is_empty() {
                        let tail = String::from_utf8_lossy(&pending).into_owned();
                        pending.clear();
                        let raw: Vec<String> = tail.lines().map(str::to_owned).collect();
                        emit_follow_lines(&raw, &filter, &mut filter_state, style, &args.grep)?;
                    }
                }
                current_path = next_path;
                offset = 0;
                filter_state = praxis::logging::FollowFilterState::default();
                pending.clear();
            }
            let Some(ref path) = current_path else {
                continue;
            };
            drain_follow_file(
                path,
                &mut offset,
                &mut pending,
                &filter,
                &mut filter_state,
                style,
                &args.grep,
            )?;
        }
    }
    #[cfg(not(feature = "local"))]
    {
        let _ = (global, filter, args);
        unreachable!("non-local build requires --remote");
    }
}

#[cfg(feature = "local")]
fn emit_follow_lines(
    raw: &[String],
    filter: &praxis::logging::LogFilter,
    filter_state: &mut praxis::logging::FollowFilterState,
    style: cli_style::Style,
    grep: &[String],
) -> Result<()> {
    let filtered = praxis::logging::filter_lines_stateful(raw, filter, filter_state);
    if !filtered.is_empty() {
        for line in filtered {
            out(cli_style::style_log_line_with_highlights(
                &line, style, grep,
            ))?;
        }
        io::stdout().flush()?;
    }
    Ok(())
}

#[cfg(feature = "local")]
fn drain_follow_file(
    path: &Path,
    offset: &mut u64,
    pending: &mut Vec<u8>,
    filter: &praxis::logging::LogFilter,
    filter_state: &mut praxis::logging::FollowFilterState,
    style: cli_style::Style,
    grep: &[String],
) -> Result<()> {
    use std::io::{Seek, SeekFrom};
    let Ok(meta) = std::fs::metadata(path) else {
        return Ok(());
    };
    if meta.len() < *offset {
        *offset = 0;
        *filter_state = praxis::logging::FollowFilterState::default();
        pending.clear();
    }
    if meta.len() > *offset {
        let mut file = std::fs::File::open(path)?;
        file.seek(SeekFrom::Start(*offset))?;
        let read = file.read_to_end(pending)? as u64;
        *offset += read;
        if let Some(last_nl) = pending.iter().rposition(|&b| b == b'\n') {
            let complete = String::from_utf8_lossy(&pending[..last_nl]).into_owned();
            pending.drain(..=last_nl);
            let raw: Vec<String> = complete.lines().map(str::to_owned).collect();
            emit_follow_lines(&raw, filter, filter_state, style, grep)?;
        }
    }
    Ok(())
}

fn agent_command(global: &Global, target: &RpcTarget, op: AgentOp) -> Result<()> {
    let cfg_arg = config_arg(global, target)?;
    match op {
        AgentOp::List { json } => {
            let ws = workspace_arg(global, target, false)?;
            let res: AgentsProfilesResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .request(
                        "agents/profiles",
                        AgentsProfilesParams {
                            workspace: ws,
                            config: cfg_arg,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&res)?);
            }
            if res.profiles.is_empty() {
                out("No ACP agent profiles configured under [agents.profiles.<name>].")?;
                return Ok(());
            }
            let s = cli_style::Style::stdout();
            if s.enabled() {
                let table_rows: Vec<Vec<cli_style::TableCell>> = res
                    .profiles
                    .iter()
                    .map(|p| {
                        vec![
                            (
                                p.id.clone(),
                                cli_style::accent_cell as fn(cli_style::Style, &str) -> String,
                            ),
                            (
                                p.name.clone().unwrap_or_else(|| p.id.clone()),
                                cli_style::plain_cell,
                            ),
                            (p.command.clone(), cli_style::dim_cell),
                        ]
                    })
                    .collect();
                out(cli_style::table_lines(
                    &["PROFILE", "NAME", "COMMAND"],
                    &table_rows,
                    s,
                ))?;
            } else {
                for p in &res.profiles {
                    out(format!(
                        "{}\t{}\t{}",
                        p.id,
                        p.name.as_deref().unwrap_or(&p.id),
                        p.command
                    ))?;
                }
            }
            Ok(())
        }
        AgentOp::Create { profile, json } => {
            let ws = workspace_arg(global, target, true)?
                .ok_or("workspace is required to create an ACP session")?;
            let created: SessionCreateResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .request(
                        "session/create",
                        SessionCreateParams {
                            workspace: ws,
                            model: None,
                            effort: None,
                            base_url: None,
                            config: cfg_arg,
                            backend: Some("acp".into()),
                            profile: Some(profile),
                            worktree: None,
                            branch: None,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                return out_json(&serde_json::to_value(&created)?);
            }
            let label = created
                .name
                .as_deref()
                .map(|n| format!(" ({n})"))
                .unwrap_or_default();
            let badge = created
                .backend_profile
                .as_deref()
                .map(|p| format!(" [acp:{p}]"))
                .unwrap_or_else(|| " [acp]".to_owned());
            out(format!("{}{label}{badge}", created.session_id))
        }
    }
}

fn sessions(
    global: &Global,
    target: &RpcTarget,
    all: bool,
    archived: bool,
    json: bool,
) -> Result<()> {
    let all = all || (target.is_remote() && global.workspace.is_none());
    let ws = workspace_arg(global, target, !all)?;
    let cfg_arg = config_arg(global, target)?;
    let res: SessionsListResult = runtime()?.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        client
            .sessions_list(SessionsListParams {
                workspace: (!all).then_some(ws).flatten(),
                all: Some(all),
                include_archived: archived.then_some(true),
                config: cfg_arg,
                origin: None,
            })
            .await
            .map_err(rpc_error)
    })?;
    let mut rows: Vec<Value> = res
        .sessions
        .into_iter()
        .map(|s| {
            json!({
                "session_id": s.session_id,
                "workspace": s.workspace,
                "last_seq": s.last_seq,
                "state": s.state,
                "turn_id": s.turn_id,
                "pending": s.pending,
                "parent": s.parent,
                "name": s.name,
                "bot_scope": s.bot_scope,
                "backend": s.backend,
                "backend_profile": s.backend_profile,
                "archived_at": s.archived_at,
            })
        })
        .collect();
    rows.sort_by(|left, right| {
        let group = |row: &Value| -> String {
            if let Some(parent) = row["parent"].as_str() {
                parent.to_owned()
            } else {
                row["session_id"].as_str().unwrap_or_default().to_owned()
            }
        };
        let id = |row: &Value| row["session_id"].as_str().unwrap_or_default().to_owned();
        group(left)
            .cmp(&group(right))
            .then(
                left["parent"]
                    .is_null()
                    .cmp(&right["parent"].is_null())
                    .reverse(),
            )
            .then(id(left).cmp(&id(right)))
    });
    if json {
        return out_json(&json!({"sessions": rows}));
    }
    let session_label = |row: &Value| -> Option<String> {
        let mut label = match (
            row["name"].as_str(),
            row["backend"].as_str(),
            row["backend_profile"].as_str(),
        ) {
            (Some(name), Some("acp"), Some(profile)) => Some(format!("{name} [acp:{profile}]")),
            (None, Some("acp"), Some(profile)) => Some(format!("[acp:{profile}]")),
            (Some(name), Some("acp"), None) => Some(format!("{name} [acp]")),
            (None, Some("acp"), None) => Some("[acp]".to_owned()),
            (Some(name), _, _) => Some(name.to_owned()),
            (None, _, _) => None,
        };
        if let (Some(scope), Some(name)) = (row["bot_scope"].as_str(), label.as_mut()) {
            name.push_str(&format!(" [{scope} bot]"));
        }
        if !row["archived_at"].is_null() {
            match label.as_mut() {
                Some(text) => text.push_str(" [archived]"),
                None => label = Some("[archived]".to_owned()),
            }
        }
        label
    };
    let s = cli_style::Style::stdout();
    if s.enabled() && !rows.is_empty() {
        let table_rows: Vec<Vec<cli_style::TableCell>> = rows
            .iter()
            .map(|row| {
                let indent = if row["parent"].is_null() { "" } else { "  " };
                let id = format!("{indent}{}", row["session_id"].as_str().unwrap_or_default());
                vec![
                    (
                        id,
                        cli_style::accent_cell as fn(cli_style::Style, &str) -> String,
                    ),
                    (
                        row["workspace"].as_str().unwrap_or_default().to_owned(),
                        cli_style::dim_cell,
                    ),
                    (row["last_seq"].to_string(), cli_style::dim_cell),
                    (
                        row["state"].as_str().unwrap_or_default().to_owned(),
                        cli_style::status_cell,
                    ),
                    (
                        row["turn_id"].as_str().unwrap_or("-").to_owned(),
                        cli_style::dim_cell,
                    ),
                    (
                        session_label(row).unwrap_or_else(|| "-".to_owned()),
                        cli_style::plain_cell,
                    ),
                    (row["pending"].to_string(), cli_style::dim_cell),
                ]
            })
            .collect();
        out(cli_style::table_lines(
            &[
                "SESSION",
                "WORKSPACE",
                "SEQ",
                "STATE",
                "TURN",
                "NAME",
                "PENDING",
            ],
            &table_rows,
            s,
        ))?;
    } else {
        for row in &rows {
            let indent = if row["parent"].is_null() { "" } else { "  " };
            let name = session_label(row).map_or_else(String::new, |label| format!("\t{label}"));
            out(format!(
                "{indent}{}\t{}\tseq {}\t{}\t{}{name}\tpending {}",
                row["session_id"].as_str().unwrap_or_default(),
                row["workspace"].as_str().unwrap_or_default(),
                row["last_seq"],
                row["state"].as_str().unwrap_or_default(),
                row["turn_id"].as_str().unwrap_or("-"),
                row["pending"],
            ))?;
        }
    }
    Ok(())
}

/// Print a query as JSON or as the text `report` makes.
#[cfg(feature = "local")]
fn query(json: bool, value: Value, text: impl FnOnce(&Value) -> String) -> Result<()> {
    if json {
        out_json(&value)
    } else {
        out(text(&value))
    }
}

#[cfg(feature = "local")]
fn groups(_global: &Global, target: &RpcTarget) -> Result<()> {
    let listed: Result<()> = runtime()?.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        let res: GroupListResult = client
            .request("group/list", GroupListParams { origin: None })
            .await
            .map_err(rpc_error)?;
        if res.groups.is_empty() {
            out("no groups")?;
        } else {
            for group in res.groups {
                out(format!(
                    "{}\t{}\t{}",
                    group.name, group.creator, group.members
                ))?;
            }
        }
        Ok(())
    });
    listed
}

#[cfg(feature = "local")]
fn group_command(
    _global: &Global,
    target: &RpcTarget,
    name: &str,
    op: GroupOp,
) -> Result<ExitCode> {
    let rt = runtime()?;
    let ran: Result<ExitCode> = rt.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        match op {
            GroupOp::Create => {
                let res: GroupGetResult = client
                    .request(
                        "group/get",
                        GroupNameParams {
                            name: name.to_owned(),
                            session_id: String::new(),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                out(format!("group {} creator {}", res.name, res.creator))?;
            }
            GroupOp::Show => {
                let res: GroupMembersResult = client
                    .request(
                        "group/members",
                        GroupNameParams {
                            name: name.to_owned(),
                            session_id: String::new(),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                if res.members.is_empty() {
                    out("no members")?;
                } else {
                    for member in res.members {
                        let id = member["session_id"].as_str().unwrap_or("");
                        let session_name = member["name"].as_str().unwrap_or("");
                        let status = member["status"].as_str().unwrap_or("");
                        out(format!("{id}\t{session_name}\t{status}"))?;
                    }
                }
            }
            GroupOp::Send { text, to, how } => {
                let res: GroupSendResult = client
                    .request(
                        "group/send",
                        GroupSendParams {
                            name: name.to_owned(),
                            to,
                            text,
                            how,
                            notify: None,
                            session_id: String::new(),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                for item in res.sent {
                    out(format!("{}\t{}", item.session_id, item.seq))?;
                }
            }
            GroupOp::Cancel => {
                let res: GroupCancelResult = client
                    .request(
                        "group/cancel",
                        GroupNameParams {
                            name: name.to_owned(),
                            session_id: String::new(),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                if res.cancelled.is_empty() {
                    out("cancelled 0")?;
                } else {
                    for id in res.cancelled {
                        out(format!("cancelled {id}"))?;
                    }
                }
            }
        }
        Ok(ExitCode::SUCCESS)
    });
    ran
}

#[cfg(feature = "local")]
async fn session_job(
    client: &RpcClient,
    session: &str,
    job: &str,
) -> Result<praxis::rpc::types::JobInfo> {
    let info: praxis::rpc::types::JobInfo = client
        .request("jobs/get", json!({"session_id":session,"job_id":job}))
        .await
        .map_err(rpc_error)?;
    if info.session_id != session {
        return Err("job does not belong to this session".into());
    }
    Ok(info)
}

#[cfg(feature = "local")]
fn session_command(
    global: &Global,
    target: &RpcTarget,
    raw_id: &str,
    op: SessionOp,
) -> Result<ExitCode> {
    use SessionOp::*;
    let ws = workspace_arg(global, target, false)?;
    let cfg = config_arg(global, target)?;
    let rt = runtime()?;
    rt.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        let resolved: SessionResolveResult = client
            .request(
                "session/resolve",
                SessionResolveParams {
                    reference: raw_id.to_owned(),
                    origin: None,
                },
            )
            .await
            .map_err(rpc_error)?;
        let id = resolved.session_id.as_str();
        let id_params = || SessionIdParams {
            session_id: id.to_owned(),
            workspace: ws.clone(),
            config: cfg.clone(),
            origin: None,
        };
        let apply_control = |op: ControlOp| {
            let client = Arc::clone(&client);
            let base_url = (!target.is_remote())
                .then(|| std::env::var("PRAXIS_BASE_URL").ok())
                .flatten();
            let params = ControlApplyParams {
                session_id: id.to_owned(),
                control: op,
                workspace: ws.clone(),
                base_url,
                config: cfg.clone(),
                origin: None,
            };
            async move {
                let res: ControlApplyResult = client
                    .request("control/apply", params)
                    .await
                    .map_err(rpc_error)?;
                out(res.report)
            }
        };
        let run_turn = |op: TurnOp, mut confirm: Confirmer| {
            let client = Arc::clone(&client);
            let ws = ws.clone();
            let cfg = cfg.clone();
            async move {
                let shown: Value = client
                    .request(
                        "session/show",
                        SessionIdParams {
                            session_id: id.to_owned(),
                            workspace: ws.clone(),
                            config: cfg.clone(),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                let turn_ws = ws
                    .unwrap_or_else(|| shown["workspace"].as_str().unwrap_or_default().to_owned());
                let mut printer = Printer::new(false, true);
                exec::run_turn_rpc(
                    target,
                    client,
                    Path::new(&turn_ws),
                    Some(id),
                    op,
                    None,
                    None,
                    None,
                    cfg.as_deref().map(Path::new),
                    &mut printer,
                    &mut confirm,
                    None,
                )
                .await?;
                let code = exit_code(printer.finish()?);
                confirm.finish()?;
                Ok::<_, Box<dyn std::error::Error>>(code)
            }
        };

        match op {
            Show { json } => {
                let shown: Value = client
                    .request("session/show", id_params())
                    .await
                    .map_err(rpc_error)?;
                query(json, shown, |v| {
                    cli_style::style_session_show(
                        &rpc_format::session_show_report(v),
                        cli_style::Style::stdout(),
                    )
                })?;
            }
            Context { json } => {
                let value: Value = client
                    .request("session/context", id_params())
                    .await
                    .map_err(rpc_error)?;
                query(json, value, |v| {
                    cli_style::style_context(
                        &rpc_format::context_report(v),
                        cli_style::Style::stdout(),
                    )
                })?;
            }
            Usage { json } => {
                let value: Value = client
                    .request("session/usage", id_params())
                    .await
                    .map_err(rpc_error)?;
                query(json, value, |v| {
                    cli_style::style_usage(
                        &rpc_format::usage_report(v),
                        cli_style::Style::stdout(),
                    )
                })?;
            }
            Reply { json } => {
                let res: SessionReplyResult = client
                    .request("session/reply", id_params())
                    .await
                    .map_err(rpc_error)?;
                if json {
                    out_json(&json!({"session_id": res.session_id, "text": res.text}))?;
                } else {
                    write!(io::stdout(), "{}", res.text)?;
                }
            }
            Artifacts { reference, output, json } => {
                let s = cli_style::Style::stdout();
                if !json && reference.is_none() && output.is_none() && s.enabled() {
                    let list = praxis::exec::artifacts::list(&client, id).await?;
                    out(cli_style::artifact_table(&list.artifacts, s))?;
                } else {
                    out(praxis::exec::artifacts::browse(
                        &client, id, reference.as_deref(), output.as_deref(), json,
                    ).await?)?;
                }
            }
            Jobs { json } => {
                let result: praxis::rpc::types::JobsListResult = client
                    .request("jobs/list", json!({"session_id": id}))
                    .await.map_err(rpc_error)?;
                let s = cli_style::Style::stdout();
                if json {
                    out_json(&json!(result))?;
                } else if result.jobs.is_empty() {
                    out(s.dim("no persistent jobs"))?;
                } else if s.enabled() {
                    let rows: Vec<Vec<cli_style::TableCell>> = result
                        .jobs
                        .into_iter()
                        .map(|job| {
                            vec![
                                (job.id, cli_style::accent_cell as fn(cli_style::Style, &str) -> String),
                                (job.state, cli_style::status_cell),
                                (job.name.unwrap_or_else(|| "-".into()), cli_style::plain_cell),
                                (
                                    job.command.lines().next().unwrap_or_default().to_owned(),
                                    cli_style::dim_cell,
                                ),
                            ]
                        })
                        .collect();
                    out(cli_style::table_lines(&["JOB", "STATE", "NAME", "COMMAND"], &rows, s))?;
                } else {
                    for job in result.jobs {
                        out(format!("{}  {}  {}  {}",job.id, job.state, job.name.as_deref().unwrap_or("-"),job.command.lines().next().unwrap_or_default()))?;
                    }
                }
            }
            JobLog { job, follow, mut offset } => {
                let job = session_job(&client, id, &job).await?;
                loop {
                    let chunk: praxis::rpc::types::JobsReadResult = client
                        .request("jobs/read", json!({"job_id": job.id, "offset": offset}))
                        .await.map_err(rpc_error)?;
                    io::stdout().write_all(chunk.text.as_bytes())?;
                    io::stdout().flush()?;
                    offset = chunk.next_offset;
                    if chunk.eof {
                        if !follow || !chunk.running { break; }
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    }
                }
            }
            JobStop { job } => {
                let job = session_job(&client,id,&job).await?;
                let result: praxis::rpc::types::JobInfo = client
                    .request("jobs/stop", json!({"job_id": job.id}))
                    .await.map_err(rpc_error)?;
                let s = cli_style::Style::stdout();
                out(format!("{}  {}", s.accent(&result.id), s.status(&result.state)))?;
            }
            Pending { json } => {
                let res: SessionPendingResult = client
                    .request("session/pending", id_params())
                    .await
                    .map_err(rpc_error)?;
                if json {
                    out_json(&json!({"session_id": res.session_id, "pending": res.pending}))?;
                } else if res.pending.is_empty() {
                    out("no pending messages")?;
                } else {
                    for entry in res.pending {
                        let status = if entry.retained { "[retained] " } else { "" };
                        match entry.target_turn.filter(|turn| turn != "inbox") {
                            Some(turn) => out(format!(
                                "{status}seq {} · {} ({turn}) · {}",
                                entry.seq, entry.kind, entry.text
                            ))?,
                            None => out(format!(
                                "{status}seq {} · {} · {}",
                                entry.seq, entry.kind, entry.text
                            ))?,
                        }
                    }
                }
            }
            Model { name: None, json } => {
                let shown: Value = client
                    .request("session/show", id_params())
                    .await
                    .map_err(rpc_error)?;
                let model = shown["model"].as_str().map(str::to_owned);
                query(json, json!({"session_id": id, "model": model}), |_| {
                    format!(
                        "model {}",
                        shown["model"].as_str().unwrap_or("not configured")
                    )
                })?;
            }
            Effort { level: None, json } => {
                let shown: Value = client
                    .request("session/show", id_params())
                    .await
                    .map_err(rpc_error)?;
                let effort = shown["effort"].as_str().map(str::to_owned);
                query(
                    json,
                    json!({"session_id": id, "effort": effort.clone()}),
                    |_| Config::effort_report(effort.as_deref()),
                )?;
            }
            Model {
                name: Some(name), ..
            } => apply_control(ControlOp::SetModel(name)).await?,
            Effort {
                level: Some(level), ..
            } => apply_control(ControlOp::SetEffort(level)).await?,
            Permissions { preset } => apply_control(preset.into()).await?,
            Plan { mode } => {
                let target = match mode {
                    Some(raw) => Mode::parse(&raw)?,
                    None => {
                        let shown: Value = client
                            .request("session/show", id_params())
                            .await
                            .map_err(rpc_error)?;
                        Mode::parse(shown["mode"].as_str().unwrap_or("build"))?.toggled()
                    }
                };
                apply_control(ControlOp::SetMode(target)).await?;
            }
            Goal {
                text,
                check,
                clear,
                json,
            } => {
                let clearing = clear || text.as_deref() == Some("clear");
                if clearing {
                    if check.is_some() {
                        usage_error("praxis session goal --check needs goal text");
                    }
                    apply_control(ControlOp::ClearGoal {}).await?;
                } else if let Some(text) = text {
                    if text.trim().is_empty() {
                        usage_error("goal text must not be empty");
                    }
                    apply_control(ControlOp::SetGoal { text, check }).await?;
                } else {
                    if check.is_some() {
                        usage_error("praxis session goal --check needs goal text");
                    }
                    let shown: Value = client
                        .request("session/show", id_params())
                        .await
                        .map_err(rpc_error)?;
                    let goal = shown["goal"].clone();
                    if json {
                        out_json(&json!({"session_id": id, "goal": goal}))?;
                    } else {
                        out(cli_style::style_goal(
                            &rpc_format::goal_report(&goal),
                            cli_style::Style::stdout(),
                        ))?;
                    }
                }
            }
            Auto {
                overnight, mode, interval,
                turns,
                time,
                cost,
                off,
            } => {
                let stopping = off || mode.as_deref() == Some("off");
                if stopping {
                    if overnight || interval.is_some() || turns.is_some()
                        || time.is_some()
                        || cost.is_some()
                        || (off && mode.is_some())
                    {
                        usage_error(
                            "usage: praxis session <ID> auto [--overnight] [--interval DURATION] [--turns N] [--time DURATION] [--cost USD] | off",
                        );
                    }
                    apply_control(ControlOp::StopAuto {}).await?;
                } else if let Some(other) = mode {
                    usage_error(&format!(
                        "unknown auto mode argument {other:?}; expected `off` or --turns/--time/--cost/--interval"
                    ));
                } else {
                    let (turns, time_ms, cost_usd) =
                        praxis::parse_auto_budget(turns, time.as_deref(), cost)
                            .unwrap_or_else(|err| usage_error(&err.to_string()));
                    let interval_ms = praxis::parse_auto_duration(interval.as_deref(), "interval")
                        .unwrap_or_else(|err| usage_error(&err.to_string()));
                    apply_control(ControlOp::StartAuto {
                        interval_ms,
                        turns,
                        time_ms,
                        cost_usd,
                        goal: None,
                        unlimited: false, overnight,
                    })
                    .await?;
                }
            }
            Fork => {
                let res: SessionForkResult = client
                    .request("session/fork", id_params())
                    .await
                    .map_err(rpc_error)?;
                out(res.session_id)?;
            }
            Export {
                output,
                include_artifacts,
                no_artifacts,
                through_turn,
                json,
            } => {
                let abs = std::path::absolute(&output)?;
                let res: praxis::rpc::types::SessionExportResult = client
                    .request(
                        "session/export",
                        praxis::rpc::types::SessionExportParams {
                            session_id: id.to_owned(),
                            output: abs.display().to_string(),
                            include_artifacts: include_artifacts && !no_artifacts,
                            through_turn,
                            workspace: None,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                if json {
                    out_json(&serde_json::to_value(&res)?)?;
                } else {
                    out(format!(
                        "exported {}\nmessages: {}  events: {}  images: {} (missing {})  artifacts: {} (missing {})\nexcluded: decisions={} jobs={} inbox={} watches={} schedules={} permissions={}\n{}",
                        res.output,
                        res.message_count,
                        res.event_count,
                        res.included_images,
                        res.missing_images.len(),
                        res.included_artifacts,
                        res.missing_artifacts.len(),
                        res.excluded.pending_decisions,
                        res.excluded.active_jobs,
                        res.excluded.pending_inbox,
                        res.excluded.watches,
                        res.excluded.schedules,
                        res.excluded.permissions,
                        res.sensitive_content_warning
                    ))?;
                }
            }
            Attach { after } => exec::attach_rpc(target, client, id, after).await?,
            Delivery { seq, json } => {
                let res: praxis::rpc::types::AgentSendResult = client
                    .request(
                        "inbox/delivery",
                        InboxDismissParams {
                            session_id: id.to_owned(),
                            seq,
                            workspace: ws.clone(),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                if json {
                    out_json(&json!(res))?;
                } else {
                    let detail = match (res.turn_id, res.replaced_by) {
                        (Some(turn), _) => format!(" to turn {turn}"),
                        (_, Some(next)) => format!(" by seq {next}"),
                        _ => String::new(),
                    };
                    out(format!("session {id} seq {seq} {}{detail}", res.state))?;
                }
            }
            Cancel { turn } => {
                let res: TurnCancelResult = client
                    .request(
                        "turn/cancel",
                        TurnCancelParams {
                            session_id: id.to_owned(),
                            turn_id: turn,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                out(format!("cancelled session {id} turn {}", res.turn_id))?;
            }
            Queue { text, replace } => {
                let res: InboxQueueResult = client
                    .request(
                        "inbox/queue",
                        InboxQueueParams {
                            images: Vec::new(),
                            session_id: id.to_owned(),
                            text,
                            replaces: replace,
                            preserve_paused: false,
                            replace_images: false,
                            workspace: ws,
                            model: None,
                            base_url: None,
                            config: cfg,
                            origin: None,
                            client_msg_id: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                if let Some(turn) = res.turn_id {
                    out(format!("queued session {id} turn {turn} seq {}", res.seq))?;
                } else {
                    out(format!("queued session {id} seq {}", res.seq))?;
                }
            }
            Steer {
                text,
                turn,
                replace,
            } => {
                let res: InboxSteerResult = client
                    .request(
                        "inbox/steer",
                        InboxSteerParams {
                            images: Vec::new(),
                            session_id: id.to_owned(),
                            text,
                            turn_id: turn,
                            replaces: replace,
                            replace_images: false,
                            origin: None,
                            client_msg_id: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                if res.retained {
                    out(format!(
                        "steered session {id} turn {} seq {} retained",
                        res.turn_id, res.seq
                    ))?;
                } else {
                    out(format!(
                        "steered session {id} turn {} seq {}",
                        res.turn_id, res.seq
                    ))?;
                }
            }
            Redirect { text, turn } => {
                let res: InboxRedirectResult = client
                    .request(
                        "inbox/redirect",
                        InboxRedirectParams {
                            images: Vec::new(),
                            session_id: id.to_owned(),
                            text,
                            turn_id: turn,
                            replaces: None,
                            replace_images: false,
                            origin: None,
                            client_msg_id: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                out(format!(
                    "redirected session {id} turn {} seq {}",
                    res.turn_id, res.seq
                ))?;
            }
            Dismiss { seq } => {
                let _: InboxDismissResult = client
                    .request(
                        "inbox/dismiss",
                        InboxDismissParams {
                            session_id: id.to_owned(),
                            seq,
                            workspace: ws,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                out(format!("dropped session {id} seq {seq}"))?;
            }
            Fold { through } => apply_control(ControlOp::Fold { through }).await?,
            Unfold => apply_control(ControlOp::Unfold {}).await?,
            Pin { seq } => apply_control(ControlOp::Pin(seq)).await?,
            Unpin { seq } => apply_control(ControlOp::Unpin(seq)).await?,
            Reload => apply_control(ControlOp::Reload {}).await?,
            Compact { instructions } => return run_turn(TurnOp::Compact { instructions }, Confirmer::new(false)).await,
            Refine { global: gl, yes } => {
                if let Some(ws) = ws.as_deref() {
                    prepare_trust_rpc(&client, ws).await?;
                }
                return run_turn(TurnOp::Refine { global: gl }, Confirmer::new(yes)).await;
            }
            Distill {
                global: gl,
                yes,
                goal,
            } => {
                if !gl && let Some(ws) = ws.as_deref() {
                    prepare_trust_rpc(&client, ws).await?;
                }
                return run_turn(TurnOp::Distill { goal, global: gl }, Confirmer::new(yes)).await;
            }
            Revert { yes } => {
                let mut confirm = Confirmer::new(yes);
                let text = exec::revert_rpc(
                    &client,
                    id,
                    ws.as_deref().map(Path::new),
                    cfg.as_deref().map(Path::new),
                    &mut confirm,
                )
                .await?;
                out(text)?;
                confirm.finish()?;
            }
            Name { name } => {
                user_mutation()?;
                let res: SessionNameResult = client
                    .request(
                        "session/name",
                        SessionNameParams {
                            session_id: id.to_owned(),
                            name,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                out(format!("name {}", res.name))?;
            }
            Archive { json } | Unarchive { json } => {
                let archived = matches!(op, Archive { .. });
                let res: SessionArchiveResult = client
                    .request(
                        "session/archive",
                        SessionArchiveParams {
                            session_id: id.to_owned(),
                            archived,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                if json {
                    out_json(&json!({
                        "session_id": id,
                        "archived": res.archived,
                        "archived_at": res.archived_at,
                    }))?;
                } else {
                    let verb = if res.archived {
                        "archived"
                    } else {
                        "unarchived"
                    };
                    out(format!("{verb} {id}"))?;
                }
            }
            Watches => {
                let res: SessionWatchesResult = client
                    .request(
                        "session/watches",
                        SessionWatchesParams {
                            session_id: id.to_owned(),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                if res.watches.is_empty() {
                    out("no watches")?;
                } else {
                    for row in res.watches {
                        out(format!(
                            "{}\t{}\t{}\twake={}\tonce={}",
                            row.id, row.target, row.on_kinds, row.wake, row.once
                        ))?;
                    }
                }
            }
            Todo { action } => match action {
                TodoAction::Set { items: texts } => {
                    let inputs = texts.into_iter().map(TodoInput::Text).collect();
                    apply_control(ControlOp::SetTodo(inputs)).await?;
                }
                action => {
                    let result: SessionHistoryResult = client
                        .request(
                            "session/history",
                            SessionHistoryParams {
                                session_id: id.to_owned(),
                                after: 0,
                                limit: None,
                                origin: None,
                            },
                        )
                        .await
                        .map_err(rpc_error)?;
                    let mut items: Vec<TodoItem> = result
                        .events
                        .into_iter()
                        .rev()
                        .find(|event| event.kind == "todo_updated")
                        .map(|event| serde_json::from_value(event.payload["items"].clone()))
                        .transpose()?
                        .unwrap_or_default();
                    match action {
                        TodoAction::Show { json } => {
                            if json {
                                out_json(&json!({"session_id": id, "items": items}))?;
                            } else if items.is_empty() {
                                out("no todo items")?;
                            } else {
                                for item in &items {
                                    out(format!("{}. [{}] {}", item.id, item.status, item.text_with_notes()))?;
                                }
                            }
                        }
                        TodoAction::Update {
                            id: item_id,
                            status,
                            text,
                            notes,
                        } => {
                            let item = items
                                .iter_mut()
                                .find(|item| item.id == item_id)
                                .ok_or_else(|| format!("unknown todo id {item_id}"))?;
                            if let Some(status) = status {
                                item.status = status;
                            }
                            if let Some(text) = text {
                                item.text = text;
                            }
                            if notes.is_some() {
                                item.notes = notes;
                            }
                            let inputs = items.iter().map(TodoInput::from).collect();
                            apply_control(ControlOp::SetTodo(inputs)).await?;
                        }
                        TodoAction::Set { .. } => unreachable!(),
                    }
                }
            },
            Worktree(WorktreeOp::Show) => {
                let value:serde_json::Value=client.request("session/worktree",serde_json::json!({"session_id":id})).await.map_err(rpc_error)?;
                out(serde_json::to_string_pretty(&value)?)?;
            }
            Worktree(WorktreeOp::Remove { force }) => {
                let _: EmptyResult = client
                    .request(
                        "session/worktreeRemove",
                        SessionWorktreeRemoveParams {
                            session_id: id.to_owned(),
                            force: Some(force),
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                out(format!("removed worktree of {id}"))?;
            }
            Unwatch { watch } => {
                let _: EmptyResult = client
                    .request(
                        "session/unwatch",
                        SessionUnwatchParams {
                            session_id: id.to_owned(),
                            watch: Some(watch),
                            target: None,
                            origin: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                out("unwatched")?;
            }
        }
        Ok(ExitCode::SUCCESS)
    })
}

#[cfg(feature = "local")]
fn schedule_command(global: &Global, target: &RpcTarget, op: ScheduleAction) -> Result<()> {
    match op {
        ScheduleAction::Add {
            at,
            every,
            cron,
            session,
            prompt,
        } => {
            let text = if prompt == "-" {
                let mut text = String::new();
                io::stdin().read_to_string(&mut text)?;
                text
            } else {
                prompt
            };
            let (kind, spec) = match (at, every, cron) {
                (Some(s), None, None) => (ScheduleKind::At, s),
                (None, Some(s), None) => (ScheduleKind::Every, s),
                (None, None, Some(s)) => (ScheduleKind::Cron, s),
                _ => unreachable!("clap enforces one of --at, --every, or --cron"),
            };
            let ws = if session.is_none() {
                workspace_arg(global, target, true)?
            } else {
                None
            };
            let info: ScheduleInfo = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                let session_id = match session {
                    Some(id) => id,
                    None => {
                        let listed: SessionsListResult = client
                            .sessions_list(SessionsListParams {
                                workspace: ws,
                                all: Some(false),
                                include_archived: None,
                                config: None,
                                origin: None,
                            })
                            .await
                            .map_err(rpc_error)?;
                        listed
                            .sessions
                            .into_iter()
                            .last()
                            .map(|s| s.session_id)
                            .ok_or("no sessions in this workspace; pass --session <id>")?
                    }
                };
                client
                    .request(
                        "schedule/add",
                        ScheduleAddParams {
                            session_id,
                            prompt: text,
                            kind,
                            spec,
                            caller: None,
                            origin: None,
                            client_msg_id: None,
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            out(info.id)?;
        }
        ScheduleAction::List { session, json } => {
            let res: ScheduleListResult = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                client
                    .request(
                        "schedule/list",
                        ScheduleListParams {
                            session_id: session,
                            caller: None,
                            origin: None,
                            include_system: Some(true),
                        },
                    )
                    .await
                    .map_err(rpc_error)
            })?;
            if json {
                out_json(&serde_json::to_value(&res)?)?;
            } else if res.schedules.is_empty() {
                out(cli_style::Style::stdout().dim("no schedules"))?;
            } else if cli_style::Style::stdout().enabled() {
                let rows: Vec<Vec<cli_style::TableCell>> = res
                    .schedules
                    .into_iter()
                    .map(|row| {
                        vec![
                            (
                                row.id,
                                cli_style::accent_cell as fn(cli_style::Style, &str) -> String,
                            ),
                            (row.session_id, cli_style::dim_cell),
                            (row.kind.as_str().to_owned(), cli_style::plain_cell),
                            (row.spec, cli_style::dim_cell),
                            (format_local(row.next_at), cli_style::dim_cell),
                            (row.prompt.replace('\n', " "), cli_style::plain_cell),
                        ]
                    })
                    .collect();
                out(cli_style::table_lines(
                    &["ID", "SESSION", "KIND", "SPEC", "NEXT", "PROMPT"],
                    &rows,
                    cli_style::Style::stdout(),
                ))?;
            } else {
                for row in res.schedules {
                    let preview = row.prompt.replace('\n', " ");
                    out(format!(
                        "{}\t{}\t{}\t{}\t{}\t{}",
                        row.id,
                        row.session_id,
                        row.kind.as_str(),
                        row.spec,
                        format_local(row.next_at),
                        preview
                    ))?;
                }
            }
        }
        ScheduleAction::Rm { id } => {
            let cancelled = runtime()?.block_on(async {
                let client = connect_required_rpc(target, true).await?;
                let listed: ScheduleListResult = client
                    .request(
                        "schedule/list",
                        ScheduleListParams {
                            session_id: None,
                            caller: None,
                            origin: None,
                            include_system: Some(true),
                        },
                    )
                    .await
                    .map_err(rpc_error)?;
                let row = listed.schedules.into_iter().find(|row| row.id == id);
                if row.as_ref().is_some_and(|row| {
                    row.purpose == praxis::rpc::types::SchedulePurpose::QuotaPark
                }) {
                    let session_id = row.map(|row| row.session_id).unwrap_or_default();
                    let _: praxis::rpc::types::ScheduleCancelWaitResult = client
                        .request(
                            "schedule/cancelWait",
                            praxis::rpc::types::ScheduleCancelWaitParams {
                                session_id,
                                caller: None,
                                origin: None,
                            },
                        )
                        .await
                        .map_err(rpc_error)?;
                    Ok::<bool, Box<dyn std::error::Error>>(true)
                } else {
                    let _: EmptyResult = client
                        .request(
                            "schedule/remove",
                            ScheduleRemoveParams {
                                id: id.clone(),
                                version: None,
                                caller: None,
                                origin: None,
                            },
                        )
                        .await
                        .map_err(rpc_error)?;
                    Ok(false)
                }
            })?;
            if cancelled {
                out(format!("cancelled schedule wait {id}"))?;
            } else {
                out(format!("removed schedule {id}"))?;
            }
        }
    }
    Ok(())
}

#[cfg(feature = "local")]
fn import_preview_text(res: &praxis::rpc::types::SessionImportPreviewResult) -> String {
    let mut lines = vec![
        format!(
            "source: {} ({})",
            res.source_session_id, res.source_workspace
        ),
        format!(
            "source workspace available: {}",
            res.source_workspace_available
        ),
        format!("target workspace: {}", res.target_workspace),
        format!(
            "sessions: {}  messages: {}  events: {}",
            res.session_count, res.message_count, res.event_count
        ),
        format!(
            "images: {} included, {} missing{}",
            res.included_images,
            res.missing_images.len(),
            if res.missing_images.is_empty() {
                String::new()
            } else {
                format!(" [{}]", res.missing_images.join(", "))
            }
        ),
        format!(
            "artifacts: {} included, {} missing{}",
            res.included_artifacts,
            res.missing_artifacts.len(),
            if res.missing_artifacts.is_empty() {
                String::new()
            } else {
                format!(" [{}]", res.missing_artifacts.join(", "))
            }
        ),
        format!(
            "excluded: decisions={} jobs={} inbox={} watches={} schedules={} permissions={}",
            res.excluded.pending_decisions,
            res.excluded.active_jobs,
            res.excluded.pending_inbox,
            res.excluded.watches,
            res.excluded.schedules,
            res.excluded.permissions
        ),
    ];
    if !res.unknown_fields_ignored.is_empty() {
        lines.push(format!(
            "unknown fields ignored: {}",
            res.unknown_fields_ignored.join(", ")
        ));
    }
    lines.push(res.sensitive_content_warning.clone());
    lines.join("\n")
}

#[cfg(feature = "local")]
fn resolve_import_target(
    global: &Global,
    target: &RpcTarget,
    workspace: Option<&std::path::Path>,
) -> Result<String> {
    if let Some(ws) = workspace {
        return Ok(std::path::absolute(ws)?.display().to_string());
    }
    if let Some(ws) = workspace_arg(global, target, false)? {
        return Ok(ws);
    }
    Ok(std::env::current_dir()?.display().to_string())
}

#[cfg(feature = "local")]
fn import_preview_command(
    global: &Global,
    target: &RpcTarget,
    source: &std::path::Path,
    workspace: Option<&std::path::Path>,
    json: bool,
) -> Result<ExitCode> {
    let source = std::path::absolute(source)?.display().to_string();
    let workspace = resolve_import_target(global, target, workspace)?;
    let res: praxis::rpc::types::SessionImportPreviewResult = runtime()?.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        client
            .request(
                "session/importPreview",
                praxis::rpc::types::SessionImportPreviewParams {
                    source,
                    workspace,
                    origin: None,
                },
            )
            .await
            .map_err(rpc_error)
    })?;
    if json {
        out_json(&serde_json::to_value(&res)?)?;
    } else {
        out(import_preview_text(&res))?;
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(feature = "local")]
fn import_command(
    global: &Global,
    target: &RpcTarget,
    source: &std::path::Path,
    workspace: Option<&std::path::Path>,
    yes: bool,
    json: bool,
) -> Result<ExitCode> {
    use std::io::Write;
    let source = std::path::absolute(source)?.display().to_string();
    let workspace = resolve_import_target(global, target, workspace)?;
    let rt = runtime()?;
    if !yes {
        let preview: praxis::rpc::types::SessionImportPreviewResult = rt.block_on(async {
            let client = connect_required_rpc(target, true).await?;
            client
                .request(
                    "session/importPreview",
                    praxis::rpc::types::SessionImportPreviewParams {
                        source: source.clone(),
                        workspace: workspace.clone(),
                        origin: None,
                    },
                )
                .await
                .map_err(rpc_error)
        })?;
        eprintln!("{}", import_preview_text(&preview));
        eprint!("Import into {}? [y/N]: ", preview.target_workspace);
        io::stderr().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            out("cancelled")?;
            return Ok(ExitCode::SUCCESS);
        }
    }
    let res: praxis::rpc::types::SessionImportResult = rt.block_on(async {
        let client = connect_required_rpc(target, true).await?;
        client
            .request(
                "session/import",
                praxis::rpc::types::SessionImportParams {
                    source,
                    workspace,
                    origin: None,
                },
            )
            .await
            .map_err(rpc_error)
    })?;
    if json {
        out_json(&serde_json::to_value(&res)?)?;
    } else {
        out(res.session_id)?;
    }
    Ok(ExitCode::SUCCESS)
}
