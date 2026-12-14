//! The local daemon client: one line of JSON per message.

use crate::{Result, config::Config, daemon::socket_path, history::Event, refine::accept_answer};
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

#[derive(serde::Deserialize)]
pub(crate) struct DaemonStatus {
    pub pid: u32,
    pub version: String,
    pub build_match: bool,
    pub sessions: Vec<String>,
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

pub(crate) fn status(state: &Path) -> Result<Option<DaemonStatus>> {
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

fn refusal(frame: &Value) -> Box<dyn std::error::Error> {
    frame["message"]
        .as_str()
        .unwrap_or("the daemon refused the request")
        .to_owned()
        .into()
}

pub(crate) fn event(frame: &Value) -> Option<Event> {
    serde::Deserialize::deserialize(frame).ok()
}

fn attach_connection(state: &Path, id: &str, after: i64) -> Result<Connection> {
    let mut conn = connect(state)?.ok_or("no daemon is listening on this state directory")?;
    conn.send(&json!({"op": "attach", "session_id": id, "after": after}))?;
    Ok(conn)
}

fn finish_run(text: Option<String>, failure: Option<Box<dyn std::error::Error>>) -> Result<()> {
    match (failure, text) {
        (Some(failure), _) => Err(failure),
        (None, Some(text)) => {
            println!("{text}");
            Ok(())
        }
        (None, None) => Err("the daemon closed the connection before the turn ended".into()),
    }
}

/// Submit one command to the daemon and follow it until its turn ends. Only
/// the startup options, the message and the workspace go over the socket: the
/// daemon reads the credential from its own environment.
pub fn run(
    conn: &mut Connection,
    config: &Config,
    session: Option<&str>,
    command: &crate::Command,
) -> Result<()> {
    let mut request = json!({
        "op": "run",
        "workspace": config.workspace.display().to_string(),
        "model": config.model,
        "base_url": config.base_url_override,
        "session_id": session,
        "command": command,
    });
    // A default path that does not exist is not a configuration file. The
    // daemon resolves its own default, and passing the path on would make it
    // an explicit file that must exist.
    if config.config_explicit {
        request["config"] = json!(config.config_path.display().to_string());
    }
    conn.send(&request)?;
    let accepted = conn.expect("accepted")?;
    let session_id = accepted["session_id"].as_str().unwrap_or_default();
    if !session_id.is_empty() {
        eprintln!("session {session_id}");
    }
    if let Some(turn) = accepted["turn_id"].as_str() {
        eprintln!("turn {turn}");
    }
    if let Some(stats) = accepted["stats"].as_str().filter(|stats| !stats.is_empty()) {
        eprintln!("{stats}");
    }
    let turn = accepted["turn_id"].as_str().map(str::to_owned);
    let mut busy = turn.is_some();
    let mut cursor = 0;
    let mut text = None;
    let mut failure = None;
    let mut resumed;
    let mut connection = conn;
    loop {
        while let Some(frame) = connection.next_frame()? {
            if let Some(seq) = frame["seq"].as_i64() {
                cursor = cursor.max(seq);
            }
            match frame["type"].as_str() {
                Some("error") => failure = Some(refusal(&frame)),
                Some("confirm") => {
                    let accepted = ask(
                        frame["path"].as_str().unwrap_or_default(),
                        frame["diff"].as_str().unwrap_or_default(),
                    )?;
                    connection.send(&json!({"type": "answer", "accepted": accepted}))?;
                }
                Some("result") => text = frame["text"].as_str().map(str::to_owned),
                Some("failed") => failure = Some(refusal(&frame)),
                Some("response.output_text.delta") => eprintln!("{frame}"),
                Some("subscribed") => busy = frame["busy"] == true,
                Some("caught_up") if !busy => return finish_run(text, failure),
                Some("event") if frame["turn_id"].as_str() == turn.as_deref() => {
                    match frame["kind"].as_str() {
                        Some("turn_finished") => {
                            text = frame["payload"]["text"].as_str().map(str::to_owned);
                        }
                        Some("turn_cancelled") => failure = Some("turn cancelled".into()),
                        Some("turn_failed") => {
                            failure = Some(
                                frame["payload"]["reason"]
                                    .as_str()
                                    .unwrap_or("turn failed")
                                    .to_owned()
                                    .into(),
                            );
                        }
                        _ => {}
                    }
                }
                Some("idle") => return finish_run(text, failure),
                _ => {}
            }
        }
        if !busy {
            return finish_run(text, failure);
        }
        if session_id.is_empty() {
            return Err("the daemon closed before identifying the session".into());
        }
        resumed = attach_connection(config.state_dir.as_path(), session_id, cursor)?;
        connection = &mut resumed;
        busy = true;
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
pub fn cancel(state: &Path, session: &str, turn: &str) -> Result<()> {
    cancel_turn(state, session, turn)?;
    println!("cancelled session {session} turn {turn}");
    Ok(())
}

/// Cancel a turn without writing to the terminal.
pub fn cancel_turn(state: &Path, session: &str, turn: &str) -> Result<()> {
    let mut conn = connect(state)?.ok_or("no daemon is listening on this state directory")?;
    conn.send(&json!({
        "op": "cancel",
        "session_id": session,
        "turn_id": turn,
    }))?;
    conn.expect("cancelled")?;
    Ok(())
}

/// Queue a follow-up message for the next turn of a session.
pub fn queue(config: &Config, session: &str, text: &str, replaces: Option<i64>) -> Result<()> {
    let mut conn =
        connect(&config.state_dir)?.ok_or("no daemon is listening on this state directory")?;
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
    let mut conn = connect(state)?.ok_or("no daemon is listening on this state directory")?;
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
    let mut conn = connect(state)?.ok_or("no daemon is listening on this state directory")?;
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
    if let Some(mut conn) = connect(&config.state_dir)? {
        conn.send(&json!({
            "op": "dismiss",
            "session_id": session,
            "seq": seq,
            "workspace": config.workspace.display().to_string(),
        }))?;
        conn.expect("dismissed")?;
    } else {
        crate::Session::dismiss_pending(config, session, seq)?;
    }
    println!("dropped session {session} seq {seq}");
    Ok(())
}

/// Undo the newest complete file-changing ordinary turn through the daemon so
/// the same session lock and active-turn registry are used as for `run`.
pub fn undo(conn: &mut Connection, config: &Config, session: &str) -> Result<()> {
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
            Some("undo_confirm") => {
                let accepted = confirm_undo(frame["preview"].as_str().unwrap_or_default())?;
                conn.send(&json!({"type": "answer", "accepted": accepted}))?;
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

/// Show the complete path list and ask once. EOF and every answer except a
/// plain yes leave the files untouched.
pub fn confirm_undo(preview: &str) -> Result<bool> {
    eprintln!("{}", preview.trim_end());
    eprint!("undo these changes? [y/N] ");
    io::stderr().flush()?;
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer)? == 0 {
        return Ok(false);
    }
    Ok(accept_answer(&answer))
}

/// Show a diff and ask on the terminal. An answer that is not a plain yes, or
/// no answer at all, leaves the file as it is.
pub fn ask(path: &str, diff: &str) -> Result<bool> {
    eprintln!("{path}\n{diff}");
    eprint!("write {path}? [y/N] ");
    io::stderr().flush()?;
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer)? == 0 {
        return Ok(false);
    }
    Ok(accept_answer(&answer))
}
