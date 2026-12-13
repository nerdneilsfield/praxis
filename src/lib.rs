mod agent;
mod cancel;
mod check;
pub mod client;
pub mod config;
mod context;
pub mod daemon;
mod history;
mod process;
mod provider;
mod refine;
mod runtime;
mod undo;

pub use agent::{Command, Session, run_configured, run_turn};
pub use provider::{Provider, responses::Responses};
pub use refine::{Approver, accept_answer};
pub use undo::Approver as UndoApprover;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
