use crate::{Event, InboxEntry};
use praxis_config::config::{Permissions, SessionConfig};
use praxis_protocol::values::Mode;
use sha2::{Digest, Sha256};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::{self, File},
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

/// Serializes the lifecycle events of every session: one is persisted and
/// handed to the watchers before the next is persisted, so their cursors and
/// their arrival at a watcher are in the same order.
static ORDER: Mutex<()> = Mutex::new(());

pub const UNKNOWN: &str = "result unknown: execution started but no result was recorded. It may have completed. Verify its effects before retrying.";

/// The latest goal state of a session, rebuilt from its events.
#[derive(Clone, Debug, serde::Serialize)]
pub struct GoalState {
    #[serde(skip)]
    pub seq: i64,
    pub text: String,
    pub check: Option<String>,
    pub done: bool,
    pub summary: Option<String>,
}

/// Budget limits for autonomous mode.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AutoBudget {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overnight: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// Active autonomous mode state of a session, rebuilt from `auto_*` events.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct AutoState {
    pub budget: AutoBudget,
    pub started_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_wake_at: Option<i64>,
    pub turns_used: u32,
    pub spent_usd: f64,
}

/// The kinds that say what happened to a session. A watcher gets these and
/// nothing else: `turn_started` is written when a turn is registered.
pub const LIFECYCLE: &[&str] = &[
    "turn_started",
    "turn_finished",
    "turn_failed",
    "turn_cancelled",
    "question_asked",
    "question_answered",
    "inbox_order",
    "inbox_pause",
    "inbox_queued",
    "inbox_steered",
    "inbox_redirected",
    "inbox_dismissed",
    "decision_opened",
    "decision_resolved",
    "agent_spawned",
    "group_changed",
    "unattended_limit",
    "goal_set",
    "goal_done",
    "goal_cleared",
    "goal_blocked",
    "auto_started",
    "auto_stopped",
    "quota_parked",
    "mode_changed",
    "sandbox_changed",
    "process_started",
    "process_exited",
    "job_started",
    "job_exited",
    "session_subtitle",
    "session_notice",
    "result_published",
    "ui_panel",
    "agent_report",
];

/// An event of the lifecycle, with the session it belongs to.
pub struct Watched {
    pub session: String,
    pub workspace: String,
    pub project: String,
    pub event: Event,
}
/// Serializes SQLite schema creation/migration inside this process.
static MIGRATE: Mutex<()> = Mutex::new(());

const SCHEMA_VERSION: i64 = 38;
const MAX_POOLED_DBS: usize = 16;
const MAX_IDLE_PER_DB: usize = 8;
const MAX_MIGRATED_KEYS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DbKey {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

#[cfg(unix)]
fn file_id(meta: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn file_id(_meta: &fs::Metadata) -> (u64, u64) {
    (0, 0)
}

fn db_key(path: &Path) -> Option<DbKey> {
    let meta = fs::metadata(path).ok()?;
    let (dev, ino) = file_id(&meta);
    Some(DbKey {
        path: path.to_path_buf(),
        dev,
        ino,
    })
}

struct DbPool {
    /// Ordered from least-recently-used (front) to most-recently-used (back).
    entries: Vec<(DbKey, Vec<Connection>)>,
}

impl DbPool {
    fn take(&mut self, key: &DbKey) -> (Option<Connection>, Vec<Connection>) {
        let mut evicted = Vec::new();
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == key) {
            let last = self.entries.len() - 1;
            if pos != last {
                let entry = self.entries.remove(pos);
                self.entries.push(entry);
            }
            let conn = self.entries.last_mut().and_then(|(_, conns)| conns.pop());
            return (conn, evicted);
        }
        // Close idle connections left over from a deleted/replaced file at the same path.
        let mut i = 0;
        while i < self.entries.len() {
            if self.entries[i].0.path == key.path {
                evicted.extend(self.entries.remove(i).1);
            } else {
                i += 1;
            }
        }
        (None, evicted)
    }

    fn put(&mut self, key: DbKey, conn: Connection) -> Vec<Connection> {
        let mut evicted = Vec::new();
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key) {
            let last = self.entries.len() - 1;
            if pos != last {
                let entry = self.entries.remove(pos);
                self.entries.push(entry);
            }
            let conns = &mut self.entries.last_mut().unwrap().1;
            if conns.len() < MAX_IDLE_PER_DB {
                conns.push(conn);
            } else {
                evicted.push(conn);
            }
            return evicted;
        }
        let mut i = 0;
        while i < self.entries.len() {
            if self.entries[i].0.path == key.path {
                evicted.extend(self.entries.remove(i).1);
            } else {
                i += 1;
            }
        }
        while self.entries.len() >= MAX_POOLED_DBS {
            evicted.extend(self.entries.remove(0).1);
        }
        self.entries.push((key, vec![conn]));
        evicted
    }
}

static POOL: LazyLock<Mutex<DbPool>> = LazyLock::new(|| {
    Mutex::new(DbPool {
        entries: Vec::new(),
    })
});

static MIGRATED: LazyLock<Mutex<HashSet<DbKey>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn is_migrated(key: &DbKey) -> bool {
    MIGRATED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(key)
}

fn mark_migrated(key: DbKey) {
    let mut migrated = MIGRATED.lock().unwrap_or_else(|e| e.into_inner());
    if migrated.len() >= MAX_MIGRATED_KEYS {
        migrated.clear();
    }
    migrated.insert(key);
}

/// A pooled SQLite connection returned to the process-wide pool on drop.
pub struct PooledConnection {
    key: Option<DbKey>,
    conn: Option<Connection>,
}

impl Deref for PooledConnection {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        self.conn
            .as_ref()
            .expect("pooled connection already dropped")
    }
}

impl DerefMut for PooledConnection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.conn
            .as_mut()
            .expect("pooled connection already dropped")
    }
}

impl Drop for PooledConnection {
    fn drop(&mut self) {
        let Some(conn) = self.conn.take() else {
            return;
        };
        if !conn.is_autocommit()
            && (conn.execute_batch("ROLLBACK").is_err() || !conn.is_autocommit())
        {
            return;
        }
        let Some(key) = self.key.take() else {
            return;
        };
        let evicted = POOL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(key, conn);
        drop(evicted);
    }
}

fn project_key(workspace: &Path) -> Result<String> {
    Ok(praxis_config::config::project_root(workspace)?
        .to_str()
        .ok_or("non UTF-8 workspace")?
        .to_owned())
}

/// Fill `project` for sessions created before the column existed. Git cannot
/// be queried from SQL, so this runs once the rows are visible and then finds
/// nothing.
fn backfill_projects(db: &Connection) -> Result<()> {
    let mut stmt = db.prepare("SELECT id, workspace FROM sessions WHERE project IS NULL")?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (id, workspace) in rows {
        // A workspace git can no longer resolve is its own project.
        let project = project_key(Path::new(&workspace)).unwrap_or(workspace);
        db.execute(
            "UPDATE sessions SET project=?2 WHERE id=?1 AND project IS NULL",
            params![id, project],
        )?;
    }
    Ok(())
}

/// Schema steps in order: the first creates version 3, each later one adds one.
const MIGRATIONS: [&str; 36] = [
    include_str!("../../../migrations/001.sql"),
    include_str!("../../../migrations/002.sql"),
    include_str!("../../../migrations/003.sql"),
    include_str!("../../../migrations/004.sql"),
    include_str!("../../../migrations/005.sql"),
    include_str!("../../../migrations/006.sql"),
    include_str!("../../../migrations/007.sql"),
    include_str!("../../../migrations/008.sql"),
    include_str!("../../../migrations/009.sql"),
    include_str!("../../../migrations/010.sql"),
    include_str!("../../../migrations/011.sql"),
    include_str!("../../../migrations/012.sql"),
    include_str!("../../../migrations/013.sql"),
    include_str!("../../../migrations/014.sql"),
    include_str!("../../../migrations/015.sql"),
    include_str!("../../../migrations/016.sql"),
    include_str!("../../../migrations/017.sql"),
    include_str!("../../../migrations/018.sql"),
    include_str!("../../../migrations/019.sql"),
    include_str!("../../../migrations/020.sql"),
    include_str!("../../../migrations/021.sql"),
    include_str!("../../../migrations/022.sql"),
    include_str!("../../../migrations/023.sql"),
    include_str!("../../../migrations/024.sql"),
    include_str!("../../../migrations/025.sql"),
    include_str!("../../../migrations/026.sql"),
    include_str!("../../../migrations/027.sql"),
    include_str!("../../../migrations/028.sql"),
    include_str!("../../../migrations/029.sql"),
    include_str!("../../../migrations/030.sql"),
    include_str!("../../../migrations/031.sql"),
    include_str!("../../../migrations/032.sql"),
    include_str!("../../../migrations/033.sql"),
    include_str!("../../../migrations/034.sql"),
    include_str!("../../../migrations/035.sql"),
    include_str!("../../../migrations/036.sql"),
];

fn open_configured(db_path: &Path) -> Result<Connection> {
    let db = Connection::open(db_path).map_err(|err| {
        tracing::error!(
            path = %db_path.display(),
            error = %err,
            "failed to open sqlite history database"
        );
        err
    })?;
    if let Err(err) = db.busy_timeout(std::time::Duration::from_secs(5)) {
        tracing::warn!(
            path = %db_path.display(),
            error = %err,
            "failed to set sqlite busy_timeout"
        );
        return Err(err.into());
    }
    if let Err(err) = db.execute_batch(
        "PRAGMA synchronous = NORMAL;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -16000;
         PRAGMA mmap_size = 268435456;",
    ) {
        tracing::warn!(
            path = %db_path.display(),
            error = %err,
            "failed to apply sqlite connection pragmas"
        );
        return Err(err.into());
    }
    Ok(db)
}

fn ensure_notifies_holder_turn_column(db: &Connection) -> Result<()> {
    let has_column = db
        .prepare("PRAGMA table_info(notifies)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .any(|name| name == "holder_turn");
    if !has_column {
        let _guard = MIGRATE.lock().unwrap_or_else(|e| e.into_inner());
        let recheck = db
            .prepare("PRAGMA table_info(notifies)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .iter()
            .any(|name| name == "holder_turn");
        if !recheck {
            db.execute_batch(
                "ALTER TABLE notifies ADD COLUMN holder_turn TEXT;\
                 CREATE INDEX IF NOT EXISTS notifies_holder_turn ON notifies(holder_turn);",
            )?;
            tracing::info!("migrated notifies table: added holder_turn column");
        }
    }
    Ok(())
}

fn ensure_watches_inject_column(db: &Connection) -> Result<()> {
    let has_inject = db
        .prepare("PRAGMA table_info(watches)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .any(|name| name == "inject");
    if !has_inject {
        let _guard = MIGRATE.lock().unwrap_or_else(|e| e.into_inner());
        let recheck = db
            .prepare("PRAGMA table_info(watches)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .iter()
            .any(|name| name == "inject");
        if !recheck {
            db.execute_batch("ALTER TABLE watches ADD COLUMN inject INTEGER NOT NULL DEFAULT 0;")?;
            tracing::info!("migrated watches table: added inject column");
        }
    }
    Ok(())
}

fn ensure_memory_columns(db: &Connection) -> Result<()> {
    let mut stmt = db.prepare("PRAGMA table_info(memories)")?;
    let cols: HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    if cols.is_empty() {
        return Ok(());
    }
    for (col, ddl) in [
        (
            "file_path",
            "ALTER TABLE memories ADD COLUMN file_path TEXT NOT NULL DEFAULT ''",
        ),
        (
            "file_mtime_ms",
            "ALTER TABLE memories ADD COLUMN file_mtime_ms INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "file_mtime_ns",
            "ALTER TABLE memories ADD COLUMN file_mtime_ns INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "file_size",
            "ALTER TABLE memories ADD COLUMN file_size INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "is_overview",
            "ALTER TABLE memories ADD COLUMN is_overview INTEGER NOT NULL DEFAULT 0",
        ),
    ] {
        if !cols.contains(col) {
            db.execute_batch(ddl)?;
        }
    }
    db.execute_batch("CREATE INDEX IF NOT EXISTS idx_memories_file_path ON memories(file_path)")?;
    Ok(())
}

fn ensure_migrated(db: &mut Connection) -> Result<()> {
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? != SCHEMA_VERSION {
        let _guard = MIGRATE.lock().unwrap_or_else(|e| e.into_inner());
        // WAL cannot be turned on inside a transaction.
        db.execute_batch("PRAGMA journal_mode=WAL")?;
        // Each step commits with the version it reaches, so a failure leaves
        // the previous version intact.
        loop {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let from_version = tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
            let step = match from_version {
                0 => 0,
                v if (3..SCHEMA_VERSION).contains(&v) => v - 2,
                SCHEMA_VERSION => break,
                v => {
                    tracing::error!(
                        version = v,
                        expected = SCHEMA_VERSION,
                        "unsupported history schema version"
                    );
                    return Err(format!("unsupported history schema {v}").into());
                }
            };
            tx.execute_batch(MIGRATIONS[step as usize])?;
            if step == 18 {
                search::backfill_fts(&tx)?;
            } else if step == 33 {
                search::backfill_calls(&tx)?;
            }
            let to_version = tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
            tx.commit()?;
            tracing::info!(
                from_version,
                to_version,
                migration_step = step + 1,
                "migrated history database schema"
            );
        }
    }
    ensure_watches_inject_column(db)?;
    ensure_notifies_holder_turn_column(db)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure_memory_columns(&tx)?;
    tx.commit()?;
    backfill_projects(db)?;
    Ok(())
}

pub fn connect(state: &Path) -> Result<PooledConnection> {
    let raw_path = state.join("history.db");
    let mut key = db_key(&raw_path);
    if let Some(k) = &key {
        let (pooled, evicted) = POOL.lock().unwrap_or_else(|e| e.into_inner()).take(k);
        drop(evicted);
        if let Some(mut db) = pooled {
            if !is_migrated(k) {
                ensure_migrated(&mut db)?;
                mark_migrated(k.clone());
            }
            return Ok(PooledConnection {
                key: Some(k.clone()),
                conn: Some(db),
            });
        }
    }
    let db_path = raw_path.canonicalize().unwrap_or(raw_path);
    if let Some(k) = db_key(&db_path)
        && key.as_ref() != Some(&k)
    {
        let (pooled, evicted) = POOL.lock().unwrap_or_else(|e| e.into_inner()).take(&k);
        drop(evicted);
        if let Some(mut db) = pooled {
            if !is_migrated(&k) {
                ensure_migrated(&mut db)?;
                mark_migrated(k.clone());
            }
            return Ok(PooledConnection {
                key: Some(k),
                conn: Some(db),
            });
        }
        key = Some(k);
    }
    let mut db = open_configured(&db_path)?;
    if key.is_none() {
        let resolved = db_path.canonicalize().unwrap_or_else(|_| db_path.clone());
        key = db_key(&resolved);
    }
    if !key.as_ref().is_some_and(is_migrated) {
        ensure_migrated(&mut db)?;
        if let Some(k) = &key {
            mark_migrated(k.clone());
        }
    }
    Ok(PooledConnection {
        key,
        conn: Some(db),
    })
}

/// The time an event is written: RFC 3339 local time to the millisecond.
fn now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false)
}

/// A new random id: a lowercase hyphenated UUID.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Wait only for another window binding the same external conversation.
pub fn external_resume_lock(state: &Path, source: &str, id: &str) -> Result<SessionLock> {
    let dir = state.join("locks");
    fs::create_dir_all(&dir)?;
    let key = sha256_hex(id.as_bytes());
    let file = File::create(dir.join(format!("resume-{source}-{key}.lock")))?;
    file.lock()?;
    Ok(SessionLock(file))
}

/// One writer per session: the lock file stays open for the lifetime of the
/// handle, so a second process fails instead of interleaving events.
fn try_lock(state: &Path, session: &str) -> Result<Option<SessionLock>> {
    let dir = state.join("locks");
    fs::create_dir_all(&dir)?;
    let file = File::create(dir.join(format!("{session}.lock")))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(SessionLock(file))),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// The write lock of a session. It is released before the descriptor closes:
/// a child this process forks gets a copy of the descriptor and keeps it until
/// it execs, so a lock released only by closing would go on refusing the
/// session after its writer is gone.
pub struct SessionLock(File);

impl Drop for SessionLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub fn lock(state: &Path, session: &str) -> Result<SessionLock> {
    try_lock(state, session)?
        .ok_or_else(|| format!("session {session} is already open in another process").into())
}

pub fn query_events(
    db: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Event>> {
    let mut stmt = db.prepare(sql)?;
    let rows = stmt
        .query_map(params, |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(cursor, seq, turn, kind, payload, at)| {
            Ok(Event {
                cursor,
                seq,
                at,
                turn,
                kind,
                payload: serde_json::from_str(&payload)?,
            })
        })
        .collect()
}

pub fn query(db: &Connection, session: &str, after: i64, limit: i64) -> Result<Vec<Event>> {
    query_events(
        db,
        "SELECT rowid,seq,turn_id,kind,payload,at FROM events WHERE session_id=?1 AND seq>?2 ORDER BY seq LIMIT ?3",
        params![session, after, limit],
    )
}

/// The workspace of the session of that id, if this state directory holds it.
pub fn workspace(state: &Path, session: &str) -> Result<Option<String>> {
    session_column(state, session, "workspace")
}

/// A workspace Bot and its descendants are bound to the same exact directory.
pub fn bot_workspace(state: &Path, caller: &str) -> Result<Option<String>> {
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "WITH RECURSIVE ancestors(id,parent_session,workspace,workspace_bot) AS (
                SELECT id,parent_session,workspace,workspace_bot FROM sessions WHERE id=?1
                UNION
                SELECT s.id,s.parent_session,s.workspace,s.workspace_bot FROM sessions s JOIN ancestors a ON s.id=a.parent_session
            ) SELECT workspace FROM ancestors WHERE workspace_bot LIMIT 1",
            [caller],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn check_bot_target(state: &Path, caller: &str, target: &str) -> Result<()> {
    if let Some(ws) = bot_workspace(state, caller)? {
        require_workspace(Path::new(&ws), state, target)?;
    }
    Ok(())
}

/// Project roots already registered through a session, including archived ones.
pub fn project_roots(state: &Path) -> Result<Vec<PathBuf>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(state)?;
    let mut stmt =
        db.prepare_cached("SELECT DISTINCT project FROM sessions WHERE project IS NOT NULL")?;
    Ok(stmt
        .query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))?
        .collect::<rusqlite::Result<_>>()?)
}

/// The project of the session of that id, if this state directory holds it.
pub fn project(state: &Path, session: &str) -> Result<Option<String>> {
    session_column(state, session, "project")
}

/// The current mode of a session read through a connection of its own.
pub fn session_mode(state: &Path, session: &str) -> Result<Mode> {
    let db = connect(&state.canonicalize()?)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT json_extract(payload,'$.mode') FROM events
             WHERE session_id=?1 AND kind='mode_changed' ORDER BY seq DESC LIMIT 1",
            [session],
            |row| row.get(0),
        )
        .optional()?;
    match raw {
        Some(raw) => Mode::parse(&raw),
        None => Ok(Mode::Build),
    }
}

/// The current session permissions override, if any, through a connection of its own.
pub fn session_permissions(state: &Path, session: &str) -> Result<Option<Permissions>> {
    let db = connect(&state.canonicalize()?)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT payload FROM events
             WHERE session_id=?1 AND kind='sandbox_changed' ORDER BY seq DESC LIMIT 1",
            [session],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw.map(|raw| serde_json::from_str(&raw)).transpose()?)
}

fn session_column(state: &Path, session: &str, column: &str) -> Result<Option<String>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            &format!("SELECT {column} FROM sessions WHERE id=?1"),
            [session],
            |r| r.get(0),
        )
        .optional()?)
}

pub struct SlotMeta {
    pub workspace: String,
    pub project: String,
    pub parent: Option<String>,
    pub model_fork: bool,
    pub queue_paused: bool,
}

/// Metadata required to populate a daemon `SessionSlot` in a single query.
pub fn slot_meta(state: &Path, session: &str) -> Result<Option<SlotMeta>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "SELECT workspace, project, parent_session,
                    (SELECT json_extract(payload,'$.paused') FROM events
                     WHERE session_id=?1 AND kind='inbox_pause'
                     ORDER BY seq DESC LIMIT 1),
                    EXISTS(SELECT 1 FROM session_forks WHERE child=?1)
             FROM sessions WHERE id=?1",
            [session],
            |row| {
                let workspace: String = row.get(0)?;
                let project: Option<String> = row.get(1)?;
                let parent: Option<String> = row.get(2)?;
                let queue_paused: Option<bool> = row.get(3)?;
                Ok(SlotMeta {
                    project: project.unwrap_or_else(|| workspace.clone()),
                    workspace,
                    parent,
                    queue_paused: queue_paused.unwrap_or(false),
                    model_fork: row.get(4)?,
                })
            },
        )
        .optional()?)
}

/// The lifecycle events of every session above a cursor, in cursor order. A
/// watcher reads what it missed with this.
pub fn lifecycle(state: &Path, after: i64) -> Result<Vec<Watched>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let kinds = LIFECYCLE
        .iter()
        .map(|kind| format!("'{kind}'"))
        .collect::<Vec<_>>()
        .join(",");
    let mut stmt = db.prepare(&format!(
        "SELECT e.session_id, s.workspace, s.project, e.rowid, e.seq, e.turn_id, e.kind, e.payload, e.at
         FROM events e JOIN sessions s ON s.id=e.session_id
         WHERE e.rowid>?1 AND e.kind IN ({kinds})
         ORDER BY e.rowid"
    ))?;
    let rows = stmt
        .query_map([after], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(
            |(session, workspace, project, cursor, seq, turn, kind, payload, at)| {
                Ok(Watched {
                    session,
                    workspace,
                    project,
                    event: Event {
                        cursor,
                        seq,
                        at,
                        turn,
                        kind,
                        payload: serde_json::from_str(&payload)?,
                    },
                })
            },
        )
        .collect()
}

/// Reserve the `client_msg_id` of a request within its scope. `Ok(None)`
/// means the id is this request's; `Ok(Some(frame))` is the answer of the
/// earlier request that came with the same scope and id, which must be
/// repeated instead of running it again.
pub fn claim_message(state: &Path, scope: &str, id: &str) -> Result<Option<Value>> {
    let db = connect(&state.canonicalize()?)?;
    if db.execute(
        "INSERT OR IGNORE INTO client_messages(scope, id) VALUES (?1, ?2)",
        [scope, id],
    )? == 1
    {
        return Ok(None);
    }
    let answer: Option<String> = db.query_row(
        "SELECT response FROM client_messages WHERE scope=?1 AND id=?2",
        [scope, id],
        |r| r.get(0),
    )?;
    match answer {
        None => Err(format!("a request with client_msg_id {id} is still in progress").into()),
        Some(text) => Ok(Some(serde_json::from_str(&text)?)),
    }
}

/// Record the answer of a request that carried a `client_msg_id`.
pub fn answer_message(state: &Path, scope: &str, id: &str, frame: &Value) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "UPDATE client_messages SET response=?3 WHERE scope=?1 AND id=?2",
        params![scope, id, frame.to_string()],
    )?;
    Ok(())
}

/// Give up a reserved `client_msg_id`: its request was not answered.
pub fn release_message(state: &Path, scope: &str, id: &str) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "DELETE FROM client_messages WHERE scope=?1 AND id=?2",
        [scope, id],
    )?;
    Ok(())
}

/// A request that was reserved and never answered belongs to a daemon that is
/// gone. Its id is free again.
pub fn release_unanswered(state: &Path) -> Result<()> {
    if !state.join("history.db").exists() {
        return Ok(());
    }
    let db = connect(&state.canonicalize()?)?;
    db.execute("DELETE FROM client_messages WHERE response IS NULL", [])?;
    Ok(())
}

