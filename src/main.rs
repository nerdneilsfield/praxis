use std::process::ExitCode;

const USAGE: &str = "\
Usage: praxis [OPTIONS]

Options:
  -h, --help  Print help
";

fn main() -> ExitCode {
    if let Some(arg) = std::env::args_os().nth(1) {
        match arg.to_str() {
            Some("-h") | Some("--help") => {}
            _ => {
                eprintln!("praxis: unknown argument '{}'", arg.to_string_lossy());
                return ExitCode::from(2);
            }
        }
    }

    print!("praxis {}\n\n{}", env!("CARGO_PKG_VERSION"), USAGE);
    ExitCode::SUCCESS
}
