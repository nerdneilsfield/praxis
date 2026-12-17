//! Terminal front end for the daemon.
//!
//! The conversation is written to the terminal's own scrollback and only a
//! bottom area is redrawn, so the terminal's selection, copy and scrolling
//! keep working. See `docs/design/tui.md`.
//!
//! - `app`: the tabs, the sessions around them and the board; no IO.
//! - `state`: one tab: records, pending messages, input and popups; no IO.
//! - `board`: the rows and selection of the board.
//! - `view`, `cell`, `markdown`, `popup`: what the state looks like.
//! - `term`: the bottom area and the scrollback above it.
//! - `driver`: the event loop, the daemon connections and the effects.

use crate::Result;
use crossterm::execute;
use std::io;

mod app;
mod board;
mod cell;
mod chart;
mod commands;
mod driver;
mod editor;
mod list;
mod markdown;
mod pictures;
mod popup;
mod state;
mod term;
mod theme;
mod view;

#[cfg(test)]
mod tests;

pub use driver::{RemoteChoice, pick_remote_target, run};
pub use state::WorkerConfig;

/// Copy text to the clipboard: `pbcopy` on a local Mac, OSC 52 elsewhere.
pub fn copy_text(text: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    if std::env::var_os("SSH_CONNECTION").is_none() {
        use std::{
            io::Write,
            process::{Command, Stdio},
        };
        let mut child = Command::new("pbcopy").stdin(Stdio::piped()).spawn()?;
        child.stdin.take().unwrap().write_all(text.as_bytes())?;
        if !child.wait()?.success() {
            return Err("pbcopy failed".into());
        }
        return Ok(());
    }
    execute!(
        io::stdout(),
        crossterm::clipboard::CopyToClipboard::to_clipboard_from(text)
    )?;
    Ok(())
}
