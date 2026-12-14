use praxis::{
    Approver, Command, Result, Session, UndoApprover,
    auth::{AuthCommand, AuthStore},
    client, command_report,
    config::{Config, Options, ProjectTrust, TrustStatus},
    daemon,
};
use std::{
    env,
    io::{self, IsTerminal, Write},
    process::ExitCode,
};

const USAGE: &str = "Usage: praxis [OPTIONS] config show [--sources]
       praxis [OPTIONS] login <PROVIDER>
       praxis [OPTIONS] logout <PROVIDER>
       praxis [OPTIONS] auth status
       praxis [OPTIONS] trust
       praxis [OPTIONS] trust status
       praxis [OPTIONS] untrust
       praxis [OPTIONS] run <PROMPT>
       praxis [OPTIONS] --session ID run <PROMPT>
       praxis [OPTIONS] --session ID context
       praxis [OPTIONS] --session ID compact
       praxis [OPTIONS] --session ID undo
       praxis [OPTIONS] --session ID /copy | /fork | /revert
       praxis [OPTIONS] /models
       praxis [OPTIONS] --session ID /usage
       praxis [OPTIONS] --session ID usage
       praxis [OPTIONS] /model [NAME]
       praxis [OPTIONS] /effort [LEVEL]
       praxis [OPTIONS] update --models
       praxis [OPTIONS] tui
       praxis [OPTIONS] attach SESSION_ID [--after N]
       praxis [OPTIONS] cancel SESSION_ID TURN_ID
       praxis [OPTIONS] daemon start
       praxis [OPTIONS] sessions

Only use run with a trusted gateway and workspace. Model code runs as your user.
Execution hooks and environment exclusions are configured only in the user's
global [execution] section. This runtime is not a sandbox.

Options:
  --workspace DIR  Project root
  --config FILE    Global configuration
  --state-dir DIR  Session data
  --session ID     Continue a session of this workspace
  --model NAME     Model name
  --base-url URL   Responses API base URL
  -h, --help       Print help";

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
            "Trust project {}? Project instructions and checks may run code. [y/N]: ",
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

