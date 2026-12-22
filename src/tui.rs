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
mod archive;
mod board;
mod cell;
mod chart;
mod chart_svg;
mod commands;
mod diagram;
mod diff;
mod driver;
mod editor;
mod files;
mod latex_image;
mod list;
mod markdown;
mod pictures;
mod popup;
mod search;
mod state;
mod table;
mod term;
mod terminal_tab;
mod theme;
mod vector_diagram;
mod view;

#[cfg(test)]
mod tests;

pub use driver::{
    RemoteChoice, pick_remote_target, quick_resume_command, resume_command, run, run_open,
};
pub use files::split_path_line;
pub use state::WorkerConfig;

/// Copy on the TUI host, even when the daemon is remote. A TUI launched
/// inside an SSH login forwards the selection to the terminal via OSC 52.
pub fn copy_text(text: &str) -> Result<()> {
    if cfg!(windows) && std::env::var_os("SSH_CONNECTION").is_none() {
        arboard::Clipboard::new()?.set_text(text)?;
        return Ok(());
    }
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
