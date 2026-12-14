use crate::{
    Result, cancel::Cancellation, config::SessionConfig, context::Snapshot,
    process::Registry as ProcessRegistry,
};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(crate) const UNKNOWN: &str =
    "result unknown: the execution did not finish before the session ended";

#[derive(serde::Deserialize)]
pub(crate) struct Event {
    pub seq: i64,
    #[serde(rename = "turn_id")]
    pub turn: String,
    pub kind: String,
    pub payload: Value,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct InboxEntry {
    pub seq: i64,
    pub kind: String,
    pub text: String,
    pub target_turn: Option<String>,
}

/// Called with every event right after it is written, in sequence order.
pub(crate) type Sink = Box<dyn FnMut(&Event) + Send>;

pub(crate) struct History {
    pub db: Connection,
    pub workspace: PathBuf,
    pub state: PathBuf,
    pub(crate) session: String,
    seq: i64,
    turn: String,
    executions: i64,
    sink: Option<Sink>,
    event_lock: Option<Arc<Mutex<()>>>,
    cancellation: Cancellation,
    processes: ProcessRegistry,
    _lock: Option<File>,
}

fn connect(state: &Path) -> Result<Connection> {
    let db = Connection::open(state.join("history.db"))?;
    match db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
        0 => {
            db.execute_batch(include_str!("../migrations/001.sql"))?;
        }
        3 => (),
        v => return Err(format!("unsupported history schema {v}").into()),
    }
    Ok(db)
}

/// One writer per session: the lock file stays open for the lifetime of the
/// handle, so a second process fails instead of interleaving events.
fn try_lock(state: &Path, session: &str) -> Result<Option<File>> {
    let dir = state.join("locks");
    fs::create_dir_all(&dir)?;
    let file = File::create(dir.join(format!("{session}.lock")))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

fn lock(state: &Path, session: &str) -> Result<File> {
    try_lock(state, session)?
        .ok_or_else(|| format!("session {session} is already open in another process").into())
}

fn query_events(db: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<Vec<Event>> {
    let mut stmt = db.prepare(sql)?;
    let rows = stmt
        .query_map(params, |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(seq, turn, kind, payload)| {
            Ok(Event {
                seq,
                turn,
                kind,
                payload: serde_json::from_str(&payload)?,
            })
        })
        .collect()
}

fn query(db: &Connection, session: &str, after: i64, limit: i64) -> Result<Vec<Event>> {
    query_events(
        db,
        "SELECT seq,turn_id,kind,payload FROM events WHERE session_id=?1 AND seq>?2 ORDER BY seq LIMIT ?3",
        params![session, after, limit],
    )
}

/// Whether this state directory holds a session of that id.
pub fn exists(state: &Path, session: &str) -> Result<bool> {
    if !state.join("history.db").exists() {
        return Ok(false);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db.query_row(
        "SELECT COUNT(*) FROM sessions WHERE id=?1",
        [session],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

fn append_db(
    db: &mut Connection,
    session: &str,
    turn: &str,
    kind: &str,
    payload: &Value,
) -> Result<Event> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq),0)+1 FROM events WHERE session_id=?1",
        [session],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT INTO events(session_id,seq,turn_id,kind,payload) VALUES (?1,?2,?3,?4,?5)",
        params![session, seq, turn, kind, payload.to_string()],
    )?;
    tx.commit()?;
    Ok(Event {
        seq,
        turn: turn.to_owned(),
        kind: kind.to_owned(),
        payload: payload.clone(),
    })
}

pub(crate) fn append(
    state: &Path,
    session: &str,
    turn: &str,
    kind: &str,
    payload: &Value,
) -> Result<Event> {
    let mut db = connect(&state.canonicalize()?)?;
    append_db(&mut db, session, turn, kind, payload)
}

/// Undelivered and undismissed queue/steer/redirect messages of a session, in
/// arrival order. Reads via SQLite WAL without waiting for the session writer.
pub fn pending_inbox(state: &Path, session: &str) -> Result<Vec<InboxEntry>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let events = query_events(
        &db,
        "SELECT seq,turn_id,kind,payload FROM events
         WHERE session_id=?1
           AND kind IN ('inbox_queued','inbox_steered','inbox_redirected')
           AND seq NOT IN (
             SELECT CAST(json_extract(payload,'$.source_seq') AS INTEGER)
             FROM events
             WHERE session_id=?1
               AND kind IN ('user_message','inbox_dismissed')
               AND json_extract(payload,'$.source_seq') IS NOT NULL
           )
         ORDER BY seq",
        params![session],
    )?;
    Ok(events
        .into_iter()
        .map(|event| {
            let kind = match event.kind.as_str() {
                "inbox_queued" => "queue",
                "inbox_steered" => "steer",
                "inbox_redirected" => "redirect",
                other => other,
            }
            .to_owned();
            InboxEntry {
                seq: event.seq,
                kind,
                text: event.payload["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                target_turn: event.payload["target_turn"].as_str().map(str::to_owned),
            }
        })
        .collect())
}

/// Events of one session above `after`, read through a connection of its own
/// so that a reader never waits for the writer of the session.
pub fn read(state: &Path, session: &str, after: i64) -> Result<Vec<Event>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    query(&db, session, after, i64::MAX)
}

