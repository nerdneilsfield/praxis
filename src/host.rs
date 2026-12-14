//! Commands run inside a shell inherit the endpoint of the executing turn.
use crate::Result;
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
};

#[derive(Parser, Serialize, Deserialize)]
#[command(name = "praxis", about = "Access the current Praxis turn")]
pub(crate) struct Request {
    #[command(subcommand)]
    pub action: Action,
}

#[derive(Subcommand, Serialize, Deserialize)]
pub(crate) enum Action {
    #[command(subcommand)]
    Output(Output),
    #[command(subcommand)]
    History(History),
    #[command(subcommand)]
    Process(Process),
    Skills {
        #[command(subcommand)]
        action: Option<Skill>,
    },
    #[command(subcommand)]
    Mcp(Mcp),
    Delegate {
        prompt: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
    },
    #[command(subcommand)]
    Session(Session),
}
#[derive(Subcommand, Serialize, Deserialize)]
pub(crate) enum Output {
    Lines {
        id: String,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long)]
        contains: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
}
#[derive(Subcommand, Serialize, Deserialize)]
pub(crate) enum History {
    Read {
        #[arg(long, default_value_t = 0)]
        after: i64,
        #[arg(long,default_value_t=-1)]
        limit: i64,
    },
}
#[derive(Subcommand, Serialize, Deserialize)]
pub(crate) enum Process {
    Start {
        command: String,
    },
    Read {
        id: String,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long)]
        limit: Option<u64>,
    },
    Stop {
        id: String,
    },
}
#[derive(Subcommand, Serialize, Deserialize)]
pub(crate) enum Skill {
    List,
    Read { name: String },
}
#[derive(Subcommand, Serialize, Deserialize)]
pub(crate) enum Mcp {
    List,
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
#[derive(Subcommand, Serialize, Deserialize)]
pub(crate) enum Session {
    Context,
    Fold {
        #[arg(long)]
        through: Option<i64>,
    },
    Unfold,
}

pub const ENDPOINT: &str = "PRAXIS_HOST";
pub const TOKEN: &str = "PRAXIS_CALL_TOKEN";

pub fn run() -> Result<()> {
    let mut request = Request::parse();
    if let Action::Mcp(Mcp::Call { args, .. }) = &mut request.action
        && args == "-"
    {
        args.clear();
        io::stdin().read_to_string(args)?;
    }
    let mut stream = UnixStream::connect(env::var_os(ENDPOINT).unwrap())?;
    serde_json::to_writer(&mut stream, &(env::var(TOKEN)?, request))?;
    stream.shutdown(Shutdown::Write)?;
    let reply: Value = serde_json::from_reader(io::BufReader::new(stream))?;
    if let Some(error) = reply["error"].as_str() {
        return Err(error.into());
    }
    println!("{}", reply["result"]);
    Ok(())
}
pub(crate) fn respond(mut stream: UnixStream, result: Result<Value>) {
    let value = match result {
        Ok(v) => json!({"result":v}),
        Err(e) => json!({"error":e.to_string()}),
    };
    let _ = writeln!(stream, "{value}");
}
