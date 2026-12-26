//! Configuration, credentials, logging, web search state and operation values
//! shared by the Praxis host and its adapters.
pub mod auth;
pub mod config;
pub use praxis_logging as logging;
pub mod ops;
pub mod web_search;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