fn auth_action(opts: Options, args: &[&str]) -> Result<()> {
    let command = AuthCommand::parse(args)?;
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

fn cli() -> Result<()> {
    let mut args = env::args().skip(1);
    let mut opts = Options::default();
    let mut session = None;
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("missing value for {arg}"))
        };
        match arg.as_str() {
            "--workspace" => opts.workspace = Some(value()?.into()),
            "--config" => opts.config = Some(value()?.into()),
            "--state-dir" => opts.state_dir = Some(value()?.into()),
            "--base-url" => opts.base_url = Some(value()?),
            "--model" => opts.model = Some(value()?),
            "--session" => session = Some(value()?),
            "/quit" | "/exit" => return Ok(()),
            "-h" | "--help" | "/help" => {
                writeln!(
                    io::stdout(),
                    "praxis {}\n\n{USAGE}",
                    env!("CARGO_PKG_VERSION")
                )?;
                return Ok(());
            }
            "sessions" | "/sessions" => {
                if args.next().is_some() {
                    return Err("sessions takes no arguments".into());
                }
                let config = Config::load(opts)?;
                for id in Session::list(&config)? {
                    println!("{id}");
                }
                return Ok(());
            }
            _ if matches!(
                arg.as_str(),
                "run" | "context" | "compact" | "usage" | "undo" | "revert" | "fork" | "copy"
            ) || arg.starts_with('/') =>
            {
                let prompt = match arg.as_str() {
                    "undo" => "/revert".to_owned(),
                    "run" => args.next().ok_or("expected run <PROMPT>")?,
                    "context" | "compact" | "usage" | "copy" | "fork" | "revert" => {
                        format!("/{arg}")
                    }
                    _ => {
                        let mut prompt = arg;
                        if matches!(prompt.as_str(), "/model" | "/effort")
                            && let Some(value) = args.next()
                        {
                            prompt.push(' ');
                            prompt.push_str(&value);
                        }
                        prompt
                    }
                };
                if args.next().is_some() {
                    return Err("unexpected argument after command".into());
                }
                if matches!(prompt.as_str(), "/fork" | "/copy" | "/revert") {
                    let id = session
                        .as_deref()
                        .ok_or_else(|| format!("{prompt} requires --session ID"))?;
                    let config = Config::load(opts)?;
                    if prompt == "/revert"
                        && let Some(mut conn) = client::connect(&config.state_dir)?
                    {
                        return client::undo(&mut conn, &config, id);
                    }
                    let mut open = Session::resume(&config, id)?;
                    match prompt.as_str() {
                        "/fork" => println!("{}", open.fork()?),
                        "/copy" => praxis::tui::copy_text(&open.last_reply()?)?,
                        _ => println!("{}", open.undo(&mut UndoTerminal)?),
                    }
                    return Ok(());
                }
                let command = Command::parse(&prompt);
                if command.requires_session() && session.is_none() {
                    return Err(format!("{prompt} requires --session ID").into());
                }
                prepare_trust(&opts)?;
                let config = Config::load_for(opts, Some(&command))?;
                if session.is_none()
                    && let Some(report) = command_report(&command, &config, None)
                {
                    writeln!(io::stdout(), "{report}")?;
                    return Ok(());
                }
                // A service that exists takes the command. Once the command
                // is handed over it is never run a second time here.
                if let Some(mut conn) = client::connect(&config.state_dir)? {
                    return client::run(&mut conn, &config, session.as_deref(), &prompt);
                }
                let selection = command.selection(&config)?;
                let mut open = match &session {
                    Some(id) => Session::resume(&config, id)?,
                    None => {
                        let created = Session::create(&config)?;
                        eprintln!("session {}", created.id());
                        let stats = created.report(&config)?;
                        if !stats.is_empty() {
                            eprintln!("{stats}");
                        }
                        created
                    }
                };
                if let Some(selection) = selection {
                    println!("{}", open.select(selection)?);
                    return Ok(());
                }
                if let Some(report) = command_report(&command, &config, Some(&open)) {
                    writeln!(io::stdout(), "{report}")?;
                    return Ok(());
                }
                match command {
                    Command::Message(text) => {
                        let mut provider = open.model()?;
                        println!("{}", open.turn(&mut provider, &text)?);
                    }
                    Command::Models | Command::Model(None) | Command::Effort(None) => {
                        unreachable!()
                    }
                    Command::Model(Some(_)) | Command::Effort(Some(_)) => unreachable!(),
                    Command::Usage => println!("{}", open.usage_report()?),
                    Command::Reload => println!("{}", open.reload(&config)?),
                    Command::Context => println!("{}", open.context_report()?),
                    Command::Compact => {
                        let mut provider = open.model()?;
                        println!("{}", open.compact_report(&mut provider)?);
                    }
                    Command::Refine { global } => {
                        let mut provider = open.model()?;
                        println!(
                            "{}",
                            open.refine(&config, &mut provider, global, &mut Terminal)?
                        );
                    }
                }
                return Ok(());
            }
            "trust" => {
                let trust = ProjectTrust::from_options(&opts)?;
                match args.next().as_deref() {
                    None => {
                        trust.record(true)?;
                        println!("trusted: {}", trust.root.display());
                    }
                    Some("status") if args.next().is_none() => {
                        println!("{}: {}", trust.status.as_str(), trust.root.display());
                    }
                    _ => return Err("expected trust or trust status".into()),
                }
                return Ok(());
            }
            "untrust" => {
                if args.next().is_some() {
                    return Err("untrust takes no arguments".into());
                }
                let trust = ProjectTrust::from_options(&opts)?;
                trust.record(false)?;
                println!("untrusted: {}", trust.root.display());
                return Ok(());
            }
            "login" | "logout" | "auth" => {
                let is_auth = arg == "auth";
                let mut words = vec![arg];
                if is_auth {
                    words.push(args.next().ok_or("expected auth status")?);
                } else {
                    if let Some(provider) = args.next() {
                        words.push(provider);
                    }
                }
                if args.next().is_some() {
                    return Err("too many auth arguments".into());
                }
                let words = words.iter().map(String::as_str).collect::<Vec<_>>();
                return auth_action(opts, &words);
            }
            "attach" => {
                let id = args.next().ok_or("expected attach SESSION_ID")?;
                let after = match args.next().as_deref() {
                    None => 0,
                    Some("--after") => args
                        .next()
                        .ok_or("missing value for --after")?
                        .parse()
                        .map_err(|_| "--after takes a sequence number")?,
                    Some(other) => return Err(format!("unknown argument '{other}'").into()),
                };
                if args.next().is_some() {
                    return Err("attach takes one session id".into());
                }
                let config = Config::load(opts)?;
                return client::attach(&config.state_dir, &id, after);
            }
            "cancel" => {
                let session = args.next().ok_or("expected cancel SESSION_ID TURN_ID")?;
                let turn = args.next().ok_or("expected cancel SESSION_ID TURN_ID")?;
                if args.next().is_some() {
                    return Err("cancel takes a session id and a turn id".into());
                }
                let config = Config::load(opts)?;
                return client::cancel(&config.state_dir, &session, &turn);
            }
            "daemon" => {
                if args.next().as_deref() != Some("start") || args.next().is_some() {
                    return Err("expected daemon start".into());
                }
                let config = Config::load(opts)?;
                return daemon::serve(&config.state_dir);
            }
            "tui" => {
                if args.next().is_some() {
                    return Err("tui takes no arguments".into());
                }
                prepare_trust(&opts)?;
                return praxis::tui::run(Config::load(opts)?, session);
            }
            "update" => {
                if args.next().as_deref() != Some("--models") || args.next().is_some() {
                    return Err("expected update --models".into());
                }
                if !Config::load(opts)?.refresh_models(true)? {
                    return Err("could not refresh any model catalog".into());
                }
                println!("model catalog updated");
                return Ok(());
            }
            "config" => {
                if args.next().as_deref() != Some("show") {
                    return Err("expected config show [--sources]".into());
                }
                let sources = match args.next().as_deref() {
                    None => false,
                    Some("--sources") if args.next().is_none() => true,
                    _ => return Err("expected config show [--sources]".into()),
                };
                writeln!(io::stdout(), "{}", Config::load(opts)?.show(sources))?;
                return Ok(());
            }
            _ => return Err(format!("unknown argument '{arg}'").into()),
        }
    }
    if io::stdin().is_terminal() && io::stdout().is_terminal() {
        prepare_trust(&opts)?;
        return praxis::tui::run(Config::load(opts)?, session);
    }
    writeln!(
        io::stdout(),
        "praxis {}\n\n{USAGE}",
        env!("CARGO_PKG_VERSION")
    )?;
    Ok(())
}