pub fn insert_event_db(
    tx: &rusqlite::Transaction<'_>,
    session: &str,
    turn: &str,
    kind: &str,
    payload: &Value,
) -> Result<Event> {
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq),0)+1 FROM events WHERE session_id=?1",
        [session],
        |r| r.get(0),
    )?;
    let at = now();
    tx.execute(
        "INSERT INTO events(session_id,seq,turn_id,kind,payload,at) VALUES (?1,?2,?3,?4,?5,?6)",
        params![session, seq, turn, kind, payload.to_string(), at],
    )?;
    // A completion reminder is acknowledged by the same transaction that
    // puts it in the parent's inbox, not by the attempt to deliver it.
    if kind == "inbox_queued"
        && let Some(turn) = payload["reminder_turn"].as_str()
    {
        tx.execute(
            "DELETE FROM notifies WHERE automatic AND holder=?1 AND target=?2 AND turn_id=?3",
            params![session, payload["from"].as_str(), turn],
        )?;
    }
    // A withdrawn steer must not report the outcome of the turn it never joined.
    if kind == "inbox_dismissed" {
        tx.execute(
            "DELETE FROM notifies WHERE target=?1 AND source_seq=?2",
            params![session, payload["source_seq"].as_i64()],
        )?;
    }
    let cursor = tx.last_insert_rowid();
    search::index_event(tx, cursor, kind, turn, payload)?;
    Ok(Event {
        cursor,
        seq,
        at,
        turn: turn.to_owned(),
        kind: kind.to_owned(),
        payload: payload.clone(),
    })
}

fn append_db(
    db: &mut Connection,
    session: &str,
    turn: &str,
    kind: &str,
    payload: &Value,
) -> Result<Event> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // A slow background subtitle must never replace a newer user's task.
    if kind == "session_subtitle"
        && let Some(source) = payload["source_seq"].as_i64()
    {
        let latest: Option<i64>=tx.query_row("SELECT max(seq) FROM events WHERE session_id=?1 AND kind='user_message' AND payload->>'from' IS NULL",[session],|r|r.get(0))?;
        if latest != Some(source) {
            return Err("subtitle superseded".into());
        }
    }
    if kind == "goal_done"
        && let Some(expected) = payload["goal_seq"].as_i64()
    {
        let current: Option<i64> = tx.query_row("SELECT MAX(seq) FROM events WHERE session_id=?1 AND kind IN ('goal_set','goal_cleared','goal_done')", [session], |row| row.get(0))?;
        if current != Some(expected) {
            return Err("goal changed while checking completion".into());
        }
    }
    let event = insert_event_db(&tx, session, turn, kind, payload)?;
    tx.commit()?;
    Ok(event)
}

/// Write an `inbox_dismissed` event and its replacement inbox event in a
/// single SQLite transaction so a crash cannot lose the replaced message.
#[allow(clippy::too_many_arguments)]
pub fn replace_inbox(
    state: &Path,
    session: &str,
    source_seq: i64,
    dismiss_payload: &Value,
    turn: &str,
    kind: &str,
    payload: &Value,
    mut notify: impl FnMut(&Event),
) -> Result<(Event, Event)> {
    let _order = (watched("inbox_dismissed") || watched(kind)).then(|| ORDER.lock().unwrap());
    let mut db = connect(&state.canonicalize()?)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Transfer subscriptions before dismissal removes them. Only a steer joins the current turn.
    if payload["from"].is_string() || (kind == "inbox_queued" && payload.get("order_seq").is_some())
    {
        let target_turn = (kind == "inbox_steered" && payload["paused"] != true).then_some(turn);
        tx.execute(
            "UPDATE notifies SET source_seq=(SELECT MAX(seq)+2 FROM events WHERE session_id=?1), turn_id=?3
             WHERE target=?1 AND source_seq=?2",
            params![session, source_seq, target_turn],
        )?;
    }
    let dismissed = insert_event_db(&tx, session, "inbox", "inbox_dismissed", dismiss_payload)?;
    let inserted = insert_event_db(&tx, session, turn, kind, payload)?;
    tx.commit()?;
    notify(&dismissed);
    notify(&inserted);
    Ok((dismissed, inserted))
}

/// Write an event and hand it to `notify`. A lifecycle event is written under
/// the order of every session's lifecycle events, and `notify` runs before
/// that order moves on.
pub fn publish(
    state: &Path,
    session: &str,
    turn: &str,
    kind: &str,
    payload: &Value,
    notify: impl FnOnce(&Event),
) -> Result<Event> {
    let mut db = connect(&state.canonicalize()?)?;
    publish_on(&mut db, session, turn, kind, payload, notify)
}

pub fn publish_on(
    db: &mut Connection,
    session: &str,
    turn: &str,
    kind: &str,
    payload: &Value,
    notify: impl FnOnce(&Event),
) -> Result<Event> {
    let _order = watched(kind).then(|| ORDER.lock().unwrap());
    let event = append_db(db, session, turn, kind, payload)?;
    notify(&event);
    Ok(event)
}

fn watched(kind: &str) -> bool {
    LIFECYCLE.contains(&kind)
}

pub fn queue_paused(state: &Path, session: &str) -> Result<bool> {
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "SELECT json_extract(payload,'$.paused') FROM events
         WHERE session_id=?1 AND kind='inbox_pause' ORDER BY seq DESC LIMIT 1",
            params![session],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

pub fn pending_inbox_events(
    state: &Path,
    session: &str,
) -> Result<(Vec<Event>, std::collections::HashMap<i64, i64>)> {
    if !state.join("history.db").exists() {
        return Ok((Vec::new(), std::collections::HashMap::new()));
    }
    let db = connect(&state.canonicalize()?)?;
    let events = query_events(
        &db,
        "SELECT rowid,seq,turn_id,kind,payload,at FROM events
         WHERE session_id=?1
           AND kind IN ('inbox_queued','inbox_steered','inbox_redirected')
           AND seq NOT IN (
             SELECT CAST(json_extract(payload,'$.source_seq') AS INTEGER)
             FROM events
             WHERE session_id=?1
               AND kind IN ('user_message','inbox_dismissed')
               AND json_extract(payload,'$.source_seq') IS NOT NULL
           )",
        params![session],
    )?;
    let order: Option<String> = db
        .query_row(
            "SELECT payload FROM events WHERE session_id=?1 AND kind='inbox_order'
         ORDER BY seq DESC LIMIT 1",
            params![session],
            |r| r.get(0),
        )
        .optional()?;
    let ranks: std::collections::HashMap<i64, i64> =
        serde_json::from_str(order.as_deref().unwrap_or("{}"))?;
    Ok((events, ranks))
}

/// Undelivered and undismissed messages in the latest queue order.
pub fn pending_inbox(state: &Path, session: &str) -> Result<Vec<InboxEntry>> {
    let (events, ranks) = pending_inbox_events(state, session)?;
    let mut pending = events
        .into_iter()
        .map(|event| {
            let kind = match event.kind.as_str() {
                "inbox_queued" => {
                    if event.payload["how"].as_str() == Some("inject") {
                        "inject"
                    } else {
                        "queue"
                    }
                }
                "inbox_steered" => "steer",
                "inbox_redirected" => "redirect",
                other => other,
            }
            .to_owned();
            let images =
                serde_json::from_value(event.payload["images"].clone()).unwrap_or_default();
            InboxEntry {
                seq: event.seq,
                sender_managed: event.payload["sender_managed"] == true,
                retained: event.payload["paused"] == true,
                order_seq: ranks
                    .get(&event.seq)
                    .copied()
                    .or_else(|| event.payload["order_seq"].as_i64())
                    .unwrap_or(event.seq),
                kind,
                text: event.payload["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                target_turn: event.payload["target_turn"].as_str().map(str::to_owned),
                from: event.payload["from"].as_str().map(str::to_owned),
                from_name: event.payload["from_name"].as_str().map(str::to_owned),
                can_route: praxis_protocol::values::can_route_agent_message(&event.payload),
                images,
            }
        })
        .collect::<Vec<_>>();
    pending.sort_by_key(|m| (m.order_seq, m.seq));
    Ok(pending)
}

/// The image of the given hash that an event of the session refers to: a
/// delivered message or one still in the inbox.
pub fn session_image(state: &Path, session: &str, sha256: &str) -> Result<Option<Value>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    let image: Option<String> = db
        .query_row(
            "SELECT j.value FROM events e, json_each(e.payload,'$.images') j
             WHERE e.session_id=?1
               AND e.kind IN ('user_message','tool_images','inbox_queued','inbox_steered','inbox_redirected')
               AND json_extract(j.value,'$.sha256')=?2 LIMIT 1",
            params![session, sha256],
            |row| row.get(0),
        )
        .optional()?;
    Ok(image
        .map(|image| serde_json::from_str(&image))
        .transpose()?)
}

/// Events of one session above `after`, read through a connection of its own
/// so that a reader never waits for the writer of the session.
pub fn read(state: &Path, session: &str, after: i64) -> Result<Vec<Event>> {
    read_limit(state, session, after, i64::MAX)
}

pub fn read_limit(state: &Path, session: &str, after: i64, limit: i64) -> Result<Vec<Event>> {
    read_events(state, |db| query(db, session, after, limit))
}

fn read_events(
    state: &Path,
    query: impl FnOnce(&Connection) -> Result<Vec<Event>>,
) -> Result<Vec<Event>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    query(&db)
}

#[allow(clippy::too_many_arguments)]
pub fn peer_events(
    db: &Connection,
    session: &str,
    after: Option<i64>,
    before: Option<i64>,
    limit: i64,
    calls: bool,
    failed: Option<bool>,
    turn: Option<&str>,
) -> Result<Vec<Event>> {
    let order = if after.is_some() { "ASC" } else { "DESC" };
    let mut rows = query_events(
        db,
        &format!(
            "WITH peer AS (
                 SELECT rowid AS cursor,seq,turn_id,kind,payload,at,
                        CASE WHEN json_valid(payload->>'$.output') THEN payload->>'$.output' END AS result
                 FROM events WHERE session_id=?1 AND seq>?2 AND seq<?3
                   AND (NOT ?4 OR kind='execution_finished') AND (?6 IS NULL OR turn_id=?6)
             )
             SELECT cursor,seq,turn_id,kind,payload,at FROM peer
             WHERE ?7 IS NULL OR ?7 = (
                 coalesce(payload->>'$.error',result->>'$.error') IS NOT NULL
                 OR coalesce(payload->>'$.exit_code',result->>'$.exitCode',0) != 0
                 OR coalesce(payload->>'$.timed_out',0) OR coalesce(result->>'$.timedOut',0)
                 OR coalesce(payload->>'$.unknown',0))
             ORDER BY seq {order} LIMIT ?5"
        ),
        params![
            session,
            after.unwrap_or(0),
            before.unwrap_or(i64::MAX),
            calls || failed.is_some(),
            limit.clamp(1, 100),
            turn,
            failed,
        ],
    )?;
    if after.is_none() {
        rows.reverse();
    }
    Ok(rows)
}

pub fn artifact_path(
    db: &Connection,
    state: &Path,
    session: &str,
    id: &str,
) -> Result<Option<PathBuf>> {
    let path: Option<String> = db
        .prepare_cached("SELECT path FROM artifacts WHERE session_id=?1 AND id=?2")?
        .query_row(params![session, id], |r| r.get(0))
        .optional()?;
    Ok(path.map(|p| state.join(p)))
}

pub fn call_artifact(state: &Path, session: &str, seq: i64) -> Result<PathBuf> {
    let db = open_state(state)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT json_extract(payload,'$.output') FROM events
         WHERE session_id=?1 AND seq=?2 AND kind='execution_finished'",
            params![session, seq],
            |r| r.get(0),
        )
        .optional()?
        .ok_or("no such completed call")?;
    let result = raw.and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let preview = "no archived output for this call; only the preview is available";
    let id = result
        .as_ref()
        .and_then(|r| r["outputId"].as_str())
        .ok_or(preview)?;
    artifact_path(&db, state, session, id)?
        .filter(|p| p.is_file())
        .ok_or_else(|| preview.into())
}

pub mod delivery;
pub mod search;
pub mod search_query;
pub mod tasks;
pub use search::search;
pub use search_query::resolve_search;

pub fn read_page(
    state: &Path,
    session: &str,
    before: Option<i64>,
    limit: i64,
    outline: bool,
    timeline: bool,
    turn_id: Option<&str>,
) -> Result<(Vec<Event>, bool)> {
    let mut events = read_events(state, |db| {
        query_events(
            db,
            "SELECT rowid,seq,turn_id,kind,payload,at FROM events
             WHERE session_id=?1 AND seq<?2
               AND (?3 IS NULL OR turn_id=?3)
               AND (NOT ?5 OR (kind='turn_finished' AND turn_id NOT LIKE 'compact-%'))
               AND (kind IN ('turn_finished','turn_failed','turn_cancelled')
                    OR (?3 IS NULL AND kind IN ('user_message','execution_finished'))
                    OR (?3 IS NULL AND ?6 AND kind IN ('turn_started','execution_started','workspace_changed'))
                    OR (?3 IS NULL AND ?6 AND kind='model_usage' AND payload->>'purpose'='turn'
                        AND payload->>'first_token_ms' IS NOT NULL)
                    OR ((?6 OR ?3 IS NOT NULL) AND kind='artifact_added' AND payload->>'generated_image'=1)
                    OR (?3 IS NULL AND ?6 AND kind='model_output' AND instr(payload, '\"artifact_id\"') > 0)
                    OR (?3 IS NULL AND ?6 AND kind IN ('model_output','todo_updated','acp_compaction')
                        AND EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND backend='acp'))
                    OR (?3 IS NOT NULL AND kind='model_output'))
             ORDER BY seq DESC LIMIT ?4",
            params![
                session,
                before.unwrap_or(i64::MAX),
                turn_id,
                limit.saturating_add(1),
                outline,
                timeline
            ],
        )
    })?;
    let has_more = events.len() as i64 > limit;
    if has_more {
        events.pop();
    }
    events.reverse();
    Ok((events, has_more))
}

use praxis_protocol::protocol::HistoryLink;

pub struct EventWindow {
    pub events: Vec<Event>,
    pub links: Vec<HistoryLink>,
    pub before_truncated: bool,
    pub after_truncated: bool,
}

// Only link existing rows. Forked sessions can intentionally omit the source queue.
fn event_links(db: &Connection, session: &str, event: &Event) -> Result<Vec<HistoryLink>> {
    let mut links = Vec::new();
    let mut direct = db.prepare_cached("SELECT kind FROM events WHERE session_id=?1 AND seq=?2")?;
    for key in [
        "source_seq",
        "replaces",
        "goal_seq",
        "from_seq",
        "to_seq",
        "through",
    ] {
        if let Some(seq) = event.payload[key].as_i64()
            && seq > 0
            && seq < event.seq
            && let Some(kind) = direct
                .query_row(params![session, seq], |r| r.get(0))
                .optional()?
        {
            links.push(HistoryLink {
                relation: key.into(),
                seq,
                kind,
            });
        }
    }
    let mut reverse = db.prepare_cached(
        "SELECT seq,kind,CASE
           WHEN kind='context_compact' THEN 'summarized_by'
           WHEN kind='context_fold' THEN 'folded_by'
           WHEN payload->>'replaces'=?2 THEN 'replaced_by'
           ELSE 'referenced_by' END
         FROM events WHERE session_id=?1 AND seq>?2 AND (
           (kind='context_compact' AND ?2 BETWEEN payload->>'from_seq' AND payload->>'to_seq')
           OR (kind='context_fold' AND ?3='execution_finished' AND payload->>'through'>=?2)
           OR (kind IN ('inbox_queued','inbox_redirected','inbox_steered') AND payload->>'replaces'=?2)
           OR (kind IN ('user_message','inbox_dismissed','message_pinned','message_unpinned') AND payload->>'source_seq'=?2)
           OR (kind='goal_done' AND payload->>'goal_seq'=?2))
         ORDER BY seq LIMIT 32")?;
    let link = |r: &rusqlite::Row<'_>| {
        Ok(HistoryLink {
            seq: r.get(0)?,
            kind: r.get(1)?,
            relation: r.get(2)?,
        })
    };
    for row in reverse.query_map(params![session, event.seq, event.kind], link)? {
        links.push(row?);
    }
    if let Some(id) = event.payload["execution_id"]
        .as_str()
        .or_else(|| event.payload["replayed_from"].as_str())
    {
        let mut calls = db.prepare_cached(
            "SELECT seq,kind,CASE WHEN payload->>'replayed_from'=?3 THEN 'replayed_by'
              WHEN ?4 THEN 'replayed_from' ELSE 'execution' END
             FROM events WHERE session_id=?1 AND seq!=?2 AND kind IN ('execution_started','execution_finished')
               AND ((payload->>'execution_id'=?3 AND (?4 OR turn_id=?5)) OR payload->>'replayed_from'=?3)
             ORDER BY seq LIMIT 32")?;
        for row in calls.query_map(
            params![
                session,
                event.seq,
                id,
                event.payload["replayed_from"].is_string(),
                event.turn
            ],
            link,
        )? {
            links.push(row?);
        }
    }
    Ok(links)
}

/// Read a read-only window of committed events centered around `center_seq`.
/// Counting actual rows before/after handles sequence gaps and reports exact
/// truncation flags without touching `read_through` or peer acknowledgements.
pub fn read_around(
    state: &Path,
    session_id: &str,
    center_seq: i64,
    before: i64,
    after: i64,
) -> Result<EventWindow> {
    if center_seq < 1 {
        return Err("seq must be at least 1".into());
    }
    if !(0..=100).contains(&before) {
        return Err("before must be between 0 and 100".into());
    }
    if !(0..=100).contains(&after) {
        return Err("after must be between 0 and 100".into());
    }
    if !state.join("history.db").exists() {
        return Ok(EventWindow {
            events: vec![],
            links: vec![],
            before_truncated: false,
            after_truncated: false,
        });
    }
    let db = connect(&state.canonicalize()?)?;
    let mut prev = query_events(
        &db,
        "SELECT rowid,seq,turn_id,kind,payload,at FROM events
         WHERE session_id=?1 AND seq<?2 ORDER BY seq DESC LIMIT ?3",
        params![session_id, center_seq, before + 1],
    )?;
    let before_truncated = prev.len() as i64 > before;
    if before_truncated {
        prev.pop();
    }
    prev.reverse();

    let center = query_events(
        &db,
        "SELECT rowid,seq,turn_id,kind,payload,at FROM events
         WHERE session_id=?1 AND seq=?2",
        params![session_id, center_seq],
    )?;

    let mut next = query_events(
        &db,
        "SELECT rowid,seq,turn_id,kind,payload,at FROM events
         WHERE session_id=?1 AND seq>?2 ORDER BY seq ASC LIMIT ?3",
        params![session_id, center_seq, after + 1],
    )?;
    let after_truncated = next.len() as i64 > after;
    if after_truncated {
        next.pop();
    }

    let links = match center.first() {
        Some(event) => event_links(&db, session_id, event)?,
        None => Vec::new(),
    };
    prev.extend(center);
    prev.extend(next);
    Ok(EventWindow {
        events: prev,
        links,
        before_truncated,
        after_truncated,
    })
}

pub fn require_workspace(workspace: &Path, state: &Path, id: &str) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    check_workspace(&db, &workspace.canonicalize()?, id)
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

/// A session as the session list shows it.
pub struct Summary {
    pub id: String,
    pub workspace: String,
    pub project: String,
    pub last_seq: i64,
    pub pending: usize,
    pub parent: Option<String>,
    pub name: Option<String>,
    pub group: Option<String>,
    pub unattended: u32,
    pub backend: Option<String>,
    pub backend_profile: Option<String>,
    pub archived_at: Option<i64>,
}

fn pending_inbox_count_on(db: &Connection, session: &str, include_retained: bool) -> Result<usize> {
    let count: i64 = db
        .prepare_cached(
            "SELECT COUNT(*) FROM events
             WHERE session_id=?1
               AND kind IN ('inbox_queued','inbox_steered','inbox_redirected')
               AND (payload->>'paused' IS NOT 1 OR (?2 AND NOT EXISTS (
                   SELECT 1 FROM sessions child
                   WHERE child.id=events.payload->>'from' AND child.parent_session=?1
                     AND events.kind='inbox_queued' AND events.payload->>'question_id' IS NULL
               )))
               AND seq NOT IN (
                 SELECT CAST(json_extract(payload,'$.source_seq') AS INTEGER)
                 FROM events
                 WHERE session_id=?1
                   AND kind IN ('user_message','inbox_dismissed')
                   AND json_extract(payload,'$.source_seq') IS NOT NULL
               )",
        )?
        .query_row(params![session, include_retained], |r| r.get(0))?;
    Ok(usize::try_from(count).unwrap_or_default())
}

/// Summary row together with the per-session list fields fetched on one connection.
pub struct ListSummary {
    pub manual_name: bool,
    pub workspace_bot: bool,
    pub bot_instructions: Option<String>,
    pub summary: Summary,
    pub brief: Brief,
    pub depth: u32,
    pub limited: bool,
}

type RawSummaryRow = (
    String,
    String,
    String,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    String,
    Option<String>,
    Option<i64>,
    Option<String>,
    bool,
    bool,
);

fn summary_rows(
    db: &Connection,
    project: Option<&str>,
    children: bool,
    include_archived: bool,
) -> Result<Vec<RawSummaryRow>> {
    let mut stmt = db.prepare(
        "SELECT id, workspace, project, COALESCE((SELECT MAX(seq) FROM events WHERE session_id=sessions.id),0),
                parent_session, name, group_name, unattended_wakes, backend, backend_profile, archived_at, bot_instructions, workspace_bot, coalesce(manual_name, name IS NOT NULL)
         FROM sessions WHERE (?2 OR parent_session IS NULL) AND (?1 IS NULL OR project=?1) AND (?3 OR archived_at IS NULL)
         ORDER BY COALESCE((SELECT MAX(rowid) FROM events WHERE session_id=sessions.id),0), rowid",
    )?;
    let rows = stmt
        .query_map(params![project, children, include_archived], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, Option<i64>>(10)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, bool>(12)?,
                r.get::<_, bool>(13)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Sessions of one project, or of all of them, least recently active first.
/// A directory is resolved to its project. `children` includes sessions that
/// have an owner. Reads through a connection of its own.
pub fn summaries(workspace: Option<&Path>, state: &Path, children: bool) -> Result<Vec<Summary>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let state = state.canonicalize()?;
    let project = match workspace {
        Some(path) => Some(project_key(&path.canonicalize()?)?),
        None => None,
    };
    let db = connect(&state)?;
    let rows = summary_rows(&db, project.as_deref(), children, false)?;
    rows.into_iter()
        .filter(|row| row.11.is_none())
        .map(
            |(
                id,
                workspace,
                project,
                last_seq,
                parent,
                name,
                group,
                unattended,
                backend,
                backend_profile,
                archived_at,
                ..
            )| {
                let pending = pending_inbox_count_on(&db, &id, false)?;
                Ok(Summary {
                    id,
                    workspace,
                    project,
                    last_seq,
                    pending,
                    parent,
                    name,
                    group,
                    unattended: unattended.max(0) as u32,
                    backend: (backend != "native").then_some(backend),
                    backend_profile,
                    archived_at,
                })
            },
        )
        .collect()
}

/// Fetch `sessions/list` summaries, briefs, depths, and unattended limits on a single connection.
pub fn list_summaries(
    workspace: Option<&Path>,
    state: &Path,
    children: bool,
    max_unattended_wakes: Option<u32>,
    admitted: Option<&[String]>,
    include_archived: bool,
) -> Result<Vec<ListSummary>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let state = state.canonicalize()?;
    let project = match workspace {
        Some(path) => Some(project_key(&path.canonicalize()?)?),
        None => None,
    };
    let db = connect(&state)?;
    let rows = summary_rows(&db, project.as_deref(), children, include_archived)?;
    let mut out = Vec::with_capacity(rows.len());
    for (
        id,
        workspace,
        project,
        last_seq,
        parent,
        name,
        group,
        unattended,
        backend,
        backend_profile,
        archived_at,
        bot_instructions,
        workspace_bot,
        manual_name,
    ) in rows
    {
        if let Some(allowed) = admitted
            && !allowed.iter().any(|p| p == &project)
        {
            continue;
        }
        let unattended = unattended.max(0) as u32;
        let pending = pending_inbox_count_on(&db, &id, false)?;
        let brief = brief_on(&db, &id, include_archived)?;
        let depth = turn_depth_on(&db, &id)?;
        let limited = max_unattended_wakes.is_some_and(|limit| unattended >= limit)
            && unattended_blocked_on(&db, &id)?;
        out.push(ListSummary {
            manual_name,
            workspace_bot,
            bot_instructions,
            summary: Summary {
                id,
                workspace,
                project,
                last_seq,
                pending,
                parent,
                name,
                group,
                unattended,
                backend: (backend != "native").then_some(backend),
                backend_profile,
                archived_at,
            },
            brief,
            depth,
            limited,
        });
    }
    Ok(out)
}

pub fn set_session_backend(
    state: &Path,
    session_id: &str,
    backend: &str,
    profile: Option<&str>,
) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "UPDATE sessions SET backend=?2, backend_profile=?3 WHERE id=?1",
        params![session_id, backend, profile],
    )?;
    Ok(())
}

