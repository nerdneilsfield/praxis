//! The service behind daemon.sock: one thread per connection, one writer
//! thread per session, and a registry that keeps the subscribers and the
//! control handle of every session.

use crate::{
    Result, UndoApprover,
    agent::{Command, Session},
    cancel::Cancellation,
    config::{Config, Options},
    history::{self, Event},
    provider::responses::Responses,
    refine::Approver,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::Duration,
};

/// What a connection is sent, in the order the session produced it.
#[derive(Clone)]
pub(crate) enum Frame {
    Line(String),
    /// The last frame of a turn. The connection closes after it.
    End(String),
    /// A question for the terminal of the connection that submitted the
    /// command, with the channel its answer comes back on.
    Confirm {
        line: String,
        reply: Sender<bool>,
    },
}

/// The control handle of the turn that runs right now. The writer thread, the
/// registry and every connection share it, so a cancel can reach a turn that
/// is waiting on the model or on a program.
pub(crate) struct Turn {
    pub id: String,
    cancellation: Cancellation,
}

#[derive(Default)]
struct Entry {
    subscribers: Vec<(u64, Sender<Frame>)>,
    active: Option<Arc<Turn>>,
    undoing: bool,
}

type Shared = Arc<Mutex<Entry>>;
type Registry = Arc<Mutex<HashMap<String, Shared>>>;

static NEXT_SUBSCRIBER: AtomicU64 = AtomicU64::new(0);

/// A connection that receives the events of a session. Dropping it removes
/// the subscriber, so a connection that goes away leaves nothing behind.
struct Subscription {
    entry: Shared,
    id: u64,
}

