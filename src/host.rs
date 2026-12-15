//! `praxis host`: the operations a program inside a turn can ask of its host.
//! The endpoint of the executing turn comes from `PRAXIS_HOST`.
use crate::Result;
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, error, fmt,
    io::{self, BufRead, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
};

fn default_notify() -> bool {
    true
}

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
    #[serde(rename = "agent.spawn")]
    AgentSpawn {
        prompt: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        detach: bool,
        /// Queue the sender when this child turn ends, fails, or opens a decision.
        #[serde(default = "default_notify")]
        notify: bool,
        /// Create a git worktree for the child at `state/worktrees/<id>`.
        #[serde(default)]
        worktree: bool,
        /// Join this group. Omitted copies the caller's group, if it has one.
        #[serde(default)]
        group: Option<String>,
    },
    #[serde(rename = "agent.list")]
    AgentList,
    #[serde(rename = "agent.status")]
    AgentStatus { session_id: String },
    #[serde(rename = "agent.wait")]
    AgentWait {
        session_ids: Vec<String>,
        #[serde(default)]
        any: bool,
        /// Milliseconds. Absent waits until the requested children have ended.
        #[serde(default)]
        timeout: Option<u64>,
    },
    #[serde(rename = "agent.events")]
    AgentEvents {
        session_id: String,
        #[serde(default)]
        after: i64,
    },
    #[serde(rename = "agent.send")]
    AgentSend {
        session_id: String,
        text: String,
        how: String,
        #[serde(default = "default_notify")]
        notify: bool,
    },
    #[serde(rename = "agent.cancel")]
    AgentCancel { session_id: String },
    #[serde(rename = "session.list")]
    SessionList,
    #[serde(rename = "session.status")]
    SessionStatus { session: String },
    #[serde(rename = "session.events")]
    SessionEvents {
        session: String,
        #[serde(default)]
        after: i64,
    },
    #[serde(rename = "session.send")]
    SessionSend {
        session: String,
        text: String,
        how: String,
        #[serde(default = "default_notify")]
        notify: bool,
    },
    /// Ask another session and wait for its answer. `timeout` is milliseconds.
    #[serde(rename = "session.ask")]
    SessionAsk {
        session: String,
        text: String,
        #[serde(default)]
        timeout: Option<u64>,
    },
    /// Answer a question this session was asked. Maps to `session/questionReply`.
    #[serde(rename = "session.reply")]
    SessionReply { question_id: String, text: String },
    #[serde(rename = "group.get")]
    GroupGet { name: String },
    #[serde(rename = "group.add")]
    GroupAdd { name: String, session: String },
    #[serde(rename = "group.members")]
    GroupMembers { name: String },
    #[serde(rename = "group.send")]
    GroupSend {
        name: String,
        to: String,
        text: String,
        how: String,
        #[serde(default = "default_notify")]
        notify: bool,
    },
    /// Wait until group members are idle. `timeout` is milliseconds.
    #[serde(rename = "group.wait")]
    GroupWait {
        name: String,
        #[serde(default)]
        any: bool,
        #[serde(default)]
        timeout: Option<u64>,
    },
    #[serde(rename = "group.cancel")]
    GroupCancel { name: String },
    #[serde(rename = "session.cancel")]
    SessionCancel { session: String },
    #[serde(rename = "session.control")]
    SessionControl {
        session: String,
        control: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        through: Option<i64>,
        #[serde(default)]
        seq: Option<i64>,
    },
    #[serde(rename = "session.watch")]
    SessionWatch {
        session: String,
        on: Vec<String>,
        #[serde(default)]
        wake: bool,
        #[serde(default)]
        once: bool,
    },
    #[serde(rename = "session.unwatch")]
    SessionUnwatch { session: String },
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
    /// Spawn a child session and wait for its answer. This sends `agent.spawn`, then `agent.wait`
    Delegate {
        prompt: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
    },
    /// Spawn, watch and message a child session of this turn
    #[command(subcommand)]
    Agent(Agent),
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
pub enum Agent {
    /// Start a child session and return its id
    Spawn {
        prompt: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        /// Keep the child running after this turn ends
        #[arg(long)]
        detach: bool,
        /// Give the child its own git worktree and branch
        #[arg(long)]
        worktree: bool,
        /// Put the child in this group
        #[arg(long)]
        group: Option<String>,
    },
    /// List the child sessions of this turn's session
    List,
    /// Status of one child session
    Status { session_id: String },
    /// Wait until child turns end. `timeout` is milliseconds
    Wait {
        session_ids: Vec<String>,
        /// Return when any one of them ends
        #[arg(long)]
        any: bool,
        /// Stop waiting after this many milliseconds
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Stream one child session's events until this command is interrupted
    Events {
        session_id: String,
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
    /// Send a message to a child, or `parent` to steer this session's owner
    Send {
        session_id: String,
        text: String,
        /// `queue`, `steer` or `redirect`
        #[arg(long)]
        how: String,
    },
    /// Cancel a child's active turn
    Cancel { session_id: String },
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
    } else if message.contains("max_running")
        || message.contains("max_wake_depth")
        || message.contains("max_unattended_wakes")
    {
        "limit"
    } else if message.contains("already in use")
        || message.contains("ambiguous session")
        || message.contains("not available without a daemon")
        || message.contains("watch on must be")
        || message.contains("control must be")
        || message.contains("needs a name")
        || message.contains("needs an effort")
        || message.contains("needs a seq")
        || message.contains("detach is not available")
        || message.contains("needs a prompt")
        || message.contains("needs text")
        || message.contains("needs a session id")
        || message.contains("needs session_ids")
        || message.starts_with("how must be")
        || message == "unknown reasoning effort"
        || message.contains("unknown model")
    {
        "invalid"
    } else if message.contains("not allowed")
        || message.contains("not a child")
        || message.contains("a turn cannot change")
    {
        "denied"
    } else if message.starts_with("unknown session") {
        "not_found"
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
        Action::Delegate { .. } => {
            unreachable!("delegate is agent.spawn followed by agent.wait")
        }
        Action::Agent(Agent::Spawn {
            prompt,
            name,
            model,
            effort,
            detach,
            worktree,
            group,
        }) => Request::AgentSpawn {
            prompt,
            name,
            model,
            effort,
            detach,
            notify: true,
            worktree,
            group,
        },
        Action::Agent(Agent::List) => Request::AgentList,
        Action::Agent(Agent::Status { session_id }) => Request::AgentStatus { session_id },
        Action::Agent(Agent::Wait {
            session_ids,
            any,
            timeout,
        }) => Request::AgentWait {
            session_ids,
            any,
            timeout,
        },
        Action::Agent(Agent::Events { session_id, after }) => {
            Request::AgentEvents { session_id, after }
        }
        Action::Agent(Agent::Send {
            session_id,
            text,
            how,
        }) => Request::AgentSend {
            session_id,
            text,
            how,
            notify: true,
        },
        Action::Agent(Agent::Cancel { session_id }) => Request::AgentCancel { session_id },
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
    if let Action::Delegate {
        prompt,
        model,
        effort,
    } = action
    {
        return composed_delegate(&endpoint, prompt, model, effort);
    }
    for reply in exchange(&endpoint, &to_request(action)?)? {
        if let Some(event) = reply.get("event") {
            println!("{event}");
        }
        if reply.get("result").is_some() {
            println!("{}", reply["result"]);
        }
    }
    Ok(())
}

/// `praxis host delegate`: spawn a child, then wait for that one turn.
/// A finished child is printed as `{session_id, status, text, reason}`.
/// Failure and cancellation exit with `reason`. Events from the wait are not printed.
fn composed_delegate(
    endpoint: &std::ffi::OsStr,
    prompt: String,
    model: Option<String>,
    effort: Option<String>,
) -> Result<()> {
    let spawned = result_of(exchange(
        endpoint,
        &Request::AgentSpawn {
            prompt,
            name: None,
            model,
            effort,
            detach: false,
            notify: false,
            worktree: false,
            group: None,
        },
    )?)?;
    let session_id = spawned["session_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("agent.spawn returned no session id")?
        .to_owned();
    let waited = result_of(exchange(
        endpoint,
        &Request::AgentWait {
            session_ids: vec![session_id],
            any: false,
            timeout: None,
        },
    )?)?;
    if waited["timed_out"].as_bool().unwrap_or(false) {
        return Err("agent.wait timed out".into());
    }
    let Some(row) = waited["finished"].as_array().and_then(|rows| rows.first()) else {
        return Err("agent.wait returned no child".into());
    };
    match row["status"].as_str() {
        Some("finished") => {
            println!("{row}");
            Ok(())
        }
        Some("failed") | Some("cancelled") => Err(row["reason"]
            .as_str()
            .filter(|reason| !reason.is_empty())
            .unwrap_or("agent failed")
            .to_owned()
            .into()),
        _ => Err(format!("agent.wait returned {row}").into()),
    }
}

fn exchange(endpoint: &std::ffi::OsStr, request: &Request) -> Result<Vec<Value>> {
    let mut stream = UnixStream::connect(endpoint)?;
    serde_json::to_writer(&mut stream, &(env::var(TOKEN)?, request))?;
    stream.shutdown(Shutdown::Write)?;
    let reader = io::BufReader::new(stream);
    let mut replies = Vec::new();
    for line in reader.lines() {
        let reply: Value = serde_json::from_str(&line?)?;
        if let Some(error) = reply.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("host error");
            return Err(message.into());
        }
        replies.push(reply);
    }
    Ok(replies)
}

fn result_of(replies: Vec<Value>) -> Result<Value> {
    replies
        .into_iter()
        .rev()
        .find(|reply| reply.get("result").is_some())
        .map(|reply| reply["result"].clone())
        .ok_or_else(|| "the host returned no result".into())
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
        assert_eq!(code_of("max_running 4 reached"), "limit");
        assert_eq!(code_of("name worker is already in use"), "invalid");
        assert_eq!(
            code_of("detach is not available without a daemon"),
            "invalid"
        );
        assert_eq!(
            code_of("session abc is not a child of this session"),
            "denied"
        );
        assert_eq!(code_of("unknown session abc"), "not_found");
        assert_eq!(code_of("ambiguous session abcdef"), "invalid");
        assert_eq!(code_of("max_wake_depth 3 reached"), "limit");
        assert_eq!(code_of("Transport closed"), "failed");
    }
}