pub fn session_backend(
    state: &Path,
    session_id: &str,
) -> Result<(String, Option<String>, Option<String>)> {
    if !state.join("history.db").exists() {
        return Ok(("native".into(), None, None));
    }
    let db = connect(&state.canonicalize()?)?;
    let row: Option<(String, Option<String>, Option<String>)> = db
        .query_row(
            "SELECT backend, backend_profile, acp_session_id FROM sessions WHERE id=?1",
            [session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(row.unwrap_or_else(|| ("native".into(), None, None)))
}

pub fn set_acp_session_id(state: &Path, session_id: &str, acp_session_id: &str) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "UPDATE sessions SET acp_session_id=?2 WHERE id=?1",
        params![session_id, acp_session_id],
    )?;
    Ok(())
}

/// The owner and name of a session, when the session exists.
pub fn identity(state: &Path, session: &str) -> Result<Option<(Option<String>, Option<String>)>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "SELECT parent_session, name FROM sessions WHERE id=?1",
            [session],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

/// Whether `parent` created `child` through a model fork. Forks stay top-level
/// sessions in the list, but `agent.*` calls may control them like children.
pub fn is_fork_of(state: &Path, parent: &str, child: &str) -> Result<bool> {
    if !state.join("history.db").exists() {
        return Ok(false);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_forks WHERE parent=?1 AND child=?2)",
        params![parent, child],
        |row| row.get(0),
    )?)
}

/// Sessions owned by `parent`, in creation order.
pub fn children_of(state: &Path, parent: &str) -> Result<Vec<(String, Option<String>)>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(
        "SELECT id, name FROM sessions
         WHERE parent_session=?1 OR id IN (SELECT child FROM session_forks WHERE parent=?1)
         ORDER BY rowid",
    )?;
    let rows = stmt
        .query_map([parent], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn latest_turn(state: &Path, session: &str) -> Result<Option<String>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "SELECT turn_id FROM events WHERE session_id=?1 AND kind='turn_started' ORDER BY seq DESC LIMIT 1",
            [session],
            |row| row.get(0),
        )
        .optional()?)
}

/// Branch and the commit it started from, when this session has a worktree.
pub fn worktree_tip(state: &Path, session: &str) -> Result<Option<(String, String)>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "SELECT worktree_branch, worktree_base FROM sessions WHERE id=?1",
            [session],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                ))
            },
        )
        .optional()?
        .and_then(|(branch, base)| Some((branch?, base?))))
}

pub struct WorktreeRecord {
    pub workspace: String,
    pub parent: Option<String>,
    pub branch: Option<String>,
}

/// Workspace, owner, and worktree branch of a session.
pub fn worktree_record(state: &Path, session: &str) -> Result<Option<WorktreeRecord>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "SELECT workspace, parent_session, worktree_branch FROM sessions WHERE id=?1",
            [session],
            |row| {
                Ok(WorktreeRecord {
                    workspace: row.get(0)?,
                    parent: row.get(1)?,
                    branch: row.get(2)?,
                })
            },
        )
        .optional()?)
}

/// The worktree directory was removed and the session now points at its parent.
pub fn worktree_removed(state: &Path, session: &str) -> Result<bool> {
    if !state.join("history.db").exists() {
        return Ok(false);
    }
    let db = connect(&state.canonicalize()?)?;
    let marked: Option<i64> = db
        .query_row(
            "SELECT COALESCE(worktree_branch IS NULL AND worktree_base = 'removed', 0)
             FROM sessions WHERE id=?1",
            [session],
            |row| row.get(0),
        )
        .optional()?;
    Ok(marked == Some(1))
}

/// Point the session at `workspace` after its worktree directory is removed.
/// The git branch stays.
/// Move every session in a removed worktree, the owner and its forks, back to
/// `workspace` as read-only history.
pub fn clear_worktree(state: &Path, worktree: &str, workspace: &str) -> Result<()> {
    let db = open_state(state)?;
    db.execute(
        "UPDATE sessions SET workspace=?2, worktree_branch=NULL, worktree_base='removed'
         WHERE workspace=?1",
        params![worktree, workspace],
    )?;
    Ok(())
}

/// Whether another session still points at `workspace`.
pub fn workspace_has_other_session(state: &Path, workspace: &str, session: &str) -> Result<bool> {
    if !state.join("history.db").exists() {
        return Ok(false);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE workspace=?1 AND id!=?2)",
        params![workspace, session],
        |row| row.get(0),
    )?)
}

/// Whether some session already carries this name.
pub fn name_taken(state: &Path, name: &str) -> Result<bool> {
    if !state.join("history.db").exists() {
        return Ok(false);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE name=?1)",
        [name],
        |row| row.get(0),
    )?)
}

pub fn open_state(state: &Path) -> Result<PooledConnection> {
    if !state.join("history.db").exists() {
        return Err("unknown session".into());
    }
    connect(&state.canonicalize()?)
}

pub struct GroupMember {
    pub workspace: String,
    pub id: String,
    pub name: Option<String>,
}

pub struct GroupInfo {
    pub name: String,
    pub creator: String,
    pub members: i64,
}

/// Create the group when the name is new. An existing creator is left as it is.
pub fn ensure_group(state: &Path, name: &str, creator: &str) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "INSERT INTO groups(name, creator) VALUES (?1, ?2) ON CONFLICT(name) DO NOTHING",
        params![name, creator],
    )?;
    Ok(())
}

pub fn group_creator(state: &Path, name: &str) -> Result<Option<String>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row("SELECT creator FROM groups WHERE name=?1", [name], |row| {
            row.get(0)
        })
        .optional()?)
}

pub fn session_group(state: &Path, session: &str) -> Result<Option<String>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "SELECT group_name FROM sessions WHERE id=?1",
            [session],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

/// A session belongs to at most one group. The previous membership is replaced.
pub fn set_group(state: &Path, session: &str, name: &str) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    let updated = db.execute(
        "UPDATE sessions SET group_name=?2 WHERE id=?1",
        params![session, name],
    )?;
    if updated == 0 {
        return Err(format!("unknown session {session}").into());
    }
    Ok(())
}

