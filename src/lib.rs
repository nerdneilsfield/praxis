pub mod acp;
mod agent;
pub mod auth;
mod cancel;
mod checkpoint;
pub mod config;
mod context;
mod context_budget;
pub mod daemon;
pub mod diagnostics;
pub mod exec;
mod history;
mod hooks;
pub mod host;
pub mod images;
pub mod inspect;
mod mcp;
pub mod mode;
mod nickname;
mod process;
mod provider;
pub mod refine;
pub mod rpc;
mod runtime;
pub mod sandbox;
pub mod schedule;
mod skills;
pub mod todo;
pub mod tui;
mod undo;
mod worktree;

pub use agent::{ControlOp, Session, TurnOp, parse_auto_budget, run_configured};
pub use provider::{Provider, ProviderResponse};
pub use refine::{Approver, accept_answer};
pub use undo::Approver as UndoApprover;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The message of `/grill <topic>` and `praxis grill <topic>`: the model
/// researches first, then asks with `praxis.ask_user` until nothing is open.
pub fn grill_prompt(topic: &str) -> String {
    format!(
        "围绕“{topic}”对我做一次结构化拷问，把还没定下来的地方逐个问清楚。

1. 先调研：阅读相关代码、文档和历史，弄清现状和约束。能从代码里查到的事实不要问我。
2. 用 `await praxis.ask_user(questions)` 提问，每轮 1–4 个问题，只问会实质改变结果的问题。
3. 每个问题给几个选项。第一个选项是你推荐的做法，label 末尾标“（推荐）”，description 写明理由；其他选项的 description 写明代价。可以多选的问题设 \"multi\": True。
4. 根据回答继续调研和追问，直到没有未决问题。我拒绝回答（抛出 praxis.Declined）时停止提问，按已有信息收尾。
5. 最后输出共识摘要：逐条列出已定的决定和理由；还没定的条目单独列出。"
    )
}
