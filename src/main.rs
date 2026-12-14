use clap::{Args, CommandFactory, Parser, Subcommand, error::ErrorKind};
use praxis::{
    ControlOp, Result, Session, TurnOp,
    auth::{AuthCommand, AuthStore, Status as AuthStatus},
    client,
    config::{CatalogUse, Config, Options, ProjectTrust, TrustStatus},
    daemon,
    exec::{self, Confirmer, Interrupt, Outcome, Printer},
};
use serde_json::{Value, json};
use std::{
    fmt::Display,
    io::{self, IsTerminal, Read, Write},
    path::PathBuf,
    process::ExitCode,
};

fn out(text: impl Display) -> Result<()> {
    writeln!(io::stdout(), "{text}")?;
    Ok(())
}

fn out_json(value: &Value) -> Result<()> {
    out(serde_json::to_string_pretty(value)?)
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
        .and_then(out)
}

fn auth_status_json(opts: Options) -> Result<()> {
    let config = Config::load(opts)?;
    let providers = config.auth_providers();
    let statuses = AuthStore::new(&config.config_path).statuses(&providers)?;
    let providers: Vec<Value> = providers
        .iter()
        .zip(statuses)
        .map(|(provider, status)| {
            let (logged_in, account_id) = match status {
                AuthStatus::LoggedOut => (false, None),
                AuthStatus::LoggedIn { account_id } => (true, account_id),
            };
            json!({
                "id": provider.id,
                "label": provider.label,
                "logged_in": logged_in,
                "account_id": account_id,
            })
        })
        .collect();
    out_json(&json!({"providers": providers}))
}

fn main() -> ExitCode {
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
            eprintln!("praxis: {err}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Parser)]
#[command(
    version,
    about = "Praxis · a programmable coding agent. Run without a command to open the TUI.",
    args_conflicts_with_subcommands = false
)]
struct Cli {
    #[command(flatten)]
    global: Global,
    #[command(flatten)]
    start: Start,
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
    #[arg(long, global = true, value_name = "DIR")]
    state_dir: Option<PathBuf>,
}

