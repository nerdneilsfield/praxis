//! `praxis host`: the operations a program inside a turn can ask of its host.
//! The endpoint of the executing turn comes from `PRAXIS_HOST`.
use crate::Result;
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, error, fmt,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
};

/// One host request. The `op` tag is the protocol. `praxis host` converts CLI
/// arguments into this enum; the Python library sends it directly.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
pub(crate) enum Request {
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
    #[serde(rename = "mcp.call")]
    McpCall {
        server: String,
        tool: String,
        arguments: Value,
    },
    #[serde(rename = "delegate")]
    Delegate {
        prompt: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
    },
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
    #[serde(rename = "session.context")]
    SessionContext,
    #[serde(rename = "session.fold")]
    SessionFold {
        #[serde(default)]
        through: Option<i64>,
    },
    #[serde(rename = "session.unfold")]
    SessionUnfold,
    #[serde(rename = "session.pin")]
    SessionPin { seq: i64 },
    #[serde(rename = "session.unpin")]
    SessionUnpin { seq: i64 },
}

#[derive(Subcommand)]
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
    /// Show, fold, or pin the context of this session
    #[command(subcommand)]
    Session(Session),
}
#[derive(Subcommand)]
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
#[derive(Subcommand)]
pub enum History {
    Read {
        #[arg(long, default_value_t = 0)]
        after: i64,
        #[arg(long, default_value_t = -1)]
        limit: i64,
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
        #[arg(long)]
        limit: Option<u64>,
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
pub enum Session {
    Context,
    Fold {
        #[arg(long)]
        through: Option<i64>,
    },
    Unfold,
    Pin {
        seq: i64,
    },
    Unpin {
        seq: i64,
    },
}

pub const ENDPOINT: &str = "PRAXIS_HOST";
pub const TOKEN: &str = "PRAXIS_CALL_TOKEN";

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
        || message.starts_with("unknown MCP server ")
        || message == "Query returned no rows"
    {
        "not_found"
    } else if message.contains("is not a user message of this session")
        || message == "process.read limit must be positive"
        || message == "process.start requires a command string"
        || message.starts_with("process task id must be")
        || message.contains("arguments must be an object")
    {
        "invalid"
    } else if message.contains("not allowed") {
        "denied"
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
        Action::Output(Output::Lines {
            id,
            offset,
            contains,
            limit,
        }) => Request::OutputLines {
            id,
            offset,
            contains,
            limit,
        },
        Action::History(History::Read { after, limit }) => Request::HistoryRead {
            after,
            limit: (limit >= 0).then_some(limit),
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
        Action::Delegate {
            prompt,
            model,
            effort,
        } => Request::Delegate {
            prompt,
            model,
            effort,
        },
        Action::Session(Session::Context) => Request::SessionContext,
        Action::Session(Session::Fold { through }) => Request::SessionFold { through },
        Action::Session(Session::Unfold) => Request::SessionUnfold,
        Action::Session(Session::Pin { seq }) => Request::SessionPin { seq },
        Action::Session(Session::Unpin { seq }) => Request::SessionUnpin { seq },
    })
}

/// Send one host operation to the turn this program runs in.
pub fn run(action: Action) -> Result<()> {
    let endpoint = env::var_os(ENDPOINT)
        .ok_or("praxis host only works inside a program that Praxis is running in a turn")?;
    let request = to_request(action)?;
    let mut stream = UnixStream::connect(endpoint)?;
    serde_json::to_writer(&mut stream, &(env::var(TOKEN)?, request))?;
    stream.shutdown(Shutdown::Write)?;
    let reply: Value = serde_json::from_reader(io::BufReader::new(stream))?;
    if let Some(error) = reply.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("host error");
        return Err(message.into());
    }
    println!("{}", reply["result"]);
    Ok(())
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
        assert_eq!(code_of("Transport closed"), "failed");
    }
}
