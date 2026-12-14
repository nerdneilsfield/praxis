//! `praxis host`: the operations a program inside a turn can ask of its host.
//! The endpoint of the executing turn comes from `PRAXIS_HOST`.
use crate::Result;
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
};

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    pub action: Action,
}

#[derive(Subcommand, Serialize, Deserialize)]
pub enum Action {
    /// Read the output of an earlier program by its outputId
    #[command(subcommand)]
    Output(Output),
    /// Read committed session events
    #[command(subcommand)]
    History(History),
    /// Start, read and stop background processes owned by this turn
    #[command(subcommand)]
    Process(Process),
    /// List or read skills
    Skills {
        #[command(subcommand)]
        action: Option<Skill>,
    },
    /// List MCP servers and their tools, or call a tool
    #[command(subcommand)]
    Mcp(Mcp),
    /// Run a prompt in an independent child session and return its answer
    Delegate {
        prompt: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
    },
    /// Show or fold the context of this session
    #[command(subcommand)]
    Session(Session),
}
#[derive(Subcommand, Serialize, Deserialize)]
pub enum Output {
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
pub enum History {
    Read {
        #[arg(long, default_value_t = 0)]
        after: i64,
        #[arg(long,default_value_t=-1)]
        limit: i64,
    },
}
#[derive(Subcommand, Serialize, Deserialize)]
pub enum Process {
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
pub enum Skill {
    List,
    Read { name: String },
}
#[derive(Subcommand, Serialize, Deserialize)]
pub enum Mcp {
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
pub enum Session {
    Context,
    Fold {
        #[arg(long)]
        through: Option<i64>,
    },
    Unfold,
}

pub const ENDPOINT: &str = "PRAXIS_HOST";
pub const TOKEN: &str = "PRAXIS_CALL_TOKEN";

/// Send one host operation to the turn this program runs in.
pub fn run(action: Action) -> Result<()> {
    let endpoint = env::var_os(ENDPOINT)
        .ok_or("praxis host only works inside a program that Praxis is running in a turn")?;
    let mut request = Request { action };
    if let Action::Mcp(Mcp::Call { args, .. }) = &mut request.action
        && args == "-"
    {
        args.clear();
        io::stdin().read_to_string(args)?;
    }
    let mut stream = UnixStream::connect(endpoint)?;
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