pub fn group_members(state: &Path, name: &str) -> Result<Vec<GroupMember>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt =
        db.prepare("SELECT id, name, workspace FROM sessions WHERE group_name=?1 ORDER BY rowid")?;
    let rows = stmt
        .query_map([name], |row| {
            Ok(GroupMember {
                workspace: row.get(2)?,
                id: row.get(0)?,
                name: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn list_groups(state: &Path) -> Result<Vec<GroupInfo>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(
        "SELECT g.name, COALESCE(g.creator, ''),
                (SELECT COUNT(*) FROM sessions s WHERE s.group_name=g.name)
         FROM groups g ORDER BY g.name",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(GroupInfo {
                name: row.get(0)?,
                creator: row.get(1)?,
                members: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub struct QuestionRoute {
    pub asker: String,
    pub asker_depth: u32,
    pub target: String,
}

pub struct ResolvedQuestion {
    pub asker: String,
    pub asker_depth: u32,
    pub target: String,
    pub waiting: bool,
}

pub enum WaitStop {
    TimedOut,
    Answer(String),
}

/// Record a question the asker is waiting on. `waiting` stays 1 until the ask times out.
pub fn insert_question(
    state: &Path,
    id: &str,
    asker: &str,
    asker_depth: u32,
    target: &str,
    text: &str,
) -> Result<()> {
    let db = open_state(state)?;
    db.execute(
        "INSERT INTO questions(id, asker, asker_depth, target, text, resolved, waiting)
         VALUES (?1,?2,?3,?4,?5,0,1)",
        params![id, asker, asker_depth, target, text],
    )?;
    Ok(())
}

pub fn delete_question(state: &Path, id: &str) -> Result<()> {
    let db = open_state(state)?;
    db.execute("DELETE FROM questions WHERE id=?1", [id])?;
    Ok(())
}

/// The session the question was sent to, when the row exists.
pub fn question_target(state: &Path, id: &str) -> Result<Option<String>> {
    let db = open_state(state)?;
    Ok(db
        .query_row("SELECT target FROM questions WHERE id=?1", [id], |row| {
            row.get(0)
        })
        .optional()?)
}

pub fn question_route(state: &Path, id: &str) -> Result<Option<QuestionRoute>> {
    let db = open_state(state)?;
    Ok(db
        .query_row(
            "SELECT asker, asker_depth, target FROM questions WHERE id=?1",
            [id],
            |row| {
                Ok(QuestionRoute {
                    asker: row.get(0)?,
                    asker_depth: row.get::<_, i64>(1)? as u32,
                    target: row.get(2)?,
                })
            },
        )
        .optional()?)
}

/// Attach a question to the turn that is showing it to the model.
pub fn bind_question(state: &Path, id: &str, turn: &str) -> Result<()> {
    let db = open_state(state)?;
    db.execute(
        "UPDATE questions SET turn_id=?2 WHERE id=?1",
        params![id, turn],
    )?;
    Ok(())
}

/// First answer wins. `None` means the question was already resolved or missing.
pub fn resolve_question(state: &Path, id: &str, answer: &str) -> Result<Option<ResolvedQuestion>> {
    let db = open_state(state)?;
    let changed = db.execute(
        "UPDATE questions SET answer=?2, resolved=1 WHERE id=?1 AND resolved=0",
        params![id, answer],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    Ok(Some(db.query_row(
        "SELECT asker, asker_depth, target, waiting FROM questions WHERE id=?1",
        [id],
        |row| {
            Ok(ResolvedQuestion {
                asker: row.get(0)?,
                asker_depth: row.get::<_, i64>(1)? as u32,
                target: row.get(2)?,
                waiting: row.get::<_, i64>(3)? != 0,
            })
        },
    )?))
}

/// Questions this turn received and nobody has answered.
pub fn unresolved_questions(state: &Path, target: &str, turn: &str) -> Result<Vec<String>> {
    let db = open_state(state)?;
    let mut stmt =
        db.prepare("SELECT id FROM questions WHERE target=?1 AND turn_id=?2 AND resolved=0")?;
    let rows = stmt.query_map(params![target, turn], |row| row.get(0))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

/// The answer, once the question is resolved.
pub fn question_answer(state: &Path, id: &str) -> Result<Option<String>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    let row: Option<(i64, Option<String>)> = db
        .query_row(
            "SELECT resolved, answer FROM questions WHERE id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        Some((resolved, answer)) if resolved != 0 => Some(answer.unwrap_or_default()),
        _ => None,
    })
}

/// The asker stopped waiting. A concurrent reply wins and its text is returned.
pub fn stop_waiting(state: &Path, id: &str) -> Result<WaitStop> {
    let db = open_state(state)?;
    let changed = db.execute(
        "UPDATE questions SET waiting=0 WHERE id=?1 AND resolved=0 AND waiting=1",
        [id],
    )?;
    if changed == 1 {
        return Ok(WaitStop::TimedOut);
    }
    Ok(match question_answer(state, id)? {
        Some(text) => WaitStop::Answer(text),
        None => WaitStop::TimedOut,
    })
}

/// `question_id` stored on the inbox event that started a turn, when it is a question.
pub fn event_question(state: &Path, session: &str, seq: i64) -> Result<Option<String>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    let payload: Option<String> = db
        .query_row(
            "SELECT payload FROM events WHERE session_id=?1 AND seq=?2",
            params![session, seq],
            |row| row.get(0),
        )
        .optional()?;
    let Some(payload) = payload else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
    Ok(value["question_id"].as_str().map(str::to_owned))
}

/// Full id, then name, then a unique id prefix of at least six characters.
pub fn resolve_session(state: &Path, reference: &str) -> Result<String> {
    if !state.join("history.db").exists() {
        return Err(format!("unknown session {reference}").into());
    }
    let db = open_state(state)?;
    let exact: Option<String> = db
        .query_row("SELECT id FROM sessions WHERE id=?1", [reference], |row| {
            row.get(0)
        })
        .optional()?;
    if let Some(id) = exact {
        return Ok(id);
    }
    let named: Option<String> = db
        .query_row(
            "SELECT id FROM sessions WHERE name=?1",
            [reference],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = named {
        return Ok(id);
    }
    if reference.chars().count() < 6 {
        return Err(format!("unknown session {reference}").into());
    }
    let pattern = format!(
        "{}%",
        reference
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let mut stmt = db.prepare("SELECT id FROM sessions WHERE id LIKE ?1 ESCAPE '\\'")?;
    let ids: Vec<String> = stmt
        .query_map([pattern], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    match ids.as_slice() {
        [id] => Ok(id.clone()),
        [] => Err(format!("unknown session {reference}").into()),
        _ => Err(format!("ambiguous session {reference}").into()),
    }
}

/// Set a session's name without taking its writer lock.
pub fn rename_session(state: &Path, id: &str, name: &str) -> Result<()> {
    if name.is_empty() {
        return Err("name cannot be empty".into());
    }
    let db = open_state(state)?;
    match db.execute("UPDATE sessions SET name=?2, manual_name=1 WHERE id=?1", params![id, name]) {
        Ok(0) => Err(format!("unknown session {id}").into()),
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

/// Archive or unarchive a session without taking its writer lock.
pub fn set_session_archived(state: &Path, id: &str, archived: bool) -> Result<Option<i64>> {
    let db = open_state(state)?;
    if archived {
        let current: Option<Option<i64>> = db
            .query_row(
                "SELECT archived_at FROM sessions WHERE id=?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        match current {
            None => Err(format!("unknown session {id}").into()),
            Some(Some(ts)) => Ok(Some(ts)),
            Some(None) => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs() as i64;
                db.execute(
                    "UPDATE sessions SET archived_at=?2 WHERE id=?1",
                    params![id, now],
                )?;
                Ok(Some(now))
            }
        }
    } else {
        match db.execute(
            "UPDATE sessions SET archived_at=NULL WHERE id=?1",
            params![id],
        )? {
            0 => Err(format!("unknown session {id}").into()),
            _ => Ok(None),
        }
    }
}

/// One session row used when listing every session.
pub struct SessionRow {
    pub fork_parent: Option<String>,
    pub workspace: String,
    pub project: String,
    pub is_bot: bool,
    pub workspace_bot: bool,
    pub archived: bool,
    pub id: String,
    pub name: Option<String>,
    pub parent: Option<String>,
}

/// Every session, in creation order.
/// Sessions and their coarse status for `session/peers` on one connection, without computing usage.
pub fn peer_statuses(
    state: &Path,
    running: &HashSet<String>,
    workspace: Option<&str>,
) -> Result<Vec<(SessionRow, &'static str)>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(
        "SELECT id, name, parent_session, workspace, project, bot_instructions IS NOT NULL,
        archived_at IS NOT NULL, workspace_bot,
        (SELECT parent FROM session_forks WHERE child=sessions.id)
        FROM sessions WHERE ?1 IS NULL OR workspace=?1 ORDER BY rowid",
    )?;
    let rows = stmt
        .query_map([workspace], |row| {
            Ok(SessionRow {
                fork_parent: row.get(8)?,
                workspace_bot: row.get(7)?,
                workspace: row.get(3)?,
                project: row.get(4)?,
                is_bot: row.get(5)?,
                archived: row.get(6)?,
                id: row.get(0)?,
                name: row.get(1)?,
                parent: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let status = if running.contains(&row.id) {
            "running"
        } else {
            let kind: Option<String> = db
                .prepare_cached(
                    "SELECT kind FROM events
                     WHERE session_id=?1 AND kind IN ('turn_finished','turn_failed','turn_cancelled')
                     ORDER BY seq DESC LIMIT 1",
                )?
                .query_row([&row.id], |r| r.get(0))
                .optional()?;
            match kind.as_deref() {
                Some("turn_failed") => "failed",
                Some("turn_cancelled") => "cancelled",
                _ => "idle",
            }
        };
        out.push((row, status));
    }
    Ok(out)
}

fn turn_depth_on(db: &Connection, session: &str) -> Result<u32> {
    let depth: Option<Option<i64>> = db
        .prepare_cached(
            "SELECT json_extract(payload,'$.depth') FROM events
             WHERE session_id=?1 AND kind='turn_started' ORDER BY seq DESC LIMIT 1",
        )?
        .query_row([session], |row| row.get(0))
        .optional()?;
    Ok(depth.flatten().unwrap_or(0).max(0) as u32)
}

fn unattended_blocked_on(db: &Connection, session: &str) -> Result<bool> {
    let (limit, started): (Option<i64>, Option<i64>) = db
        .prepare_cached(
            "SELECT
                (SELECT MAX(seq) FROM events WHERE session_id=?1 AND kind='unattended_limit'),
                (SELECT MAX(seq) FROM events WHERE session_id=?1 AND kind='turn_started')",
        )?
        .query_row([session], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(limit.is_some_and(|limit| started.is_none_or(|started| limit > started)))
}

/// Depth recorded on the latest `turn_started`. A session with none is 0.
pub fn turn_depth(state: &Path, session: &str) -> Result<u32> {
    if !state.join("history.db").exists() {
        return Ok(0);
    }
    let db = connect(&state.canonicalize()?)?;
    turn_depth_on(&db, session)
}

pub struct NewWatch<'a> {
    pub holder: &'a str,
    pub target: &'a str,
    pub on: &'a [String],
    pub wake: bool,
    pub once: bool,
    pub setter_depth: u32,
    pub source_id: Option<&'a str>,
    pub prompt: Option<&'a str>,
    pub scoped: bool,
}

/// Create a watch (or replace the legacy `(holder, target)` watch when `scoped` is false).
pub fn replace_watch_with_inject(
    state: &Path,
    watch: NewWatch<'_>,
    inject: bool,
) -> Result<String> {
    let mut db = open_state(state)?;
    let id = new_id();
    let kinds = serde_json::to_string(watch.on)?;
    let now = praxis_schedule::now_millis();
    let tx = db.transaction()?;
    let last_cursor: i64 =
        tx.query_row("SELECT COALESCE(MAX(rowid), 0) FROM events", [], |row| {
            row.get(0)
        })?;
    if !watch.scoped {
        tx.execute(
            "DELETE FROM watches WHERE holder=?1 AND target=?2 AND scoped=0",
            params![watch.holder, watch.target],
        )?;
    }
    tx.execute(
        "INSERT INTO watches(id, holder, target, on_kinds, wake, once, setter_depth, source_id, prompt, last_cursor, created_at, scoped, inject)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        params![
            id,
            watch.holder,
            watch.target,
            kinds,
            i64::from(watch.wake),
            i64::from(watch.once),
            watch.setter_depth,
            watch.source_id,
            watch.prompt,
            last_cursor,
            now,
            i64::from(watch.scoped),
            i64::from(inject),
        ],
    )?;
    tx.commit()?;
    Ok(id)
}

/// Delete the legacy watch this holder has on target (or all watches on target). Missing is success.
pub fn clear_watch(state: &Path, holder: &str, target: &str) -> Result<()> {
    let db = open_state(state)?;
    db.execute(
        "DELETE FROM watches WHERE holder=?1 AND target=?2 AND scoped=0",
        params![holder, target],
    )?;
    Ok(())
}

/// Delete one watch of this holder.
pub fn delete_watch(state: &Path, holder: &str, watch: &str) -> Result<()> {
    let db = open_state(state)?;
    let removed = db.execute(
        "DELETE FROM watches WHERE id=?1 AND holder=?2",
        params![watch, holder],
    )?;
    if removed == 0 {
        return Err(format!("unknown watch {watch}").into());
    }
    Ok(())
}

/// One watch a session set on another.
pub struct WatchRow {
    pub id: String,
    pub target: String,
    pub on_kinds: String,
    pub wake: bool,
    pub once: bool,
    pub source_id: Option<String>,
    pub prompt: Option<String>,
    pub scoped: bool,
    pub inject: bool,
}

/// Watches this holder set, in creation order.
pub fn list_watches(state: &Path, holder: &str) -> Result<Vec<WatchRow>> {
    let db = open_state(state)?;
    let mut stmt = db.prepare(
        "SELECT id, target, on_kinds, wake, once, source_id, prompt, scoped, inject FROM watches WHERE holder=?1 ORDER BY rowid",
    )?;
    let rows = stmt
        .query_map([holder], |row| {
            Ok(WatchRow {
                id: row.get(0)?,
                target: row.get(1)?,
                on_kinds: row.get(2)?,
                wake: row.get::<_, i64>(3)? != 0,
                once: row.get::<_, i64>(4)? != 0,
                source_id: row.get(5)?,
                prompt: row.get(6)?,
                scoped: row.get::<_, i64>(7)? != 0,
                inject: row.get::<_, i64>(8)? != 0,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub struct Watch {
    pub id: String,
    pub holder: String,
    pub wake: bool,
    pub once: bool,
    /// Depth of the turn that set the watch. A wake starts at this depth.
    pub setter_depth: u32,
    pub inject: bool,
}

/// Legacy (unscoped) watches on target whose `on` includes this kind.
pub fn watches_on(state: &Path, target: &str, kind: &str) -> Result<Vec<Watch>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(
        "SELECT id, holder, on_kinds, wake, once, setter_depth, inject FROM watches WHERE target=?1 AND scoped=0",
    )?;
    let rows = stmt
        .query_map([target], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut watches = Vec::new();
    for (id, holder, kinds, wake, once, depth, inject) in rows {
        let on: Vec<String> = serde_json::from_str(&kinds).unwrap_or_default();
        if on.iter().any(|item| item == kind) {
            watches.push(Watch {
                id,
                holder,
                wake: wake != 0,
                once: once != 0,
                setter_depth: depth.max(0) as u32,
                inject: inject != 0,
            });
        }
    }
    Ok(watches)
}

pub struct ScopedWatch {
    pub id: String,
    pub holder: String,
    pub target: String,
    pub on: Vec<String>,
    pub wake: bool,
    pub once: bool,
    pub setter_depth: u32,
    pub source_id: Option<String>,
    pub prompt: Option<String>,
    pub last_cursor: i64,
    pub inject: bool,
}

/// Active W2 scoped watches in creation order.
pub fn scoped_watches(state: &Path) -> Result<Vec<ScopedWatch>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(
        "SELECT id, holder, target, on_kinds, wake, once, setter_depth, source_id, prompt, last_cursor, inject
         FROM watches WHERE scoped=1 ORDER BY rowid",
    )?;
    let rows = stmt
        .query_map([], |row| {
            let kinds: String = row.get(3)?;
            Ok(ScopedWatch {
                id: row.get(0)?,
                holder: row.get(1)?,
                target: row.get(2)?,
                on: serde_json::from_str(&kinds).unwrap_or_default(),
                wake: row.get::<_, i64>(4)? != 0,
                once: row.get::<_, i64>(5)? != 0,
                setter_depth: row.get::<_, i64>(6)?.max(0) as u32,
                source_id: row.get(7)?,
                prompt: row.get(8)?,
                last_cursor: row.get(9)?,
                inject: row.get::<_, i64>(10)? != 0,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Watchable events on `target` strictly after `after_cursor`, oldest first.
pub fn watch_events_since(state: &Path, target: &str, after_cursor: i64) -> Result<Vec<Event>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(
        "SELECT rowid, seq, turn_id, kind, payload, at
         FROM events
         WHERE session_id=?1 AND rowid>?2
           AND kind IN ('job_exited','agent_report','result_published','turn_finished','turn_failed','decision_opened')
         ORDER BY rowid ASC",
    )?;
    let rows = stmt
        .query_map(params![target, after_cursor], |row| {
            let payload: String = row.get(4)?;
            Ok(Event {
                cursor: row.get(0)?,
                seq: row.get(1)?,
                turn: row.get(2)?,
                kind: row.get(3)?,
                payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
                at: row.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Advance a watch's processed event cursor monotonically.
pub fn advance_watch_cursor(state: &Path, watch_id: &str, cursor: i64) -> Result<()> {
    let db = open_state(state)?;
    db.execute(
        "UPDATE watches SET last_cursor = MAX(last_cursor, ?2) WHERE id=?1",
        params![watch_id, cursor],
    )?;
    Ok(())
}

/// Persisted `session_notice` event seq for `(watch_from, source_cursor)`, if already written.
pub fn find_watch_notice_event(
    state: &Path,
    session_id: &str,
    from: &str,
    source_cursor: i64,
) -> Result<Option<i64>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "SELECT seq FROM events
             WHERE session_id=?1 AND kind='session_notice'
               AND json_extract(payload, '$.from')=?2
               AND json_extract(payload, '$.source_cursor')=?3
             ORDER BY seq ASC LIMIT 1",
            params![session_id, from, source_cursor],
            |row| row.get(0),
        )
        .optional()?)
}

/// Cursor of the latest `job_exited` event recorded for `job_id` on `session_id`.
pub fn find_job_exited_cursor(state: &Path, session_id: &str, job_id: &str) -> Result<Option<i64>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "SELECT rowid FROM events
             WHERE session_id=?1 AND kind='job_exited'
               AND json_extract(payload, '$.id')=?2
             ORDER BY rowid DESC LIMIT 1",
            params![session_id, job_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// Distinct non-empty prompts of active self W2 `wake=true` watches matching `job_id`.
pub fn matching_w2_job_prompts(
    state: &Path,
    session_id: &str,
    job_id: &str,
    event_cursor: i64,
) -> Result<Vec<String>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(
        "SELECT on_kinds, source_id, prompt
         FROM watches
         WHERE scoped=1 AND holder=?1 AND target=?1 AND wake=1 AND last_cursor<?2
         ORDER BY rowid ASC",
    )?;
    let mut prompts = Vec::new();
    let rows = stmt.query_map(params![session_id, event_cursor], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    for row in rows {
        let (kinds, source_id, prompt) = row?;
        let on: Vec<String> = serde_json::from_str(&kinds).unwrap_or_default();
        if !on.iter().any(|k| k == "job_exited") {
            continue;
        }
        if source_id.as_deref().is_some_and(|s| s != job_id) {
            continue;
        }
        if let Some(p) = prompt.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && !prompts.iter().any(|seen| seen == p)
        {
            prompts.push(p.to_owned());
        }
    }
    Ok(prompts)
}

/// Turns other sessions have started here since the user's last message.
pub fn unattended_wakes(state: &Path, session: &str) -> Result<u32> {
    let db = open_state(state)?;
    let count: Option<i64> = db
        .query_row(
            "SELECT unattended_wakes FROM sessions WHERE id=?1",
            [session],
            |row| row.get(0),
        )
        .optional()?;
    Ok(count.unwrap_or(0).max(0) as u32)
}

pub fn set_unattended(state: &Path, session: &str, count: u32) -> Result<()> {
    let db = open_state(state)?;
    db.execute(
        "UPDATE sessions SET unattended_wakes=?2 WHERE id=?1",
        params![session, count],
    )?;
    Ok(())
}

/// The original inbox event and its consumption, dismissal or replacement, in order.
pub fn delivery_events(state: &Path, session: &str, seq: i64) -> Result<Vec<Event>> {
    let db = connect(&state.canonicalize()?)?;
    query_events(
        &db,
        "SELECT rowid,seq,turn_id,kind,payload,at FROM events
         WHERE session_id=?1 AND seq>=?2 AND (
             (kind IN ('inbox_queued','inbox_steered','inbox_redirected')
              AND (seq=?2 OR json_extract(payload,'$.replaces')=?2))
             OR (kind IN ('user_message','inbox_dismissed') AND json_extract(payload,'$.source_seq')=?2)
         ) ORDER BY seq",
        params![session, seq],
    )
}

/// A still-undelivered inbox row with the same sender turn, how and text.
pub fn duplicate_pending(
    state: &Path,
    session: &str,
    sender: &str,
    sender_turn: &str,
    how: &str,
    text: &str,
    target_turn: Option<&str>,
) -> Result<Option<(i64, bool)>> {
    if sender_turn.is_empty() {
        return Ok(None);
    }
    let kind = match how {
        "queue" | "inject" => "inbox_queued",
        "steer" => "inbox_steered",
        "redirect" => "inbox_redirected",
        _ => return Ok(None),
    };
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(
        "SELECT seq, payload FROM events
         WHERE session_id=?1 AND kind=?2
           AND seq NOT IN (
             SELECT CAST(json_extract(payload,'$.source_seq') AS INTEGER)
             FROM events
             WHERE session_id=?1
               AND kind IN ('user_message','inbox_dismissed')
               AND json_extract(payload,'$.source_seq') IS NOT NULL
           )
         ORDER BY seq",
    )?;
    let rows = stmt.query_map(params![session, kind], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (seq, payload) = row?;
        let payload: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
        let how_matches = match how {
            "inject" => payload["how"].as_str() == Some("inject"),
            "queue" => payload["how"].as_str().is_none_or(|h| h == "queue"),
            _ => true,
        };
        if how_matches
            && payload["text"] == text
            && payload["from"] == sender
            && payload["sender_turn"] == sender_turn
            && target_turn.is_none_or(|id| payload["target_turn"] == id)
        {
            return Ok(Some((seq, payload["paused"] == true)));
        }
    }
    Ok(None)
}

/// Mark one inbox event retained so a later turn does not pick it up.
pub fn mark_retained(state: &Path, session: &str, seq: i64) -> Result<()> {
    let db = open_state(state)?;
    db.execute(
        "UPDATE events SET turn_id='inbox', payload=json_set(payload, '$.target_turn', 'inbox', '$.paused', json('true'))
         WHERE session_id=?1 AND seq=?2",
        params![session, seq],
    )?;
    Ok(())
}

/// One automatic callback, bound to the turn that carries a send or a spawn.
/// `holder_turn` is the holder turn that armed it; cancelling that turn
/// withdraws the callback even if the target keeps running (a delegated or
/// detached child, or a message to another session).
pub struct Notify {
    pub automatic: bool,
    pub holder: String,
    pub depth: u32,
    pub holder_turn: Option<String>,
}

pub struct NewNotify<'a> {
    pub automatic: bool,
    pub holder: &'a str,
    pub depth: u32,
    pub target: &'a str,
    pub source_seq: Option<i64>,
    pub turn_id: Option<&'a str>,
    pub holder_turn: Option<&'a str>,
}

pub fn insert_notify(state: &Path, notify: NewNotify<'_>) -> Result<()> {
    let db = open_state(state)?;
    let id = new_id();
    db.execute(
        "INSERT INTO notifies(id, holder, depth, target, source_seq, turn_id, automatic, holder_turn) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            id,
            notify.holder,
            notify.depth,
            notify.target,
            notify.source_seq,
            notify.turn_id,
            notify.automatic,
            notify.holder_turn
        ],
    )?;
    Ok(())
}

/// Drop every callback armed by one holder turn, e.g. when that turn is cancelled.
pub fn clear_notifies_for_turn(state: &Path, holder: &str, holder_turn: &str) -> Result<()> {
    if !state.join("history.db").exists() {
        return Ok(());
    }
    let db = open_state(state)?;
    db.execute(
        "DELETE FROM notifies WHERE holder=?1 AND holder_turn=?2",
        params![holder, holder_turn],
    )?;
    Ok(())
}

/// Whether a turn already ended as cancelled, including before a callback row
/// was claimed by a racing target completion.
pub fn turn_was_cancelled(state: &Path, session: &str, turn: &str) -> Result<bool> {
    if !state.join("history.db").exists() {
        return Ok(false);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE session_id=?1 AND turn_id=?2 AND kind='turn_cancelled')",
        params![session, turn],
        |row| row.get(0),
    )?)
}

fn drop_cancelled_holder_notifies(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    tx.execute(
        "DELETE FROM notifies WHERE id IN (
            SELECT n.id FROM notifies n JOIN events e ON e.session_id=n.holder
            WHERE n.holder_turn IS NOT NULL AND e.turn_id=n.holder_turn
              AND e.kind='turn_cancelled'
        )",
        [],
    )?;
    Ok(())
}

/// Attach a queued send to the turn that is about to deliver it.
pub fn bind_notify(state: &Path, target: &str, source_seq: i64, turn_id: &str) -> Result<()> {
    let db = open_state(state)?;
    db.execute(
        "UPDATE notifies SET turn_id=?3 WHERE target=?1 AND source_seq=?2 AND turn_id IS NULL",
        params![target, source_seq, turn_id],
    )?;
    Ok(())
}

/// Take and delete the one-shot callbacks for this turn.
pub fn consume_reminder(
    state: &Path,
    holder: &str,
    target: &str,
    turn: &str,
) -> Result<Option<i64>> {
    let db = open_state(state)?;
    db.execute(
        "DELETE FROM notifies WHERE holder=?1 AND target=?2 AND turn_id=?3 AND automatic",
        params![holder, target, turn],
    )?;
    Ok(db
        .query_row(
            "SELECT seq FROM events WHERE session_id=?1 AND kind='inbox_queued'
        AND json_extract(payload,'$.from')=?2 AND json_extract(payload,'$.reminder_turn')=?3
        ORDER BY seq DESC LIMIT 1",
            params![holder, target, turn],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn recover_reminders(
    state: &Path,
    format_worktree_notice: impl Fn(&str, &str, &str) -> String,
) -> Result<()> {
    if !state.join("history.db").exists() {
        return Ok(());
    }
    let mut db = connect(&state.canonicalize()?)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    drop_cancelled_holder_notifies(&tx)?;
    let rows = {
        let mut stmt=tx.prepare(
            "SELECT n.holder,n.target,n.turn_id,min(n.depth),s.name,s.worktree_branch,s.worktree_base,s.workspace,s.parent_session IS n.holder,
               coalesce((SELECT nullif(r.payload->>'summary','') FROM events r
                WHERE r.session_id=n.target AND r.turn_id=n.turn_id AND r.kind='agent_report'
                ORDER BY r.seq DESC LIMIT 1), e.payload->>'text','')
             FROM notifies n JOIN sessions s ON s.id=n.target JOIN sessions h ON h.id=n.holder
             JOIN events e ON e.session_id=n.target AND e.turn_id=n.turn_id AND e.kind='turn_finished'
             WHERE n.automatic GROUP BY n.holder,n.target,n.turn_id ORDER BY min(e.rowid)")?;
        stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, u32>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, bool>(8)?,
                r.get::<_, String>(9)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (holder, target, turn, depth, name, branch, base, workspace, child_report, body) in rows {
        let exists:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM events WHERE session_id=?1 AND kind='inbox_queued' AND payload->>'from'=?2 AND payload->>'reminder_turn'=?3)",params![holder,target,turn],|r|r.get(0))?;
        if exists {
            tx.execute(
                "DELETE FROM notifies WHERE automatic AND holder=?1 AND target=?2 AND turn_id=?3",
                params![holder, target, turn],
            )?;
        } else {
            // Preserve quiet child reports across restarts. Peer reminders wait for the next turn.
            let mut preview = body.chars().take(240).collect::<String>();
            if preview.len() < body.len() {
                preview.push('…');
            }
            if let (Some(branch), Some(base)) = (branch, base) {
                preview.push_str(&format_worktree_notice(&workspace, &branch, &base));
            }
            insert_event_db(
                &tx,
                &holder,
                "inbox",
                "inbox_queued",
                &json!({
                  "text":format!("已完成 · {preview}"),"from":target,"from_name":name,"depth":depth+1,
                  "sender_turn":turn,"reminder_turn":turn,"how":if child_report {"queue"} else {"inject"},
                  "paused":child_report,"target_turn":"inbox"
                }),
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn take_notifies(
    state: &Path,
    target: &str,
    turn_id: &str,
    completed: bool,
) -> Result<Vec<Notify>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let mut db = connect(&state.canonicalize()?)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    drop_cancelled_holder_notifies(&tx)?;
    let rows = {
        let mut stmt = tx.prepare(
            "SELECT id, holder, depth, automatic, holder_turn FROM notifies WHERE target=?1 AND turn_id=?2",
        )?;
        let rows = stmt.query_map(params![target, turn_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, bool>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut notifies = Vec::new();
    for (id, holder, depth, automatic, holder_turn) in rows {
        if !automatic || !completed {
            tx.execute("DELETE FROM notifies WHERE id=?1", [&id])?;
        }
        notifies.push(Notify {
            automatic,
            holder,
            depth: depth.max(0) as u32,
            holder_turn,
        });
    }
    tx.commit()?;
    Ok(notifies)
}

pub fn schedule_runs(
    state: &Path,
    p: &praxis_protocol::protocol::ScheduleRunsParams,
) -> Result<praxis_protocol::protocol::ScheduleRunsResult> {
    use praxis_protocol::protocol::{ScheduleRun, ScheduleRunsResult};
    let db = open_state(state)?;
    let limit = p.limit.unwrap_or(20).clamp(1, 100);
    // Page the deliveries first. Only user_message ties a queued seq to a real turn.
    let mut stmt = db.prepare(
        "WITH page AS (
             SELECT * FROM schedule_runs
             WHERE (?1 IS NULL OR schedule_id=?1) AND (?2 IS NULL OR session_id=?2)
               AND (?3 IS NULL OR session_id=?3 OR created_by=?3) AND id<?4
             ORDER BY id DESC LIMIT ?5
         )
         SELECT r.id,r.schedule_id,r.session_id,r.prompt,r.scheduled_at,r.queued_at,r.seq,
                CASE WHEN d.kind='user_message' THEN d.at END,
                CASE WHEN d.kind='user_message' THEN d.turn_id END,
                CASE WHEN d.kind='inbox_dismissed' THEN 'cancelled'
                     WHEN d.seq IS NULL AND json_extract(q.payload,'$.paused') THEN 'retained'
                     WHEN d.seq IS NULL THEN 'queued'
                     WHEN e.kind='turn_finished' THEN 'finished'
                     WHEN e.kind='turn_failed' THEN 'failed'
                     WHEN e.kind='turn_cancelled' THEN 'cancelled'
                     ELSE 'running' END,
                coalesce(json_extract(e.payload,'$.reason'),json_extract(e.payload,'$.text')),
                unixepoch(e.at)-unixepoch(d.at),
                sum(json_extract(u.payload,'$.input_tokens')+json_extract(u.payload,'$.output_tokens')),
                sum(json_extract(u.payload,'$.cost_usd'))
         FROM page r JOIN events q ON q.session_id=r.session_id AND q.seq=r.seq
         LEFT JOIN events d ON d.session_id=r.session_id AND d.kind IN ('user_message','inbox_dismissed')
              AND json_extract(d.payload,'$.source_seq')=r.seq AND d.seq>r.seq
         LEFT JOIN events e ON e.session_id=r.session_id AND e.turn_id=d.turn_id AND e.seq>d.seq
              AND e.kind IN ('turn_finished','turn_failed','turn_cancelled')
         LEFT JOIN events u ON u.session_id=r.session_id AND u.turn_id=d.turn_id AND u.kind='model_usage'
         GROUP BY r.id ORDER BY r.id DESC",
    )?;
    let mut items = stmt
        .query_map(
            params![
                p.schedule_id,
                p.session_id,
                p.caller,
                p.before.unwrap_or(i64::MAX),
                limit + 1
            ],
            |r| {
                Ok(ScheduleRun {
                    id: r.get(0)?,
                    schedule_id: r.get(1)?,
                    session_id: r.get(2)?,
                    prompt: r.get(3)?,
                    scheduled_at: r.get(4)?,
                    queued_at: r.get(5)?,
                    seq: r.get(6)?,
                    delivered_at: r.get(7)?,
                    turn_id: r.get(8)?,
                    status: r.get(9)?,
                    result: r.get(10)?,
                    elapsed_seconds: r.get(11)?,
                    tokens: r.get(12)?,
                    cost_usd: r.get(13)?,
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let next_before = (items.len() > limit).then(|| items[limit - 1].id);
    items.truncate(limit);
    Ok(ScheduleRunsResult { items, next_before })
}

/// One scheduled prompt stored in `schedules`.
pub struct ScheduleRow {
    pub id: String,
    pub session_id: String,
    pub prompt: String,
    pub kind: praxis_protocol::values::ScheduleKind,
    pub spec: String,
    pub next_at: i64,
    pub version: u64,
    pub purpose: praxis_protocol::schedule::SchedulePurpose,
    pub created_by: Option<String>,
    pub created_at: i64,
    pub claimed_at: Option<i64>,
}

const SCHEDULE_COLUMNS: &str = "id, session_id, prompt, kind, spec, next_at, created_by, created_at, purpose, version, claimed_at";

fn schedule_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleRow> {
    let kind_str: String = row.get(3)?;
    let kind = kind_str.parse().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            3,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{e}"),
            )),
        )
    })?;
    let purpose_str: String = row.get(8)?;
    let purpose = purpose_str.parse().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            8,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{e}"),
            )),
        )
    })?;
    let version: i64 = row.get(9)?;
    Ok(ScheduleRow {
        id: row.get(0)?,
        session_id: row.get(1)?,
        prompt: row.get(2)?,
        kind,
        spec: row.get(4)?,
        next_at: row.get(5)?,
        version: u64::try_from(version).unwrap_or(0),
        purpose,
        created_by: row.get(6)?,
        created_at: row.get(7)?,
        claimed_at: row.get(10)?,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn insert_schedule(
    state: &Path,
    session_id: &str,
    prompt: &str,
    kind: praxis_protocol::values::ScheduleKind,
    spec: &str,
    next_at: i64,
    created_by: Option<&str>,
    created_at: i64,
    purpose: praxis_protocol::schedule::SchedulePurpose,
) -> Result<ScheduleRow> {
    let db = open_state(state)?;
    let id = new_id();
    // Only user plans keep an owning session; quota recovery is system-owned.
    let created_by = if purpose == praxis_protocol::schedule::SchedulePurpose::User {
        created_by
    } else {
        None
    };
    db.execute(
        "INSERT INTO schedules(id, session_id, prompt, kind, spec, next_at, created_by, created_at, purpose, version)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,1)",
        params![
            id,
            session_id,
            prompt,
            kind.as_str(),
            spec,
            next_at,
            created_by,
            created_at,
            purpose.as_str()
        ],
    )?;
    Ok(ScheduleRow {
        id,
        session_id: session_id.to_owned(),
        prompt: prompt.to_owned(),
        kind,
        spec: spec.to_owned(),
        next_at,
        version: 1,
        purpose,
        created_by: created_by.map(str::to_owned),
        created_at,
        claimed_at: None,
    })
}

pub fn get_schedule(state: &Path, id: &str) -> Result<Option<ScheduleRow>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            &format!("SELECT {SCHEDULE_COLUMNS} FROM schedules WHERE id=?1"),
            [id],
            schedule_row,
        )
        .optional()?)
}

/// Usage windows of `daemon/status`: name and length in seconds, `all` last.
const USAGE_WINDOWS: [(&str, i64); 6] = [
    ("1h", 3600),
    ("2h", 2 * 3600),
    ("5h", 5 * 3600),
    ("24h", 24 * 3600),
    ("7d", 7 * 24 * 3600),
    ("31d", 31 * 24 * 3600),
];

/// Model usage of every session, or of the sessions of `projects`, over each
/// window ending at `now_ms`, in one pass over `model_usage`. Events without
/// `at` count only in `all`.
pub fn usage_windows(
    state: &Path,
    projects: Option<&[String]>,
    now_ms: i64,
) -> Result<Vec<praxis_protocol::protocol::UsageWindow>> {
    let mut columns = String::new();
    let mut cutoffs: Vec<i64> = Vec::new();
    let conds = USAGE_WINDOWS
        .iter()
        .enumerate()
        .map(|(i, (_, secs))| {
            cutoffs.push(now_ms - secs * 1000);
            format!("at>=?{}", i + 2)
        })
        .chain(["1".to_owned()]);
    for cond in conds {
        let sum = |field: &str| format!("COALESCE(sum(CASE WHEN {cond} THEN {field} END),0)");
        let priced = format!("count(CASE WHEN {cond} THEN cost_usd END)");
        columns.push_str(&format!(
            "count(CASE WHEN {cond} THEN 1 END), {}, {}, {}, {}, \
             CASE WHEN count(CASE WHEN {cond} THEN 1 END)={priced} THEN {} END,",
            sum("input_tokens"),
            sum("cached_input_tokens"),
            sum("cache_creation_tokens"),
            sum("output_tokens"),
            sum("cost_usd"),
        ));
    }
    let sql = format!(
        "WITH u AS MATERIALIZED (
            SELECT
                json_extract(events.payload,'$.at') AS at,
                json_extract(events.payload,'$.input_tokens') AS input_tokens,
                json_extract(events.payload,'$.cached_input_tokens') AS cached_input_tokens,
                json_extract(events.payload,'$.cache_creation_tokens') AS cache_creation_tokens,
                json_extract(events.payload,'$.output_tokens') AS output_tokens,
                json_extract(events.payload,'$.cost_usd') AS cost_usd
            FROM events JOIN sessions ON sessions.id=events.session_id
            WHERE kind='model_usage' AND (?1 IS NULL OR sessions.project IN (SELECT value FROM json_each(?1)))
         )
         SELECT {columns} 0 FROM u"
    );
    let names = USAGE_WINDOWS.iter().map(|(name, _)| *name).chain(["all"]);
    if !state.join("history.db").exists() {
        return Ok(names
            .map(|window| praxis_protocol::protocol::UsageWindow {
                window: window.into(),
                requests: 0,
                input_tokens: 0,
                cached_input_tokens: 0,
                cache_creation_tokens: 0,
                output_tokens: 0,
                cost_usd: None,
            })
            .collect());
    }
    let db = connect(&state.canonicalize()?)?;
    let projects = projects.map(serde_json::to_string).transpose()?;
    let mut args: Vec<rusqlite::types::Value> = vec![projects.into()];
    args.extend(cutoffs.into_iter().map(Into::into));
    Ok(db.query_row(&sql, rusqlite::params_from_iter(args), |row| {
        names
            .enumerate()
            .map(|(i, window)| {
                let at = i * 6;
                Ok(praxis_protocol::protocol::UsageWindow {
                    window: window.into(),
                    requests: row.get(at)?,
                    input_tokens: row.get(at + 1)?,
                    cached_input_tokens: row.get(at + 2)?,
                    cache_creation_tokens: row.get(at + 3)?,
                    output_tokens: row.get(at + 4)?,
                    cost_usd: row.get(at + 5)?,
                })
            })
            .collect()
    })?)
}

/// User plans waiting to fire, for every session or the sessions of `projects`.
pub fn schedules_pending(state: &Path, projects: Option<&[String]>) -> Result<usize> {
    if !state.join("history.db").exists() {
        return Ok(0);
    }
    let db = connect(&state.canonicalize()?)?;
    let projects = projects.map(serde_json::to_string).transpose()?;
    Ok(db.query_row(
        "SELECT count(*) FROM schedules JOIN sessions ON sessions.id=schedules.session_id
         WHERE purpose='user' AND claimed_at IS NULL
           AND (?1 IS NULL OR sessions.project IN (SELECT value FROM json_each(?1)))",
        [projects],
        |row| row.get(0),
    )?)
}

pub fn list_schedules(
    state: &Path,
    session_id: Option<&str>,
    caller: Option<&str>,
    include_system: bool,
) -> Result<Vec<ScheduleRow>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let purpose = if include_system {
        ""
    } else {
        " AND purpose='user'"
    };
    match (session_id, caller) {
        (Some(sid), _) => {
            let mut stmt = db.prepare(&format!(
                "SELECT {SCHEDULE_COLUMNS} FROM schedules
                 WHERE session_id=?1{purpose} ORDER BY next_at, created_at, id"
            ))?;
            let rows = stmt
                .query_map([sid], schedule_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        }
        (None, Some(caller)) => {
            let mut stmt = db.prepare(&format!(
                "SELECT {SCHEDULE_COLUMNS} FROM schedules
                 WHERE (session_id=?1 OR created_by=?1){purpose} ORDER BY next_at, created_at, id"
            ))?;
            let rows = stmt
                .query_map([caller], schedule_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        }
        (None, None) => {
            let mut stmt = db.prepare(&format!(
                "SELECT {SCHEDULE_COLUMNS} FROM schedules
                 WHERE 1=1{purpose} ORDER BY next_at, created_at, id"
            ))?;
            let rows = stmt
                .query_map([], schedule_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        }
    }
}

pub enum ScheduleDelete {
    Deleted,
    NotFound,
    Conflict,
}

fn cancel_pending_deliveries(
    tx: &rusqlite::Transaction<'_>,
    schedule_id: &str,
    reason: &str,
    now: i64,
) -> Result<()> {
    tx.execute(
        "UPDATE schedule_deliveries SET state='cancelled', reason=?2
         WHERE schedule_id=?1 AND state IN ('claimed','queued')",
        params![schedule_id, reason],
    )?;
    let _ = now;
    Ok(())
}

/// Delete a user plan atomically, checking its revision and revoking any
/// delivery that has not started yet.
pub fn delete_schedule_checked(
    state: &Path,
    id: &str,
    expected_version: Option<u64>,
) -> Result<ScheduleDelete> {
    if !state.join("history.db").exists() {
        return Ok(ScheduleDelete::NotFound);
    }
    let mut db = open_state(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing: Option<(i64, String)> = tx
        .query_row(
            "SELECT version, purpose FROM schedules WHERE id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((version, _purpose)) = existing else {
        return Ok(ScheduleDelete::NotFound);
    };
    let version = u64::try_from(version).unwrap_or(0);
    if expected_version.is_some_and(|expected| expected != version) {
        return Ok(ScheduleDelete::Conflict);
    }
    tx.execute("DELETE FROM schedules WHERE id=?1", [id])?;
    cancel_pending_deliveries(&tx, id, "schedule removed", 0)?;
    tx.commit()?;
    Ok(ScheduleDelete::Deleted)
}

pub enum ScheduleUpdate {
    Updated(ScheduleRow),
    NotFound,
    Conflict,
}

/// Replace a user plan's fields atomically, bump its revision and revoke any
/// delivery that has not started yet so stale prompt/cadence never runs.
#[allow(clippy::too_many_arguments)]
pub fn update_schedule_checked(
    state: &Path,
    id: &str,
    expected_version: u64,
    prompt: &str,
    kind: praxis_protocol::values::ScheduleKind,
    spec: &str,
    next_at: i64,
) -> Result<ScheduleUpdate> {
    let mut db = open_state(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing = tx
        .query_row(
            &format!("SELECT {SCHEDULE_COLUMNS} FROM schedules WHERE id=?1"),
            [id],
            schedule_row,
        )
        .optional()?;
    let Some(mut row) = existing else {
        return Ok(ScheduleUpdate::NotFound);
    };
    if row.version != expected_version {
        return Ok(ScheduleUpdate::Conflict);
    }
    let next_version = row.version.saturating_add(1);
    tx.execute(
        "UPDATE schedules SET prompt=?2, kind=?3, spec=?4, next_at=?5, version=?6, claimed_at=NULL
         WHERE id=?1 AND version=?7",
        params![
            id,
            prompt,
            kind.as_str(),
            spec,
            next_at,
            next_version as i64,
            expected_version as i64
        ],
    )?;
    cancel_pending_deliveries(&tx, id, "schedule updated", 0)?;
    tx.commit()?;
    row.prompt = prompt.to_owned();
    row.kind = kind;
    row.spec = spec.to_owned();
    row.next_at = next_at;
    row.version = next_version;
    row.claimed_at = None;
    Ok(ScheduleUpdate::Updated(row))
}

pub fn next_schedule_due_ms(state: &Path) -> Result<Option<i64>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db.query_row(
        "SELECT MIN(next_at) FROM schedules WHERE claimed_at IS NULL",
        [],
        |row| row.get(0),
    )?)
}

pub fn due_schedules(state: &Path, now_ms: i64) -> Result<Vec<ScheduleRow>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(&format!(
        "SELECT {SCHEDULE_COLUMNS} FROM schedules
         WHERE next_at <= ?1 AND claimed_at IS NULL ORDER BY next_at, rowid"
    ))?;
    let rows = stmt
        .query_map([now_ms], schedule_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Explicitly cancel the session's pending quota-recovery wake. Returns the
/// removed schedule id when one was waiting.
pub fn cancel_quota_park_schedules(state: &Path, session_id: &str) -> Result<Option<String>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let mut db = open_state(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let ids: Vec<String> = tx
        .prepare("SELECT id FROM schedules WHERE session_id=?1 AND purpose='quota_park' ORDER BY next_at")?
        .query_map([session_id], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in &ids {
        cancel_pending_deliveries(&tx, id, "quota wait cancelled", 0)?;
    }
    tx.execute(
        "DELETE FROM schedules WHERE session_id=?1 AND purpose='quota_park'",
        [session_id],
    )?;
    tx.commit()?;
    Ok(ids.into_iter().next())
}

pub fn delete_quota_park_schedules(state: &Path, session_id: &str) -> Result<()> {
    cancel_quota_park_schedules(state, session_id)?;
    Ok(())
}

pub fn consecutive_quota_parks(state: &Path, session_id: &str) -> Result<u32> {
    if !state.join("history.db").exists() {
        return Ok(0);
    }
    let db = connect(&state.canonicalize()?)?;
    let count: i64 = db.query_row(
        "SELECT count(*) FROM events
         WHERE session_id=?1 AND kind='quota_parked'
           AND seq > COALESCE((SELECT max(seq) FROM events WHERE session_id=?1 AND kind='turn_finished'), 0)",
        [session_id],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(count.max(0)).unwrap_or(u32::MAX))
}

pub fn delete_due_schedule(state: &Path, id: &str, expected_next_at: i64) -> Result<bool> {
    let mut db = open_state(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rows = tx.execute(
        "DELETE FROM schedules WHERE id=?1 AND next_at=?2",
        params![id, expected_next_at],
    )?;
    if rows > 0 {
        cancel_pending_deliveries(&tx, id, "schedule dropped", 0)?;
    }
    tx.commit()?;
    Ok(rows > 0)
}

/// Revision/state gate for a scheduled inbox delivery.
pub enum DeliveryGate {
    /// Ordinary message, not tied to a schedule.
    None,
    /// The delivery is still valid and may be queued/started.
    Ready,
    /// The schedule was removed, updated or explicitly cancelled.
    Cancelled(String),
}

/// Check a claimed delivery before enqueueing it (first revocation window).
pub fn delivery_gate_for_event(state: &Path, event_seq: i64) -> Result<DeliveryGate> {
    let db = connect(&state.canonicalize()?)?;
    let row: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT state, reason FROM schedule_deliveries WHERE event_seq=?1",
            [event_seq],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        None => DeliveryGate::None,
        Some((state, _)) if state == "claimed" || state == "started" || state == "queued" => {
            DeliveryGate::Ready
        }
        Some((_, reason)) => {
            DeliveryGate::Cancelled(reason.unwrap_or_else(|| "schedule delivery revoked".into()))
        }
    })
}

/// Atomically mark a scheduled delivery as started (second revocation window:
/// revocation between enqueue and turn start wins). Also retires a one-shot
/// schedule row once its delivery starts.
pub fn start_schedule_delivery(state: &Path, event_seq: i64) -> Result<DeliveryGate> {
    let mut db = open_state(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let row: Option<(String, String, i64, Option<String>)> = tx
        .query_row(
            "SELECT schedule_id, state, scheduled_at, reason FROM schedule_deliveries
             WHERE event_seq=?1",
            [event_seq],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let Some((schedule_id, state, scheduled_at, reason)) = row else {
        return Ok(DeliveryGate::None);
    };
    if state == "started" {
        return Ok(DeliveryGate::Ready);
    }
    if state != "claimed" && state != "queued" {
        return Ok(DeliveryGate::Cancelled(
            reason.unwrap_or_else(|| "schedule delivery revoked".into()),
        ));
    }
    let changed = tx.execute(
        "UPDATE schedule_deliveries SET state='started', started_at=?2
         WHERE event_seq=?1 AND state IN ('claimed','queued')",
        params![event_seq, praxis_schedule::now_millis()],
    )?;
    if changed == 0 {
        let state: Option<String> = tx
            .query_row(
                "SELECT state FROM schedule_deliveries WHERE event_seq=?1",
                [event_seq],
                |row| row.get(0),
            )
            .optional()?;
        let reason: Option<String> = tx
            .query_row(
                "SELECT reason FROM schedule_deliveries WHERE event_seq=?1",
                [event_seq],
                |row| row.get(0),
            )
            .optional()?;
        if state.as_deref() == Some("started") {
            return Ok(DeliveryGate::Ready);
        }
        return Ok(DeliveryGate::Cancelled(
            reason.unwrap_or_else(|| "schedule delivery revoked".into()),
        ));
    }
    // A one-shot schedule row stays alive while its delivery is in flight so
    // it can still be revoked; retire it when the turn starts.
    let kind: Option<String> = tx
        .query_row(
            "SELECT kind FROM schedules WHERE id=?1",
            [&schedule_id],
            |row| row.get(0),
        )
        .optional()?;
    if kind.as_deref() == Some("at") {
        tx.execute(
            "DELETE FROM schedules WHERE id=?1 AND kind='at' AND claimed_at IS NOT NULL",
            [&schedule_id],
        )?;
    }
    let _ = scheduled_at;
    tx.commit()?;
    Ok(DeliveryGate::Ready)
}

/// Record a permanent rejection and dismiss the stale inbox event so it is
/// never started or restored after a restart.
pub fn reject_schedule_delivery(
    state: &Path,
    session: &str,
    event_seq: i64,
    reason: &str,
) -> Result<Event> {
    let mut db = open_state(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let schedule_id: Option<String> = tx
        .query_row(
            "SELECT schedule_id FROM schedule_deliveries WHERE event_seq=?1",
            [event_seq],
            |row| row.get(0),
        )
        .optional()?;
    tx.execute(
        "UPDATE schedule_deliveries SET state='rejected', reason=?2 WHERE event_seq=?1",
        params![event_seq, reason],
    )?;
    if let Some(schedule_id) = schedule_id {
        tx.execute(
            "DELETE FROM schedules WHERE id=?1 AND kind='at' AND claimed_at IS NOT NULL",
            [&schedule_id],
        )?;
    }
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq),0)+1 FROM events WHERE session_id=?1",
        [session],
        |row| row.get(0),
    )?;
    let payload = json!({"source_seq": event_seq, "reason": reason});
    let at = now();
    tx.execute(
        "INSERT INTO events(session_id,seq,turn_id,kind,payload,at)
         VALUES (?1,?2,'inbox','inbox_dismissed',?3,?4)",
        params![session, seq, payload.to_string(), at],
    )?;
    let cursor = tx.last_insert_rowid();
    tx.commit()?;
    Ok(Event {
        cursor,
        seq,
        at,
        turn: "inbox".into(),
        kind: "inbox_dismissed".into(),
        payload,
    })
}

/// Atomically claim a due schedule and insert its delivery event in one
/// SQLite transaction. Returns `Ok(None)` when another path already removed,
/// revoked or fired this occurrence.
pub fn claim_schedule_and_publish(
    state: &Path,
    job: &ScheduleRow,
    kind: &str,
    payload: &Value,
    notify: impl FnOnce(&Event),
) -> Result<Option<Event>> {
    let _order = watched(kind).then(|| ORDER.lock().unwrap());
    let mut db = open_state(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = praxis_schedule::now_millis();
    // Deduplicate one occurrence: the (schedule_id, scheduled_at) primary key
    // makes a retried or concurrent claim a no-op.
    let inserted = tx.execute(
        "INSERT OR IGNORE INTO schedule_deliveries
         (schedule_id, scheduled_at, session_id, purpose, state, created_at)
         VALUES (?1,?2,?3,?4,'claimed',?5)",
        params![
            job.id,
            job.next_at,
            job.session_id,
            job.purpose.as_str(),
            now
        ],
    )?;
    if inserted == 0 {
        return Ok(None);
    }
    let rows = if job.kind == praxis_protocol::values::ScheduleKind::At {
        tx.execute(
            "UPDATE schedules SET claimed_at=?3, version=version+1
             WHERE id=?1 AND version=?2 AND next_at=?4 AND claimed_at IS NULL",
            params![job.id, job.version as i64, now, job.next_at],
        )?
    } else {
        let next = match praxis_schedule::next_run(job.kind, &job.spec, now.max(job.next_at)) {
            Ok(next) => next,
            Err(err) => {
                tracing::warn!(
                    schedule_id = %job.id,
                    session_id = %job.session_id,
                    kind = job.kind.as_str(),
                    spec = %job.spec,
                    error = %err,
                    "failed to compute next schedule run"
                );
                return Err(err);
            }
        };
        tx.execute(
            "UPDATE schedules SET next_at=?4, version=version+1
             WHERE id=?1 AND version=?2 AND next_at=?3 AND claimed_at IS NULL",
            params![job.id, job.version as i64, job.next_at, next],
        )?
    };
    if rows == 0 {
        return Ok(None);
    }
    let event = insert_event_db(&tx, &job.session_id, "inbox", kind, payload)?;
    tx.execute(
        "UPDATE schedule_deliveries SET event_seq=?3
         WHERE schedule_id=?1 AND scheduled_at=?2",
        params![job.id, job.next_at, event.seq],
    )?;
    if job.purpose == praxis_protocol::schedule::SchedulePurpose::User {
        tx.execute("INSERT INTO schedule_runs(schedule_id,session_id,created_by,prompt,scheduled_at,queued_at,seq)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",params![job.id,job.session_id,job.created_by,job.prompt,job.next_at,now,event.seq])?;
    }
    tx.commit()?;
    notify(&event);
    Ok(Some(event))
}

/// The body of the session's current snapshot.
pub fn snapshot_body(state: &Path, session: &str) -> Result<Value> {
    let db = connect(&state.canonicalize()?)?;
    let body: String = db
        .query_row(
            "SELECT body FROM snapshots WHERE id=(SELECT snapshot_id FROM sessions WHERE id=?1)",
            [session],
            |row| row.get(0),
        )
        .map_err(|_| format!("unknown session {session}"))?;
    Ok(serde_json::from_str(&body)?)
}

/// Token totals recorded for one session.
pub fn usage_value(state: &Path, session: &str) -> Result<Value> {
    if !state.join("history.db").exists() {
        return Ok(json!({}));
    }
    let db = connect(&state.canonicalize()?)?;
    let (input, output, cost): (Option<i64>, Option<i64>, Option<f64>) = db.query_row(
        "SELECT SUM(json_extract(payload,'$.input_tokens')),
                SUM(json_extract(payload,'$.output_tokens')),
                SUM(json_extract(payload,'$.cost_usd'))
         FROM events WHERE session_id=?1 AND kind='model_usage'",
        [session],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(json!({
        "input_tokens": input,
        "output_tokens": output,
        "cost_usd": cost,
    }))
}

pub fn read_goal_state(db: &Connection, session: &str) -> Result<Option<GoalState>> {
    let events = query_events(
        db,
        "SELECT rowid,seq,turn_id,kind,payload,at FROM events WHERE session_id=?1 \
         AND kind IN ('goal_set','goal_done','goal_cleared') ORDER BY seq",
        params![session],
    )?;
    let mut state = None;
    for event in events {
        match event.kind.as_str() {
            "goal_set" => {
                state = Some(GoalState {
                    seq: event.seq,
                    text: event.payload["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    check: event.payload["check"].as_str().map(str::to_owned),
                    done: false,
                    summary: None,
                });
            }
            "goal_done" => {
                if let Some(goal) = &mut state {
                    goal.done = true;
                    goal.summary = event.payload["summary"].as_str().map(str::to_owned);
                }
            }
            "goal_cleared" => state = None,
            _ => {}
        }
    }
    Ok(state)
}

pub fn goal_state_at(state: &Path, session: &str) -> Result<Option<GoalState>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    read_goal_state(&db, session)
}

/// Active goal block `(reason, category)` if the latest blocking/clearing event
/// is `goal_blocked`. Cleared by user-initiated messages (`from IS NULL`),
/// `goal_set`, `goal_done`, or `goal_cleared`.
pub fn goal_blocked(state: &Path, session_id: &str) -> Result<Option<(String, Option<String>)>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    let row: Option<(String, String)> = db
        .query_row(
            "SELECT kind, payload FROM events
             WHERE session_id=?1
               AND (
                 kind IN ('goal_blocked', 'goal_set', 'goal_done', 'goal_cleared')
                 OR (kind='user_message' AND json_extract(payload,'$.from') IS NULL)
               )
             ORDER BY seq DESC LIMIT 1",
            params![session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((kind, raw_payload)) = row else {
        return Ok(None);
    };
    if kind != "goal_blocked" {
        return Ok(None);
    }
    let payload: Value = serde_json::from_str(&raw_payload)?;
    let reason = payload["reason"]
        .as_str()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let category = payload["category"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(Some((reason, category)))
}

/// Latest structured `data` field submitted in `agent_report` (or, if absent,
/// `result_published`) for `turn_id`.
pub fn latest_report_data(state: &Path, session_id: &str, turn_id: &str) -> Result<Option<Value>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    for kind in ["agent_report", "result_published"] {
        let mut stmt = db.prepare(
            "SELECT payload FROM events
             WHERE session_id=?1 AND turn_id=?2 AND kind=?3
             ORDER BY seq DESC",
        )?;
        let rows = stmt
            .query_map(params![session_id, turn_id, kind], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for raw in rows {
            let payload: Value = serde_json::from_str(&raw)?;
            if let Some(data) = payload.get("data").filter(|v| !v.is_null()) {
                return Ok(Some(data.clone()));
            }
        }
    }
    Ok(None)
}

pub fn restartable_auto_sessions(state: &Path) -> Result<Vec<String>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(
        "SELECT s.id FROM sessions s WHERE s.archived_at IS NULL
         AND (SELECT kind FROM events WHERE session_id=s.id
              AND kind IN ('auto_started','auto_stopped') ORDER BY seq DESC LIMIT 1)='auto_started'
         AND NOT EXISTS (SELECT 1 FROM schedules WHERE session_id=s.id AND purpose='quota_park')",
    )?;
    let mut ids = Vec::new();
    for id in stmt.query_map([], |row| row.get::<_, String>(0))? {
        let id = id?;
        if pending_inbox_count_on(&db, &id, true)? == 0 {
            ids.push(id);
        }
    }
    Ok(ids)
}

pub fn read_auto_state(db: &Connection, session: &str) -> Result<Option<AutoState>> {
    let events = query_events(
        db,
        "SELECT rowid,seq,turn_id,kind,payload,at FROM events WHERE session_id=?1 \
         AND kind IN ('auto_started','auto_stopped') ORDER BY seq DESC LIMIT 1",
        params![session],
    )?;
    let Some(event) = events.into_iter().next() else {
        return Ok(None);
    };
    if event.kind != "auto_started" {
        return Ok(None);
    }
    let budget: AutoBudget = serde_json::from_value(event.payload["budget"].clone())?;
    let started_at = event.payload["started_at"].as_i64().unwrap_or(0);
    let base_turns = event.payload["base_turns"].as_u64().unwrap_or(0) as u32;
    let base_spent_usd = event.payload["base_spent_usd"].as_f64().unwrap_or(0.0);
    let (turns_since, last_wake): (u32, Option<i64>) = db.query_row(
        "SELECT COUNT(*), MAX(payload->>'started_at') FILTER (WHERE payload->>'from'='auto') \
         FROM events WHERE session_id=?1 AND seq > ?2 AND kind='turn_started' \
         AND turn_id NOT IN ('context-fold','context-pin','inbox','undo','goal','auto') \
         AND turn_id NOT LIKE 'compact-%'",
        params![session, event.seq],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let spent_since: f64 = db.query_row(
        "SELECT COALESCE(SUM(json_extract(payload,'$.cost_usd')), 0.0) \
         FROM events \
         WHERE (session_id=?1 OR session_id IN (SELECT id FROM sessions WHERE parent_session=?1) \
                OR session_id IN (SELECT child FROM session_forks WHERE parent=?1)) \
           AND kind='model_usage' AND rowid > ?2",
        params![session, event.cursor],
        |row| row.get(0),
    )?;
    Ok(Some(AutoState {
        budget,
        started_at,
        last_wake_at: last_wake.or_else(|| event.payload["last_wake_at"].as_i64()),
        turns_used: base_turns.saturating_add(turns_since),
        spent_usd: base_spent_usd + spent_since,
    }))
}

pub fn auto_state_at(state: &Path, session: &str) -> Result<Option<AutoState>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    read_auto_state(&db, session)
}

/// One child as `agent.list` and `agent.status` report it.
pub fn describe_agent(
    state: &Path,
    id: &str,
    name: Option<&str>,
    running: bool,
    turn_id: Option<&str>,
) -> Result<Value> {
    let outcome = turn_outcome(state, id)?;
    let active_turn = if running {
        turn_id
            .map(str::to_owned)
            .or(latest_turn(state, id).ok().flatten())
    } else {
        None
    };
    let (status, turn) = if running {
        ("running", active_turn)
    } else {
        match outcome.as_ref().map(|event| event.kind.as_str()) {
            Some("turn_failed") => ("failed", outcome.as_ref().map(|event| event.turn.clone())),
            Some("turn_cancelled") => (
                "cancelled",
                outcome.as_ref().map(|event| event.turn.clone()),
            ),
            _ => ("idle", outcome.as_ref().map(|event| event.turn.clone())),
        }
    };
    let (backend, backend_profile, _) = session_backend(state, id)?;
    let mut row = json!({
        "session_id": id,
        "name": name,
        "status": status,
        "turn_id": turn,
        "usage": usage_value(state, id)?,
        "backend": backend,
    });
    if let Some(profile) = backend_profile {
        row["backend_profile"] = json!(profile);
    }
    Ok(row)
}

/// A turn that is still open, or the event that closed the latest one.
pub enum TurnWatch {
    Pending,
    Finished(Event),
}

/// Whether the latest turn of a session has ended. A session with no turn yet is pending.
pub fn turn_watch(state: &Path, session: &str) -> Result<TurnWatch> {
    let started_seq = if state.join("history.db").exists() {
        let db = connect(&state.canonicalize()?)?;
        db.query_row(
            "SELECT seq FROM events WHERE session_id=?1 AND kind='turn_started' ORDER BY seq DESC LIMIT 1",
            [session],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
    } else {
        None
    };
    let outcome = turn_outcome(state, session)?;
    match (started_seq, outcome) {
        (Some(seq), Some(event)) if event.seq >= seq => Ok(TurnWatch::Finished(event)),
        (None, Some(event)) => Ok(TurnWatch::Finished(event)),
        _ => Ok(TurnWatch::Pending),
    }
}

pub fn is_archived(state: &Path, id: &str) -> Result<bool> {
    let db = open_state(state)?;
    Ok(db.query_row(
        "SELECT archived_at IS NOT NULL FROM sessions WHERE id=?1",
        [id],
        |row| row.get(0),
    )?)
}

/// Read persisted hints for the picker without restoring every child's prompt.
pub fn agent_snapshot(state: &Path, id: &str) -> Result<Value> {
    let db = connect(&state.canonicalize()?)?;
    Ok(db.query_row(
        "SELECT json_extract(config,'$.model.key'),json_extract(config,'$.model.context_window'),
                (SELECT at FROM events WHERE session_id=?1 ORDER BY seq DESC LIMIT 1),
                (SELECT substr(json_extract(payload,'$.content'),1,240) FROM events
                 WHERE session_id=?1 AND kind='user_message' ORDER BY seq DESC LIMIT 1),
                (SELECT CASE kind WHEN 'context_compact' THEN json_extract(payload,'$.estimated_after')
                                  WHEN 'model_usage' THEN json_extract(payload,'$.input_tokens') END
                 FROM events WHERE session_id=?1 AND kind IN ('model_usage','context_compact','context_fold')
                 ORDER BY seq DESC LIMIT 1),workspace,archived_at IS NOT NULL
         FROM sessions WHERE id=?1", [id], |row| Ok(json!({
            "model": row.get::<_,Option<String>>(0)?, "context_window": row.get::<_,Option<i64>>(1)?,
            "last_active": row.get::<_,Option<String>>(2)?, "last_task": row.get::<_,Option<String>>(3)?,
            "context_tokens": row.get::<_,Option<i64>>(4)?, "workspace": row.get::<_,String>(5)?,
            "archived": row.get::<_,bool>(6)?,
        })))?)
}

/// One finished child, as `agent.wait` returns it.
pub fn end_row(id: &str, event: &Event) -> Value {
    let (status, text, reason) =
        end_status(event).unwrap_or(("failed", None, Some("unknown end".into())));
    json!({
        "session_id": id,
        "status": status,
        "text": text,
        "reason": reason,
    })
}

/// The status, text and reason of a turn that has ended, taken from its last event.
pub fn end_status(event: &Event) -> Option<(&'static str, Option<String>, Option<String>)> {
    let text = event.payload["text"].as_str().map(str::to_owned);
    let reason = event.payload["reason"].as_str().map(str::to_owned);
    match event.kind.as_str() {
        "turn_finished" => Some(("finished", text, None)),
        "turn_failed" => Some(("failed", None, reason)),
        "turn_cancelled" => Some(("cancelled", None, reason)),
        _ => None,
    }
}

/// The latest terminal event of a session, if a turn has ended.
pub fn turn_outcome(state: &Path, session: &str) -> Result<Option<Event>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    let row: Option<(i64, i64, String, String, String, String)> = db
        .query_row(
            "SELECT rowid, seq, turn_id, kind, payload, at FROM events
             WHERE session_id=?1 AND kind IN ('turn_finished','turn_failed','turn_cancelled')
             ORDER BY seq DESC LIMIT 1",
            [session],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?;
    row.map(|(cursor, seq, turn, kind, payload, at)| {
        Ok(Event {
            cursor,
            seq,
            at,
            turn,
            kind,
            payload: serde_json::from_str(&payload)?,
        })
    })
    .transpose()
}

/// What the session picker shows of a session besides its id.
pub struct Brief {
    pub last_activity_at: Option<i64>,
    pub interrupted_seq: Option<i64>,
    pub own_cost_usd: Option<f64>,
    pub unread: (Option<i64>, usize),
    pub title: String,
    pub failed: bool,
    pub children: usize,
}

fn unread(db: &Connection, session: &str) -> Result<(Option<i64>, usize)> {
    Ok(db
        .prepare_cached(
            "SELECT MIN(seq), COUNT(*) FROM events WHERE session_id=?1
             AND seq > (SELECT read_through FROM sessions WHERE id=?1)
             AND kind IN ('turn_finished','turn_failed','turn_cancelled') AND turn_id NOT LIKE 'compact-%'",
        )?
        .query_row([session], |row| Ok((row.get(0)?, row.get(1)?)))?)
}

pub fn mark_read(state: &Path, session: &str, through: i64) -> Result<(Option<i64>, usize)> {
    let db = connect(&state.canonicalize()?)?;
    let tx = db.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE sessions SET read_through=MAX(read_through, MIN(?2,
         COALESCE((SELECT MAX(seq) FROM events WHERE session_id=?1),0))) WHERE id=?1",
        params![session, through],
    )?;
    if changed == 0 {
        return Err(format!("unknown session {session}").into());
    }
    let result = unread(&tx, session)?;
    tx.commit()?;
    Ok(result)
}

fn brief_on(db: &Connection, session: &str, include_archived: bool) -> Result<Brief> {
    let (first, last_activity_at) = db
        .prepare_cached(
            "SELECT coalesce(
                (SELECT payload->>'text' FROM events WHERE session_id=?1 AND kind='session_subtitle' ORDER BY seq DESC LIMIT 1),
                (SELECT payload->>'content' FROM events WHERE session_id=?1 AND kind='user_message'
                 AND payload->>'content' NOT LIKE 'Refine the % memory of this session.%' ORDER BY seq LIMIT 1)),
             coalesce(
                (SELECT unixepoch(at) FROM events WHERE session_id=?1 AND kind='turn_finished'
                 AND turn_id NOT LIKE 'compact-%' AND trim(payload->>'text') <> '' ORDER BY seq DESC LIMIT 1),
                (SELECT unixepoch(at) FROM events WHERE session_id=?1 AND kind='user_message' ORDER BY seq DESC LIMIT 1))",
        )?
        .query_row([session], |row| Ok((row.get::<_, Option<String>>(0)?, row.get(1)?)))?;
    let last: Option<(String, Option<i64>)> = db
        .prepare_cached(
            "SELECT kind, CASE WHEN kind='turn_failed' AND payload->>'can_continue'=1
             AND NOT EXISTS (SELECT 1 FROM events newer WHERE newer.session_id=?1 AND newer.seq>e.seq
              AND newer.kind IN ('turn_started','user_message')) THEN seq END
             FROM events e WHERE session_id=?1 AND kind IN ('turn_finished','turn_cancelled','turn_failed')
             ORDER BY seq DESC LIMIT 1",
        )?
        .query_row([session], |row| Ok((row.get(0)?,row.get(1)?))).optional()?;
    let children: i64 = if include_archived {
        db.prepare_cached("SELECT COUNT(*) FROM sessions WHERE parent_session=?1")?
            .query_row([session], |row| row.get(0))?
    } else {
        db.prepare_cached(
            "SELECT COUNT(*) FROM sessions WHERE parent_session=?1 AND archived_at IS NULL",
        )?
        .query_row([session], |row| row.get(0))?
    };
    // Count only this session's requests. A single unpriced request makes the total unknown.
    let own_cost_usd = db
        .prepare_cached(
            "SELECT CASE WHEN COUNT(*) = COUNT(json_extract(payload,'$.cost_usd'))
                THEN TOTAL(json_extract(payload,'$.cost_usd')) END
             FROM events WHERE session_id=?1 AND kind='model_usage'",
        )?
        .query_row([session], |row| row.get(0))?;
    Ok(Brief {
        last_activity_at,
        own_cost_usd,
        unread: unread(db, session)?,
        title: first
            .unwrap_or_default()
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(60)
            .collect(),
        failed: last.as_ref().is_some_and(|(kind, _)| kind == "turn_failed"),
        interrupted_seq: last.and_then(|(_, seq)| seq),
        children: usize::try_from(children).unwrap_or_default(),
    })
}

#[cfg(test)]
pub fn brief(state: &Path, session: &str) -> Result<Brief> {
    let db = connect(&state.canonicalize()?)?;
    brief_on(&db, session, false)
}

/// Whether another process holds the write lock of this session.
pub fn held(state: &Path, session: &str) -> Result<bool> {
    Ok(try_lock(state, session)?.is_none())
}

/// Counts of interrupted records closed for a single session by [`recover_detailed`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveredSession {
    pub session_id: String,
    pub executions: usize,
    pub processes: usize,
    pub decisions: usize,
    pub turns: usize,
}

pub fn recover_detailed(state: &Path) -> Result<Vec<RecoveredSession>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let state = state.canonicalize()?;
    let mut db = connect(&state)?;
    let ids: Vec<String> = {
        let mut stmt = db.prepare(
            "SELECT s.id
             FROM sessions s
             WHERE EXISTS (
                 SELECT 1
                 FROM events e
                 WHERE e.session_id = s.id
                   AND e.kind IN ('execution_started', 'execution_finished')
                   AND json_type(e.payload, '$.execution_id') = 'text'
                   AND json_extract(e.payload, '$.execution_id') != ''
                 GROUP BY json_extract(e.payload, '$.execution_id')
                 HAVING MAX(CASE WHEN e.kind = 'execution_started' THEN e.seq END) IS NOT NULL
                    AND (
                        MAX(CASE WHEN e.kind = 'execution_finished' THEN e.seq END) IS NULL
                        OR MAX(CASE WHEN e.kind = 'execution_started' THEN e.seq END)
                           > MAX(CASE WHEN e.kind = 'execution_finished' THEN e.seq END)
                    )
             ) OR EXISTS (
                 SELECT 1
                 FROM events e
                 WHERE e.session_id = s.id
                   AND e.kind IN ('process_started', 'process_exited')
                   AND json_type(e.payload, '$.id') = 'text'
                   AND json_extract(e.payload, '$.id') != ''
                 GROUP BY json_extract(e.payload, '$.id')
                 HAVING MAX(CASE WHEN e.kind = 'process_started' THEN e.seq END) IS NOT NULL
                    AND (
                        MAX(CASE WHEN e.kind = 'process_exited' THEN e.seq END) IS NULL
                        OR MAX(CASE WHEN e.kind = 'process_started' THEN e.seq END)
                           > MAX(CASE WHEN e.kind = 'process_exited' THEN e.seq END)
                    )
             ) OR EXISTS (
                 SELECT 1
                 FROM events e
                 WHERE e.session_id = s.id
                   AND e.kind IN ('decision_opened', 'decision_resolved')
                   AND json_type(e.payload, '$.decision_id') = 'text'
                   AND json_extract(e.payload, '$.decision_id') != ''
                 GROUP BY json_extract(e.payload, '$.decision_id')
                 HAVING MAX(CASE WHEN e.kind = 'decision_opened' THEN e.seq END) IS NOT NULL
                    AND (
                        MAX(CASE WHEN e.kind = 'decision_resolved' THEN e.seq END) IS NULL
                        OR MAX(CASE WHEN e.kind = 'decision_opened' THEN e.seq END)
                           > MAX(CASE WHEN e.kind = 'decision_resolved' THEN e.seq END)
                    )
             ) OR EXISTS (
                 SELECT 1
                 FROM events e
                 WHERE e.session_id = s.id
                   AND e.kind IN ('turn_started', 'turn_finished', 'turn_failed', 'turn_cancelled')
                   AND e.turn_id != ''
                 GROUP BY e.turn_id
                 HAVING MAX(CASE WHEN e.kind = 'turn_started' THEN e.seq END) IS NOT NULL
                    AND (
                        MAX(CASE WHEN e.kind IN ('turn_finished', 'turn_failed', 'turn_cancelled') THEN e.seq END) IS NULL
                        OR MAX(CASE WHEN e.kind = 'turn_started' THEN e.seq END)
                           > MAX(CASE WHEN e.kind IN ('turn_finished', 'turn_failed', 'turn_cancelled') THEN e.seq END)
                    )
             )
             ORDER BY s.rowid",
        )?;
        stmt.query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut locks = Vec::new();
    let mut pending = Vec::new();
    for id in ids {
        let Some(lock) = try_lock(&state, &id)? else {
            tracing::warn!(
                session_id = %id,
                "skipping recovery for locked session held by another writer"
            );
            continue;
        };
        let events = query_events(
            &db,
            "SELECT rowid,seq,turn_id,kind,payload,at FROM events \
             WHERE session_id=?1 AND kind IN ('execution_started','execution_finished','process_started','process_exited','decision_opened','decision_resolved','turn_started','turn_finished','turn_failed','turn_cancelled') \
             ORDER BY seq",
            [&id],
        )?;
        let execs = unfinished_executions(&events);
        let procs = unfinished_processes(&events);
        let decisions = unfinished_decisions(&events);
        let turns = unfinished_turns(&events);
        if execs.is_empty() && procs.is_empty() && decisions.is_empty() && turns.is_empty() {
            continue;
        }
        locks.push(lock);
        pending.push((id, execs, procs, decisions, turns));
    }
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let ts = now();
    let mut marked = Vec::with_capacity(pending.len());
    for (id, execs, procs, decisions, turns) in pending {
        let summary = RecoveredSession {
            session_id: id.clone(),
            executions: execs.len(),
            processes: procs.len(),
            decisions: decisions.len(),
            turns: turns.len(),
        };
        let mut seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id=?1",
            [&id],
            |r| r.get(0),
        )?;
        for (turn, payload) in execs {
            seq += 1;
            tx.execute(
                "INSERT INTO events(session_id,seq,turn_id,kind,payload,at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![id, seq, turn, "execution_finished", payload.to_string(), ts],
            )?;
            search::index_event(
                &tx,
                tx.last_insert_rowid(),
                "execution_finished",
                &turn,
                &payload,
            )?;
        }
        for (turn, payload) in procs {
            seq += 1;
            tx.execute(
                "INSERT INTO events(session_id,seq,turn_id,kind,payload,at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![id, seq, turn, "process_exited", payload.to_string(), ts],
            )?;
        }
        for (turn, payload) in decisions {
            seq += 1;
            tx.execute(
                "INSERT INTO events(session_id,seq,turn_id,kind,payload,at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![id, seq, turn, "decision_resolved", payload.to_string(), ts],
            )?;
        }
        for (turn, mut payload) in turns {
            payload["interrupted_by_restart"] = json!(true);
            let resumable:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM events s JOIN events u ON u.session_id=s.session_id AND u.turn_id=s.turn_id
                 WHERE s.session_id=?1 AND s.turn_id=?2 AND s.kind='turn_started' AND s.payload->>'kind'='message'
                 AND s.payload->>'from' IS NULL AND u.kind='user_message' AND u.payload->>'from' IS NULL)",
                params![id,turn],|r|r.get(0))?;
            if resumable {
                payload["can_continue"] = json!(true);
            }
            seq += 1;
            tx.execute(
                "INSERT INTO events(session_id,seq,turn_id,kind,payload,at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![id, seq, turn, "turn_failed", payload.to_string(), ts],
            )?;
        }
        marked.push(summary);
    }
    tx.commit()?;
    drop(locks);
    Ok(marked)
}

/// The `execution_finished` records, as (turn, payload), that close the
/// executions which started and never finished. Each repeats its start
/// record, so a program the user ran keeps its command. A call that was
/// never started is not an execution and stays in the history unmarked.
pub fn unfinished_executions(events: &[Event]) -> Vec<(String, Value)> {
    let mut pending: Vec<&Event> = Vec::new();
    for event in events {
        match event.kind.as_str() {
            "execution_started"
                if event.payload["execution_id"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty()) =>
            {
                pending.push(event);
            }
            "execution_finished" => {
                if let Some(id) = event.payload["execution_id"].as_str() {
                    pending.retain(|started| started.payload["execution_id"] != id);
                }
            }
            _ => {}
        }
    }
    pending
        .into_iter()
        .map(|started| {
            let mut payload = started.payload.clone();
            payload["unknown"] = json!(true);
            payload["output"] = json!(UNKNOWN);
            (started.turn.clone(), payload)
        })
        .collect()
}

/// The `process_exited` records, as (turn, payload), for background processes
/// whose `process_started` never saw a `process_exited`.
pub fn unfinished_processes(events: &[Event]) -> Vec<(String, Value)> {
    let mut pending: Vec<&Event> = Vec::new();
    for event in events {
        match event.kind.as_str() {
            "process_started"
                if event.payload["id"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty()) =>
            {
                pending.push(event);
            }
            "process_exited" => {
                if let Some(id) = event.payload["id"].as_str() {
                    pending.retain(|started| started.payload["id"] != id);
                }
            }
            _ => {}
        }
    }
    let ended_at = praxis_schedule::now_millis();
    pending
        .into_iter()
        .map(|started| {
            (
                started.turn.clone(),
                json!({
                    "id": started.payload["id"],
                    "exitCode": Value::Null,
                    "ended_at": ended_at,
                    "unknown": true,
                }),
            )
        })
        .collect()
}

/// The `decision_resolved` records, as (turn, payload), for decisions whose
/// `decision_opened` never saw a `decision_resolved`.
fn unfinished_decisions(events: &[Event]) -> Vec<(String, Value)> {
    let mut pending: Vec<&Event> = Vec::new();
    for event in events {
        match event.kind.as_str() {
            "decision_opened"
                if event.payload["decision_id"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty()) =>
            {
                pending.push(event);
            }
            "decision_resolved" => {
                if let Some(id) = event.payload["decision_id"].as_str() {
                    pending.retain(|opened| opened.payload["decision_id"] != id);
                }
            }
            _ => {}
        }
    }
    pending
        .into_iter()
        .map(|opened| {
            (
                opened.turn.clone(),
                json!({
                    "decision_id": opened.payload["decision_id"],
                    "source": "restart",
                    "accepted": false,
                    "reason": "interrupted by daemon restart",
                }),
            )
        })
        .collect()
}

/// The `turn_failed` records, as (turn, payload), for turns whose
/// `turn_started` never saw a terminal turn event.
fn unfinished_turns(events: &[Event]) -> Vec<(String, Value)> {
    let mut pending: Vec<&Event> = Vec::new();
    for event in events {
        match event.kind.as_str() {
            "turn_started" if !event.turn.is_empty() => {
                pending.push(event);
            }
            "turn_finished" | "turn_failed" | "turn_cancelled" => {
                pending.retain(|started| started.turn != event.turn);
            }
            _ => {}
        }
    }
    pending
        .into_iter()
        .map(|started| {
            (
                started.turn.clone(),
                json!({"reason": "interrupted by daemon restart"}),
            )
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct JobRow {
    pub id: String,
    pub session_id: String,
    pub turn_id: String,
    pub name: Option<String>,
    pub command: String,
    pub cwd: String,
    pub state: String,
    pub pid: Option<u32>,
    pub output_id: String,
    pub log_path: String,
    pub exit_code: Option<i64>,
    pub reason: Option<String>,
    pub stopped_by: Option<String>,
    pub wake: bool,
    pub wake_status: String,
    pub wake_seq: Option<i64>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
}

const JOB_COLUMNS: &str = "id, session_id, turn_id, name, command, cwd, state, pid, output_id, log_path, exit_code, reason, stopped_by, wake, wake_status, wake_seq, created_at, started_at, ended_at";

fn job_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<JobRow> {
    let pid: Option<i64> = row.get(7)?;
    let wake: i64 = row.get(13)?;
    Ok(JobRow {
        id: row.get(0)?,
        session_id: row.get(1)?,
        turn_id: row.get(2)?,
        name: row.get(3)?,
        command: row.get(4)?,
        cwd: row.get(5)?,
        state: row.get(6)?,
        pid: pid.and_then(|v| u32::try_from(v).ok()),
        output_id: row.get(8)?,
        log_path: row.get(9)?,
        exit_code: row.get(10)?,
        reason: row.get(11)?,
        stopped_by: row.get(12)?,
        wake: wake != 0,
        wake_status: row.get(14)?,
        wake_seq: row.get(15)?,
        created_at: row.get(16)?,
        started_at: row.get(17)?,
        ended_at: row.get(18)?,
    })
}

pub fn new_job_id() -> String {
    new_id()
}

pub fn register_job_artifact(
    state: &Path,
    session_id: &str,
    output_id: &str,
    relative_path: &str,
    size: u64,
) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "INSERT OR REPLACE INTO artifacts(id, session_id, path, size) VALUES(?1, ?2, ?3, ?4)",
        params![output_id, session_id, relative_path, size as i64],
    )?;
    Ok(())
}

pub fn update_artifact_size_in(
    state: &Path,
    session_id: &str,
    output_id: &str,
    size: u64,
) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "UPDATE artifacts SET size=?3 WHERE session_id=?1 AND id=?2",
        params![session_id, output_id, size as i64],
    )?;
    Ok(())
}

pub fn insert_job(state: &Path, row: &JobRow) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "INSERT INTO jobs(id, session_id, turn_id, name, command, cwd, state, pid, output_id, log_path, exit_code, reason, stopped_by, wake, wake_status, wake_seq, created_at, started_at, ended_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        params![
            row.id,
            row.session_id,
            row.turn_id,
            row.name,
            row.command,
            row.cwd,
            row.state,
            row.pid.map(i64::from),
            row.output_id,
            row.log_path,
            row.exit_code,
            row.reason,
            row.stopped_by,
            if row.wake { 1i64 } else { 0i64 },
            row.wake_status,
            row.wake_seq,
            row.created_at,
            row.started_at,
            row.ended_at,
        ],
    )?;
    Ok(())
}

pub fn mark_job_running(state: &Path, id: &str, pid: u32, started_at: i64) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "UPDATE jobs SET state='running', pid=?2, started_at=?3 WHERE id=?1 AND state='starting'",
        params![id, i64::from(pid), started_at],
    )?;
    Ok(())
}

pub enum JobEnd<'a> {
    StartFailed(&'a str),
    Exited(i64),
    Stopped(&'a str, Option<&'a str>),
}

pub fn settle_job(
    state: &Path,
    id: &str,
    end: JobEnd<'_>,
    notify: impl FnOnce(&Event),
) -> Result<Option<JobRow>> {
    let _order = ORDER.lock().unwrap();
    let mut db = open_state(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let ended_at = praxis_schedule::now_millis();
    let changed = match end {
        JobEnd::StartFailed(reason) => tx.execute(
            "UPDATE jobs SET state='failed', reason=?2, wake_status='none', ended_at=?3
             WHERE id=?1 AND state='starting'",
            params![id, reason, ended_at],
        )?,
        JobEnd::Exited(code) => tx.execute(
            "UPDATE jobs SET state=?2, exit_code=?3, ended_at=?4, wake_status=CASE WHEN wake=1 THEN 'pending' ELSE 'none' END
             WHERE id=?1 AND state IN ('starting', 'running')",
            params![id, if code == 0 { "succeeded" } else { "failed" }, code, ended_at],
        )?,
        JobEnd::Stopped(by, reason) => tx.execute(
            "UPDATE jobs SET state='stopped', stopped_by=?2, reason=COALESCE(?3, reason), wake_status='skipped', ended_at=?4
             WHERE id=?1 AND state IN ('starting', 'running')",
            params![id, by, reason, ended_at],
        )?,
    };
    if changed == 0 {
        return Ok(None);
    }
    // Recovery only scans active jobs. A terminal row must already have its watch event.
    let row = get_job_db(&tx, id)?.ok_or("missing updated job")?;
    let event = insert_event_db(
        &tx,
        &row.session_id,
        &row.turn_id,
        "job_exited",
        &job_exit_payload(&row),
    )?;
    tx.commit()?;
    notify(&event);
    Ok(Some(row))
}

fn get_job_db(db: &Connection, id: &str) -> Result<Option<JobRow>> {
    Ok(db
        .query_row(
            &format!("SELECT {JOB_COLUMNS} FROM jobs WHERE id=?1"),
            [id],
            job_from_row,
        )
        .optional()?)
}

pub fn get_job(state: &Path, id: &str) -> Result<Option<JobRow>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    get_job_db(&db, id)
}

pub fn resolve_job(
    state: &Path,
    reference: &str,
    session_scope: Option<&str>,
) -> Result<Option<JobRow>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    if let Some(row) = get_job_db(&db, reference)? {
        return Ok(Some(row));
    }
    let matches = if let Some(session_id) = session_scope {
        let mut stmt = db.prepare(&format!(
            "SELECT {JOB_COLUMNS} FROM jobs WHERE name=?1 AND session_id=?2 ORDER BY created_at DESC"
        ))?;
        stmt.query_map(params![reference, session_id], job_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        let mut stmt = db.prepare(&format!(
            "SELECT {JOB_COLUMNS} FROM jobs WHERE name=?1 ORDER BY created_at DESC"
        ))?;
        stmt.query_map([reference], job_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.into_iter().next()),
        _ => {
            let candidates = matches
                .iter()
                .map(|row| format!("{} ({}, {})", row.id, row.session_id, row.state))
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!("ambiguous job name '{reference}': {candidates}").into())
        }
    }
}

pub fn list_jobs(
    state: &Path,
    session_filter: Option<&str>,
    state_filter: Option<&str>,
) -> Result<Vec<JobRow>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut sql = format!("SELECT {JOB_COLUMNS} FROM jobs WHERE 1=1");
    let mut owned_params: Vec<String> = Vec::new();
    if let Some(session_id) = session_filter {
        owned_params.push(session_id.to_owned());
        sql.push_str(&format!(" AND session_id=?{}", owned_params.len()));
    }
    if let Some(st) = state_filter {
        owned_params.push(st.to_owned());
        sql.push_str(&format!(" AND state=?{}", owned_params.len()));
    }
    sql.push_str(" ORDER BY created_at DESC, id DESC");
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map(
            rusqlite::params_from_iter(owned_params.iter()),
            job_from_row,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn job_exit_payload(row: &JobRow) -> Value {
    json!({
        "id": row.id,
        "name": row.name,
        "state": row.state,
        "exitCode": row.exit_code,
        "reason": row.reason,
        "stoppedBy": row.stopped_by,
        "wake": row.wake,
        "wakeStatus": row.wake_status,
        "ended_at": row.ended_at,
    })
}

pub fn recover_jobs(state: &Path) -> Result<Vec<JobRow>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let mut db = connect(&state.canonicalize()?)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut stmt = tx.prepare(&format!(
        "SELECT {JOB_COLUMNS} FROM jobs WHERE state IN ('starting', 'running')"
    ))?;
    let mut rows = stmt
        .query_map([], job_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ended_at = praxis_schedule::now_millis();
    for row in &mut rows {
        tx.execute(
            "UPDATE jobs SET state='interrupted', reason='进程状态未知', ended_at=?2
             WHERE id=?1 AND state IN ('starting', 'running')",
            params![row.id, ended_at],
        )?;

        row.state = "interrupted".into();
        row.reason = Some("进程状态未知".into());
        row.ended_at = Some(ended_at);
        insert_event_db(
            &tx,
            &row.session_id,
            &row.turn_id,
            "job_exited",
            &job_exit_payload(row),
        )?;
    }
    tx.commit()?;
    Ok(rows)
}

pub fn pending_job_wakes(state: &Path) -> Result<Vec<JobRow>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(&format!(
        "SELECT {JOB_COLUMNS} FROM jobs
         WHERE wake=1 AND wake_status='pending' AND state IN ('succeeded', 'failed')
         ORDER BY ended_at ASC, created_at ASC"
    ))?;
    let rows = stmt
        .query_map([], job_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn set_job_wake_delivered(state: &Path, id: &str, seq: i64) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "UPDATE jobs SET wake_status='delivered', wake_seq=?2 WHERE id=?1",
        params![id, seq],
    )?;
    Ok(())
}

pub fn set_job_wake_skipped(state: &Path, id: &str) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "UPDATE jobs SET wake_status='skipped' WHERE id=?1 AND wake_status='pending'",
        [id],
    )?;
    Ok(())
}

/// First `inbox_queued` seq on `session_id` with exact `payload.from` delivery identity.
pub fn find_inbox_event_by_from(state: &Path, session_id: &str, from: &str) -> Result<Option<i64>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "SELECT seq FROM events
             WHERE session_id=?1 AND kind='inbox_queued' AND json_extract(payload, '$.from')=?2
             ORDER BY seq ASC LIMIT 1",
            params![session_id, from],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn find_job_wake_event(state: &Path, session_id: &str, job_id: &str) -> Result<Option<i64>> {
    find_inbox_event_by_from(state, session_id, &format!("job:{job_id}"))
}

#[derive(Clone, Debug)]
pub struct ArtifactRow {
    pub id: String,
    pub session_id: String,
    pub path: String,
    pub size: u64,
    pub name: Option<String>,
    pub mime: Option<String>,
    pub turn_id: Option<String>,
    pub sha256: Option<String>,
    pub created_at: Option<i64>,
}

const ARTIFACT_COLUMNS: &str =
    "id, session_id, path, size, name, mime, turn_id, sha256, created_at";

fn artifact_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArtifactRow> {
    let size: i64 = row.get(3)?;
    Ok(ArtifactRow {
        id: row.get(0)?,
        session_id: row.get(1)?,
        path: row.get(2)?,
        size: size.max(0) as u64,
        name: row.get(4)?,
        mime: row.get(5)?,
        turn_id: row.get(6)?,
        sha256: row.get(7)?,
        created_at: row.get(8)?,
    })
}

pub struct WebSearchRow {
    pub seq: i64,
    pub at: String,
    pub ok: bool,
    pub event: praxis_protocol::values::WebSearchEvent,
}

pub fn list_web_searches(
    state: &Path,
    session_id: &str,
    before: Option<i64>,
    limit: usize,
) -> Result<(Vec<WebSearchRow>, bool, Option<i64>)> {
    if !state.join("history.db").exists() {
        return Ok((Vec::new(), false, None));
    }
    let db = connect(&state.canonicalize()?)?;
    let cap = limit.clamp(1, 100);
    let mut stmt = db.prepare(
        "SELECT seq, at, kind, payload FROM events
         WHERE session_id=?1
           AND kind IN ('web_search_result', 'web_search_failed')
           AND (?2 IS NULL OR seq < ?2)
         ORDER BY seq DESC
         LIMIT ?3",
    )?;
    let mut rows = Vec::new();
    let iter = stmt.query_map(params![session_id, before, (cap + 1) as i64], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    for item in iter {
        let (seq, at, kind, payload) = item?;
        if let Ok(event) = serde_json::from_str::<praxis_protocol::values::WebSearchEvent>(&payload)
        {
            rows.push(WebSearchRow {
                seq,
                at,
                ok: kind == "web_search_result" && event.error.is_none(),
                event,
            });
        }
    }
    let has_more = rows.len() > cap;
    if has_more {
        rows.truncate(cap);
    }
    let next_before = has_more.then(|| rows.last().map(|r| r.seq)).flatten();
    Ok((rows, has_more, next_before))
}

pub fn list_artifacts(
    state: &Path,
    session_id: &str,
    turn_id: Option<&str>,
) -> Result<Vec<ArtifactRow>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    if let Some(turn_id) = turn_id {
        let mut stmt = db.prepare(&format!(
            "SELECT {ARTIFACT_COLUMNS} FROM artifacts
             WHERE session_id=?1 AND turn_id=?2 AND name IS NOT NULL
             ORDER BY COALESCE(created_at, 0) ASC, id ASC"
        ))?;
        Ok(stmt
            .query_map(params![session_id, turn_id], artifact_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    } else {
        let mut stmt = db.prepare(&format!(
            "SELECT {ARTIFACT_COLUMNS} FROM artifacts
             WHERE session_id=?1 AND name IS NOT NULL
             ORDER BY COALESCE(created_at, 0) ASC, id ASC"
        ))?;
        Ok(stmt
            .query_map([session_id], artifact_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

pub fn get_artifact(state: &Path, session_id: &str, id: &str) -> Result<Option<ArtifactRow>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            &format!("SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE session_id=?1 AND id=?2"),
            params![session_id, id],
            artifact_from_row,
        )
        .optional()?)
}

pub fn find_artifact(
    state: &Path,
    id: &str,
    session_scope: Option<&str>,
) -> Result<Option<ArtifactRow>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    if let Some(session_id) = session_scope {
        return get_artifact(state, session_id, id);
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(&format!(
        "SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE id=?1 ORDER BY COALESCE(created_at, 0) ASC"
    ))?;
    let rows = stmt
        .query_map([id], artifact_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    match rows.len() {
        0 => Ok(None),
        1 => Ok(rows.into_iter().next()),
        _ => {
            let candidates = rows
                .iter()
                .map(|row| row.session_id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!("ambiguous artifact id '{id}' across sessions: {candidates}").into())
        }
    }
}

pub struct PublishedResultRow<'a> {
    pub id: &'a str,
    pub session_id: &'a str,
    pub turn_id: &'a str,
    pub title: &'a str,
    pub text: &'a str,
    pub files_json: &'a str,
    pub created_at: i64,
}

pub fn insert_published_result(state: &Path, row: &PublishedResultRow<'_>) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "INSERT INTO published_results(id, session_id, turn_id, title, text, files_json, created_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            row.id,
            row.session_id,
            row.turn_id,
            row.title,
            row.text,
            row.files_json,
            row.created_at
        ],
    )?;
    Ok(())
}

/// Select the winner after acquiring the SQLite writer, including time spent
/// waiting for other sessions. The event itself is the unique receipt.
pub fn resolve_decision(
    state: &Path,
    session: &str,
    turn: &str,
    id: &str,
    choose: impl FnOnce() -> Value,
    notify: impl FnOnce(&Event),
) -> Result<Event> {
    let _order = ORDER.lock().unwrap();
    let mut db = connect(&state.canonicalize()?)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE session_id=?1 AND turn_id=?2
         AND kind='decision_opened' AND json_extract(payload,'$.decision_id')=?3)",
        params![session, turn, id],
        |row| row.get::<_, bool>(0),
    )? {
        return Err("missing decision request".into());
    }
    let mut payload = choose();
    payload["decision_id"] = json!(id);
    let event = insert_event_db(&tx, session, turn, "decision_resolved", &payload)?;
    tx.commit()?;
    notify(&event);
    Ok(event)
}

pub fn decision_result(state: &Path, session_id: &str, decision_id: &str) -> Result<Option<Value>> {
    let db = connect(&state.canonicalize()?)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT payload FROM events WHERE session_id=?1 AND kind='decision_resolved'
             AND json_extract(payload,'$.decision_id')=?2",
            params![session_id, decision_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw.map(|text| serde_json::from_str(&text)).transpose()?)
}

pub fn latest_panel(state: &Path, session_id: &str, panel_id: &str) -> Result<Option<Value>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT payload FROM events
             WHERE session_id=?1 AND kind='ui_panel' AND json_extract(payload, '$.id')=?2
             ORDER BY seq DESC LIMIT 1",
            params![session_id, panel_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw.map(|text| serde_json::from_str(&text)).transpose()?)
}

pub fn list_panels(state: &Path, session_id: &str) -> Result<Vec<Value>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = connect(&state.canonicalize()?)?;
    let mut stmt = db.prepare(
        "SELECT payload FROM events
         WHERE session_id=?1 AND kind='ui_panel'
         ORDER BY seq ASC",
    )?;
    let rows = stmt
        .query_map([session_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut by_id = std::collections::HashMap::<String, Value>::new();
    let mut order = Vec::<String>::new();
    for raw in rows {
        if let Ok(value) = serde_json::from_str::<Value>(&raw)
            && let Some(id) = value["id"].as_str()
        {
            if !by_id.contains_key(id) {
                order.push(id.to_owned());
            }
            by_id.insert(id.to_owned(), value);
        }
    }
    Ok(order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect())
}

pub struct HandoffRecord<'a> {
    pub id: &'a str,
    pub session_id: &'a str,
    pub through_seq: i64,
    pub before_count: i64,
    pub after_count: i64,
    pub format: &'a str,
    pub payload: &'a str,
    pub created_at: i64,
}

pub fn save_handoff(state: &Path, record: &HandoffRecord<'_>) -> Result<()> {
    let db = connect(&state.canonicalize()?)?;
    db.execute(
        "INSERT INTO handoffs (id, session_id, through_seq, before_count, after_count, format, payload, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            record.id,
            record.session_id,
            record.through_seq,
            record.before_count,
            record.after_count,
            record.format,
            record.payload,
            record.created_at
        ],
    )?;
    Ok(())
}

pub fn load_handoff(state: &Path, id: &str) -> Result<Option<(String, String)>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = connect(&state.canonicalize()?)?;
    Ok(db
        .query_row(
            "SELECT session_id, payload FROM handoffs WHERE id=?1",
            [id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?)
}

pub struct Session {
    pub db: PooledConnection,
    pub workspace: PathBuf,
    pub state: PathBuf,
    pub session: String,
    pub seq: i64,
    pub executions: i64,
    pub lock: Option<SessionLock>,
}
impl Session {
    pub fn create(
        workspace: &Path,
        state: &Path,
        config: &SessionConfig,
        body: &Value,
        parent_session: Option<&str>,
        bot: Option<(&str, &str, bool)>,
        allocate: impl FnOnce(&Connection, Option<&str>) -> Result<Option<String>>,
    ) -> Result<Self> {
        fs::create_dir_all(state)?;
        // Sessions, tool output and logs are private to the user.
        fs::set_permissions(state, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let state = state.canonicalize()?;
        let workspace = workspace.canonicalize()?;
        let project = project_key(&workspace)?;
        let mut db = connect(&state)?;
        let session = new_id();
        let lock = lock(&state, &session)?;
        // Immediate: the free nicknames are read and one is taken under the same write lock.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO snapshots(id,session_id,body) VALUES (?1,?1,?2)",
            params![session, body.to_string()],
        )?;
        let config = serde_json::to_string(config)?;
        let (name, instructions, workspace_bot) = match bot {
            Some((name, instructions, local)) => (Some(name.to_owned()), Some(instructions), local),
            None => (allocate(&tx, parent_session)?, None, false),
        };
        tx.execute(
            "INSERT INTO sessions(id,workspace,project,config,snapshot_id,parent_session,name,bot_instructions,workspace_bot,manual_name) \
             VALUES (?1,?2,?3,?4,?1,?5,?6,?7,?8,?7 IS NOT NULL)",
            params![
                session,
                workspace.to_str().ok_or("non UTF-8 workspace")?,
                project,
                config,
                parent_session,
                name,
                instructions,
                workspace_bot
            ],
        )?;
        tx.commit()?;
        Ok(Self {
            db,
            workspace,
            state,
            session,
            seq: 0,
            executions: 0,
            lock: Some(lock),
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
            executions,
            lock,
        })
    }
}
// The session writer lock spans this lookup, execution_started and the kernel call.
// Foreground recovery marks unfinished executions unknown without a daemon turn_failed.
// A successful turn closes the retry window. Providers may reuse ids afterwards.
pub fn interrupted_tool_call(db: &Connection, session: &str, id: &str) -> Result<Option<Value>> {
    let prior: Option<String> = db.query_row(
            "SELECT payload FROM events WHERE session_id=?1
             AND seq > COALESCE((SELECT MAX(seq) FROM events WHERE session_id=?1 AND kind='turn_finished'), 0)
             AND ((kind='execution_finished' AND payload->>'unknown'=1)
                  OR turn_id IN (SELECT turn_id FROM events WHERE session_id=?1 AND kind='turn_failed'
                                 AND payload->>'interrupted_by_restart'=1))
             AND kind IN ('execution_started','execution_finished')
             AND json_extract(payload,'$.execution_id') IS NOT NULL
             AND json_extract(payload,'$.call_id')=?2 ORDER BY seq DESC LIMIT 1",
            params![session, id], |row| row.get(0),
        ).optional()?;
    Ok(prior.map(|raw| serde_json::from_str(&raw)).transpose()?)
}

/// The events a turn replays. `open` also takes the turn that has not
/// ended yet.
pub fn restore_events(
    db: &Connection,
    session: &str,
    after: i64,
    open: bool,
) -> Result<Vec<Event>> {
    query_events(
        db,
        "SELECT rowid,seq,turn_id,kind,payload,at FROM events AS e WHERE e.session_id=?1 \
             AND e.seq>=?2 AND e.kind IN ('plan_approved','user_message','model_output','execution_finished','turn_failed','turn_cancelled') \
             AND (?3 OR e.turn_id IN (SELECT turn_id FROM events WHERE session_id=?1 AND (kind IN ('turn_finished','turn_cancelled','turn_failed') OR (kind='execution_finished' AND json_extract(payload,'$.unknown')=1)))) \
             ORDER BY e.seq",
        params![session, after, open],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    impl Session {
        pub(super) fn event_in(&mut self, turn: &str, kind: &str, payload: &Value) -> Result<()> {
            self.seq = publish_on(&mut self.db, &self.session, turn, kind, payload, |_| {})?.seq;
            Ok(())
        }
    }
    fn recover(state: &Path) -> Result<Vec<String>> {
        Ok(recover_detailed(state)?
            .into_iter()
            .map(|item| item.session_id)
            .collect())
    }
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
        history: Session,
    }

    fn fixture() -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let workspace = root.path().join("work");
        fs::create_dir_all(&workspace).unwrap();
        let history = Session::create(
            &workspace,
            &state,
            &SessionConfig::default(),
            &json!({}),
            None,
            None,
            |_, _| Ok(None),
        )
        .unwrap();
        Fixture {
            state: history.state.clone(),
            history,
            _root: root,
        }
    }

    #[test]
    fn activity_prefers_the_last_reply_over_newer_events() {
        let fx = fixture();
        let id = &fx.history.session;
        let activity = || brief(&fx.state, id).unwrap().last_activity_at;
        assert_eq!(activity(), None);
        let db = connect(&fx.state).unwrap();
        let insert = |turn: &str, kind: &str, payload: Value, at: &str| {
            db.execute(
                "INSERT INTO events(session_id,seq,turn_id,kind,payload,at)
                 SELECT ?1,coalesce(max(seq),0)+1,?2,?3,?4,?5 FROM events WHERE session_id=?1",
                params![id, turn, kind, payload.to_string(), at],
            )
            .unwrap();
        };
        insert(
            "t1",
            "user_message",
            json!({"content":"first"}),
            "2026-01-01T00:00:00Z",
        );
        assert_eq!(activity(), Some(1767225600));
        insert(
            "t1",
            "turn_finished",
            json!({"text":"reply"}),
            "2026-01-01T01:00:01+01:00",
        );
        for (turn, kind, payload) in [
            ("compact-1", "turn_finished", json!({"text":"summary"})),
            ("t2", "user_message", json!({"content":"next"})),
            ("t2", "turn_finished", json!({"text":""})),
            ("t2", "session_subtitle", json!({"text":"title"})),
        ] {
            insert(turn, kind, payload, "2026-01-01T00:00:02Z");
        }
        assert_eq!(activity(), Some(1767225601));
    }

    #[test]
    fn board_cost_excludes_unpriced_totals() {
        let fx = fixture();
        let id = &fx.history.session;
        for (price, total) in [(Some(1.), Some(1.)), (Some(2.), Some(3.)), (None, None)] {
            append(
                &fx.state,
                id,
                "t",
                "model_usage",
                &json!({"cost_usd":price}),
            )
            .unwrap();
            assert_eq!(brief(&fx.state, id).unwrap().own_cost_usd, total);
        }
    }

    #[test]
    fn usage_windows_count_events_by_their_time() {
        let fx = fixture();
        let session = fx.history.session.clone();
        let now = 1_000_000_000_000_i64;
        let min = 60_000;
        let events = [
            (Some(now - 30 * min), 100, Some(0.01)),
            (Some(now - 90 * min), 200, Some(0.02)),
            (Some(now - 180 * min), 400, None),
            (Some(now - 3 * 24 * 60 * min), 800, Some(0.08)),
            (None, 1600, Some(0.16)),
        ];
        for (at, input, cost) in events {
            let payload = json!({"at": at, "input_tokens": input, "cost_usd": cost});
            append(&fx.state, &session, "t1", "model_usage", &payload).unwrap();
        }
        let windows = usage_windows(&fx.state, None, now).unwrap();
        let got: Vec<_> = windows
            .iter()
            .map(|w| (w.window.as_str(), w.requests, w.input_tokens, w.cost_usd))
            .collect();
        assert_eq!(
            got,
            [
                ("1h", 1, 100, Some(0.01)),
                ("2h", 2, 300, Some(0.03)),
                ("5h", 3, 700, None),
                ("24h", 3, 700, None),
                ("7d", 4, 1500, None),
                ("31d", 4, 1500, None),
                ("all", 5, 3100, None),
            ]
        );
        let project = summaries(None, &fx.state, true).unwrap()[0].project.clone();
        let own = usage_windows(&fx.state, Some(&[project]), now).unwrap();
        assert_eq!(own.last().unwrap().requests, 5);
        let none = usage_windows(&fx.state, Some(&[]), now).unwrap();
        assert!(none.iter().all(|w| w.requests == 0));
    }

    #[test]
    fn auto_restart_requires_active_auto_and_empty_inbox() {
        let mut fx = fixture();
        let h = &mut fx.history;
        let candidates = || restartable_auto_sessions(&fx.state).unwrap();
        h.event_in("goal", "goal_set", &json!({"text": "work"}))
            .unwrap();
        assert!(candidates().is_empty());
        h.event_in("auto", "auto_started", &json!({"budget": {}}))
            .unwrap();
        h.event_in("auto", "auto_stopped", &json!({})).unwrap();
        assert!(candidates().is_empty());
        h.event_in("auto", "auto_started", &json!({"budget": {}}))
            .unwrap();
        h.event_in("t1", "turn_started", &json!({})).unwrap();
        assert_eq!(candidates(), vec![h.session.clone()]);
        connect(&fx.state)
            .unwrap()
            .execute(
                "INSERT INTO sessions(id, workspace, config, snapshot_id, parent_session)
             SELECT 'child', workspace, config, snapshot_id, id FROM sessions WHERE id=?1",
                [&h.session],
            )
            .unwrap();
        h.event_in(
            "inbox",
            "inbox_queued",
            &json!({"paused": true, "from": "child"}),
        )
        .unwrap();
        assert_eq!(candidates(), vec![h.session.clone()]);
        h.event_in("inbox", "inbox_queued", &json!({"paused": true}))
            .unwrap();
        assert!(candidates().is_empty());
    }

    #[test]
    fn recover_closes_unpaired_decisions_and_turns() {
        let mut fx = fixture();
        let id = fx.history.session.clone();
        let h = &mut fx.history;
        h.event_in("t1", "turn_started", &json!({})).unwrap();
        h.event_in("t1", "turn_finished", &json!({})).unwrap();
        h.event_in(
            "t1",
            "decision_opened",
            &json!({"decision_id": "d1", "summary": "done"}),
        )
        .unwrap();
        h.event_in(
            "t1",
            "decision_resolved",
            &json!({"decision_id": "d1", "accepted": true}),
        )
        .unwrap();
        h.event_in("t2", "turn_started", &json!({})).unwrap();
        h.event_in(
            "t2",
            "decision_opened",
            &json!({"decision_id": "d2", "summary": "pending"}),
        )
        .unwrap();
        let before = h.seq;
        let state = fx.state.clone();
        drop(fx.history);

        assert_eq!(recover(&state).unwrap(), std::slice::from_ref(&id));
        let events = read(&state, &id, before).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "decision_resolved");
        assert_eq!(events[0].turn, "t2");
        assert_eq!(events[0].payload["decision_id"], "d2");
        let duplicate = resolve_decision(
            &state,
            &id,
            "t2",
            "d2",
            || json!({"accepted": true}),
            |_| panic!("duplicate resolution notified"),
        );
        assert!(duplicate.is_err());
        assert_eq!(events[0].payload["source"], "restart");
        assert_eq!(
            decision_result(&state, &id, "d2").unwrap().unwrap(),
            events[0].payload
        );
        assert_eq!(events[0].payload["accepted"], false);
        assert_eq!(events[0].payload["reason"], "interrupted by daemon restart");
        assert_eq!(events[1].kind, "turn_failed");
        assert_eq!(events[1].turn, "t2");
        assert_eq!(events[1].payload["reason"], "interrupted by daemon restart");
        assert!(recover(&state).unwrap().is_empty());
    }

    #[test]
    fn cancelled_holder_turn_withdraws_only_its_notifies() {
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
        insert_notify(
            &fx.state,
            NewNotify {
                automatic: false,
                holder: &id,
                depth: 0,
                target: &id,
                source_seq: None,
                turn_id: Some("t1"),
                holder_turn: Some("p2"),
            },
        )
        .unwrap();
        fx.history
            .event_in("p1", "turn_cancelled", &json!({"reason":"cancelled"}))
            .unwrap();
        let notes = take_notifies(&fx.state, &id, "t1", true).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].holder_turn.as_deref(), Some("p2"));

        insert_notify(
            &fx.state,
            NewNotify {
                automatic: true,
                holder: &id,
                depth: 0,
                target: &id,
                source_seq: None,
                turn_id: Some("t1"),
                holder_turn: Some("p3"),
            },
        )
        .unwrap();
        clear_notifies_for_turn(&fx.state, &id, "p3").unwrap();
        assert!(
            take_notifies(&fx.state, &id, "t1", true)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn cancelled_holder_turn_matches_the_holder_session_not_the_target() {
        let fx = fixture();
        let target = fx.history.session.clone();
        publish(
            &fx.state,
            &target,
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
                holder: "parent-session",
                depth: 1,
                target: &target,
                source_seq: None,
                turn_id: Some("t1"),
                holder_turn: Some("p1"),
            },
        )
        .unwrap();
        insert_notify(
            &fx.state,
            NewNotify {
                automatic: true,
                holder: "other-holder",
                depth: 1,
                target: &target,
                source_seq: None,
                turn_id: Some("t1"),
                holder_turn: Some("p1"),
            },
        )
        .unwrap();
        publish(
            &fx.state,
            "parent-session",
            "p1",
            "turn_cancelled",
            &json!({"reason":"cancelled"}),
            |_| {},
        )
        .unwrap();
        let notes = take_notifies(&fx.state, &target, "t1", true).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].holder, "other-holder");
        assert_eq!(notes[0].holder_turn.as_deref(), Some("p1"));

        insert_notify(
            &fx.state,
            NewNotify {
                automatic: true,
                holder: "other-holder",
                depth: 1,
                target: &target,
                source_seq: None,
                turn_id: Some("t1"),
                holder_turn: Some("p9"),
            },
        )
        .unwrap();
        clear_notifies_for_turn(&fx.state, "other-holder", "p9").unwrap();
        // A completed turn retains automatic reminders until the holder consumes them.
        let remaining = take_notifies(&fx.state, &target, "t1", true).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].holder_turn.as_deref(), Some("p1"));
        consume_reminder(&fx.state, "other-holder", &target, "t1").unwrap();
        assert!(
            take_notifies(&fx.state, &target, "t1", true)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn take_notifies_consumes_rows_once() {
        let fx = fixture();
        let id = fx.history.session.clone();
        for n in 0..8 {
            insert_notify(
                &fx.state,
                NewNotify {
                    automatic: false,
                    holder: &format!("asker-{n}"),
                    depth: 0,
                    target: &id,
                    source_seq: None,
                    turn_id: Some("t1"),
                    holder_turn: None,
                },
            )
            .unwrap();
        }
        let consumed: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let got = take_notifies(&fx.state, &id, "t1", true).unwrap();
                    consumed.fetch_add(got.len(), std::sync::atomic::Ordering::Relaxed);
                });
            }
        });
        assert_eq!(consumed.load(std::sync::atomic::Ordering::Relaxed), 8);
        assert!(
            take_notifies(&fx.state, &id, "t1", true)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn schedule_runs_and_read_positions_upgrade_from_v16_and_initialize_together() -> Result<()> {
        for upgrade in [false, true] {
            let root = tempfile::tempdir()?;
            let state = root.path();
            if upgrade {
                let db = Connection::open(state.join("history.db"))?;
                for step in &MIGRATIONS[..14] {
                    db.execute_batch(step)?;
                }
                db.execute_batch(
                    "INSERT INTO sessions(id,workspace,project,config,snapshot_id)
                     VALUES ('s','/work','/work','{}','snap');
                     INSERT INTO events(session_id,seq,turn_id,kind,payload)
                     VALUES ('s',4,'t','turn_finished','{}');",
                )?;
            }
            let db = connect(state)?;
            assert_eq!(
                db.query_row("PRAGMA user_version", [], |r| r.get::<_, usize>(0))?,
                MIGRATIONS.len() + 2
            );
            db.prepare("SELECT scheduled_at, seq FROM schedule_runs")?;
            db.prepare("SELECT read_through FROM sessions")?;
            if upgrade {
                assert_eq!(unread(&db, "s")?, (None, 0));
                db.execute("INSERT INTO events(session_id,seq,turn_id,kind,payload) VALUES ('s',5,'next','turn_finished','{}')", [])?;
                assert_eq!(unread(&db, "s")?, (Some(5), 1));
            }
        }
        Ok(())
    }

    #[test]
    fn job_exit_and_watch_event_commit_together() -> Result<()> {
        let fx = fixture();
        let session = &fx.history.session;
        let db = open_state(&fx.state)?;
        db.execute(
            "INSERT INTO jobs(id,session_id,turn_id,command,cwd,state,output_id,log_path,wake,created_at)
             VALUES ('j',?1,'t','true','.','running','out','log',1,1)",
            [session],
        )?;
        db.execute_batch(
            "CREATE TRIGGER reject_exit BEFORE INSERT ON events WHEN NEW.kind='job_exited'
             BEGIN SELECT RAISE(ABORT, 'reject exit'); END;",
        )?;
        drop(db);
        let settle = || settle_job(&fx.state, "j", JobEnd::Exited(0), |_| {});
        assert!(settle().is_err());
        let row = get_job(&fx.state, "j")?.unwrap();
        assert_eq!(row.state, "running");
        assert_eq!(row.wake_status, "none");
        open_state(&fx.state)?.execute_batch("DROP TRIGGER reject_exit")?;
        assert_eq!(settle()?.unwrap().wake_status, "pending");
        assert!(settle()?.is_none());
        assert!(recover_jobs(&fx.state)?.is_empty());
        let events = watch_events_since(&fx.state, session, 0)?;
        let mut exits = events.iter().filter(|event| event.kind == "job_exited");
        let exit = exits.next().unwrap();
        assert_eq!(exit.payload["id"], "j");
        assert_eq!(exit.payload["state"], "succeeded");
        assert!(exits.next().is_none());
        Ok(())
    }

    #[test]
    fn schedule_runs_follow_delivery_to_the_matching_turn() {
        use praxis_protocol::{protocol::ScheduleRunsParams, values::ScheduleKind};
        let mut fx = fixture();
        let id = fx.history.session.clone();
        let job = insert_schedule(
            &fx.state,
            &id,
            "check",
            ScheduleKind::Every,
            "1m",
            100,
            None,
            0,
            praxis_protocol::schedule::SchedulePurpose::User,
        )
        .unwrap();
        for (i, kind) in ["turn_finished", "turn_failed", ""].iter().enumerate() {
            let due = get_schedule(&fx.state, &job.id).unwrap().unwrap();
            let seq = claim_schedule_and_publish(
                &fx.state,
                &due,
                "inbox_queued",
                &json!({"from":format!("schedule:{}",job.id)}),
                |_| {},
            )
            .unwrap()
            .unwrap()
            .seq;
            if !kind.is_empty() {
                let turn = format!("t{i}");
                fx.history
                    .event_in(&turn, "user_message", &json!({"source_seq":seq}))
                    .unwrap();
                fx.history
                    .event_in(
                        &turn,
                        "model_usage",
                        &json!({"input_tokens":10,"output_tokens":2,"cost_usd":0.5}),
                    )
                    .unwrap();
                fx.history
                    .event_in(&turn, kind, &json!({"reason":"boom"}))
                    .unwrap();
            }
        }
        let mut p = ScheduleRunsParams {
            schedule_id: Some(job.id),
            limit: Some(2),
            ..Default::default()
        };
        let page = schedule_runs(&fx.state, &p).unwrap();
        assert_eq!(page.items[0].status, "queued");
        assert!(page.items[0].turn_id.is_none());
        assert_eq!(page.items[1].status, "failed");
        assert_eq!(page.items[1].tokens, Some(12));
        assert_eq!(page.items[1].result.as_deref(), Some("boom"));
        p.before = page.next_before;
        assert_eq!(
            schedule_runs(&fx.state, &p).unwrap().items[0].status,
            "finished"
        );
        p.caller = Some("other".into());
        assert!(schedule_runs(&fx.state, &p).unwrap().items.is_empty());
    }

    #[test]
    fn schedule_purpose_version_update_and_remove_checks() {
        use praxis_protocol::{schedule::SchedulePurpose, values::ScheduleKind};
        let fx = fixture();
        let id = fx.history.session.clone();
        let user = insert_schedule(
            &fx.state,
            &id,
            "check",
            ScheduleKind::Every,
            "1m",
            100,
            None,
            0,
            SchedulePurpose::User,
        )
        .unwrap();
        let park = insert_schedule(
            &fx.state,
            &id,
            "resume",
            ScheduleKind::At,
            "1s",
            200,
            None,
            0,
            SchedulePurpose::QuotaPark,
        )
        .unwrap();
        assert_eq!(
            list_schedules(&fx.state, Some(&id), None, false)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            list_schedules(&fx.state, Some(&id), None, true)
                .unwrap()
                .len(),
            2
        );
        let updated = match update_schedule_checked(
            &fx.state,
            &user.id,
            user.version,
            "changed",
            ScheduleKind::Every,
            "2m",
            500,
        )
        .unwrap()
        {
            ScheduleUpdate::Updated(row) => row,
            _ => panic!("expected update"),
        };
        assert_eq!(updated.version, 2);
        assert_eq!(updated.prompt, "changed");
        assert!(matches!(
            update_schedule_checked(
                &fx.state,
                &user.id,
                user.version,
                "stale",
                ScheduleKind::Every,
                "2m",
                600,
            )
            .unwrap(),
            ScheduleUpdate::Conflict
        ));
        assert!(matches!(
            delete_schedule_checked(&fx.state, &user.id, Some(user.version)).unwrap(),
            ScheduleDelete::Conflict
        ));
        assert!(matches!(
            delete_schedule_checked(&fx.state, &user.id, Some(updated.version)).unwrap(),
            ScheduleDelete::Deleted
        ));
        assert_eq!(
            cancel_quota_park_schedules(&fx.state, &id).unwrap(),
            Some(park.id.clone())
        );
        assert!(get_schedule(&fx.state, &park.id).unwrap().is_none());
    }

    #[test]
    fn schedule_delivery_dedup_and_revocation_windows() {
        use praxis_protocol::{schedule::SchedulePurpose, values::ScheduleKind};
        let fx = fixture();
        let id = fx.history.session.clone();
        let job = insert_schedule(
            &fx.state,
            &id,
            "check",
            ScheduleKind::Every,
            "1m",
            100,
            None,
            0,
            SchedulePurpose::User,
        )
        .unwrap();
        let due = get_schedule(&fx.state, &job.id).unwrap().unwrap();
        let event = claim_schedule_and_publish(
            &fx.state,
            &due,
            "inbox_queued",
            &json!({"from": format!("schedule:{}", job.id), "schedule_id": job.id, "scheduled_at": due.next_at}),
            |_| {},
        )
        .unwrap()
        .unwrap();
        // A retry of the same due snapshot cannot publish the occurrence twice.
        assert!(
            claim_schedule_and_publish(
                &fx.state,
                &due,
                "inbox_queued",
                &json!({"from": format!("schedule:{}", job.id)}),
                |_| {},
            )
            .unwrap()
            .is_none()
        );
        assert!(matches!(
            delivery_gate_for_event(&fx.state, event.seq).unwrap(),
            DeliveryGate::Ready
        ));
        // Revocation after claim and before enqueue/start wins in both windows.
        assert!(matches!(
            delete_schedule_checked(&fx.state, &job.id, None).unwrap(),
            ScheduleDelete::Deleted
        ));
        assert!(matches!(
            delivery_gate_for_event(&fx.state, event.seq).unwrap(),
            DeliveryGate::Cancelled(_)
        ));
        assert!(matches!(
            start_schedule_delivery(&fx.state, event.seq).unwrap(),
            DeliveryGate::Cancelled(_)
        ));
        reject_schedule_delivery(&fx.state, &id, event.seq, "schedule removed").unwrap();
        assert!(pending_inbox(&fx.state, &id).unwrap().is_empty());
    }

    #[test]
    fn claimed_at_schedule_update_and_reject_cleanup() {
        use praxis_protocol::{schedule::SchedulePurpose, values::ScheduleKind};
        let fx = fixture();
        let id = fx.history.session.clone();
        let job = insert_schedule(
            &fx.state,
            &id,
            "old",
            ScheduleKind::At,
            "10m",
            1,
            None,
            0,
            SchedulePurpose::User,
        )
        .unwrap();
        let due = get_schedule(&fx.state, &job.id).unwrap().unwrap();
        claim_schedule_and_publish(
            &fx.state,
            &due,
            "inbox_queued",
            &json!({"text": "old", "from": format!("schedule:{}", job.id)}),
            |_| {},
        )
        .unwrap()
        .unwrap();
        let claimed = get_schedule(&fx.state, &job.id).unwrap().unwrap();
        assert!(claimed.claimed_at.is_some());
        let next_at = praxis_schedule::now_millis() + 600_000;
        let updated = match update_schedule_checked(
            &fx.state,
            &job.id,
            claimed.version,
            "new",
            ScheduleKind::At,
            "10m",
            next_at,
        )
        .unwrap()
        {
            ScheduleUpdate::Updated(row) => row,
            _ => panic!("expected update"),
        };
        assert!(updated.claimed_at.is_none());
        assert_eq!(updated.next_at, next_at);
        assert_eq!(updated.version, claimed.version + 1);
        assert_eq!(updated.prompt, "new");

        let zombie = insert_schedule(
            &fx.state,
            &id,
            "once",
            ScheduleKind::At,
            "1s",
            2,
            None,
            0,
            SchedulePurpose::User,
        )
        .unwrap();
        let due = get_schedule(&fx.state, &zombie.id).unwrap().unwrap();
        let event = claim_schedule_and_publish(
            &fx.state,
            &due,
            "inbox_queued",
            &json!({"text": "once", "from": format!("schedule:{}", zombie.id)}),
            |_| {},
        )
        .unwrap()
        .unwrap();
        assert!(
            get_schedule(&fx.state, &zombie.id)
                .unwrap()
                .unwrap()
                .claimed_at
                .is_some()
        );
        reject_schedule_delivery(&fx.state, &id, event.seq, "schedule removed").unwrap();
        assert!(get_schedule(&fx.state, &zombie.id).unwrap().is_none());
    }

    #[test]
    fn cancel_quota_park_cancels_every_pending_delivery() {
        use praxis_protocol::{schedule::SchedulePurpose, values::ScheduleKind};
        let fx = fixture();
        let id = fx.history.session.clone();
        let first = insert_schedule(
            &fx.state,
            &id,
            "resume-a",
            ScheduleKind::At,
            "1s",
            1,
            None,
            0,
            SchedulePurpose::QuotaPark,
        )
        .unwrap();
        let second = insert_schedule(
            &fx.state,
            &id,
            "resume-b",
            ScheduleKind::At,
            "1s",
            2,
            None,
            0,
            SchedulePurpose::QuotaPark,
        )
        .unwrap();
        let mut events = Vec::new();
        for job in [&first, &second] {
            let due = get_schedule(&fx.state, &job.id).unwrap().unwrap();
            events.push(
                claim_schedule_and_publish(
                    &fx.state,
                    &due,
                    "inbox_queued",
                    &json!({"text": job.prompt.as_str(), "from": format!("schedule:{}", job.id)}),
                    |_| {},
                )
                .unwrap()
                .unwrap(),
            );
        }
        for event in &events {
            assert!(matches!(
                delivery_gate_for_event(&fx.state, event.seq).unwrap(),
                DeliveryGate::Ready
            ));
        }
        assert_eq!(
            cancel_quota_park_schedules(&fx.state, &id).unwrap(),
            Some(first.id.clone())
        );
        for event in &events {
            assert!(matches!(
                delivery_gate_for_event(&fx.state, event.seq).unwrap(),
                DeliveryGate::Cancelled(_)
            ));
        }
        assert!(
            list_schedules(&fx.state, Some(&id), None, true)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn turn_watch_reports_failure_before_turn_started() {
        let mut fx = fixture();
        let id = fx.history.session.clone();
        fx.history
            .event_in("t1", "turn_started", &json!({}))
            .unwrap();
        fx.history
            .event_in("t1", "turn_finished", &json!({"text": "ok"}))
            .unwrap();
        assert!(
            matches!(turn_watch(&fx.state, &id).unwrap(), TurnWatch::Finished(ev) if ev.turn == "t1")
        );

        fx.history
            .event_in("t2", "turn_failed", &json!({"reason": "early boom"}))
            .unwrap();
        assert!(
            matches!(turn_watch(&fx.state, &id).unwrap(), TurnWatch::Finished(ev) if ev.turn == "t2" && ev.kind == "turn_failed")
        );
    }

    #[test]
    fn event_links_follow_persisted_evidence_outside_the_window() {
        let mut fx = fixture();
        for (kind, payload) in [
            ("inbox_queued", json!({})),
            ("inbox_steered", json!({"replaces":1})),
            ("user_message", json!({"source_seq":2})),
            ("execution_started", json!({"execution_id":"e1"})),
            ("execution_finished", json!({"execution_id":"e1"})),
            ("context_fold", json!({"through":5})),
            ("context_compact", json!({"from_seq":3,"to_seq":5})),
        ] {
            fx.history.event_in("t1", kind, &payload).unwrap();
        }
        let related = |seq| {
            let w = read_around(&fx.state, &fx.history.session, seq, 0, 0).unwrap();
            assert_eq!(w.events.len(), 1);
            w.links
                .into_iter()
                .map(|link| (link.relation, link.seq))
                .collect::<Vec<_>>()
        };
        assert_eq!(related(1), [("replaced_by".to_string(), 2)]);
        assert_eq!(
            related(2),
            [
                ("replaces".to_string(), 1),
                ("referenced_by".to_string(), 3)
            ]
        );
        assert!(related(3).contains(&("source_seq".into(), 2)));
        assert_eq!(
            related(5),
            [
                ("folded_by".to_string(), 6),
                ("summarized_by".to_string(), 7),
                ("execution".to_string(), 4)
            ]
        );
        assert_eq!(
            related(7),
            [("from_seq".to_string(), 3), ("to_seq".to_string(), 5)]
        );
    }

    #[test]
    fn read_around_handles_gaps_truncation_and_validation() {
        let mut fx = fixture();
        let id = fx.history.session.clone();
        for i in 1..=5 {
            fx.history
                .event_in(
                    "t1",
                    "user_message",
                    &json!({"content": format!("msg-{i}")}),
                )
                .unwrap();
        }
        // Delete seq=2 to create a gap (remaining seqs: 1, 3, 4, 5).
        fx.history
            .db
            .execute(
                "DELETE FROM events WHERE session_id=?1 AND seq=2",
                params![id],
            )
            .unwrap();

        let EventWindow {
            events,
            before_truncated: before_trunc,
            after_truncated: after_trunc,
            ..
        } = read_around(&fx.state, &id, 4, 1, 1).unwrap();
        let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![3, 4, 5]);
        assert!(before_trunc);
        assert!(!after_trunc);

        let EventWindow {
            events: center_only,
            before_truncated: before_trunc0,
            after_truncated: after_trunc0,
            ..
        } = read_around(&fx.state, &id, 3, 0, 0).unwrap();
        let seqs0: Vec<i64> = center_only.iter().map(|e| e.seq).collect();
        assert_eq!(seqs0, vec![3]);
        assert!(before_trunc0);
        assert!(after_trunc0);

        let EventWindow {
            events: wide,
            before_truncated: wb,
            after_truncated: wa,
            ..
        } = read_around(&fx.state, &id, 3, 10, 10).unwrap();
        let wseqs: Vec<i64> = wide.iter().map(|e| e.seq).collect();
        assert_eq!(wseqs, vec![1, 3, 4, 5]);
        assert!(!wb);
        assert!(!wa);

        assert!(read_around(&fx.state, &id, 0, 1, 1).is_err());
        assert!(read_around(&fx.state, &id, 1, -1, 1).is_err());
        assert!(read_around(&fx.state, &id, 1, 1, 101).is_err());
    }

    #[test]
    fn watches_inject_column_migrates_and_roundtrips() {
        let fx = fixture();
        let id = fx.history.session.clone();
        let w1 = replace_watch_with_inject(
            &fx.state,
            NewWatch {
                holder: &id,
                target: "other",
                on: &["turn_finished".into()],
                wake: false,
                once: false,
                setter_depth: 0,
                source_id: None,
                prompt: None,
                scoped: false,
            },
            true,
        )
        .unwrap();
        let rows = list_watches(&fx.state, &id).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, w1);
        assert!(rows[0].inject);
        let legacy = watches_on(&fx.state, "other", "turn_finished").unwrap();
        assert_eq!(legacy.len(), 1);
        assert!(legacy[0].inject);

        replace_watch_with_inject(
            &fx.state,
            NewWatch {
                holder: &id,
                target: "other",
                on: &["turn_finished".into()],
                wake: false,
                once: false,
                setter_depth: 0,
                source_id: None,
                prompt: None,
                scoped: false,
            },
            false,
        )
        .unwrap();
        assert!(!list_watches(&fx.state, &id).unwrap()[0].inject);
    }

    #[test]
    fn goal_blocked_clears_on_user_message_or_goal_events_but_not_agent_messages() {
        let mut fx = fixture();
        let id = fx.history.session.clone();
        assert_eq!(goal_blocked(&fx.state, &id).unwrap(), None);

        fx.history
            .event_in(
                "t1",
                "goal_blocked",
                &json!({"reason": "missing API key", "category": "credential"}),
            )
            .unwrap();
        assert_eq!(
            goal_blocked(&fx.state, &id).unwrap(),
            Some(("missing API key".into(), Some("credential".into())))
        );

        // Agent-originated user_message does not clear goal_blocked.
        fx.history
            .event_in(
                "t2",
                "user_message",
                &json!({"role": "user", "content": "agent note", "from": "child"}),
            )
            .unwrap();
        assert_eq!(
            goal_blocked(&fx.state, &id).unwrap(),
            Some(("missing API key".into(), Some("credential".into())))
        );

        // Human user_message (from IS NULL) clears goal_blocked.
        fx.history
            .event_in(
                "t3",
                "user_message",
                &json!({"role": "user", "content": "here is the key"}),
            )
            .unwrap();
        assert_eq!(goal_blocked(&fx.state, &id).unwrap(), None);

        fx.history
            .event_in("t4", "goal_blocked", &json!({"reason": "ambiguous spec"}))
            .unwrap();
        assert_eq!(
            goal_blocked(&fx.state, &id).unwrap(),
            Some(("ambiguous spec".into(), None))
        );
        fx.history
            .event_in("t4", "goal_done", &json!({"summary": "done"}))
            .unwrap();
        assert_eq!(goal_blocked(&fx.state, &id).unwrap(), None);
    }

    #[test]
    fn latest_report_data_prefers_agent_report_and_falls_back_to_published_result() {
        let mut fx = fixture();
        let id = fx.history.session.clone();
        assert_eq!(latest_report_data(&fx.state, &id, "t1").unwrap(), None);

        fx.history
            .event_in(
                "t1",
                "result_published",
                &json!({"id": "r1", "title": "res", "text": "ok", "data": {"count": 3}}),
            )
            .unwrap();
        assert_eq!(
            latest_report_data(&fx.state, &id, "t1").unwrap(),
            Some(json!({"count": 3}))
        );

        fx.history
            .event_in(
                "t1",
                "agent_report",
                &json!({"summary": "done", "data": [1, 2, 3]}),
            )
            .unwrap();
        assert_eq!(
            latest_report_data(&fx.state, &id, "t1").unwrap(),
            Some(json!([1, 2, 3]))
        );
    }
}
