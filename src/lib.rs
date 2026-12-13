mod agent;
pub mod config;
mod history;
mod provider;
mod runtime;

pub use agent::{run_configured, run_turn};
pub use provider::{Provider, responses::Responses};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
