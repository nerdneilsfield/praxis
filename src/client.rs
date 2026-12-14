//! The local daemon client: one line of JSON per message.

use crate::{
    ControlOp, Result, TurnOp,
    config::Config,
    daemon::{self, socket_path},
    exec::Confirmer,
    history::{self, Event},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::Path,
};

pub struct Connection {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

/// A session the daemon has work or a subscriber for.
#[derive(serde::Deserialize, serde::Serialize)]
pub struct ActiveSession {
    pub session_id: String,
    pub busy: bool,
    pub turn_id: Option<String>,
    pub subscribers: usize,
    /// The owning session, when this session was spawned.
    #[serde(default)]
    pub parent: Option<String>,
    /// The session's name, when it has one.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(serde::Deserialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub version: String,
    pub build_match: bool,
    pub sessions: Vec<ActiveSession>,
}

/// Connect to the daemon of this state directory. `Ok(None)` means there is
/// no service: the socket does not exist, nothing listens on it any more, or
/// the path cannot hold one. Anything else is a failure the caller must not
/// work around by running the turn itself.
pub fn connect(state: &Path) -> Result<Option<Connection>> {
    match UnixStream::connect(socket_path(state)) {
        Ok(stream) => Ok(Some(Connection {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
        })),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::InvalidInput
            ) =>
        {
            // A path that cannot hold a Unix socket has no service behind it.
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

pub fn status(state: &Path) -> Result<Option<DaemonStatus>> {
    let Some(mut conn) = connect(state)? else {
        return Ok(None);
    };
    conn.send(&json!({"op": "status", "build":crate::daemon::build_id()?}))?;
    let frame = conn.expect("status")?;
    Ok(Some(serde_json::from_value(frame)?))
}

pub(crate) fn stop(state: &Path) -> Result<bool> {
    let Some(mut conn) = connect(state)? else {
        return Ok(false);
    };
    conn.send(&json!({"op": "stop"}))?;
    conn.expect("stopped")?;
    Ok(true)
}

impl Connection {
    pub fn send(&mut self, value: &Value) -> Result<()> {
        serde_json::to_writer(&mut self.writer, value)?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()?;
        Ok(())
    }

    /// Read the next frame of a streaming request.
    pub fn next_frame(&mut self) -> Result<Option<Value>> {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => return Ok(None),
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        }
        Ok(Some(serde_json::from_str(&line)?))
    }

    /// Read until the daemon answers a request with `kind`.
    fn expect(&mut self, kind: &str) -> Result<Value> {
        while let Some(frame) = self.next_frame()? {
            match frame["type"].as_str() {
                Some("error") => return Err(refusal(&frame)),
                Some(found) if found == kind => return Ok(frame),
                _ => {}
            }
        }
        Err("the daemon closed the connection".into())
    }
}

pub(crate) fn refusal(frame: &Value) -> Box<dyn std::error::Error> {
    frame["message"]
        .as_str()
        .unwrap_or("the daemon refused the request")
        .to_owned()
        .into()
}

pub(crate) fn event(frame: &Value) -> Option<Event> {
    serde::Deserialize::deserialize(frame).ok()
}

pub(crate) fn attach_connection(state: &Path, id: &str, after: i64) -> Result<Connection> {
    let mut conn = connect(state)?.ok_or("no daemon is listening on this state directory")?;
    conn.send(&json!({"op": "attach", "session_id": id, "after": after}))?;
    Ok(conn)
}

/// The request that starts a turn. A session id continues that session;
/// without one the daemon creates a session with the options of `config`.
pub fn turn_request(config: &Config, session: Option<&str>, op: &TurnOp) -> Value {
    let mut request = json!({
        "op": "turn",
        "turn": op,
        "workspace": config.workspace.display().to_string(),
        "session_id": session,
        "model": config.model,
        "effort": config.effort,
        "base_url": config.base_url_override,
    });
    // A default path that does not exist is not a configuration file. The
    // daemon resolves its own default, and passing the path on would make it
    // an explicit file that must exist.
    if config.config_explicit {
        request["config"] = json!(config.config_path.display().to_string());
    }
    request
}

/// Answer an open decision of a session: a write the turn asks about, or an
/// undo somebody asked for. `Ok(false)` means it was resolved already, by an
/// answer that arrived first or by a timeout.
pub fn decide(state: &Path, session: &str, decision: &str, accepted: bool) -> Result<bool> {
    let mut conn = connect(state)?.ok_or_else(|| no_daemon(state, session))?;
    conn.send(&json!({
        "op": "decide",
        "session_id": session,
        "decision_id": decision,
        "accepted": accepted,
    }))?;
    let frame = conn
        .next_frame()?
        .ok_or("the daemon closed the connection")?;
    match frame["type"].as_str() {
        Some("decided") => Ok(true),
        Some("error") if frame["message"] == "already_resolved" => Ok(false),
        _ => Err(refusal(&frame)),
    }
}

/// Run one control operation through the daemon, starting it when needed.
pub fn control(config: &Config, session: &str, op: &ControlOp) -> Result<String> {
    let mut conn =
        daemon::for_work(&config.state_dir, true, config.daemon_config())?.ok_or("no daemon")?;
    let mut request = json!({
        "op": "control",
        "control": op,
        "session_id": session,
        "workspace": config.workspace.display().to_string(),
        "base_url": config.base_url_override,
    });
    if config.config_explicit {
        request["config"] = json!(config.config_path.display().to_string());
    }
    conn.send(&request)?;
    let done = conn.expect("done")?;
    Ok(done["report"].as_str().unwrap_or_default().to_owned())
}

/// The error for an operation that needs a daemon when none is running. A
/// session held by a foreground process is named as such.
fn no_daemon(state: &Path, session: &str) -> Box<dyn std::error::Error> {
    if history::held(state, session).unwrap_or(false) {
        daemon::foreground_message(session).into()
    } else {
        "no daemon is listening on this state directory".into()
    }
}

/// Print the events of a session above `after`, one JSON object per line,
/// until the turn that is running now ends. Events that arrive both from the
/// subscription and from the database are printed once.
pub fn attach(state: &Path, id: &str, after: i64) -> Result<()> {
    let mut conn = attach_connection(state, id, after)?;
    let mut seen = HashSet::new();
    let mut busy = false;
    let mut cursor = after;
    loop {
        while let Some(frame) = conn.next_frame()? {
            match frame["type"].as_str() {
                Some("error") => return Err(refusal(&frame)),
                Some("subscribed") => {
                    busy = frame["busy"] == true;
                }
                Some("event") => {
                    let Some(event) = event(&frame) else {
                        continue;
                    };
                    cursor = cursor.max(event.seq);
                    if event.seq > after && seen.insert(event.seq) {
                        println!("{frame}");
                    }
                }
                Some("response.output_text.delta") => println!("{frame}"),
                Some("caught_up") if !busy => return Ok(()),
                Some("idle") => return Ok(()),
                _ => {}
            }
        }

        conn = attach_connection(state, id, cursor)?;
        busy = true;
    }
}

/// Cancel the named turn if it is still the active turn of that session.
pub fn cancel(state: &Path, session: &str, turn: Option<&str>) -> Result<()> {
    let turn = cancel_turn(state, session, turn)?;
    println!("cancelled session {session} turn {turn}");
    Ok(())
}

/// Cancel a turn without writing to the terminal. Without a turn id the
/// active turn is cancelled. Returns the id of the turn that was cancelled.
pub fn cancel_turn(state: &Path, session: &str, turn: Option<&str>) -> Result<String> {
    let mut conn = connect(state)?.ok_or_else(|| no_daemon(state, session))?;
    conn.send(&json!({
        "op": "cancel",
        "session_id": session,
        "turn_id": turn,
    }))?;
    let frame = conn.expect("cancelled")?;
    Ok(frame["turn_id"].as_str().unwrap_or_default().to_owned())
}

/// Queue a follow-up message for the next turn of a session.
pub fn queue(config: &Config, session: &str, text: &str, replaces: Option<i64>) -> Result<()> {
    let mut conn =
        daemon::for_work(&config.state_dir, true, config.daemon_config())?.ok_or("no daemon")?;
    let mut request = json!({
        "op": "queue",
        "session_id": session,
        "text": text,
        "workspace": config.workspace.display().to_string(),
        "model": config.model,
        "base_url": config.base_url_override,
    });
    if config.config_explicit {
        request["config"] = json!(config.config_path.display().to_string());
    }
    if let Some(replaces) = replaces {
        request["replaces"] = json!(replaces);
    }
    conn.send(&request)?;
    let frame = conn.expect("queued")?;
    let seq = frame["seq"].as_i64().unwrap_or_default();
    if let Some(turn) = frame["turn_id"].as_str() {
        println!("queued session {session} turn {turn} seq {seq}");
    } else {
        println!("queued session {session} seq {seq}");
    }
    Ok(())
}

/// Send a follow-up constraint to the active turn of a session.
pub fn steer(
    state: &Path,
    session: &str,
    text: &str,
    turn: Option<&str>,
    replaces: Option<i64>,
) -> Result<()> {
    let mut conn = connect(state)?.ok_or_else(|| no_daemon(state, session))?;
    let mut request = json!({
        "op": "steer",
        "session_id": session,
        "text": text,
    });
    if let Some(turn) = turn {
        request["turn_id"] = json!(turn);
    }
    if let Some(replaces) = replaces {
        request["replaces"] = json!(replaces);
    }
    conn.send(&request)?;
    let frame = conn.expect("steered")?;
    let turn = frame["turn_id"].as_str().unwrap_or_default();
    let seq = frame["seq"].as_i64().unwrap_or_default();
    if frame["retained"] == true {
        println!("steered session {session} turn {turn} seq {seq} retained");
    } else {
        println!("steered session {session} turn {turn} seq {seq}");
    }
    Ok(())
}

/// Cancel the active turn and start a new direction once it settles.
pub fn redirect(state: &Path, session: &str, text: &str, turn: Option<&str>) -> Result<()> {
    let mut conn = connect(state)?.ok_or_else(|| no_daemon(state, session))?;
    let mut request = json!({
        "op": "redirect",
        "session_id": session,
        "text": text,
    });
    if let Some(turn) = turn {
        request["turn_id"] = json!(turn);
    }
    conn.send(&request)?;
    let frame = conn.expect("redirected")?;
    let turn = frame["turn_id"].as_str().unwrap_or_default();
    let seq = frame["seq"].as_i64().unwrap_or_default();
    println!("redirected session {session} turn {turn} seq {seq}");
    Ok(())
}

/// Dismiss one pending or retained message by event sequence number.
pub fn dismiss(config: &Config, session: &str, seq: i64) -> Result<()> {
    let mut conn =
        daemon::for_work(&config.state_dir, true, config.daemon_config())?.ok_or("no daemon")?;
    conn.send(&json!({
        "op": "dismiss",
        "session_id": session,
        "seq": seq,
        "workspace": config.workspace.display().to_string(),
    }))?;
    conn.expect("dismissed")?;
    println!("dropped session {session} seq {seq}");
    Ok(())
}

/// Undo the newest complete file-changing ordinary turn through the daemon so
/// the same session lock and active-turn registry are used as for a turn.
pub fn undo(config: &Config, session: &str, confirm: &mut Confirmer) -> Result<()> {
    let mut conn =
        daemon::for_work(&config.state_dir, true, config.daemon_config())?.ok_or("no daemon")?;
    let mut request = json!({
        "op": "undo",
        "workspace": config.workspace.display().to_string(),
        "session_id": session,
    });
    if config.config_explicit {
        request["config"] = json!(config.config_path.display().to_string());
    }
    conn.send(&request)?;
    while let Some(frame) = conn.next_frame()? {
        match frame["type"].as_str() {
            Some("error") => return Err(refusal(&frame)),
            Some("event") if frame["kind"] == "decision_opened" => {
                let payload = &frame["payload"];
                let accepted = confirm.undo(payload["diff"].as_str().unwrap_or_default())?;
                decide(
                    &config.state_dir,
                    session,
                    payload["decision_id"].as_str().unwrap_or_default(),
                    accepted,
                )?;
            }
            Some("result") => {
                println!("{}", frame["text"].as_str().unwrap_or_default());
                return Ok(());
            }
            _ => {}
        }
    }
    Err("the daemon closed the connection before undo finished".into())
}