/// Which session a command continues, and the model of a new one.
#[derive(Args, Default)]
struct Start {
    /// Continue this session
    #[arg(long, value_name = "ID", conflicts_with = "last")]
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

#[derive(Subcommand)]
enum Action {
    /// Send a message, wait for the turn and print the answer
    Exec(Exec),
    /// List the sessions of this workspace
    Sessions {
        /// Every workspace, with child sessions indented under their owner
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Read, follow or change one session
    Session {
        id: String,
        #[command(subcommand)]
        op: SessionOp,
    },
    /// List available models
    Models {
        #[arg(long)]
        refresh: bool,
        #[arg(long)]
        json: bool,
    },
    /// Sign in, sign out or check provider accounts
    #[command(subcommand)]
    Auth(AuthAction),
    /// List available skills
    Skills {
        #[arg(long)]
        json: bool,
    },
    /// List MCP servers
    Mcp {
        #[arg(long)]
        json: bool,
    },
    /// Show or decide the trust of this project
    #[command(subcommand)]
    Trust(TrustAction),
    /// Show the effective configuration
    #[command(subcommand)]
    Config(ConfigAction),
    /// Manage the local background service
    #[command(subcommand)]
    Daemon(DaemonAction),
    /// Check the workspace, the configuration and the tools Praxis needs
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Serve the Agent Client Protocol on stdio for an editor
    Acp,
    /// Operations for a program that runs inside a turn
    #[command(subcommand)]
    Host(praxis::host::Action),
}

#[derive(Args)]
struct Exec {
    #[command(flatten)]
    start: Start,
    /// Print JSONL events instead of the answer
    #[arg(long)]
    json: bool,
    /// Run the turn in this process instead of the daemon
    #[arg(long)]
    foreground: bool,
    /// Accept every confirmation
    #[arg(long)]
    yes: bool,
    /// The message; `-` reads it from standard input
    prompt: String,
}

#[derive(Subcommand)]
enum AuthAction {
    /// Sign in or save a provider key
    Login { provider: String },
    /// Remove a saved credential
    Logout { provider: String },
    /// Show the sign-in state of every provider
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum TrustAction {
    /// Show whether this project is trusted
    Status,
    /// Trust this project
    Allow,
    /// Do not trust this project
    Deny,
}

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
    Start,
    /// Stop an idle service
    Stop,
    /// Replace an idle service
    Restart,
    /// Show PID, build match and activity
    Status,
    /// Serve in the foreground
    Run,
    /// Bridge stdio and the local daemon socket
    Proxy,
    /// Print the JSON-RPC schema
    Schema,
}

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
    /// List messages that are not yet delivered
    Pending {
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
    /// Compress earlier turns
    Compact,
    /// Propose memory edits for review
    Refine {
        #[arg(long)]
        global: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Extract a reusable script or skill
    Distill {
        goal: String,
        #[arg(long)]
        yes: bool,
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
    /// List the watches this session set
    Watches,
    /// Delete one watch of this session
    Unwatch { watch: String },
}

fn user_mutation() -> Result<()> {
    if std::env::var_os("PRAXIS_HOST").is_some() {
        return Err("a turn cannot change session names".into());
    }
    Ok(())
}

fn options(global: &Global, start: Option<&Start>) -> Options {
    Options {
        workspace: global.workspace.clone(),
        config: global.config.clone(),
        state_dir: global.state_dir.clone(),
        model: start.and_then(|start| start.model.clone()),
        effort: start.and_then(|start| start.effort.clone()),
        base_url: start.and_then(|start| start.base_url.clone()),
    }
}

/// The session the command continues: the one named, or the latest of the
/// workspace, or none for a new one.
fn continued_session(config: &Config, start: &Start) -> Result<Option<String>> {
    if start.last {
        return Ok(Some(
            Session::list(config)?
                .pop()
                .ok_or("no sessions in this workspace")?,
        ));
    }
    Ok(start.session.clone())
}

fn usage_error(message: &str) -> ! {
    Cli::command()
        .error(ErrorKind::InvalidValue, message)
        .exit()
}

fn cli() -> Result<ExitCode> {
    let Cli {
        global,
        start,
        prompt,
        action,
    } = Cli::parse();
    let Some(action) = action else {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            usage_error("the TUI needs a terminal; use `praxis exec` in a script");
        }
        let opts = options(&global, Some(&start));
        prepare_trust(&opts)?;
        let config = Config::load(opts)?;
        let session = continued_session(&config, &start)?;
        praxis::tui::run(config, session, prompt)?;
        return Ok(ExitCode::SUCCESS);
    };
    let opts = options(&global, None);
    match action {
        Action::Exec(args) => return exec_command(&global, args),
        Action::Session { id, op } => return session_command(&global, &id, op),
        Action::Sessions { all, json } => sessions(opts, all, json)?,
        Action::Models { refresh, json } => {
            if refresh && !Config::load(opts.clone())?.refresh_models(true)? {
                return Err("could not refresh any model catalog".into());
            }
            let config = Config::load_for(opts, Some(CatalogUse::Listing))?;
            if json {
                out_json(&config.models_json(config.model.as_deref()))?;
            } else {
                out(config.models_report(config.model.as_deref()))?;
            }
        }
        Action::Auth(AuthAction::Login { provider }) => {
            auth_action(opts, AuthCommand::Login(provider))?
        }
        Action::Auth(AuthAction::Logout { provider }) => {
            auth_action(opts, AuthCommand::Logout(provider))?
        }
        Action::Auth(AuthAction::Status { json: true }) => auth_status_json(opts)?,
        Action::Auth(AuthAction::Status { json: false }) => auth_action(opts, AuthCommand::Status)?,
        Action::Skills { json } => {
            let config = Config::load(opts)?;
            if json {
                out_json(&praxis::inspect::skills_json(&config))?;
            } else {
                out(praxis::inspect::report(&config, "skills")?)?;
            }
        }
        Action::Mcp { json } => {
            let config = Config::load(opts)?;
            if json {
                out_json(&praxis::inspect::mcp_json(&config))?;
            } else {
                out(praxis::inspect::report(&config, "mcp")?)?;
            }
        }
        Action::Trust(action) => {
            let trust = ProjectTrust::from_options(&opts)?;
            let status = match action {
                TrustAction::Status => trust.status.as_str(),
                TrustAction::Allow | TrustAction::Deny => {
                    let allow = matches!(action, TrustAction::Allow);
                    trust.record(allow)?;
                    if allow { "trusted" } else { "untrusted" }
                }
            };
            out(format!("{status}: {}", trust.root.display()))?;
        }
        Action::Config(ConfigAction::Show { sources, json }) => {
            let config = Config::load(opts)?;
            if json {
                out_json(&praxis::inspect::config_json(&config))?;
            } else {
                out(config.show(sources))?;
            }
        }
        Action::Daemon(DaemonAction::Schema) => {
            out_json(&praxis::rpc::schema::document())?;
        }
        Action::Daemon(DaemonAction::Proxy) => {
            let state = praxis::config::resolve_state_dir(opts.state_dir.as_deref())?;
            praxis::rpc::proxy::run(&state, global.config.as_deref())?;
        }
        Action::Daemon(op) => {
            let state = praxis::config::resolve_state_dir(opts.state_dir.as_deref())?;
            let op = match op {
                DaemonAction::Run => {
                    return daemon::serve(&state, global.config.as_deref())
                        .map(|()| ExitCode::SUCCESS);
                }
                DaemonAction::Start => "start",
                DaemonAction::Stop => "stop",
                DaemonAction::Restart => "restart",
                DaemonAction::Status => "status",
                DaemonAction::Proxy | DaemonAction::Schema => unreachable!(),
            };
            out(daemon::manage(&state, op, global.config.as_deref())?)?;
        }
        Action::Doctor { json } => {
            let report = praxis::diagnostics::run(opts);
            if json {
                out_json(&report.json())?;
            } else {
                out(report.text())?;
            }
            if report.failed() {
                return Ok(ExitCode::FAILURE);
            }
        }
        Action::Acp => praxis::acp::run(opts)?,
        Action::Host(action) => praxis::host::run(action)?,
    }
    Ok(ExitCode::SUCCESS)
}

fn exit_code(outcome: Outcome) -> ExitCode {
    match outcome {
        Outcome::Completed => ExitCode::SUCCESS,
        Outcome::Failed(reason) => {
            eprintln!("praxis: {reason}");
            ExitCode::FAILURE
        }
        Outcome::Cancelled(reason) => {
            eprintln!("praxis: {reason}");
            ExitCode::from(3)
        }
    }
}

fn exec_command(global: &Global, args: Exec) -> Result<ExitCode> {
    let opts = options(global, Some(&args.start));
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
    prepare_trust(&opts)?;
    let config = Config::load_for(opts, Some(CatalogUse::Turn))?;
    let session = continued_session(&config, &args.start)?;
    let interrupt = Interrupt::install()?;
    let mut printer = Printer::new(args.json, !args.json);
    let mut confirm = Confirmer::new(args.yes);
    let run = if args.foreground {
        exec::foreground(
            &config,
            session.as_deref(),
            op,
            &mut printer,
            &mut confirm,
            Some(&interrupt),
        )
    } else {
        daemon::for_work(&config.state_dir, true, config.daemon_config()).and_then(|connection| {
            let mut connection = connection.ok_or("no daemon")?;
            connection.send(&client::turn_request(&config, session.as_deref(), &op))?;
            exec::follow(
                connection,
                &config.state_dir,
                &mut printer,
                &mut confirm,
                Some(&interrupt),
            )
        })
    };
    if interrupt.fired() {
        return Ok(ExitCode::from(130));
    }
    run?;
    Ok(exit_code(printer.finish()?))
}

fn sessions(opts: Options, all: bool, json: bool) -> Result<()> {
    let config = Config::load(opts)?;
    let summaries = praxis::summaries(
        (!all).then_some(config.workspace.as_path()),
        &config.state_dir,
        all,
    )?;
    let active = client::status(&config.state_dir)?
        .map(|status| status.sessions)
        .unwrap_or_default();
    let mut rows: Vec<Value> = summaries
        .iter()
        .map(|summary| {
            let running = active
                .iter()
                .find(|session| session.session_id == summary.id && session.busy);
            json!({
                "session_id": summary.id,
                "workspace": summary.workspace,
                "last_seq": summary.last_seq,
                "state": if running.is_some() { "running" } else { "idle" },
                "turn_id": running.and_then(|session| session.turn_id.as_deref()),
                "pending": summary.pending,
                "parent": summary.parent,
                "name": summary.name,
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
    for row in &rows {
        let indent = if row["parent"].is_null() { "" } else { "  " };
        let name = row["name"]
            .as_str()
            .map(|name| format!("\t{name}"))
            .unwrap_or_default();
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
    Ok(())
}

/// Print a query as JSON or as the text `report` makes.
fn query(
    json: bool,
    value: impl FnOnce() -> Result<Value>,
    text: impl FnOnce() -> Result<String>,
) -> Result<()> {
    if json {
        out_json(&value()?)
    } else {
        out(text()?)
    }
}

fn session_command(global: &Global, id: &str, op: SessionOp) -> Result<ExitCode> {
    use SessionOp::*;
    let opts = options(global, None);
    let config = Config::load(opts.clone())?;
    let state = &config.state_dir;
    let resolved = praxis::resolve_session(state, id)?;
    let id = resolved.as_str();
    let turn = |op: TurnOp| -> Result<ExitCode> {
        turn_command(&config, id, op, &mut Confirmer::new(false))
    };
    let control = |op: ControlOp| -> Result<()> { out(client::control(&config, id, &op)?) };
    match op {
        Show { json } => {
            let view = Session::read_only(&config, id)?;
            query(
                json,
                || view.show_json(),
                || {
                    let shown = view.show_json()?;
                    Ok(format!(
                        "session {}\nworkspace {}\nmodel {} · effort {}\nseq {} · pending {}\nlast turn {}",
                        shown["session_id"].as_str().unwrap_or_default(),
                        shown["workspace"].as_str().unwrap_or_default(),
                        shown["model"].as_str().unwrap_or("not configured"),
                        shown["effort"].as_str().unwrap_or("default"),
                        shown["last_seq"],
                        shown["pending"],
                        match shown["last_turn"].as_object() {
                            Some(turn) => format!(
                                "{} ({})",
                                turn["turn_id"].as_str().unwrap_or_default(),
                                turn["state"].as_str().unwrap_or_default()
                            ),
                            None => "none".into(),
                        },
                    ))
                },
            )?
        }
        Context { json } => {
            let view = Session::read_only(&config, id)?;
            query(json, || view.context_json(), || view.context_report())?
        }
        Usage { json } => {
            let view = Session::read_only(&config, id)?;
            query(json, || view.usage_json(), || view.usage_report())?
        }
        Reply { json } => {
            let reply = Session::read_only(&config, id)?.last_reply()?;
            if json {
                out_json(&json!({"session_id": id, "text": reply}))?;
            } else {
                write!(io::stdout(), "{reply}")?;
            }
        }
        Pending { json } => {
            let pending = Session::pending_messages(&config, id)?;
            if json {
                out_json(&json!({"session_id": id, "pending": pending}))?;
            } else if pending.is_empty() {
                out("no pending messages")?;
            } else {
                for entry in pending {
                    match entry.target_turn {
                        Some(turn) => out(format!(
                            "seq {} · {} ({turn}) · {}",
                            entry.seq, entry.kind, entry.text
                        ))?,
                        None => out(format!(
                            "seq {} · {} · {}",
                            entry.seq, entry.kind, entry.text
                        ))?,
                    }
                }
            }
        }
        Model { name: None, json } => {
            let model = Session::read_only(&config, id)?.fixed().model.name.clone();
            query(
                json,
                || Ok(json!({"session_id": id, "model": model})),
                || {
                    Ok(format!(
                        "model {}",
                        model.as_deref().unwrap_or("not configured")
                    ))
                },
            )?
        }
        Effort { level: None, json } => {
            let effort = Session::read_only(&config, id)?
                .fixed()
                .model
                .effort
                .clone();
            query(
                json,
                || Ok(json!({"session_id": id, "effort": effort})),
                || Ok(Config::effort_report(effort.as_deref())),
            )?
        }
        Model {
            name: Some(name), ..
        } => control(ControlOp::SetModel(name))?,
        Effort {
            level: Some(level), ..
        } => control(ControlOp::SetEffort(level))?,
        Fork => out(Session::read_only(&config, id)?.fork()?)?,
        Attach { after } => client::attach(state, id, after)?,
        Cancel { turn } => client::cancel(state, id, turn.as_deref())?,
        Queue { text, replace } => client::queue(&config, id, &text, replace)?,
        Steer {
            text,
            turn,
            replace,
        } => client::steer(state, id, &text, turn.as_deref(), replace)?,
        Redirect { text, turn } => client::redirect(state, id, &text, turn.as_deref())?,
        Dismiss { seq } => client::dismiss(&config, id, seq)?,
        Fold { through } => control(ControlOp::Fold { through })?,
        Unfold => control(ControlOp::Unfold {})?,
        Pin { seq } => control(ControlOp::Pin(seq))?,
        Unpin { seq } => control(ControlOp::Unpin(seq))?,
        Reload => control(ControlOp::Reload {})?,
        Compact => return turn(TurnOp::Compact {}),
        Refine { global, yes } => {
            prepare_trust(&opts)?;
            return turn_command(
                &config,
                id,
                TurnOp::Refine { global },
                &mut Confirmer::new(yes),
            );
        }
        Distill { goal, yes } => {
            return turn_command(
                &config,
                id,
                TurnOp::Distill { goal },
                &mut Confirmer::new(yes),
            );
        }
        Revert { yes } => {
            let mut confirm = Confirmer::new(yes);
            client::undo(&config, id, &mut confirm)?;
            confirm.finish()?;
        }
        Name { name } => {
            user_mutation()?;
            praxis::rename_session(state, id, &name)?;
            out(format!("name {name}"))?;
        }
        Watches => {
            let rows = praxis::list_watches(state, id)?;
            if rows.is_empty() {
                out("no watches")?;
            } else {
                for row in rows {
                    out(format!(
                        "{}\t{}\t{}\twake={}\tonce={}",
                        row.id, row.target, row.on_kinds, row.wake, row.once
                    ))?;
                }
            }
        }
        Unwatch { watch } => {
            praxis::delete_watch(state, id, &watch)?;
            out("unwatched")?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Run a turn that is not a message in the daemon and print its report.
fn turn_command(
    config: &Config,
    id: &str,
    op: TurnOp,
    confirm: &mut Confirmer,
) -> Result<ExitCode> {
    let mut connection =
        daemon::for_work(&config.state_dir, true, config.daemon_config())?.ok_or("no daemon")?;
    connection.send(&client::turn_request(config, Some(id), &op))?;
    let mut printer = Printer::new(false, true);
    exec::follow(connection, &config.state_dir, &mut printer, confirm, None)?;
    let code = exit_code(printer.finish()?);
    std::mem::take(confirm).finish()?;
    Ok(code)
}