impl Subscription {
    fn push(entry: &Shared, guard: &mut Entry, tx: Sender<Frame>) -> Self {
        let id = NEXT_SUBSCRIBER.fetch_add(1, Ordering::Relaxed);
        guard.subscribers.push((id, tx));
        Self {
            entry: Arc::clone(entry),
            id,
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.entry
            .lock()
            .unwrap()
            .subscribers
            .retain(|(id, _)| *id != self.id);
    }
}

pub fn socket_path(state: &Path) -> PathBuf {
    state.join("daemon.sock")
}

/// Listen on the socket of this state directory until the process ends.
pub fn serve(state: &Path) -> Result<()> {
    fs::create_dir_all(state)?;
    let state = state.canonicalize()?;
    let path = socket_path(&state);
    clear(&path)?;
    // Recovery runs before the socket exists, so a client that sees the
    // socket sees a history that is already closed.
    for id in history::recover(&state)? {
        eprintln!("praxis: session {id} has an execution whose result is unknown");
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    eprintln!("praxis: listening on {}", path.display());
    let registry: Registry = Arc::new(Mutex::new(HashMap::new()));
    for stream in listener.incoming() {
        let stream = stream?;
        let registry = Arc::clone(&registry);
        let state = state.clone();
        thread::spawn(move || {
            if let Err(error) = handle(stream, registry, state) {
                eprintln!("praxis: {error}");
            }
        });
    }
    Ok(())
}

/// Free the path for a new listener. Only a socket that nothing listens on is
/// removed: it is what a service of ours leaves behind when it dies. A socket
/// that is still served, and every other kind of file, is refused untouched.
fn clear(path: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if !meta.file_type().is_socket() {
        return Err(format!("{} exists and is not a socket", path.display()).into());
    }
    match UnixStream::connect(path) {
        Ok(_) => Err(format!("{} is already served by a running daemon", path.display()).into()),
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
            fs::remove_file(path)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

fn handle(stream: UnixStream, registry: Registry, state: PathBuf) -> Result<()> {
    let mut link = Link::new(stream)?;
    let Some(request) = link.next()? else {
        return Ok(());
    };
    match request["op"].as_str() {
        Some("run") => run(link, request, registry, state),
        Some("attach") => attach(link, request, registry, state),
        Some("cancel") => cancel(link, request, registry),
        Some("undo") => undo(link, request, registry, state),
        other => link.error(&format!("unknown op {other:?}")),
    }
}

/// Open the session, announce it, and hand the turn to a writer thread. The
/// connection only follows the turn: losing it never stops the turn.
fn run(mut link: Link, request: Value, registry: Registry, state: PathBuf) -> Result<()> {
    let Some(prompt) = request["prompt"].as_str() else {
        return link.error("run without a prompt");
    };
    let command = Command::parse(prompt);
    let id = request["session"].as_str();
    if command.requires_session() && id.is_none() {
        return link.error(&format!("{prompt} requires --session ID"));
    }
    let text = |key: &str| request[key].as_str().map(str::to_owned);
    let options = Options {
        workspace: text("workspace").map(PathBuf::from),
        config: text("config").map(PathBuf::from),
        state_dir: Some(state),
        model: text("model"),
        base_url: text("base_url"),
    };
    let config = match Config::load(options) {
        Ok(config) => config,
        Err(error) => return link.error(&error.to_string()),
    };
    if id.is_none()
        && let Some(report) = command_report(&command, &config, None)
    {
        link.send(&json!({
            "type": "accepted",
            "session_id": null,
            "turn_id": null,
            "stats": null,
            "model": config.model,
            "effort": config.effort,
        }))?;
        link.send(&json!({"type": "result", "text": report}))?;
        return link.send(&json!({"type": "idle"}));
    }
    let mut session = match id {
        Some(id) => Session::resume(&config, id),
        None => Session::create(&config),
    }?;
    let id = session.id().to_owned();
    let stats = if request["session"].as_str().is_none() {
        Some(session.report(&config)?)
    } else {
        None
    };
    let turn = match &command {
        Command::Models
        | Command::Model(_)
        | Command::Effort(_)
        | Command::Usage
        | Command::Reload
        | Command::Context
        | Command::Compact => None,
        _ => match session.next_turn() {
            Ok(id) => Some(Arc::new(Turn {
                id,
                cancellation: Cancellation::new(),
            })),
            Err(error) => return link.error(&error.to_string()),
        },
    };
    let cancellation = turn
        .as_ref()
        .map(|turn| turn.cancellation.clone())
        .unwrap_or_else(Cancellation::new);
    session.set_cancellation(cancellation);
    let entry = entry(&registry, &id);
    let (tx, rx) = mpsc::channel();
    let subscription = {
        let mut guard = entry.lock().unwrap();
        if guard.active.is_some() || guard.undoing {
            return link.error(&format!("session {id} has a turn or undo in progress"));
        }
        let subscription = Subscription::push(&entry, &mut guard, tx.clone());
        guard.active = turn.clone();
        subscription
    };
    let observer = Arc::clone(&entry);
    session.observe(Box::new(move |event: &Event| {
        send(&observer, Frame::Line(event_line(event)))
    }));
    let accepted = link.send(&json!({
        "type": "accepted",
        "session_id": id,
        "turn_id": turn.as_ref().map(|turn| turn.id.clone()),
        "stats": stats,
        "model": session.fixed().model.name,
        "effort": session.fixed().model.effort,
    }));
    // The turn is registered. It runs even when the terminal went away
    // before it could read the acceptance.
    let observer = Arc::clone(&entry);
    thread::spawn(move || {
        let outcome = execute(&mut session, &config, command, tx, observer);
        close(&entry, turn.as_ref(), outcome, session);
    });
    accepted?;
    let outcome = follow(link, rx);
    drop(subscription);
    outcome
}

/// Undo through the same registry and history lock as a running turn. The
/// session stays open while the submitting terminal decides, then the complete
/// plan is checked again before any file is changed.
fn undo(mut link: Link, request: Value, registry: Registry, state: PathBuf) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("undo without a session id");
    };
    let Some(workspace) = request["workspace"].as_str() else {
        return link.error("undo without a workspace");
    };
    let text = |key: &str| request[key].as_str().map(str::to_owned);
    let options = Options {
        workspace: Some(PathBuf::from(workspace)),
        config: text("config").map(PathBuf::from),
        state_dir: Some(state),
        ..Default::default()
    };
    let entry = entry(&registry, id);
    {
        let mut guard = entry.lock().unwrap();
        if guard.active.is_some() || guard.undoing {
            return link.error(&format!("session {id} has a turn or undo in progress"));
        }
        guard.undoing = true;
    }
    let flag = UndoFlag {
        entry: Arc::clone(&entry),
    };
    let result = (|| {
        let config = Config::load(options)?;
        let mut session = Session::resume(&config, id)?;
        let mut approver = LinkUndo { link: &mut link };
        session.undo(&mut approver)
    })();
    drop(flag);
    match result {
        Ok(text) => link.send(&json!({"type": "result", "text": text})),
        Err(error) => link.error(&error.to_string()),
    }
}

struct UndoFlag {
    entry: Shared,
}

impl Drop for UndoFlag {
    fn drop(&mut self) {
        self.entry.lock().unwrap().undoing = false;
    }
}

struct LinkUndo<'a> {
    link: &'a mut Link,
}

impl UndoApprover for LinkUndo<'_> {
    fn confirm(&mut self, preview: &str) -> Result<bool> {
        self.link.send(&json!({
            "type": "undo_confirm",
            "preview": preview,
        }))?;
        Ok(matches!(self.link.next(), Ok(Some(answer))
            if answer["type"] == "answer" && answer["accepted"] == true))
    }
}

