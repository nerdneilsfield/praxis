use praxis::{
    Approver, Command, Result, Session, UndoApprover,
    auth::{AuthCommand, AuthStore},
    client, command_report,
    config::{Config, Options, ProjectTrust, TrustStatus},
    daemon,
};
use std::{
    io::{self, IsTerminal, Write},
    process::ExitCode,
};

use clap::{CommandFactory, Parser, Subcommand};
/// Shows a diff and asks on the terminal. An answer that is not a plain yes,
/// or no answer at all, leaves the file as it is.
struct Terminal;

impl Approver for Terminal {
    fn confirm(&mut self, path: &str, diff: &str) -> Result<bool> {
        client::ask(path, diff)
    }
}

struct UndoTerminal;

impl UndoApprover for UndoTerminal {
    fn confirm(&mut self, preview: &str) -> Result<bool> {
        client::confirm_undo(preview)
    }
}

fn prepare_trust(opts: &Options) -> Result<ProjectTrust> {
    let mut trust = ProjectTrust::from_options(opts)?;
    if trust.status == TrustStatus::Unset && io::stdin().is_terminal() && io::stderr().is_terminal()
    {
        eprint!(
            "Trust project {}? Load project instructions, memory and skills. [y/N]: ",
            trust.root.display()
        );
        io::stderr().flush()?;
        let mut answer = String::new();
        let accepted = match io::stdin().read_line(&mut answer) {
            Ok(_) => matches!(answer.trim(), "y" | "Y" | "yes" | "YES" | "Yes"),
            Err(error) => return Err(error.into()),
        };
        trust.record(accepted)?;
        trust.status = if accepted {
            TrustStatus::Trusted
        } else {
            TrustStatus::Untrusted
        };
    }
    if !trust.status.is_trusted() {
        eprintln!(
            "project files skipped for {}: trust is {}. User configuration and model shell access remain available; this is not a sandbox.",
            trust.root.display(),
            trust.status.as_str()
        );
    }
    Ok(trust)
}

fn auth_action(opts: Options, command: AuthCommand) -> Result<()> {
    let config = Config::load(opts)?;
    let store = AuthStore::new(&config.config_path);
    let providers = config.auth_providers();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(command.execute(&store, &providers))
        .map(|report| println!("{report}"))
}

