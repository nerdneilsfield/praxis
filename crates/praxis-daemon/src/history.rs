use crate::{
    Result,
    cancel::Cancellation,
    config::Permissions,
    config::SessionConfig,
    context::Snapshot,
    mode::Mode,
    process::Registry as ProcessRegistry,
    todo::{self, TodoInput, TodoItem},
};
pub use praxis_store::*;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
#[cfg(test)]
mod delivery_tests;
mod fork;
pub(crate) mod recap;
pub(crate) mod review;
#[cfg(test)]
mod search_tests;

pub(crate) fn recover_completion_reminders(state: &Path) -> Result<()> {
    recover_reminders(state, crate::daemon::format_worktree_notice)
}

/// Called with every event right after it is written, in sequence order.
pub(crate) type Sink = Box<dyn FnMut(&Event) + Send>;

#[derive(Default)]
struct EventBus {
    sink: Option<Sink>,
    publish: Option<Sink>,
}

/// Writes `process_exited` from a background watcher thread or `cleanup()`,
/// and `model_retry` from the model client, while keeping the same
/// serialization and notification chain as `History`.
#[derive(Clone)]
pub(crate) struct ProcessEmitter {
    state: PathBuf,
    session: String,
    bus: Arc<Mutex<EventBus>>,
    event_lock: Arc<Mutex<Option<Arc<Mutex<()>>>>>,
}

impl ProcessEmitter {
    pub(crate) fn emit(
        &self,
        turn: &str,
        kind: &str,
        payload: &Value,
        artifact: Option<(&str, &Path)>,
    ) -> Result<()> {
        let lock = self.event_lock.lock().unwrap().clone();
        let _guard = lock.as_ref().map(|lock| lock.lock().unwrap());
        let mut db = connect(&self.state)?;
        if let Some((id, path)) = artifact
            && let Ok(meta) = fs::metadata(path)
        {
            db.execute(
                "UPDATE artifacts SET size=?3 WHERE session_id=?1 AND id=?2",
                params![self.session, id, meta.len()],
            )?;
        }
        let event = publish_on(&mut db, &self.session, turn, kind, payload, |event| {
            let mut bus = self.bus.lock().unwrap();
            if let Some(publish) = &mut bus.publish {
                publish(event);
            }
        })?;
        {
            let mut bus = self.bus.lock().unwrap();
            if let Some(sink) = &mut bus.sink {
                sink(&event);
            }
        }
        Ok(())
    }
}

/// Signals from successful operations in this turn. Never inferred from command text.
#[derive(Default)]
pub(crate) struct TurnKnowledge {
    pub approved_plan: Option<crate::mode::plan::Execution>,
    pub calls: usize,
    pub completed: bool,
    pub memory_saved: bool,
    pub forum_shared: bool,
}

pub(crate) struct History {
    pub knowledge: TurnKnowledge,
    pub db: PooledConnection,
    pub workspace: PathBuf,
    pub state: PathBuf,
    pub(crate) session: String,
    seq: i64,
    turn: String,
    executions: i64,
    bus: Arc<Mutex<EventBus>>,
    event_lock: Option<Arc<Mutex<()>>>,
    event_lock_slot: Arc<Mutex<Option<Arc<Mutex<()>>>>>,
    cancellation: Cancellation,
    processes: ProcessRegistry,
    /// Paths a program of this turn reverted, not yet synced to the undo baseline.
    reverted: Vec<(String, Option<praxis_workspace::snapshot::Version>)>,
    /// The last event the model could see: messages after it are still undelivered.
    seen: Option<i64>,
    writer_lock: Option<SessionLock>,
}

