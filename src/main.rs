use praxis::{
    Approver, Command, Responses, Result, Session, accept_answer,
    config::{Config, Options},
};
use std::{
    env,
    io::{self, Write},
    process::ExitCode,
};

const USAGE: &str = "Usage: praxis [OPTIONS] config show [--sources]
       praxis [OPTIONS] run <PROMPT>
       praxis [OPTIONS] --session ID run <PROMPT>
       praxis [OPTIONS] sessions

Only use run with a trusted gateway and workspace. Model code runs as your user.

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
        println!("{path}\n{diff}");
        print!("write {path}? [y/N] ");
        io::stdout().flush()?;
        let mut answer = String::new();
        if io::stdin().read_line(&mut answer)? == 0 {
            return Ok(false);
        }
        Ok(accept_answer(&answer))
    }
}

fn main() -> ExitCode {
    match cli() {
        Ok(()) => ExitCode::SUCCESS,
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
            "-h" | "--help" => break,
            "run" => {
                let prompt = args.next().ok_or("expected run <PROMPT>")?;
                if args.next().is_some() {
                    return Err("expected one quoted prompt".into());
                }
                let config = Config::load(opts)?;
                let command = Command::parse(&prompt);
                if !matches!(command, Command::Message(_)) && session.is_none() {
                    return Err(format!("{prompt} requires --session ID").into());
                }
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
                match command {
                    Command::Message(text) => {
                        let mut provider = Responses::new(open.fixed())?;
                        println!("{}", open.turn(&mut provider, &text)?);
                    }
                    Command::Reload => println!("{}", open.reload(&config)?),
                    Command::Refine { global } => {
                        let mut provider = Responses::new(open.fixed())?;
                        println!(
                            "{}",
                            open.refine(&config, &mut provider, global, &mut Terminal)?
                        );
                    }
                }
                return Ok(());
            }
            "sessions" => {
                if args.next().is_some() {
                    return Err("sessions takes no arguments".into());
                }
                let config = Config::load(opts)?;
                for id in Session::list(&config)? {
                    println!("{id}");
                }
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
                println!("{}", Config::load(opts)?.show(sources));
                return Ok(());
            }
            _ => return Err(format!("unknown argument '{arg}'").into()),
        }
    }
    println!("praxis {}\n\n{USAGE}", env!("CARGO_PKG_VERSION"));
    Ok(())
}