fn main() -> ExitCode {
    match cli() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err)
            if err
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe) =>
        {
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("praxis: {err}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Parser)]
#[command(
    version,
    about = "Praxis · a programmable coding agent. Run without a command to open the TUI."
)]
struct Cli {
    #[command(flatten)]
    opts: Options,
    /// Use an existing session
    #[arg(long, global = true, value_name = "ID")]
    session: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Send a prompt and print the final answer
    Run { prompt: String },
    /// Open the interactive terminal
    Tui,
    /// Serve the Agent Client Protocol on stdio for an editor
    Acp,
    /// Continue a conversation (defaults to the latest in this workspace)
    Resume { id: Option<String> },
    /// List, observe or change a conversation
    #[command(subcommand)]
    Session(SessionAction),
    /// List available models
    Models {
        #[arg(long)]
        refresh: bool,
    },
    /// Show or select the session model
    Model { name: Option<String> },
    /// Show or select reasoning effort
    Effort { level: Option<String> },
    /// Sign in or save a provider key
    Login { provider: String },
    /// Remove a saved credential
    Logout { provider: String },
    /// Inspect account connections
    Auth { action: AuthAction },
    /// Show workspace changes
    Diff,
    /// List available skills
    Skills,
    /// Inspect MCP servers
    Mcp { action: McpAction },
    /// Show effective configuration
    #[command(subcommand)]
    Config(ConfigAction),
    /// Trust the workspace or check its trust status
    Trust { action: Option<TrustAction> },
    /// Revoke workspace trust
    Untrust,
    /// Manage the local background service
    #[command(subcommand)]
    Daemon(DaemonAction),
    /// Show the current workspace, model and service
    Status,
    /// Diagnose local setup and credentials
    Doctor,
    /// Print the installed version
    Version,
}
#[derive(Clone, clap::ValueEnum)]
enum AuthAction {
    Status,
}
#[derive(Clone, clap::ValueEnum)]
enum TrustAction {
    Status,
}
#[derive(Clone, clap::ValueEnum)]
enum McpAction {
    List,
}
#[derive(Subcommand)]
enum ConfigAction {
    /// Print configuration and optionally its sources
    Show {
        #[arg(long)]
        sources: bool,
    },
}
#[derive(Subcommand)]
enum DaemonAction {
    /// Start in the background
    Start,
    /// Stop an idle service
    Stop,
    /// Replace an idle service
    Restart,
    /// Show PID, build match and activity
    Status,
    /// List active sessions and turn IDs
    Sessions,
    /// Serve in the foreground
    Run,
}
#[derive(Subcommand)]
enum SessionAction {
    /// List conversations in this workspace
    List,
    /// Follow events after a sequence number
    Attach {
        id: String,
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
    /// Stop the specified turn
    Cancel { id: String, turn: String },
    /// Queue a message for the next turn, or list pending messages
    Queue {
        id: String,
        text: Option<String>,
        #[arg(long, conflicts_with = "text")]
        drop: Option<i64>,
        /// Replace the pending message with this seq
        #[arg(long, requires = "text")]
        replace: Option<i64>,
    },
    /// Send a follow-up constraint to the active turn
    Steer {
        id: String,
        text: String,
        #[arg(long)]
        turn: Option<String>,
        /// Replace the pending message with this seq
        #[arg(long)]
        replace: Option<i64>,
    },
    /// Cancel the active turn and start a new direction
    Redirect {
        id: String,
        text: String,
        #[arg(long)]
        turn: Option<String>,
    },
    /// Branch from a conversation
    Fork { id: String },
    /// Copy the last answer
    Copy { id: String },
    /// Preview and revert the last change
    Revert { id: String },
    /// Show the context budget
    Context { id: String },
    /// Show token usage and cost
    Usage { id: String },
    /// Compress earlier turns
    Compact { id: String },
    /// Fold tool outputs through an event sequence number
    Fold { id: String, through: Option<i64> },
    /// Restore folded outputs
    Unfold { id: String },
    /// Reload instructions and memory
    Reload { id: String },
    /// Extract a reusable script or skill
    Distill { id: String, goal: String },
    /// Propose memory edits for review
    Refine {
        id: String,
        #[arg(long)]
        global: bool,
    },
}

fn cli() -> Result<()> {
    if std::env::var_os(praxis::host::ENDPOINT).is_some() {
        return praxis::host::run();
    }
    let Cli {
        opts,
        session,
        action,
    } = Cli::parse();
    use Action as A;
    match action {
        None if !io::stdin().is_terminal() || !io::stdout().is_terminal() => {
            Cli::command().print_help()?
        }
        None | Some(A::Tui) => {
            prepare_trust(&opts)?;
            return praxis::tui::run(Config::load(opts)?, session);
        }
        Some(A::Resume { id }) => {
            prepare_trust(&opts)?;
            let config = Config::load(opts)?;
            let id = match id {
                Some(id) => id,
                None => Session::list(&config)?
                    .pop()
                    .ok_or("no sessions in this workspace")?,
            };
            return praxis::tui::run(config, Some(id));
        }
        Some(A::Acp) => return praxis::acp::run(opts),
        Some(A::Session(action)) => return session_action(opts, action),
        Some(A::Run { prompt }) => return execute(opts, session, Command::Message(prompt)),
        Some(A::Model { name }) => return execute(opts, session, Command::Model(name)),
        Some(A::Effort { level }) => return execute(opts, session, Command::Effort(level)),
        Some(A::Models { refresh }) => {
            if refresh && !Config::load(opts.clone())?.refresh_models(true)? {
                return Err("could not refresh any model catalog".into());
            }
            return execute(opts, session, Command::Models);
        }
        Some(A::Login { provider }) => return auth_action(opts, AuthCommand::Login(provider)),
        Some(A::Logout { provider }) => return auth_action(opts, AuthCommand::Logout(provider)),
        Some(A::Auth { .. }) => return auth_action(opts, AuthCommand::Status),
        Some(A::Config(ConfigAction::Show { sources })) => {
            writeln!(io::stdout(), "{}", Config::load(opts)?.show(sources))?
        }
        Some(A::Trust { action: Some(_) }) => {
            let trust = ProjectTrust::from_options(&opts)?;
            println!("{}: {}", trust.status.as_str(), trust.root.display());
        }
        Some(A::Trust { .. } | A::Untrust) => {
            let trust = ProjectTrust::from_options(&opts)?;
            let trusted = matches!(action, Some(A::Trust { .. }));
            trust.record(trusted)?;
            println!(
                "{}: {}",
                if trusted { "trusted" } else { "untrusted" },
                trust.root.display()
            );
        }
        Some(A::Diff | A::Skills | A::Mcp { .. }) => {
            let name = match action {
                Some(A::Diff) => "diff",
                Some(A::Skills) => "skills",
                _ => "mcp",
            };
            writeln!(
                io::stdout(),
                "{}",
                praxis::inspect::report(&Config::load(opts)?, name)?
            )?;
        }
        Some(A::Daemon(op)) => {
            let state = praxis::config::resolve_state_dir(opts.state_dir.as_deref())?;
            use DaemonAction::*;
            let op = match op {
                Run => return daemon::serve(&state),
                Start => "start",
                Stop => "stop",
                Restart => "restart",
                Sessions => "sessions",
                Status => "status",
            };
            println!("{}", daemon::manage(&state, op)?);
        }
        Some(A::Status | A::Doctor) => println!(
            "{}",
            praxis::diagnostics::report(
                &Config::load(opts)?,
                session.as_deref(),
                matches!(action, Some(A::Doctor))
            )?
        ),
        Some(A::Version) => println!("praxis {}", env!("CARGO_PKG_VERSION")),
    }
    Ok(())
}

fn session_action(opts: Options, action: SessionAction) -> Result<()> {
    use SessionAction::*;
    let (id, command) = match action {
        List => {
            for id in Session::list(&Config::load(opts)?)? {
                writeln!(io::stdout(), "{id}")?;
            }
            return Ok(());
        }
        Attach { id, after } => {
            return client::attach(
                &praxis::config::resolve_state_dir(opts.state_dir.as_deref())?,
                &id,
                after,
            );
        }
        Cancel { id, turn } => {
            return client::cancel(
                &praxis::config::resolve_state_dir(opts.state_dir.as_deref())?,
                &id,
                &turn,
            );
        }
        Queue {
            id,
            text,
            drop,
            replace,
        } => {
            let cfg = Config::load(opts)?;
            if let Some(text) = text {
                return client::queue(&cfg, &id, &text, replace);
            }
            if let Some(seq) = drop {
                return client::dismiss(&cfg, &id, seq);
            }
            let pending = Session::pending_messages(&cfg, &id)?;
            if pending.is_empty() {
                println!("no pending messages");
            } else {
                for entry in pending {
                    if let Some(turn) = entry.target_turn {
                        println!(
                            "seq {} · {} ({turn}) · {}",
                            entry.seq, entry.kind, entry.text
                        );
                    } else {
                        println!("seq {} · {} · {}", entry.seq, entry.kind, entry.text);
                    }
                }
            }
            return Ok(());
        }
        Steer {
            id,
            text,
            turn,
            replace,
        } => {
            return client::steer(
                &praxis::config::resolve_state_dir(opts.state_dir.as_deref())?,
                &id,
                &text,
                turn.as_deref(),
                replace,
            );
        }
        Redirect { id, text, turn } => {
            return client::redirect(
                &praxis::config::resolve_state_dir(opts.state_dir.as_deref())?,
                &id,
                &text,
                turn.as_deref(),
            );
        }
        Fork { id } => {
            let cfg = Config::load(opts)?;
            println!("{}", Session::query(&cfg, &id, &Command::Fork)?);
            return Ok(());
        }
        Copy { id } => {
            let cfg = Config::load(opts)?;
            return praxis::tui::copy_text(&Session::query(&cfg, &id, &Command::Copy)?);
        }
        Revert { id } => {
            let cfg = Config::load(opts)?;
            if let Some(mut conn) = daemon::for_work(&cfg.state_dir, false)? {
                return client::undo(&mut conn, &cfg, &id);
            }
            println!("{}", Session::resume(&cfg, &id)?.undo(&mut UndoTerminal)?);
            return Ok(());
        }
        Context { id } => (id, Command::Context),
        Usage { id } => (id, Command::Usage),
        Fold { id, through } => (id, Command::Fold(through)),
        Unfold { id } => (id, Command::Fold(Some(0))),
        Compact { id } => (id, Command::Compact),
        Reload { id } => (id, Command::Reload),
        Distill { id, goal } => (id, Command::Distill(goal)),
        Refine { id, global } => (id, Command::Refine { global }),
    };
    execute(opts, Some(id), command)
}

fn execute(opts: Options, session: Option<String>, command: Command) -> Result<()> {
    if matches!(command, Command::Message(_) | Command::Refine { .. }) {
        prepare_trust(&opts)?;
    }
    let config = Config::load_for(opts, Some(&command))?;
    if session.is_none()
        && let Some(report) = command_report(&command, &config, None)
    {
        writeln!(io::stdout(), "{report}")?;
        return Ok(());
    }
    if let Some(id) = session.as_deref()
        && command.reads_session()
    {
        println!("{}", Session::query(&config, id, &command)?);
        return Ok(());
    }
    // A service that exists takes the command. Once the command
    // is handed over it is never run a second time here.
    if let Some(mut conn) = daemon::for_work(&config.state_dir, false)? {
        return client::run(&mut conn, &config, session.as_deref(), &command);
    }
    let selection = command.selection(&config)?;
    let mut open = match &session {
        Some(id) => Session::resume(&config, id)?,
        None => {
            let created = Session::create(&config)?;
            eprintln!("session {}", created.id());
            let stats = created.report()?;
            if !stats.is_empty() {
                eprintln!("{stats}");
            }
            created
        }
    };

    let answer = open.execute(&config, command, selection, &mut Terminal, Session::model)?;
    writeln!(io::stdout(), "{answer}")?;
    Ok(())
}