/// Cancel only the turn named by both ids. Reading the active turn and
/// cancelling its private handle happen under the same registry lock, so a
/// stale id cannot reach a turn that followed it.
fn cancel(mut link: Link, request: Value, registry: Registry) -> Result<()> {
    let Some(session_id) = request["session_id"].as_str() else {
        return link.error("cancel without a session id");
    };
    let Some(turn_id) = request["turn_id"].as_str() else {
        return link.error("cancel without a turn id");
    };
    let entry = registry.lock().unwrap().get(session_id).cloned();
    let active = entry
        .as_ref()
        .and_then(|entry| entry.lock().unwrap().active.clone());
    match active {
        Some(turn) if turn.id == turn_id && turn.cancellation.cancel() => link.send(&json!({
            "type": "cancelled",
            "session_id": session_id,
            "turn_id": turn_id,
        })),
        _ => link.error(&format!(
            "session {session_id} has no matching active turn {turn_id}"
        )),
    }
}

/// Subscribe first, then read the events above `after` from the database, so
/// an event written in between arrives twice at most and the client can drop
/// the copy it already has.
fn attach(mut link: Link, request: Value, registry: Registry, state: PathBuf) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("attach without a session id");
    };
    let Some(after) = request["after"].as_i64().filter(|after| *after >= 0) else {
        return link.error("attach needs a non-negative after");
    };
    if !history::exists(&state, id)? {
        return link.error(&format!("unknown session {id}"));
    }
    let entry = entry(&registry, id);
    let (tx, rx) = mpsc::channel();
    let (subscription, active) = {
        let mut guard = entry.lock().unwrap();
        let subscription = Subscription::push(&entry, &mut guard, tx);
        let active = guard.active.as_ref().map(|turn| turn.id.clone());
        (subscription, active)
    };
    let outcome = attach_body(link, rx, &state, id, after, active);
    drop(subscription);
    outcome
}

fn attach_body(
    mut link: Link,
    rx: Receiver<Frame>,
    state: &Path,
    id: &str,
    after: i64,
    active: Option<String>,
) -> Result<()> {
    let busy = active.is_some();
    let config = history::stored_config(state, id)?;
    link.send(&json!({
        "type": "subscribed",
        "session_id": id,
        "busy": busy,
        "turn_id": active.as_deref(),
        "model": config.model.name,
        "effort": config.model.effort,
    }))?;
    for event in history::read(state, id, after)? {
        link.line(&event_line(&event))?;
    }
    link.send(&json!({"type": "caught_up"}))?;
    // A turn that is running now is followed to its end. The finished turns
    // in the backfill do not end the attachment.
    if busy { follow(link, rx) } else { Ok(()) }
}

fn command_report(command: &Command, config: &Config, session: Option<&Session>) -> Option<String> {
    match command {
        Command::Models => Some(
            session
                .map(|session| session.models_report(config))
                .unwrap_or_else(|| config.models_report(config.model.as_deref())),
        ),
        Command::Model(None) => Some(format!(
            "model {}",
            session
                .and_then(|session| session.fixed().model.name.as_deref())
                .or(config.model.as_deref())
                .unwrap_or("not configured")
        )),
        Command::Effort(None) => Some(Config::effort_report(
            session
                .and_then(|session| session.fixed().model.effort.as_deref())
                .or(config.effort.as_deref()),
        )),
        _ => None,
    }
}

fn execute(
    session: &mut Session,
    config: &Config,
    command: Command,
    confirm: Sender<Frame>,
    observer: Shared,
) -> Result<String> {
    match command {
        Command::Models => Ok(session.models_report(config)),
        Command::Model(None) => Ok(format!(
            "model {}",
            session
                .fixed()
                .model
                .name
                .as_deref()
                .unwrap_or("not configured")
        )),
        Command::Model(Some(name)) => session.select_model(config, &name),
        Command::Effort(None) => Ok(Config::effort_report(
            session.fixed().model.effort.as_deref(),
        )),
        Command::Effort(Some(effort)) => session.select_effort(&effort),
        Command::Usage => session.usage_report(),
        Command::Reload => session.reload(config),
        Command::Context => session.context_report(),
        Command::Compact => {
            let mut model = model(session, observer)?;
            session.compact_report(&mut model)
        }
        Command::Message(text) => {
            let mut model = model(session, observer)?;
            session.turn(&mut model, &text)
        }
        Command::Refine { global } => {
            let mut model = model(session, observer)?;
            let mut approver = Terminal {
                tx: confirm,
                cancellation: session.cancellation().clone(),
            };
            session.refine(config, &mut model, global, &mut approver)
        }
    }
}

