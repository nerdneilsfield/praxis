pub mod acp;
mod agent;
pub mod auth;
mod cancel;
mod checkpoint;
pub mod client;
pub mod config;
mod context;
mod context_budget;
pub mod daemon;
pub mod diagnostics;
pub mod exec;
mod history;
pub mod host;
pub mod inspect;
mod mcp;
mod process;
mod provider;
pub mod refine;
pub mod rpc;
mod runtime;
mod skills;
pub mod tui;
mod undo;

pub use agent::{ControlOp, Session, TurnOp, run_configured};
pub use context_budget::ContextStats;
pub use history::{
    InboxEntry, Summary, WatchRow, delete_watch, list_watches, rename_session, resolve_session,
    summaries,
};
pub use provider::{Provider, ProviderResponse, chat::Chat};
pub use refine::{Approver, accept_answer};
pub use undo::Approver as UndoApprover;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
