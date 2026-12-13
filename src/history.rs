use crate::Result;
use rusqlite::{Connection, params};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(crate) struct History {
    pub db: Connection,
    pub workspace: PathBuf,
    pub state: PathBuf,
    session: String,
    seq: i64,
}

impl History {
    pub fn start(workspace: &Path, state: &Path, config: &Value) -> Result<Self> {
        fs::create_dir_all(state)?;
        let state = state.canonicalize()?;
        let workspace = workspace.canonicalize()?;
        let mut db = Connection::open(state.join("history.db"))?;
        match db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
            0 => db.execute_batch(include_str!("../migrations/001.sql"))?,
            1 => (),
            v => return Err(format!("unsupported history schema {v}").into()),
        }
        let session: String = db.query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))?;
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO snapshots(id,session_id,body) VALUES (?1,?1,'{}')",
            [&session],
        )?;
        tx.execute(
            "INSERT INTO sessions(id,workspace,config,snapshot_id) VALUES (?1,?2,?3,?1)",
            params![
                session,
                workspace.to_str().ok_or("non UTF-8 workspace")?,
                config.to_string()
            ],
        )?;
        tx.commit()?;
        Ok(Self {
            db,
            workspace,
            state,
            session,
            seq: 0,
        })
    }

    pub fn event(&mut self, kind: &str, payload: &Value) -> Result<()> {
        self.db.execute(
            "INSERT INTO events(session_id,seq,turn_id,kind,payload) VALUES (?1,?2,'1',?3,?4)",
            params![self.session, self.seq + 1, kind, payload.to_string()],
        )?;
        self.seq += 1;
        Ok(())
    }

    pub fn register(&self, id: &str, path: &str, size: u64) -> Result<()> {
        self.db.execute(
            "INSERT INTO artifacts(id,session_id,path,size) VALUES (?1,?2,?3,?4)",
            params![id, self.session, path, size],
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
