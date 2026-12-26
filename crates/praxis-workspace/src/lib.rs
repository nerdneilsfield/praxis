//! The files of a workspace: git worktrees, the scan a turn's snapshot is
//! built from, and the restore of recorded versions. The records themselves
//! stay with the application's store; this crate only reads and writes files.
pub mod git;
pub mod restore;
pub mod snapshot;
pub mod worktree;

/// The application's result type, so callers need no conversion.
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in Sha256::digest(bytes) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}