fn model(session: &Session, observer: Shared) -> Result<Responses> {
    let mut model = Responses::new(session.fixed())?;
    model.set_cancellation(session.cancellation().clone());
    model.set_delta_sink(Box::new(move |delta| {
        let line = json!({
            "type": "response.output_text.delta",
            "delta": delta,
        })
        .to_string();
        send(&observer, Frame::Line(line));
    }));
    Ok(model)
}

/// End the turn: the control handle goes back to the registry and every
/// subscriber is told what the turn returned and that nothing is running.
fn close(entry: &Shared, turn: Option<&Arc<Turn>>, outcome: Result<String>, session: Session) {
    let mut guard = entry.lock().unwrap();
    if turn.is_some_and(|turn| {
        guard
            .active
            .as_ref()
            .is_none_or(|active| !Arc::ptr_eq(active, turn))
    }) {
        return;
    }
    guard.active = None;
    let result = match &outcome {
        Ok(text) => json!({"type": "result", "text": text}),
        Err(error) => json!({"type": "failed", "message": error.to_string()}),
    };
    let selection = json!({
        "type": "selection",
        "model": session.fixed().model.name,
        "effort": session.fixed().model.effort,
    });
    send_all(&mut guard, Frame::Line(result.to_string()));
    drop(session);
    send_all(&mut guard, Frame::Line(selection.to_string()));
    send_all(&mut guard, Frame::End(json!({"type": "idle"}).to_string()));
}

/// Write what the session produced until its turn ends. A connection that
/// goes away ends this loop and nothing else.
fn follow(mut link: Link, rx: Receiver<Frame>) -> Result<()> {
    for frame in rx {
        match frame {
            Frame::Line(line) => link.line(&line)?,
            Frame::End(line) => return link.line(&line),
            Frame::Confirm { line, reply } => {
                link.line(&line)?;
                // A terminal that is gone, or answers anything but a plain
                // acceptance, leaves the file as it is.
                let accepted = matches!(link.next(), Ok(Some(answer)) if answer["type"] == "answer"
                    && answer["accepted"] == true);
                let _ = reply.send(accepted);
            }
        }
    }
    Ok(())
}

/// Asks the terminal that submitted the command. A lost terminal rejects.
struct Terminal {
    tx: Sender<Frame>,
    cancellation: Cancellation,
}

impl Approver for Terminal {
    fn confirm(&mut self, path: &str, diff: &str) -> Result<bool> {
        let (reply, answer) = mpsc::channel();
        let line = json!({"type": "confirm", "path": path, "diff": diff}).to_string();
        if self.tx.send(Frame::Confirm { line, reply }).is_err() {
            return Ok(false);
        }
        loop {
            match answer.recv_timeout(Duration::from_millis(50)) {
                Ok(accepted) => return Ok(accepted),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(false),
                Err(mpsc::RecvTimeoutError::Timeout) if self.cancellation.wait(Duration::ZERO) => {
                    return Ok(false);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn entry(registry: &Registry, id: &str) -> Shared {
    let mut guard = registry.lock().unwrap();
    Arc::clone(guard.entry(id.to_owned()).or_default())
}

/// Give one frame to every live subscriber. A subscriber that went away is
/// dropped, so the writer of the session never waits for a terminal.
fn send(entry: &Shared, frame: Frame) {
    let mut guard = entry.lock().unwrap();
    send_all(&mut guard, frame);
}

fn send_all(entry: &mut Entry, frame: Frame) {
    entry
        .subscribers
        .retain(|(_, tx)| tx.send(frame.clone()).is_ok());
}

fn event_line(event: &Event) -> String {
    json!({
        "type": "event",
        "seq": event.seq,
        "turn_id": event.turn,
        "kind": event.kind,
        "payload": event.payload,
    })
    .to_string()
}

struct Link {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Link {
    fn new(stream: UnixStream) -> Result<Self> {
        Ok(Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
        })
    }

    fn line(&mut self, line: &str) -> Result<()> {
        self.writer.write_all(line.as_bytes())?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()?;
        Ok(())
    }

    fn send(&mut self, value: &Value) -> Result<()> {
        self.line(&value.to_string())
    }

    fn next(&mut self) -> Result<Option<Value>> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        Ok(Some(serde_json::from_str(&line)?))
    }

    fn error(&mut self, message: &str) -> Result<()> {
        self.send(&json!({"type": "error", "message": message}))
    }
}