pub fn require_workspace(workspace: &Path, state: &Path, id: &str) -> Result<()> {
    check_workspace(
        &connect(&state.canonicalize()?)?,
        &workspace.canonicalize()?,
        id,
    )
}

fn check_workspace(db: &rusqlite::Connection, workspace: &Path, id: &str) -> Result<()> {
    let stored: String = db
        .query_row("SELECT workspace FROM sessions WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .map_err(|_| format!("unknown session {id}"))?;
    if stored != workspace.to_str().ok_or("non UTF-8 workspace")? {
        return Err(format!("session {id} belongs to another workspace").into());
    }
    Ok(())
}

pub fn stored_config(state: &Path, session: &str) -> Result<SessionConfig> {
    if !state.join("history.db").exists() {
        return Err(format!("unknown session {session}").into());
    }
    let db = connect(&state.canonicalize()?)?;
    let config: String = db
        .query_row("SELECT config FROM sessions WHERE id=?1", [session], |r| {
            r.get(0)
        })
        .map_err(|_| format!("unknown session {session}"))?;
    Ok(serde_json::from_str(&config)?)
}

/// Close the records of executions that started and never finished, in every
/// session that no other writer holds. Returns the sessions that were marked.
/// Such an execution is never run again.
pub fn recover(state: &Path) -> Result<Vec<String>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let state = state.canonicalize()?;
    let db = connect(&state)?;
    let ids: Vec<String> = {
        let mut stmt = db.prepare("SELECT id FROM sessions ORDER BY rowid")?;
        stmt.query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut marked = Vec::new();
    for id in ids {
        let Some(_lock) = try_lock(&state, &id)? else {
            continue;
        };
        let events = query(&db, &id, 0, i64::MAX)?;
        let mut seq = events.last().map_or(0, |event| event.seq);
        let mut touched = false;
        for (execution, call, turn) in unfinished_executions(&events) {
            seq += 1;
            let payload = json!({
                "execution_id": execution,
                "call_id": call,
                "unknown": true,
                "output": UNKNOWN
            });
            db.execute(
                "INSERT INTO events(session_id,seq,turn_id,kind,payload) VALUES (?1,?2,?3,?4,?5)",
                params![id, seq, turn, "execution_finished", payload.to_string()],
            )?;
            touched = true;
        }
        if touched {
            marked.push(id);
        }
    }
    Ok(marked)
}

impl History {
    pub fn create(
        workspace: &Path,
        state: &Path,
        config: &SessionConfig,
        body: &Value,
        parent_session: Option<&str>,
    ) -> Result<Self> {
        fs::create_dir_all(state)?;
        let state = state.canonicalize()?;
        let workspace = workspace.canonicalize()?;
        let mut db = connect(&state)?;
        let session: String = db.query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))?;
        let lock = lock(&state, &session)?;
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO snapshots(id,session_id,body) VALUES (?1,?1,?2)",
            params![session, body.to_string()],
        )?;
        tx.execute(
            "INSERT INTO sessions(id,workspace,config,snapshot_id,parent_session) \
             VALUES (?1,?2,?3,?1,?4)",
            params![
                session,
                workspace.to_str().ok_or("non UTF-8 workspace")?,
                serde_json::to_string(config)?,
                parent_session
            ],
        )?;
        tx.commit()?;
        Ok(Self {
            db,
            workspace,
            state,
            session,
            seq: 0,
            turn: String::new(),
            executions: 0,
            sink: None,
            event_lock: None,
            cancellation: Cancellation::new(),
            processes: ProcessRegistry::new(),
            _lock: Some(lock),
        })
    }

    /// Reopen a session of this workspace. Other workspaces are refused.
    pub fn open(workspace: &Path, state: &Path, id: &str, writer: bool) -> Result<Self> {
        if !state.join("history.db").exists() {
            return Err(format!("unknown session {id}").into());
        }
        let state = state.canonicalize()?;
        let workspace = workspace.canonicalize()?;
        let db = connect(&state)?;
        check_workspace(&db, &workspace, id)?;
        let lock = writer.then(|| lock(&state, id)).transpose()?;
        let seq = db.query_row(
            "SELECT COALESCE(MAX(seq),0) FROM events WHERE session_id=?1",
            [id],
            |r| r.get(0),
        )?;
        let executions = db.query_row(
            "SELECT COUNT(*) FROM events WHERE session_id=?1 AND kind='execution_started'",
            [id],
            |r| r.get(0),
        )?;
        Ok(Self {
            db,
            workspace,
            state,
            session: id.to_owned(),
            seq,
            turn: String::new(),
            executions,
            sink: None,
            event_lock: None,
            cancellation: Cancellation::new(),
            processes: ProcessRegistry::new(),
            _lock: lock,
        })
    }

    pub fn list(workspace: &Path, state: &Path) -> Result<Vec<String>> {
        if !state.join("history.db").exists() {
            return Ok(Vec::new());
        }
        let state = state.canonicalize()?;
        let workspace = workspace.canonicalize()?;
        let db = connect(&state)?;
        let mut stmt = db.prepare(
            "SELECT id FROM sessions WHERE workspace=?1 AND parent_session IS NULL ORDER BY rowid",
        )?;
        let ids = stmt
            .query_map([workspace.to_str().ok_or("non UTF-8 workspace")?], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids)
    }

    pub(crate) fn fork(&self) -> Result<String> {
        let tx = self.db.unchecked_transaction()?;
        let session: String = tx.query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))?;
        tx.execute(
            "INSERT INTO sessions(id,workspace,config,snapshot_id,parent_session) \
             SELECT ?1,workspace,config,snapshot_id,NULL FROM sessions WHERE id=?2",
            params![session, self.session],
        )?;
        tx.execute(
            "INSERT INTO events(session_id,seq,turn_id,kind,payload) \
             SELECT ?1,seq,turn_id,kind,payload FROM events WHERE session_id=?2
             AND (kind IN ('context_fold','context_compact') OR turn_id IN
                 (SELECT turn_id FROM events WHERE session_id=?2 AND (kind IN ('turn_finished','turn_cancelled','turn_failed') OR (kind='execution_finished' AND json_extract(payload,'$.unknown')=1))))",
            params![session, self.session],
        )?;
        tx.execute(
            "INSERT INTO artifacts(id,session_id,path,size) SELECT id,?1,path,size FROM artifacts WHERE session_id=?2",
            params![session, self.session],
        )?;
        tx.commit()?;
        Ok(session)
    }

    /// Hand every event of this session to `sink` as it is written.
    pub fn observe(&mut self, sink: Sink) {
        self.sink = Some(sink);
    }

    pub(crate) fn set_event_lock(&mut self, lock: Arc<Mutex<()>>) {
        self.event_lock = Some(lock);
    }

    pub(crate) fn cancellation(&self) -> &Cancellation {
        &self.cancellation
    }

    pub(crate) fn set_cancellation(&mut self, cancellation: Cancellation) {
        self.cancellation = cancellation;
    }

    pub(crate) fn processes(&self) -> &ProcessRegistry {
        &self.processes
    }

    pub fn stored_config(&self) -> Result<String> {
        Ok(self.db.query_row(
            "SELECT config FROM sessions WHERE id=?1",
            [&self.session],
            |r| r.get(0),
        )?)
    }

    pub fn update_config(&self, config: &SessionConfig) -> Result<()> {
        self.db.execute(
            "UPDATE sessions SET config=?2 WHERE id=?1",
            params![self.session, serde_json::to_string(config)?],
        )?;
        Ok(())
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        let body: String = self.db.query_row(
            "SELECT body FROM snapshots WHERE id=(SELECT snapshot_id FROM sessions WHERE id=?1)",
            [&self.session],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&body)?)
    }

    pub fn snapshot_id(&self) -> Result<String> {
        Ok(self.db.query_row(
            "SELECT snapshot_id FROM sessions WHERE id=?1",
            [&self.session],
            |r| r.get(0),
        )?)
    }

    /// Record a new snapshot and move the session pointer in one transaction.
    pub fn switch_snapshot(&mut self, body: &Value) -> Result<()> {
        let id: String = self
            .db
            .query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))?;
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO snapshots(id,session_id,body) VALUES (?1,?2,?3)",
            params![id, self.session, body.to_string()],
        )?;
        tx.execute(
            "UPDATE sessions SET snapshot_id=?2 WHERE id=?1",
            params![self.session, id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn begin_turn(&mut self) -> Result<()> {
        self.turn = self.peek_turn()?;
        Ok(())
    }

    pub(crate) fn turn_id(&self) -> &str {
        &self.turn
    }

    /// The id the next turn of this session gets. Reading it does not open
    /// the turn, so a caller can announce it before the turn starts.
    pub fn peek_turn(&self) -> Result<String> {
        let turns: i64 = self.db.query_row(
            "SELECT COUNT(DISTINCT turn_id) FROM events WHERE session_id=?1 AND turn_id NOT IN ('context-fold','inbox')",
            [&self.session],
            |r| r.get(0),
        )?;
        Ok(format!("t{}", turns + 1))
    }

    pub fn event(&mut self, kind: &str, payload: &Value) -> Result<()> {
        let turn = self.turn.clone();
        self.event_in(&turn, kind, payload)
    }

    pub fn event_in(&mut self, turn: &str, kind: &str, payload: &Value) -> Result<()> {
        let _guard = self.event_lock.as_ref().map(|lock| lock.lock().unwrap());
        let event = append_db(&mut self.db, &self.session, turn, kind, payload)?;
        self.seq = event.seq;
        if let Some(sink) = &mut self.sink {
            sink(&event);
        }
        Ok(())
    }

    /// Record the successful end of a turn only if cancellation has not won
    /// the race. The event and completion share one cancellation transition.
    pub fn finish_turn(&mut self, payload: &Value) -> Result<()> {
        self.processes.cleanup()?;
        let cancellation = self.cancellation.clone();
        cancellation.commit(|| self.event("turn_finished", payload))
    }

    pub fn next_execution(&mut self) -> String {
        self.executions += 1;
        format!("e{}", self.executions)
    }

    /// Ordered events of this session with a sequence number above `after`.
    pub fn events(&self, after: i64, limit: i64) -> Result<Vec<Event>> {
        query(&self.db, &self.session, after, limit)
    }

    pub(crate) fn usage_events(&self) -> Result<Vec<Event>> {
        query_events(
            &self.db,
            "SELECT seq, turn_id, kind,
                CASE WHEN kind='execution_finished'
                     THEN json_object('duration_ms', json_extract(payload,'$.duration_ms'))
                     ELSE payload END
             FROM events WHERE (session_id=?1 OR session_id IN (SELECT id FROM sessions WHERE parent_session=?1)) AND kind IN ('model_usage','execution_finished')
             ORDER BY seq",
            params![&self.session],
        )
    }

    pub(crate) fn execution_events(&self) -> Result<Vec<Event>> {
        query_events(
            &self.db,
            "SELECT seq,turn_id,kind,payload FROM events WHERE session_id=?1 \
             AND kind IN ('execution_started','execution_finished') ORDER BY seq",
            params![&self.session],
        )
    }

    pub(crate) fn latest_context_compact(&self) -> Result<Option<Event>> {
        Ok(query_events(
            &self.db,
            "SELECT seq,turn_id,kind,payload FROM events WHERE session_id=?1 \
             AND kind='context_compact' ORDER BY seq DESC LIMIT 1",
            params![&self.session],
        )?
        .into_iter()
        .next())
    }

    pub(crate) fn restore_events(&self, after: i64) -> Result<Vec<Event>> {
        query_events(
            &self.db,
            "SELECT seq,turn_id,kind,payload FROM events AS e WHERE e.session_id=?1 \
             AND e.seq>=?2 AND e.kind IN ('user_message','model_output','execution_finished') \
             AND e.turn_id IN (SELECT turn_id FROM events WHERE session_id=?1 AND (kind IN ('turn_finished','turn_cancelled','turn_failed') OR (kind='execution_finished' AND json_extract(payload,'$.unknown')=1))) \
             ORDER BY e.seq",
            params![&self.session, after],
        )
    }

    pub(crate) fn written_seq(&self) -> i64 {
        self.seq
    }

    pub(crate) fn last_seq(&self) -> i64 {
        self.db
            .query_row(
                "SELECT COALESCE(MAX(seq),0) FROM events WHERE session_id=?1",
                [&self.session],
                |r| r.get(0),
            )
            .unwrap_or(self.seq)
    }

    pub fn register(&self, id: &str, path: &str, size: u64) -> Result<()> {
        self.db.execute(
            "INSERT INTO artifacts(id,session_id,path,size) VALUES (?1,?2,?3,?4)",
            params![id, self.session, path, size],
        )?;
        Ok(())
    }

    pub fn update_artifact_size(&self, id: &str, size: u64) -> Result<()> {
        self.db.execute(
            "UPDATE artifacts SET size=?3 WHERE session_id=?1 AND id=?2",
            params![self.session, id, size],
        )?;
        Ok(())
    }

    pub fn artifact(&self, id: &str) -> Result<PathBuf> {
        let path: String = self.db.query_row(
            "SELECT path FROM artifacts WHERE session_id=?1 AND id=?2",
            params![self.session, id],
            |r| r.get(0),
        )?;
        Ok(self.state.join(path))
    }
}

/// Tool result recorded for a finished execution, including the error text of
/// an execution that failed.
pub(crate) fn output_text(payload: &Value) -> String {
    match payload.get("output").and_then(Value::as_str) {
        Some(output) => output.to_owned(),
        None => match payload.get("error").and_then(Value::as_str) {
            Some(error) => format!("error: {error}"),
            None => String::new(),
        },
    }
}

/// Event content shown to a program that reads the session history.
pub(crate) fn text_of(kind: &str, payload: &Value) -> String {
    match kind {
        "user_message" => payload["content"].as_str().unwrap_or_default().to_owned(),
        "inbox_queued" | "inbox_steered" | "inbox_redirected" => {
            payload["text"].as_str().unwrap_or_default().to_owned()
        }
        "turn_finished" => payload["text"].as_str().unwrap_or_default().to_owned(),
        "execution_finished" => output_text(payload),
        "context_compact" => payload["summary"].as_str().unwrap_or_default().to_owned(),
        "model_output" => {
            let mut text = String::new();
            for item in payload.as_array().into_iter().flatten() {
                for part in item["content"].as_array().into_iter().flatten() {
                    if part["type"] == "output_text"
                        && let Some(part) = part["text"].as_str()
                    {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(part);
                    }
                }
            }
            if text.is_empty() {
                payload.to_string()
            } else {
                text
            }
        }
        _ => payload.to_string(),
    }
}

/// Executions that started and never got a finished record, as
/// (execution id, call id, turn). A call that was never started is not an
/// execution and stays in the history unmarked.
pub(crate) fn unfinished_executions(events: &[Event]) -> Vec<(String, String, String)> {
    let mut pending: Vec<(String, String, String)> = Vec::new();
    for event in events {
        match event.kind.as_str() {
            "execution_started" => {
                if let Some(id) = event.payload["execution_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                {
                    let call = event.payload["call_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    pending.push((id.to_owned(), call, event.turn.clone()));
                }
            }
            "execution_finished" => {
                if let Some(id) = event.payload["execution_id"].as_str() {
                    pending.retain(|(execution, _, _)| execution != id);
                }
            }
            _ => {}
        }
    }
    pending
}

impl History {
    pub(crate) fn archive<T>(
        &self,
        extension: &str,
        write: impl FnOnce(File) -> Result<T>,
    ) -> Result<(String, PathBuf, T)> {
        self.cancellation.check()?;
        let id: String = self
            .db
            .query_row("SELECT hex(randomblob(16))", [], |row| row.get(0))?;
        let relative = format!("artifacts/{id}.{extension}");
        let path = self.state.join(&relative);
        fs::create_dir_all(self.state.join("artifacts"))?;
        let file = File::create(&path)?;
        let value = write(file)?;
        let size = fs::metadata(&path)?.len();
        self.cancellation
            .while_running(|| self.register(&id, &relative, size))?;
        Ok((id, path, value))
    }
}
