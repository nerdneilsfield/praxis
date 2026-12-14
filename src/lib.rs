mod agent;
pub mod auth;
mod cancel;
mod check;
mod checkpoint;
pub mod client;
pub mod config;
mod context;
mod context_budget;
pub mod daemon;
pub mod diagnostics;
mod history;
pub mod inspect;
mod mcp;
mod process;
mod provider;
mod refine;
mod runtime;
mod skills;
pub mod tui;
mod undo;

pub use agent::{Command, Selection, Session, command_report, run_configured};
pub use context_budget::ContextStats;
pub use provider::{Provider, ProviderResponse, chat::Chat};
pub use refine::{Approver, accept_answer};
pub use undo::Approver as UndoApprover;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
