use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::http::StatusCode;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::token;

#[derive(Serialize)]
pub struct Registration {
    route: String,
    secret: String,
}

pub struct Registry {
    db: Connection,
    window: Instant,
    registrations: usize,
    remaining: usize,
}

impl Registry {
    pub fn open(dir: &Path, max_routes: usize) -> rusqlite::Result<Self> {
        let db = Connection::open(dir.join("routes.sqlite3"))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS routes (
            secret_hash BLOB PRIMARY KEY, route TEXT NOT NULL UNIQUE
        ) WITHOUT ROWID",
        )?;
        let count: i64 = db.query_row("SELECT count(*) FROM routes", [], |r| r.get(0))?;
        Ok(Self {
            remaining: max_routes.saturating_sub(count as usize),
            db,
            window: Instant::now(),
            registrations: 0,
        })
    }

    pub fn register(&mut self) -> Result<Registration, StatusCode> {
        if self.window.elapsed() >= Duration::from_secs(60) {
            self.window = Instant::now();
            self.registrations = 0;
        }
        if self.remaining == 0 || self.registrations >= 60 {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        self.registrations += 1;
        let registration = Registration {
            route: token(),
            secret: token(),
        };
        let hash = Sha256::digest(registration.secret.as_bytes());
        self.db
            .execute(
                "INSERT INTO routes (secret_hash, route) VALUES (?, ?)",
                params![&hash[..], registration.route],
            )
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        self.remaining -= 1;
        Ok(registration)
    }

    pub fn lookup(&self, hash: [u8; 32]) -> Result<String, StatusCode> {
        self.db
            .query_row(
                "SELECT route FROM routes WHERE secret_hash = ?",
                [hash],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .ok_or(StatusCode::UNAUTHORIZED)
    }
}

pub async fn query<T: Send + 'static>(
    registry: Arc<Mutex<Registry>>,
    op: impl FnOnce(&mut Registry) -> Result<T, StatusCode> + Send + 'static,
) -> Result<T, StatusCode> {
    tokio::task::spawn_blocking(move || op(&mut registry.lock().unwrap()))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}