pub(crate) fn inbox_from_event(event: &Event, how: String) -> crate::agent::InboxMessage {
    crate::agent::InboxMessage {
        seq: event.seq,
        text: event.payload["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        images: serde_json::from_value(event.payload["images"].clone()).unwrap_or_default(),
        origin: event
            .payload
            .get("origin")
            .cloned()
            .filter(|v| !v.is_null()),
        from: event.payload["from"].as_str().map(str::to_owned),
        from_name: event.payload["from_name"].as_str().map(str::to_owned),
        depth: event.payload["depth"]
            .as_u64()
            .and_then(|d| u32::try_from(d).ok())
            .unwrap_or(0),
        how,
        todo: None,
        mode: None,
        sandbox: None,
    }
}

/// Non-retained queued and redirected inbox messages in queue order, used to
/// repopulate daemon memory after a restart.
pub(crate) fn pending_inbox_messages(
    state: &Path,
    session: &str,
) -> Result<Vec<crate::agent::InboxMessage>> {
    let (events, ranks) = pending_inbox_events(state, session)?;
    let mut items = events
        .into_iter()
        .filter(|event| !event.payload["paused"].as_bool().unwrap_or(false))
        .filter_map(|event| {
            let how = match event.kind.as_str() {
                "inbox_queued" => {
                    if event.payload["how"].as_str() == Some("inject") {
                        "inject"
                    } else {
                        "queue"
                    }
                }
                "inbox_redirected" => "redirect",
                _ => return None,
            }
            .to_owned();
            let order_seq = ranks
                .get(&event.seq)
                .copied()
                .or_else(|| event.payload["order_seq"].as_i64())
                .unwrap_or(event.seq);
            let msg = inbox_from_event(&event, how);
            Some((order_seq, msg))
        })
        .collect::<Vec<_>>();
    items.sort_by_key(|(order_seq, msg)| (*order_seq, msg.seq));
    Ok(items.into_iter().map(|(_, msg)| msg).collect())
}

/// Pending `how = "inject"` inbox entries in queue order, used to restore
/// `Entry.injected` across daemon restarts.
#[cfg(test)]
pub(crate) fn pending_injects(
    state: &Path,
    session_id: &str,
) -> Result<Vec<crate::agent::InboxMessage>> {
    Ok(pending_inbox_messages(state, session_id)?
        .into_iter()
        .filter(|msg| msg.how == "inject")
        .collect())
}

pub(crate) fn latest_acp_config_options(
    state: &Path,
    session_id: &str,
) -> Result<Option<Vec<crate::acp_client::AcpConfigOption>>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT payload FROM events WHERE session_id=?1 AND kind='acp_config_updated'
             ORDER BY seq DESC LIMIT 1",
            [session_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    #[derive(serde::Deserialize)]
    struct Payload {
        options: Vec<crate::acp_client::AcpConfigOption>,
    }
    Ok(serde_json::from_str::<Payload>(&raw)
        .ok()
        .map(|payload| payload.options))
}

fn read_todo_items(db: &Connection, session: &str) -> Result<Vec<TodoItem>> {
    let payload: Option<String> = db
        .query_row(
            "SELECT payload FROM events WHERE session_id=?1 AND kind='todo_updated'
             AND seq > COALESCE((SELECT MAX(seq) FROM events WHERE session_id=?1 AND kind='goal_set'), 0)
             ORDER BY seq DESC LIMIT 1",
            [session],
            |row| row.get(0),
        )
        .optional()?;
    match payload {
        Some(payload) => todo::parse_items(&serde_json::from_str(&payload)?),
        None => Ok(Vec::new()),
    }
}

pub(crate) fn todo_items_at(state: &Path, session: &str) -> Result<Vec<TodoItem>> {
    let db = connect(&state.canonicalize()?)?;
    read_todo_items(&db, session)
}

/// Close the records of executions, processes, decisions, and turns that
/// started and never finished, in every session that no other writer holds.
/// Returns the sessions that were marked. Such an execution is never run again.
#[cfg(test)]
pub fn recover(state: &Path) -> Result<Vec<String>> {
    Ok(recover_detailed(state)?
        .into_iter()
        .map(|item| item.session_id)
        .collect())
}

/// Event content shown to a program that reads the session history.
pub(crate) fn text_of(kind: &str, payload: &Value) -> String {
    match kind {
        "user_message" => payload["content"].as_str().unwrap_or_default().to_owned(),
        "inbox_queued" | "inbox_steered" | "inbox_redirected" => {
            payload["text"].as_str().unwrap_or_default().to_owned()
        }
        "turn_finished" | "hook_output" => payload["text"].as_str().unwrap_or_default().to_owned(),
        "goal_set" => payload["text"].as_str().unwrap_or_default().to_owned(),
        "goal_done" => payload["summary"].as_str().unwrap_or_default().to_owned(),
        "goal_cleared" => "goal cleared".into(),
        "goal_blocked" => payload["reason"]
            .as_str()
            .unwrap_or("goal blocked")
            .to_owned(),
        "session_notice" => payload["text"].as_str().unwrap_or_default().to_owned(),
        "artifact_added" => format!(
            "artifact {} ({})",
            payload["name"].as_str().unwrap_or_default(),
            payload["id"].as_str().unwrap_or_default()
        ),
        "result_published" => payload["title"].as_str().unwrap_or_default().to_owned(),
        "ui_table" => payload["title"].as_str().unwrap_or("table").to_owned(),
        "ui_panel" => payload["title"].as_str().unwrap_or("panel").to_owned(),
        "progress_updated" => match (payload["current"].as_u64(), payload["total"].as_u64()) {
            (Some(current), Some(total)) => format!(
                "{} ({current}/{total})",
                payload["label"].as_str().unwrap_or_default()
            ),
            (Some(current), None) => format!(
                "{} ({current})",
                payload["label"].as_str().unwrap_or_default()
            ),
            _ => payload["label"].as_str().unwrap_or_default().to_owned(),
        },
        "auto_started" => format!(
            "auto started (turns={})",
            payload["budget"]["turns"]
                .as_u64()
                .map_or_else(|| "unlimited".to_owned(), |n| n.to_string())
        ),
        "auto_stopped" => payload["reason"]
            .as_str()
            .unwrap_or("auto stopped")
            .to_owned(),
        "mode_changed" => format!("mode {}", payload["mode"].as_str().unwrap_or_default()),
        "sandbox_changed" => serde_json::from_value::<Permissions>(payload.clone())
            .map(|permissions| permissions.report())
            .unwrap_or_else(|_| {
                format!(
                    "permissions {} · {}",
                    payload["mode"].as_str().unwrap_or_default(),
                    payload["approval"].as_str().unwrap_or_default()
                )
            }),
        "process_started" => format!(
            "process {} started: {}",
            payload["id"].as_str().unwrap_or_default(),
            payload["command"].as_str().unwrap_or_default()
        ),
        "process_exited" => match payload["exitCode"].as_i64() {
            Some(code) => format!(
                "process {} exited ({code})",
                payload["id"].as_str().unwrap_or_default()
            ),
            None => format!(
                "process {} exited (unknown)",
                payload["id"].as_str().unwrap_or_default()
            ),
        },
        "execution_finished" => output_text(payload),
        "context_compact" => payload["summary"].as_str().unwrap_or_default().to_owned(),
        "todo_updated" => match todo::parse_items(payload) {
            Ok(items) => items
                .iter()
                .map(|item| format!("{}. [{}] {}", item.id, item.status, item.text_with_notes()))
                .collect::<Vec<_>>()
                .join("\n"),
            Err(_) => payload.to_string(),
        },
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

fn replayed_output(prior: &Value, program: &crate::agent::Execute, options: &Value) -> String {
    if prior["unknown"] == true || prior.get("output").is_none() {
        UNKNOWN.to_owned()
    } else if prior["python"] != program.python
        || prior["command"] != program.command
        || prior["options"] != *options
    {
        "Conflicting arguments for an existing call_id. Tool was not executed.".to_owned()
    } else {
        output_text(prior)
    }
}

impl History {
    pub fn create(
        workspace: &Path,
        state: &Path,
        config: &SessionConfig,
        body: &Value,
        parent_session: Option<&str>,
    ) -> Result<Self> {
        Self::create_with_bot(workspace, state, config, body, parent_session, None)
    }

    pub(crate) fn create_with_bot(
        workspace: &Path,
        state: &Path,
        config: &SessionConfig,
        body: &Value,
        parent_session: Option<&str>,
        bot: Option<(&str, &str, bool)>,
    ) -> Result<Self> {
        let session = Session::create(
            workspace,
            state,
            config,
            body,
            parent_session,
            bot,
            crate::nickname::allocate,
        )?;
        Ok(Self::attach(session))
    }
    pub(crate) fn release_writer(&mut self) {
        self.writer_lock.take();
    }

    pub fn open(workspace: &Path, state: &Path, id: &str, writer: bool) -> Result<Self> {
        Ok(Self::attach(Session::open(workspace, state, id, writer)?))
    }
    fn attach(record: Session) -> Self {
        let Session {
            db,
            workspace,
            state,
            session,
            seq,
            executions,
            lock,
        } = record;
        let bus = Arc::new(Mutex::new(EventBus::default()));
        let event_lock_slot = Arc::new(Mutex::new(None));
        let processes = ProcessRegistry::new(ProcessEmitter {
            state: state.clone(),
            session: session.clone(),
            bus: Arc::clone(&bus),
            event_lock: Arc::clone(&event_lock_slot),
        });
        Self {
            db,
            workspace,
            state,
            session,
            seq,
            turn: String::new(),
            executions,
            bus,
            event_lock: None,
            event_lock_slot,
            cancellation: Cancellation::new(),
            processes,
            knowledge: TurnKnowledge::default(),
            reverted: Vec::new(),
            seen: None,
            writer_lock: lock,
        }
    }
    /// The top-level sessions of one project, least recently active first.
    pub fn list(workspace: &Path, state: &Path) -> Result<Vec<String>> {
        Ok(summaries(Some(workspace), state, false)?
            .into_iter()
            .map(|summary| summary.id)
            .collect())
    }

    pub(crate) fn fork(&self) -> Result<String> {
        self.fork_from(None)
    }

    pub(crate) fn fork_from(&self, parent: Option<&str>) -> Result<String> {
        self.fork_with_btw(parent, &[])
    }

    pub(crate) fn fork_with_btw(
        &self,
        parent: Option<&str>,
        btw_turns: &[crate::rpc::types::BtwTurn],
    ) -> Result<String> {
        Ok(self
            .fork_at(parent, btw_turns, None, None, None)?
            .session_id)
    }

    /// Hand every event of this session to `sink` as it is written.
    pub fn observe(&mut self, sink: Sink) {
        self.bus.lock().unwrap().sink = Some(sink);
    }

    /// Hand every lifecycle event of this session to `publish` while it is
    /// being written, before `sink` sees it.
    pub(crate) fn set_publisher(&mut self, publish: Sink) {
        self.bus.lock().unwrap().publish = Some(publish);
    }

    pub(crate) fn set_event_lock(&mut self, lock: Arc<Mutex<()>>) {
        *self.event_lock_slot.lock().unwrap() = Some(Arc::clone(&lock));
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

    /// A writer of this session's events for code that does not hold the
    /// history, such as the model client.
    pub(crate) fn emitter(&self) -> ProcessEmitter {
        ProcessEmitter {
            state: self.state.clone(),
            session: self.session.clone(),
            bus: Arc::clone(&self.bus),
            event_lock: Arc::clone(&self.event_lock_slot),
        }
    }

    pub fn stored_config(&self) -> Result<String> {
        Ok(self.db.query_row(
            "SELECT config FROM sessions WHERE id=?1",
            [&self.session],
            |r| r.get(0),
        )?)
    }

    pub(crate) fn note_reverted(
        &mut self,
        paths: Vec<(String, Option<praxis_workspace::snapshot::Version>)>,
    ) {
        self.reverted.extend(paths);
    }

    pub(crate) fn take_reverted(
        &mut self,
    ) -> Vec<(String, Option<praxis_workspace::snapshot::Version>)> {
        std::mem::take(&mut self.reverted)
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

    pub(crate) fn prompt_key(&self) -> Result<(String, Option<(String, String)>)> {
        Ok(self.db.query_row(
            "SELECT snapshot_id, name, bot_instructions FROM sessions WHERE id=?1",
            [&self.session],
            |row| {
                let role = row.get::<_, Option<String>>(2)?;
                let bot = match role {
                    Some(role) => Some((row.get(1)?, role)),
                    None => None,
                };
                Ok((row.get(0)?, bot))
            },
        )?)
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
        let id = new_id();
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

    /// The branch recorded for this session, when it has a worktree.
    pub(crate) fn worktree_branch(&self) -> Option<String> {
        self.db
            .query_row(
                "SELECT worktree_branch FROM sessions WHERE id=?1",
                [&self.session],
                |row| row.get(0),
            )
            .ok()
            .flatten()
    }

    /// Point this session at a worktree created for it. The branch stays in git
    /// after the directory is removed.
    pub(crate) fn set_worktree(
        &mut self,
        workspace: &Path,
        branch: &str,
        base: &str,
    ) -> Result<()> {
        let workspace = workspace.canonicalize()?;
        let path = workspace.to_str().ok_or("non UTF-8 workspace")?;
        self.db.execute(
            "UPDATE sessions SET workspace=?2, worktree_branch=?3, worktree_base=?4 WHERE id=?1",
            params![self.session, path, branch, base],
        )?;
        self.workspace = workspace;
        Ok(())
    }

    /// The nickname or the name set later, when this session has one.
    pub fn name(&self) -> Result<Option<String>> {
        Ok(self.db.query_row(
            "SELECT name FROM sessions WHERE id=?1",
            [&self.session],
            |row| row.get(0),
        )?)
    }

    /// Give this session a name. A name another session already has is refused.
    pub fn set_name(&self, name: &str) -> Result<()> {
        match self.db.execute(
            "UPDATE sessions SET name=?2, manual_name=1 WHERE id=?1",
            params![self.session, name],
        ) {
            Ok(_) => Ok(()),
            Err(error)
                if error
                    .to_string()
                    .contains("UNIQUE constraint failed: sessions.name") =>
            {
                Err(format!("name {name} is already in use").into())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Remove a session that was created and then not started.
    pub fn discard(self) -> Result<()> {
        self.discard_rows()
    }

    fn discard_rows(&self) -> Result<()> {
        self.db.execute(
            "DELETE FROM watches WHERE holder=?1 OR target=?1",
            [&self.session],
        )?;
        self.db.execute(
            "DELETE FROM notifies WHERE holder=?1 OR target=?1",
            [&self.session],
        )?;
        self.db
            .execute("DELETE FROM schedules WHERE session_id=?1", [&self.session])?;
        self.db
            .execute("DELETE FROM snapshots WHERE session_id=?1", [&self.session])?;
        self.db
            .execute("DELETE FROM handoffs WHERE session_id=?1", [&self.session])?;
        self.db
            .execute("DELETE FROM sessions WHERE id=?1", [&self.session])?;
        Ok(())
    }

    /// Remove the session if it never got a user message, with the settings
    /// it recorded. Returns whether it was removed.
    pub(crate) fn discard_unused(self) -> Result<bool> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let used: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE session_id=?1 AND kind='user_message')
                 OR EXISTS(SELECT 1 FROM delivery_grants WHERE session_id=?1 AND NOT revoked)
                 OR EXISTS(SELECT 1 FROM delivery_inbox WHERE session_id=?1 AND status IN ('queued','running'))",
            [&self.session],
            |row| row.get(0),
        )?;
        if used {
            return Ok(false);
        }
        self.db
            .execute("DELETE FROM events WHERE session_id=?1", [&self.session])?;
        self.discard_rows()?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn replay_tool_call(
        &mut self,
        event: &mut Value,
        program: &crate::agent::Execute,
    ) -> Result<Option<Value>> {
        let Some(id) = event["call_id"].as_str() else {
            return Ok(None);
        };
        let prior = interrupted_tool_call(&self.db, &self.session, id)?;
        event["options"] = json!({"reset":program.reset,"timeout_ms":program.timeout_ms,"escalate":program.escalate,"justification":program.justification});
        let Some(prior) = prior else { return Ok(None) };
        let output = replayed_output(&prior, program, &event["options"]);
        event["replayed_from"] = prior["execution_id"].clone();
        event["output"] = Value::String(output);
        self.event("execution_finished", event)?;
        Ok(Some(event["output"].take()))
    }
    pub fn begin_turn(&mut self) -> Result<()> {
        self.turn = self.peek_turn()?;
        self.knowledge = TurnKnowledge::default();
        Ok(())
    }

    pub(crate) fn turn_id(&self) -> &str {
        &self.turn
    }

    /// The id the next turn of this session gets. Reading it does not open
    /// the turn, so a caller can announce it before the turn starts. A steer
    /// or redirect may name the announced turn before it writes an event, and
    /// `turn_started` is written when the turn is registered, so those records
    /// do not count as the turn having started. The decisions of an undo belong
    /// to no turn.
    pub fn peek_turn(&self) -> Result<String> {
        let turns: i64 = self.db.query_row(
            "SELECT COUNT(DISTINCT turn_id) FROM events WHERE session_id=?1 AND turn_id NOT IN ('context-fold','context-pin','inbox','undo','goal','auto','mode','sandbox','btw') AND turn_id NOT LIKE 'compact-%' AND kind NOT IN ('inbox_steered','inbox_redirected','turn_started','group_changed','question_asked','acp_config_updated')",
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
        let event = publish_on(&mut self.db, &self.session, turn, kind, payload, |event| {
            let mut bus = self.bus.lock().unwrap();
            if let Some(publish) = &mut bus.publish {
                publish(event);
            }
        })?;
        self.seq = event.seq;
        if turn == self.turn {
            match kind {
                "goal_done" => self.knowledge.completed = true,
                "goal_set" => self.knowledge.completed = false,
                "execution_finished" => self.knowledge.calls += 1,
                _ => {}
            }
        }
        {
            let mut bus = self.bus.lock().unwrap();
            if let Some(sink) = &mut bus.sink {
                sink(&event);
            }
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

    pub fn current_execution(&self) -> Option<String> {
        (self.executions > 0).then(|| format!("e{}", self.executions))
    }

    /// Pin or unpin one user message. The seq must already be a `user_message`.
    pub fn pin_user_message(&mut self, seq: i64, pinned: bool) -> Result<()> {
        let is_user_message: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE session_id=?1 AND seq=?2 AND kind='user_message')",
            params![self.session, seq],
            |row| row.get(0),
        )?;
        if !is_user_message {
            return Err(format!("seq {seq} is not a user message of this session").into());
        }
        let kind = if pinned {
            "message_pinned"
        } else {
            "message_unpinned"
        };
        self.event_in("context-pin", kind, &json!({"source_seq": seq}))
    }

    /// The latest todo list of the session, or an empty list before any update.
    pub fn todo_items(&self) -> Result<Vec<TodoItem>> {
        read_todo_items(&self.db, &self.session)
    }

    /// The next id that was never used by a todo of this session.
    pub(crate) fn next_todo_id(&self) -> Result<u32> {
        let max: Option<i64> = self.db.query_row(
            "SELECT MAX(CAST(json_extract(j.value,'$.id') AS INTEGER))
             FROM events e, json_each(e.payload,'$.items') j
             WHERE e.session_id=?1 AND e.kind='todo_updated'",
            [&self.session],
            |row| row.get(0),
        )?;
        Ok(max.unwrap_or(0).max(0) as u32 + 1)
    }

    pub fn write_todo(&mut self, turn: &str, items: &[TodoItem]) -> Result<()> {
        self.event_in(turn, "todo_updated", &todo::payload(items))?;
        if turn == self.turn {
            self.knowledge.completed = items.len() >= 3 && items.iter().all(|i| i.status == "done");
        }
        Ok(())
    }

    /// Replace the whole todo list with normalized caller items.
    pub fn set_todo(&mut self, turn: &str, inputs: Vec<TodoInput>) -> Result<Vec<TodoItem>> {
        let next = self.next_todo_id()?;
        let items = todo::normalize(inputs, next, &self.todo_items()?)?;
        self.write_todo(turn, &items)?;
        Ok(items)
    }

    /// Change the status, text or notes of one todo item.
    pub fn update_todo(
        &mut self,
        turn: &str,
        id: u32,
        status: Option<String>,
        text: Option<String>,
        notes: Option<String>,
    ) -> Result<TodoItem> {
        let mut items = self.todo_items()?;
        let item = items
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or_else(|| format!("unknown todo id {id}"))?;
        if let Some(status) = status {
            todo::validate_status(&status)?;
            item.status = status;
        }
        if let Some(text) = text {
            if text.trim().is_empty() {
                return Err("invalid todo item: text cannot be empty".into());
            }
            item.text = text;
        }
        if let Some(notes) = notes {
            item.notes = Some(notes).filter(|notes| !notes.trim().is_empty());
        }
        let updated = item.clone();
        self.write_todo(turn, &items)?;
        Ok(updated)
    }

    /// The latest todo update written by the user (not by the model), with its seq.
    pub(crate) fn latest_user_todo(&self) -> Result<Option<(i64, Vec<TodoItem>)>> {
        let row = self
            .db
            .query_row(
                "SELECT seq, payload FROM events WHERE session_id=?1 AND kind='todo_updated'
                 AND seq > COALESCE((SELECT MAX(seq) FROM events WHERE session_id=?1 AND kind='goal_set'), 0)
                 AND turn_id='todo' ORDER BY seq DESC LIMIT 1",
                [&self.session],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        row.map(|(seq, payload)| Ok((seq, todo::parse_items(&serde_json::from_str(&payload)?)?)))
            .transpose()
    }

    pub(crate) fn latest_model_output_seq(&self) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT COALESCE(MAX(seq),0) FROM events WHERE session_id=?1 AND kind='model_output'",
            [&self.session],
            |row| row.get(0),
        )?)
    }

    /// The current build or plan mode, from the latest `mode_changed` event.
    pub fn mode(&self) -> Result<Mode> {
        let raw: Option<String> = self
            .db
            .query_row(
                "SELECT json_extract(payload,'$.mode') FROM events
                 WHERE session_id=?1 AND kind='mode_changed' ORDER BY seq DESC LIMIT 1",
                [&self.session],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(raw) => Mode::parse(&raw),
            None => Ok(Mode::Build),
        }
    }

    pub(crate) fn set_mode(&mut self, turn: &str, mode: Mode) -> Result<()> {
        self.event_in(turn, "mode_changed", &json!({"mode": mode.as_str()}))
    }

    /// The latest mode change the user made outside a turn, with its seq.
    pub(crate) fn latest_user_mode(&self) -> Result<Option<(i64, Mode)>> {
        let row: Option<(i64, String)> = self
            .db
            .query_row(
                "SELECT seq, json_extract(payload,'$.mode') FROM events
                 WHERE session_id=?1 AND kind='mode_changed' AND turn_id='mode'
                 ORDER BY seq DESC LIMIT 1",
                [&self.session],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        row.map(|(seq, raw)| Ok((seq, Mode::parse(&raw)?)))
            .transpose()
    }

    /// The latest session-level permissions override, if the user set one.
    pub fn permissions(&self) -> Result<Option<Permissions>> {
        let raw: Option<String> = self
            .db
            .query_row(
                "SELECT payload FROM events
                 WHERE session_id=?1 AND kind='sandbox_changed' ORDER BY seq DESC LIMIT 1",
                [&self.session],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw.map(|raw| serde_json::from_str(&raw)).transpose()?)
    }

    pub(crate) fn set_permissions(&mut self, turn: &str, permissions: Permissions) -> Result<()> {
        self.event_in(turn, "sandbox_changed", &json!(permissions))
    }

    /// The latest permissions override the user made outside a turn, with its seq.
    pub(crate) fn latest_user_sandbox(&self) -> Result<Option<(i64, Permissions)>> {
        let row: Option<(i64, String)> = self
            .db
            .query_row(
                "SELECT seq, payload FROM events
                 WHERE session_id=?1 AND kind='sandbox_changed' AND turn_id='sandbox'
                 ORDER BY seq DESC LIMIT 1",
                [&self.session],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        row.map(|(seq, raw)| Ok((seq, serde_json::from_str(&raw)?)))
            .transpose()
    }

    /// Ordered events of this session with a sequence number above `after`.
    pub fn events(&self, after: i64, limit: i64) -> Result<Vec<Event>> {
        query(&self.db, &self.session, after, limit)
    }

    /// The latest goal set, completed or cleared in this session.
    pub(crate) fn goal_state(&self) -> Result<Option<GoalState>> {
        read_goal_state(&self.db, &self.session)
    }

    /// Active autonomous mode state of this session, if enabled.
    pub(crate) fn auto_state(&self) -> Result<Option<AutoState>> {
        read_auto_state(&self.db, &self.session)
    }

    /// Return `(spent, limit)` when autonomous mode has a cost budget and
    /// spending since `auto_started` has reached or exceeded it.
    pub(crate) fn auto_cost_exceeded(&self) -> Result<Option<(f64, f64)>> {
        Ok(self.auto_state()?.and_then(|state| {
            state
                .budget
                .cost_usd
                .filter(|limit| state.spent_usd >= *limit)
                .map(|limit| (state.spent_usd, limit))
        }))
    }

    pub(crate) fn usage_events(&self) -> Result<Vec<Event>> {
        query_events(
            &self.db,
            "SELECT rowid,seq, turn_id, kind,
                CASE WHEN kind='execution_finished'
                     THEN json_object('duration_ms', json_extract(payload,'$.duration_ms'))
                     ELSE json_set(payload,'$.session_id',session_id) END,
                at
             FROM events WHERE session_id IN (WITH RECURSIVE tree(id) AS (
                SELECT ?1 UNION ALL SELECT s.id FROM sessions s JOIN tree ON s.parent_session=tree.id
             ) SELECT id FROM tree) AND kind IN ('model_usage','execution_finished')
             ORDER BY rowid",
            params![&self.session],
        )
    }

    pub(crate) fn changed_paths_before(&self, seq: i64) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare(
            "SELECT json_extract(f.value,'$.path') FROM events e, json_each(e.payload,'$.files') f
             WHERE e.session_id=?1 AND e.kind='workspace_changed' AND e.seq<?2
             GROUP BY 1 ORDER BY max(e.seq) DESC LIMIT 16",
        )?;
        Ok(stmt
            .query_map(params![&self.session, seq], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn latest_context_compact(&self) -> Result<Option<Event>> {
        Ok(query_events(
            &self.db,
            "SELECT rowid,seq,turn_id,kind,payload,at FROM events WHERE session_id=?1 \
             AND kind='context_compact' ORDER BY seq DESC LIMIT 1",
            params![&self.session],
        )?
        .into_iter()
        .next())
    }

    pub(crate) fn restore_events(&self, after: i64, open: bool) -> Result<Vec<Event>> {
        praxis_store::restore_events(&self.db, &self.session, after, open)
    }
    pub(crate) fn written_seq(&self) -> i64 {
        self.seq
    }

    /// Marks every event so far as seen by the model, before a model request.
    pub(crate) fn mark_seen(&mut self) {
        self.seen = Some(self.last_seq());
    }

    /// The last event the model could see, or the latest event when no request was made.
    pub(crate) fn seen(&self) -> i64 {
        self.seen.unwrap_or_else(|| self.last_seq())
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
        artifact_path(&self.db, &self.state, &self.session, id)?
            .ok_or_else(|| rusqlite::Error::QueryReturnedNoRows.into())
    }
}

impl History {
    pub(crate) fn archive<T>(
        &self,
        extension: &str,
        write: impl FnOnce(File) -> Result<T>,
    ) -> Result<(String, PathBuf, T)> {
        self.archive_with_cleanup(extension, write, |_| {})
    }

    pub(crate) fn archive_with_cleanup<T>(
        &self,
        extension: &str,
        write: impl FnOnce(File) -> Result<T>,
        cleanup: impl FnOnce(T),
    ) -> Result<(String, PathBuf, T)> {
        self.cancellation.check()?;
        let id = new_id();
        let relative = format!("artifacts/{id}.{extension}");
        let path = self.state.join(&relative);
        fs::create_dir_all(self.state.join("artifacts"))?;
        let file = File::create(&path)?;
        let value = write(file)?;
        let register = || {
            let size = fs::metadata(&path)?.len();
            self.cancellation
                .while_running(|| self.register(&id, &relative, size))
        };
        if let Err(error) = register() {
            cleanup(value);
            return Err(error);
        }
        Ok((id, path, value))
    }

    pub(crate) fn archive_artifact(
        &self,
        extension: &str,
        name: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<ArtifactRow> {
        use std::io::Write;
        let sha256 = crate::sha256_hex(bytes);
        let created_at = crate::schedule::now_millis();
        let turn_id = self.turn_id().to_owned();
        let (id, _path, ()) = self.archive(extension, |mut file| {
            file.write_all(bytes)?;
            file.flush()?;
            Ok(())
        })?;
        let relative = format!("artifacts/{id}.{extension}");
        self.db.execute(
            "UPDATE artifacts SET name=?3, mime=?4, turn_id=?5, sha256=?6, created_at=?7
             WHERE session_id=?1 AND id=?2",
            params![
                &self.session,
                &id,
                name,
                mime,
                &turn_id,
                &sha256,
                created_at
            ],
        )?;
        Ok(ArtifactRow {
            id,
            session_id: self.session.clone(),
            path: relative,
            size: bytes.len() as u64,
            name: Some(name.to_owned()),
            mime: Some(mime.to_owned()),
            turn_id: Some(turn_id),
            sha256: Some(sha256),
            created_at: Some(created_at),
        })
    }

    /// Distilled, bounded historical summary up to `through_seq` used to build a handoff prompt
    /// without dumping raw event history.
    pub(crate) fn handoff_summary(&self, through_seq: i64) -> Result<HandoffContextSummary> {
        let name: Option<String> = self
            .db
            .query_row(
                "SELECT name FROM sessions WHERE id=?1",
                [&self.session],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let compact_summary: Option<String> = self
            .db
            .query_row(
                "SELECT json_extract(payload,'$.summary') FROM events \
                 WHERE session_id=?1 AND seq<=?2 AND kind='context_compact' \
                 ORDER BY seq DESC LIMIT 1",
                params![&self.session, through_seq],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let goal_events = query_events(
            &self.db,
            "SELECT rowid,seq,turn_id,kind,payload,at FROM events \
             WHERE session_id=?1 AND seq<=?2 AND kind IN ('goal_set','goal_done','goal_cleared') \
             ORDER BY seq",
            params![&self.session, through_seq],
        )?;
        let mut goal_text: Option<String> = None;
        let mut goal_done = false;
        let mut goal_done_summary: Option<String> = None;
        let mut goal_set_seq: i64 = 0;
        for event in goal_events {
            match event.kind.as_str() {
                "goal_set" => {
                    goal_text = event.payload["text"].as_str().map(str::to_owned);
                    goal_done = false;
                    goal_done_summary = None;
                    goal_set_seq = event.seq;
                }
                "goal_done" => {
                    goal_done = true;
                    goal_done_summary = event.payload["summary"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                }
                "goal_cleared" => {
                    goal_text = None;
                    goal_done = false;
                    goal_done_summary = None;
                    goal_set_seq = event.seq;
                }
                _ => {}
            }
        }
        let todo_payload: Option<String> = self
            .db
            .query_row(
                "SELECT payload FROM events WHERE session_id=?1 AND seq<=?2 AND kind='todo_updated' \
                 AND seq > ?3 ORDER BY seq DESC LIMIT 1",
                params![&self.session, through_seq, goal_set_seq],
                |row| row.get(0),
            )
            .optional()?;
        let todos = match todo_payload {
            Some(payload) => {
                todo::parse_items(&serde_json::from_str(&payload)?).unwrap_or_default()
            }
            None => Vec::new(),
        };

        // Formal agent reports (summary / validation / blockers), latest 3 in chronological order.
        let mut report_events = query_events(
            &self.db,
            "SELECT rowid,seq,turn_id,kind,payload,at FROM events \
             WHERE session_id=?1 AND seq<=?2 AND kind='agent_report' \
             ORDER BY seq DESC LIMIT 3",
            params![&self.session, through_seq],
        )?;
        report_events.reverse();
        let reports: Vec<HandoffReport> = report_events
            .into_iter()
            .filter_map(|e| {
                let summary = e.payload["summary"]
                    .as_str()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned();
                let validation = e.payload["validation"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let blockers = e.payload["blockers"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if summary.is_empty() && validation.is_none() && blockers.is_none() {
                    None
                } else {
                    Some(HandoffReport {
                        summary,
                        validation,
                        blockers,
                    })
                }
            })
            .collect();

        // Published results (title + text), latest 3 in chronological order.
        let mut published_events = query_events(
            &self.db,
            "SELECT rowid,seq,turn_id,kind,payload,at FROM events \
             WHERE session_id=?1 AND seq<=?2 AND kind='result_published' \
             ORDER BY seq DESC LIMIT 3",
            params![&self.session, through_seq],
        )?;
        published_events.reverse();
        let published_results: Vec<HandoffPublished> = published_events
            .into_iter()
            .filter_map(|e| {
                let title = e.payload["title"]
                    .as_str()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned();
                let text = e.payload["text"]
                    .as_str()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned();
                if title.is_empty() && text.is_empty() {
                    None
                } else {
                    Some(HandoffPublished { title, text })
                }
            })
            .collect();

        // Decisions up to `through_seq`: correlate opened summaries with resolution status.
        let decision_events = query_events(
            &self.db,
            "SELECT rowid,seq,turn_id,kind,payload,at FROM events \
             WHERE session_id=?1 AND seq<=?2 AND kind IN ('decision_opened','decision_resolved') \
             ORDER BY seq",
            params![&self.session, through_seq],
        )?;
        let mut decision_order: Vec<String> = Vec::new();
        let mut decision_map: std::collections::HashMap<String, HandoffDecision> =
            std::collections::HashMap::new();
        for event in decision_events {
            let Some(id) = event.payload["decision_id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            match event.kind.as_str() {
                "decision_opened" => {
                    let summary = event.payload["summary"]
                        .as_str()
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_owned();
                    if !decision_map.contains_key(id) {
                        decision_order.push(id.to_owned());
                    }
                    decision_map.insert(
                        id.to_owned(),
                        HandoffDecision {
                            summary,
                            status: "pending".into(),
                        },
                    );
                }
                "decision_resolved" => {
                    let accepted = event.payload["accepted"].as_bool().unwrap_or(false);
                    let status = if accepted { "accepted" } else { "declined" };
                    let entry = decision_map.entry(id.to_owned()).or_insert_with(|| {
                        decision_order.push(id.to_owned());
                        HandoffDecision {
                            summary: id.to_owned(),
                            status: status.into(),
                        }
                    });
                    entry.status = status.into();
                }
                _ => {}
            }
        }
        let mut decisions: Vec<HandoffDecision> = decision_order
            .into_iter()
            .filter_map(|id| decision_map.remove(&id))
            .filter(|d| !d.summary.is_empty())
            .collect();
        if decisions.len() > 3 {
            decisions = decisions.split_off(decisions.len() - 3);
        }

        // Recent non-compact turn timeline up to `through_seq` (bounded to latest 4 turns).
        let turn_events = query_events(
            &self.db,
            "SELECT rowid,seq,turn_id,kind,payload,at FROM events \
             WHERE session_id=?1 AND seq<=?2 \
               AND kind IN ('user_message','turn_finished','turn_failed','turn_cancelled') \
               AND turn_id NOT LIKE 'compact-%' \
             ORDER BY seq DESC LIMIT 24",
            params![&self.session, through_seq],
        )?;
        let mut turn_order: Vec<String> = Vec::new();
        let mut turn_map: std::collections::HashMap<String, HandoffTurn> =
            std::collections::HashMap::new();
        for event in turn_events.into_iter().rev() {
            let tid = event.turn.clone();
            let entry = turn_map.entry(tid.clone()).or_insert_with(|| {
                turn_order.push(tid);
                HandoffTurn {
                    request: None,
                    outcome: "in_progress".into(),
                    detail: None,
                }
            });
            match event.kind.as_str() {
                "user_message" => {
                    let text = event.payload["content"]
                        .as_str()
                        .or_else(|| event.payload["text"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if let Some(t) = text {
                        entry.request = Some(t.to_owned());
                    }
                }
                "turn_finished" => {
                    entry.outcome = "finished".into();
                    let text = event.payload["text"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if let Some(t) = text {
                        entry.detail = Some(t.to_owned());
                    }
                }
                "turn_failed" | "turn_cancelled" => {
                    entry.outcome = if event.kind == "turn_failed" {
                        "failed".into()
                    } else {
                        "cancelled".into()
                    };
                    let reason = event.payload["error"]
                        .as_str()
                        .or_else(|| event.payload["reason"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    entry.detail = reason.map(str::to_owned);
                }
                _ => {}
            }
        }
        let mut recent_turns: Vec<HandoffTurn> = turn_order
            .into_iter()
            .filter_map(|tid| turn_map.remove(&tid))
            .filter(|t| t.request.is_some() || t.detail.is_some())
            .collect();
        if recent_turns.len() > 4 {
            recent_turns = recent_turns.split_off(recent_turns.len() - 4);
        }

        let latest_user = recent_turns.iter().rev().find_map(|t| t.request.clone());
        let latest_reply = recent_turns
            .iter()
            .rev()
            .find(|t| t.outcome == "finished")
            .and_then(|t| t.detail.clone());
        let latest_turn_outcome: Option<(String, Option<String>)> = self
            .db
            .query_row(
                "SELECT kind, payload FROM events WHERE session_id=?1 AND seq<=?2 \
                 AND kind IN ('turn_finished','turn_failed','turn_cancelled') \
                 AND turn_id NOT LIKE 'compact-%' \
                 ORDER BY seq DESC LIMIT 1",
                params![&self.session, through_seq],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?
            .map(|(kind, raw)| {
                let reason = serde_json::from_str::<Value>(&raw).ok().and_then(|v| {
                    v["error"]
                        .as_str()
                        .or_else(|| v["reason"].as_str())
                        .map(str::to_owned)
                });
                (kind, reason)
            });
        let blocker = match latest_turn_outcome {
            Some((kind, reason)) if kind == "turn_failed" || kind == "turn_cancelled" => {
                Some(reason.unwrap_or(kind))
            }
            _ => decisions
                .iter()
                .rev()
                .find(|d| d.status == "pending")
                .map(|d| format!("pending decision: {}", d.summary))
                .or_else(|| reports.last().and_then(|r| r.blockers.clone())),
        };
        let key_files = self.changed_paths_before(through_seq.saturating_add(1))?;
        Ok(HandoffContextSummary {
            name,
            compact_summary,
            goal_text,
            goal_done,
            goal_done_summary,
            todos,
            reports,
            published_results,
            decisions,
            recent_turns,
            blocker,
            key_files,
            latest_user,
            latest_reply,
        })
    }
}

pub(crate) struct HandoffReport {
    pub summary: String,
    pub validation: Option<String>,
    pub blockers: Option<String>,
}

pub(crate) struct HandoffPublished {
    pub title: String,
    pub text: String,
}

pub(crate) struct HandoffDecision {
    pub summary: String,
    pub status: String,
}

pub(crate) struct HandoffTurn {
    pub request: Option<String>,
    pub outcome: String,
    pub detail: Option<String>,
}

pub(crate) struct HandoffContextSummary {
    pub name: Option<String>,
    pub compact_summary: Option<String>,
    pub goal_text: Option<String>,
    pub goal_done: bool,
    pub goal_done_summary: Option<String>,
    pub todos: Vec<TodoItem>,
    pub reports: Vec<HandoffReport>,
    pub published_results: Vec<HandoffPublished>,
    pub decisions: Vec<HandoffDecision>,
    pub recent_turns: Vec<HandoffTurn>,
    pub blocker: Option<String>,
    pub key_files: Vec<String>,
    pub latest_user: Option<String>,
    pub latest_reply: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn append(
        state: &Path,
        session: &str,
        turn: &str,
        kind: &str,
        payload: &Value,
    ) -> Result<Event> {
        publish(state, session, turn, kind, payload, |_| {})
    }

    struct Fixture {
        _root: tempfile::TempDir,
        state: PathBuf,
        history: History,
    }

    fn fixture() -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let workspace = root.path().join("work");
        fs::create_dir_all(&workspace).unwrap();
        let history = History::create(
            &workspace,
            &state,
            &SessionConfig::default(),
            &json!({}),
            None,
        )
        .unwrap();
        Fixture {
            state: history.state.clone(),
            history,
            _root: root,
        }
    }

    #[test]
    fn cancelled_archive_cleans_up_the_written_value() {
        let fx = fixture();
        let mut cleaned = None;
        let result = fx.history.archive_with_cleanup(
            "log",
            |_| {
                fx.history.cancellation().cancel();
                Ok(42)
            },
            |value| cleaned = Some(value),
        );
        assert!(result.is_err());
        assert_eq!(cleaned, Some(42));
    }

    #[test]
    fn a_session_gets_an_unused_nickname() {
        let fx = fixture();
        let parent = fx.history.name().unwrap().unwrap();
        let mut parts = parent.split('-');
        let fruit = parts.next().unwrap();
        let animal = parts.next().unwrap();
        assert!(parts.next().is_none(), "{parent}");
        assert!(crate::nickname::FRUITS.contains(&fruit), "{parent}");
        assert!(crate::nickname::ANIMALS.contains(&animal), "{parent}");

        let workspace = fx.history.workspace.clone();
        let state = fx.history.state.clone();
        let second = History::create(
            &workspace,
            &state,
            &SessionConfig::default(),
            &json!({}),
            None,
        )
        .unwrap();
        assert_ne!(second.name().unwrap().unwrap(), parent);

        let child = History::create(
            &workspace,
            &state,
            &SessionConfig::default(),
            &json!({}),
            Some(&fx.history.session),
        )
        .unwrap();
        let child_name = child.name().unwrap().unwrap();
        let plant = child_name
            .strip_prefix(&format!("{parent}-"))
            .unwrap_or_else(|| panic!("{child_name}"));
        assert!(!plant.contains('-'), "{child_name}");
        assert!(crate::nickname::PLANTS.contains(&plant), "{child_name}");

        fx.history
            .db
            .execute(
                "UPDATE sessions SET name=NULL WHERE id=?1",
                [&fx.history.session],
            )
            .unwrap();
        let unnamed_parent = History::create(
            &workspace,
            &state,
            &SessionConfig::default(),
            &json!({}),
            Some(fx.history.session.as_str()),
        )
        .unwrap();
        let fallback = unnamed_parent.name().unwrap().unwrap();
        assert_eq!(fallback.split('-').count(), 2, "{fallback}");
    }

    #[test]
    fn workspace_bot_scope_follows_nested_agents() -> Result<()> {
        let fx = fixture();
        let h = &fx.history;
        h.db.execute(
            "UPDATE sessions SET workspace_bot=1,bot_instructions='test' WHERE id=?1",
            [&h.session],
        )?;
        let child = |parent: &str| {
            History::create(
                &h.workspace,
                &fx.state,
                &SessionConfig::default(),
                &json!({}),
                Some(parent),
            )
        };
        let a = child(&h.session)?;
        let b = child(&a.session)?;
        assert_eq!(
            bot_workspace(&fx.state, &b.session)?,
            Some(h.workspace.to_string_lossy().into_owned())
        );
        Ok(())
    }

    #[test]
    fn startup_names_only_missing_chats_and_keeps_their_handles() -> Result<()> {
        let fx = fixture();
        let fork = fx.history.fork()?;
        fx.history.set_name("my-chat")?;
        fx.history
            .db
            .execute("UPDATE sessions SET name=NULL WHERE id=?1", [&fork])?;
        crate::nickname::fill_missing(&fx.state)?;
        let copy = History::open(&fx.history.workspace, &fx.state, &fork, false)?;
        let name = copy.name()?.unwrap();
        assert_eq!(name.split('-').count(), 2);
        crate::nickname::fill_missing(&fx.state)?;
        assert_eq!(copy.name()?, Some(name));
        assert_eq!(fx.history.name()?.as_deref(), Some("my-chat"));
        Ok(())
    }

    #[test]
    fn a_full_pool_reclaims_the_least_active_nickname() {
        let fx = fixture();
        let parent = fx.history.session.clone();
        let parent_name = fx.history.name().unwrap().unwrap();
        let mut holders = Vec::new();
        for plant in crate::nickname::PLANTS {
            let id = new_id();
            let name = format!("{parent_name}-{plant}");
            fx.history
                .db
                .execute(
                    "INSERT INTO sessions(id,workspace,project,config,snapshot_id,parent_session,name) \
                     SELECT ?1, workspace, project, config, ?1, id, ?2 FROM sessions WHERE id=?3",
                    params![id, name, parent],
                )
                .unwrap();
            holders.push((id, name));
        }
        // These rows predate name provenance. Classify them before testing reclamation.
        crate::nickname::fill_missing(&fx.state).unwrap();
        // Holder 0 was created first. Its event is written last, so creation
        // order and recency pick it, and only the oldest event picks holder 1.
        let mut order: Vec<usize> = (1..holders.len()).collect();
        order.push(0);
        for index in order {
            append(
                &fx.state,
                &holders[index].0,
                "t0",
                "user_message",
                &json!({"role": "user", "content": "x"}),
            )
            .unwrap();
        }
        let stale = holders[1].1.clone();
        let fresh = holders[0].1.clone();
        let child = History::create(
            &fx.history.workspace,
            &fx.state,
            &SessionConfig::default(),
            &json!({}),
            Some(&parent),
        )
        .unwrap();
        assert_eq!(child.name().unwrap().as_deref(), Some(stale.as_str()));
        let reclaimed: Option<String> = fx
            .history
            .db
            .query_row(
                "SELECT name FROM sessions WHERE id=?1",
                [&holders[1].0],
                |row| row.get(0),
            )
            .unwrap();
        assert!(reclaimed.is_none(), "{reclaimed:?}");
        let kept: String = fx
            .history
            .db
            .query_row(
                "SELECT name FROM sessions WHERE id=?1",
                [&holders[0].0],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kept, fresh);
    }

    #[test]
    fn a_steer_recorded_before_the_turn_opens_does_not_take_its_id() {
        // The daemon announces turn t1 as soon as it accepts the work, and a
        // steer may name it before Core writes the first event of t1. The
        // steer must not make Core open t2 instead.
        let mut fx = fixture();
        assert_eq!(fx.history.peek_turn().unwrap(), "t1");
        append(
            &fx.state,
            &fx.history.session,
            "t1",
            "inbox_steered",
            &json!({"text": "keep ABI", "target_turn": "t1"}),
        )
        .unwrap();
        fx.history.begin_turn().unwrap();
        assert_eq!(fx.history.turn_id(), "t1");
    }

    #[test]
    fn pending_inbox_follows_delivery_dismissal_and_redirect() {
        let mut fx = fixture();
        let id = fx.history.session.clone();
        fx.history.begin_turn().unwrap();
        fx.history
            .event("user_message", &json!({"role": "user", "content": "go"}))
            .unwrap();
        let inbox = |kind: &str, text: &str, turn: &str| {
            append(
                &fx.state,
                &id,
                turn,
                kind,
                &json!({"text": text, "target_turn": turn}),
            )
            .unwrap()
            .seq
        };
        let queued = inbox("inbox_queued", "queued", "inbox");
        let steered = inbox("inbox_steered", "steered", "t1");
        let redirected = inbox("inbox_redirected", "redirected", "t1");
        let dropped = inbox("inbox_queued", "dropped", "inbox");
        let kept = inbox("inbox_steered", "kept", "t1");
        let kinds = |entries: Vec<InboxEntry>| {
            entries
                .into_iter()
                .map(|entry| (entry.seq, entry.kind, entry.text))
                .collect::<Vec<_>>()
        };
        assert_eq!(pending_inbox(&fx.state, &id).unwrap().len(), 5);

        // The redirect starts its turn, a steer is delivered and one queued
        // message is dismissed; the old queue entry and the late steer stay.
        fx.history
            .event_in(
                "t2",
                "user_message",
                &json!({"role": "user", "content": "redirected", "source_seq": redirected}),
            )
            .unwrap();
        fx.history
            .event_in(
                "t1",
                "user_message",
                &json!({"role": "user", "content": "steered", "source_seq": steered}),
            )
            .unwrap();
        fx.history
            .event_in("inbox", "inbox_dismissed", &json!({"source_seq": dropped}))
            .unwrap();
        assert_eq!(
            kinds(pending_inbox(&fx.state, &id).unwrap()),
            [
                (queued, "queue".to_owned(), "queued".to_owned()),
                (kept, "steer".to_owned(), "kept".to_owned()),
            ]
        );
    }

    #[test]
    fn the_cost_budget_includes_what_a_model_fork_spent() {
        let fx = fixture();
        let id = fx.history.session.clone();
        append(
            &fx.state,
            &id,
            "auto",
            "auto_started",
            &json!({"budget": {"turns": 5, "cost_usd": 1.0}, "started_at": 0}),
        )
        .unwrap();
        let fork = fx.history.fork_from(Some(&id)).unwrap();
        append(
            &fx.state,
            &fork,
            "t1",
            "model_usage",
            &json!({"at": 1, "input_tokens": 10, "cost_usd": 0.25}),
        )
        .unwrap();
        assert_eq!(
            auto_state_at(&fx.state, &id).unwrap().unwrap().spent_usd,
            0.25
        );
    }

    #[test]
    fn a_fork_has_no_pending_messages_and_keeps_delivered_ones() {
        let mut fx = fixture();
        let id = fx.history.session.clone();
        fx.history.begin_turn().unwrap();
        let steered = append(
            &fx.state,
            &id,
            "t1",
            "inbox_steered",
            &json!({"text": "delivered", "target_turn": "t1"}),
        )
        .unwrap()
        .seq;
        fx.history
            .event(
                "user_message",
                &json!({"role": "user", "content": "delivered", "source_seq": steered}),
            )
            .unwrap();
        append(
            &fx.state,
            &id,
            "t1",
            "inbox_steered",
            &json!({"text": "late", "target_turn": "t1"}),
        )
        .unwrap();
        append(
            &fx.state,
            &id,
            "inbox",
            "inbox_queued",
            &json!({"text": "next"}),
        )
        .unwrap();
        append(
            &fx.state,
            &id,
            "t1",
            "model_usage",
            &json!({"at": 1, "input_tokens": 10, "output_tokens": 2, "cost_usd": 0.01}),
        )
        .unwrap();
        fx.history.finish_turn(&json!({"text": "done"})).unwrap();
        assert_eq!(pending_inbox(&fx.state, &id).unwrap().len(), 2);
        let message = read(&fx.state, &id, 0)
            .unwrap()
            .into_iter()
            .find(|event| event.kind == "user_message")
            .unwrap()
            .seq;
        fx.history.pin_user_message(message, true).unwrap();

        let forked = fx.history.fork().unwrap();
        assert!(pending_inbox(&fx.state, &forked).unwrap().is_empty());
        let kinds: Vec<_> = read(&fx.state, &forked, 0)
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect();
        assert!(kinds.contains(&"user_message".to_owned()), "{kinds:?}");
        assert!(kinds.contains(&"message_pinned".to_owned()), "{kinds:?}");
        assert!(
            kinds.iter().all(|kind| !kind.starts_with("inbox_")),
            "{kinds:?}"
        );
        assert!(
            kinds.iter().all(|kind| kind != "model_usage"),
            "fork copied model_usage: {kinds:?}"
        );
    }

    #[test]
    fn tool_replay_survives_recovery_until_a_successful_turn() {
        let mut fx = fixture();
        let h = &mut fx.history;
        let mut program: crate::agent::Execute =
            serde_json::from_value(json!({"command":"append"})).unwrap();
        let call = |id: &str| json!({"call_id":id});
        h.begin_turn().unwrap();
        h.event("turn_started", &json!({"kind":"message"})).unwrap();
        for (id, execution) in [("done", "e1"), ("pending", "e2")] {
            let mut event = call(id);
            assert!(h.replay_tool_call(&mut event, &program).unwrap().is_none());
            event["command"] = json!(program.command);
            event["python"] = json!(program.python);
            event["execution_id"] = json!(execution);
            h.event("execution_started", &event).unwrap();
            if id == "done" {
                event["output"] = json!("saved");
                h.event("execution_finished", &event).unwrap();
            }
        }
        let workspace = h.workspace.clone();
        let session = h.session.clone();
        drop(fx.history);
        recover(&fx.state).unwrap();
        let mut h = History::open(&workspace, &fx.state, &session, true).unwrap();
        h.begin_turn().unwrap();
        assert_eq!(
            h.replay_tool_call(&mut call("pending"), &program).unwrap(),
            Some(json!(UNKNOWN))
        );
        program.reset = true;
        let conflict = h
            .replay_tool_call(&mut call("done"), &program)
            .unwrap()
            .unwrap();
        assert!(conflict.as_str().unwrap().contains("Conflicting"));
        program.reset = false;
        assert_eq!(
            h.replay_tool_call(&mut call("done"), &program).unwrap(),
            Some(json!("saved"))
        );
        h.event("turn_finished", &json!({})).unwrap();
        h.begin_turn().unwrap();
        assert!(
            h.replay_tool_call(&mut call("done"), &program)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn recovery_marks_only_executions_that_started_and_never_finished() {
        let mut fx = fixture();
        let id = fx.history.session.clone();
        let h = &mut fx.history;
        h.event_in("t1", "model_output", &json!([])).unwrap();
        h.event_in(
            "t1",
            "execution_started",
            &json!({"execution_id": "e1", "call_id": "c1"}),
        )
        .unwrap();
        h.event_in(
            "t1",
            "execution_finished",
            &json!({"execution_id": "e1", "call_id": "c1", "output": "ok"}),
        )
        .unwrap();
        h.event_in(
            "t1",
            "execution_started",
            &json!({"execution_id": "e2", "call_id": "c2"}),
        )
        .unwrap();
        // c3 was requested by the model but never started.
        h.event_in("t1", "model_output", &json!([{"call_id": "c3"}]))
            .unwrap();
        let before = h.written_seq();
        let state = fx.state.clone();
        let workspace = h.workspace.clone();
        drop(fx.history);

        assert_eq!(recover(&state).unwrap(), std::slice::from_ref(&id));
        let events = read(&state, &id, before).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "execution_finished");
        assert_eq!(events[0].turn, "t1");
        assert_eq!(events[0].payload["execution_id"], "e2");
        assert_eq!(events[0].payload["call_id"], "c2");
        assert_eq!(events[0].payload["unknown"], true);
        assert_eq!(events[0].payload["output"], UNKNOWN);
        assert!(recover(&state).unwrap().is_empty());

        let program: crate::agent::Execute =
            serde_json::from_value(json!({"command":"append"})).unwrap();
        for _ in 0..2 {
            let mut h = History::open(&workspace, &state, &id, true).unwrap();
            h.begin_turn().unwrap();
            assert!(
                h.replay_tool_call(&mut json!({"call_id":"c3"}), &program)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                h.replay_tool_call(&mut json!({"call_id":"c2"}), &program)
                    .unwrap(),
                Some(json!(UNKNOWN))
            );
            drop(h);
            assert!(recover(&state).unwrap().is_empty());
        }
    }

    #[test]
    fn completion_reminder_survives_restart_once() {
        let fx = fixture();
        let id = &fx.history.session;
        insert_notify(
            &fx.state,
            NewNotify {
                automatic: true,
                holder: id,
                depth: 0,
                target: id,
                source_seq: None,
                turn_id: Some("t1"),
                holder_turn: None,
            },
        )
        .unwrap();
        publish(
            &fx.state,
            id,
            "t1",
            "agent_report",
            &json!({"summary":"verified"}),
            |_| {},
        )
        .unwrap();
        publish(
            &fx.state,
            id,
            "t1",
            "turn_finished",
            &json!({"text":"done"}),
            |_| {},
        )
        .unwrap();
        assert_eq!(take_notifies(&fx.state, id, "t1", true).unwrap().len(), 1);
        recover_completion_reminders(&fx.state).unwrap();
        recover_completion_reminders(&fx.state).unwrap();
        let messages = pending_inbox_messages(&fx.state, id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].how, "inject");
        assert!(messages[0].text.contains("verified"));
        assert!(take_notifies(&fx.state, id, "t1", true).unwrap().is_empty());
    }

    #[test]
    fn old_goal_cannot_finish_replacement() {
        let mut fx = fixture();
        fx.history.event("goal_set", &json!({"text":"A"})).unwrap();
        let seq = fx.history.goal_state().unwrap().unwrap().seq;
        fx.history.event("goal_set", &json!({"text":"B"})).unwrap();
        assert!(
            fx.history
                .event("goal_done", &json!({"goal_seq":seq}))
                .is_err()
        );
        assert!(!fx.history.goal_state().unwrap().unwrap().done);
    }
    #[test]
    fn edited_queue_preserves_completion() {
        let mut fx = fixture();
        let id = fx.history.session.clone();
        fx.history
            .event("inbox_queued", &json!({"text":"old"}))
            .unwrap();
        let source = fx.history.seq;
        insert_notify(
            &fx.state,
            NewNotify {
                automatic: false,
                holder: "parent",
                depth: 2,
                target: &id,
                source_seq: Some(source),
                turn_id: None,
                holder_turn: None,
            },
        )
        .unwrap();
        let (_, edited) = replace_inbox(
            &fx.state,
            &id,
            source,
            &json!({"source_seq":source}),
            "inbox",
            "inbox_queued",
            &json!({"text":"new","order_seq":source}),
            |_| {},
        )
        .unwrap();
        bind_notify(&fx.state, &id, edited.seq, "t2").unwrap();
        let notifications = take_notifies(&fx.state, &id, "t2", true).unwrap();
        assert_eq!(notifications.len(), 1);
        assert_eq!(notifications[0].holder, "parent");
    }

    #[test]
    fn recovery_skips_reminders_from_a_cancelled_holder_turn() {
        let mut fx = fixture();
        let id = fx.history.session.clone();
        publish(
            &fx.state,
            &id,
            "t1",
            "turn_finished",
            &json!({"text":"done"}),
            |_| {},
        )
        .unwrap();
        insert_notify(
            &fx.state,
            NewNotify {
                automatic: true,
                holder: &id,
                depth: 0,
                target: &id,
                source_seq: None,
                turn_id: Some("t1"),
                holder_turn: Some("p1"),
            },
        )
        .unwrap();
        fx.history
            .event_in("p1", "turn_cancelled", &json!({"reason":"cancelled"}))
            .unwrap();
        recover_completion_reminders(&fx.state).unwrap();
        assert!(pending_inbox_messages(&fx.state, &id).unwrap().is_empty());
        let db = connect(&fx.state.canonicalize().unwrap()).unwrap();
        let count: i64 = db
            .query_row("SELECT count(*) FROM notifies", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn peek_turn_ignores_question_asked() {
        let mut fx = fixture();
        fx.history
            .event_in(
                "t1",
                "question_asked",
                &json!({"question_id": "q1", "from": "other", "text": "?"}),
            )
            .unwrap();
        assert_eq!(fx.history.peek_turn().unwrap(), "t1");
    }

    #[test]
    fn todo_items_ignore_todos_before_latest_goal() {
        let mut fx = fixture();
        let id = fx.history.session.clone();
        fx.history
            .event_in("t1", "goal_set", &json!({"text": "goal A"}))
            .unwrap();
        fx.history
            .event_in(
                "todo",
                "todo_updated",
                &json!({"items": [{"id": 1, "text": "done a", "status": "done"}]}),
            )
            .unwrap();
        assert_eq!(todo_items_at(&fx.state, &id).unwrap().len(), 1);
        assert!(fx.history.latest_user_todo().unwrap().is_some());

        fx.history
            .event_in("t2", "goal_set", &json!({"text": "goal B"}))
            .unwrap();
        assert!(todo_items_at(&fx.state, &id).unwrap().is_empty());
        assert!(fx.history.latest_user_todo().unwrap().is_none());
    }

    #[test]
    fn pending_inbox_and_injects_preserve_inject_entries() {
        let fx = fixture();
        let id = fx.history.session.clone();
        let q = append(
            &fx.state,
            &id,
            "inbox",
            "inbox_queued",
            &json!({"text": "queued-msg", "target_turn": "inbox"}),
        )
        .unwrap()
        .seq;
        let inj = append(
            &fx.state,
            &id,
            "inbox",
            "inbox_queued",
            &json!({"text": "inject-msg", "target_turn": "inbox", "how": "inject", "from": "s2"}),
        )
        .unwrap()
        .seq;

        let pending = pending_inbox(&fx.state, &id).unwrap();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].seq, q);
        assert_eq!(pending[0].kind, "queue");
        assert_eq!(pending[1].seq, inj);
        assert_eq!(pending[1].kind, "inject");

        let msgs = pending_inbox_messages(&fx.state, &id).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].how, "queue");
        assert_eq!(msgs[1].how, "inject");

        let injects = pending_injects(&fx.state, &id).unwrap();
        assert_eq!(injects.len(), 1);
        assert_eq!(injects[0].seq, inj);
        assert_eq!(injects[0].how, "inject");
        assert_eq!(injects[0].from.as_deref(), Some("s2"));
    }
}
