use praxis::{
    Responses, Result,
    config::{Config, Options},
    run_configured,
};
use std::{env, process::ExitCode};

const USAGE: &str = "Usage: praxis [OPTIONS] config show [--sources]
       praxis [OPTIONS] run <PROMPT>

Only use run with a trusted gateway and workspace. Model code runs as your user.

Options:
  --workspace DIR  Project root
  --config FILE    Global configuration
  --state-dir DIR  Session data
  --model NAME     Model name
  --base-url URL   Responses API base URL
  -h, --help       Print help";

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
            "-h" | "--help" => break,
            "run" => {
                let prompt = args.next().ok_or("expected run <PROMPT>")?;
                if args.next().is_some() {
                    return Err("expected one quoted prompt".into());
                }
                let config = Config::load(opts)?;
                let mut provider = Responses::new(&config)?;
                println!("{}", run_configured(&mut provider, &config, &prompt)?);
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
