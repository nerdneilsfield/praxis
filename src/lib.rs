pub mod acp;
#[cfg(feature = "local")]
pub mod acp_client;
#[cfg(feature = "local")]
mod acp_terminal;
#[cfg(feature = "local")]
mod agent;
pub mod auth;
#[cfg(feature = "local")]
mod cancel;
#[cfg(feature = "local")]
mod checkpoint;
pub mod cli_style;
pub mod config;
#[cfg(feature = "local")]
mod context;
#[cfg(feature = "local")]
mod context_budget;
#[cfg(feature = "local")]
pub mod daemon;
#[cfg(feature = "local")]
pub mod diagnostics;
pub mod exec;
#[cfg(feature = "local")]
pub mod forum;
#[cfg(feature = "local")]
mod history;
mod history_types;
#[cfg(feature = "local")]
mod media;
#[cfg(not(feature = "local"))]
pub(crate) use history_types as history;
#[cfg(feature = "local")]
mod external;
#[cfg(feature = "local")]
mod hooks;
#[cfg(feature = "local")]
pub mod host;
pub mod images;
#[cfg(feature = "local")]
pub mod inspect;
pub mod logging;
#[cfg(feature = "local")]
mod mcp;
#[cfg(feature = "local")]
pub mod mcp_server;
#[cfg(feature = "local")]
pub mod memory;
pub mod mode;
#[cfg(feature = "local")]
mod nickname;
mod ops;
#[cfg(feature = "local")]
pub(crate) mod platform;
#[cfg(feature = "local")]
pub mod portable;
#[cfg(feature = "local")]
pub mod ports;
#[cfg(feature = "local")]
mod process;
#[cfg(feature = "local")]
mod provider;
#[cfg(feature = "local")]
pub mod pty;
pub mod refine;
#[cfg(feature = "local")]
pub mod relay;
pub mod rpc;
#[cfg(feature = "local")]
mod runtime;
#[cfg(feature = "local")]
pub mod sandbox;
pub mod schedule;
#[cfg(feature = "local")]
pub mod skills;
pub mod todo;
pub mod tui;
#[cfg(feature = "local")]
mod undo;
pub mod web;
pub mod web_search;
#[cfg(feature = "web")]
pub mod web_ui;
#[cfg(feature = "local")]
mod worktree;

#[cfg(feature = "local")]
pub use agent::{Session, run_configured};
pub use ops::{ControlOp, ReuseCompact, TurnOp, parse_auto_budget};

/// Embedded built-in skills available in both `local` and `--no-default-features` builds.
pub const BUILTIN_SKILLS: [(&str, &str); 10] = [
    (
        "praxis-python",
        include_str!("skills/builtin/praxis-python/SKILL.md"),
    ),
    (
        "praxis-agents",
        include_str!("skills/builtin/praxis-agents/SKILL.md"),
    ),
    (
        "praxis-host",
        include_str!("skills/builtin/praxis-host/SKILL.md"),
    ),
    (
        "praxis-interpreters",
        include_str!("skills/builtin/praxis-interpreters/SKILL.md"),
    ),
    (
        "praxis-charts",
        include_str!("skills/builtin/praxis-charts/SKILL.md"),
    ),
    (
        "praxis-handoff",
        include_str!("skills/builtin/praxis-handoff/SKILL.md"),
    ),
    (
        "web-search",
        include_str!("skills/builtin/web-search/SKILL.md"),
    ),
    (
        "praxis-workflow",
        concat!(
            include_str!("skills/builtin/praxis-workflow/SKILL.md"),
            "\n```python\n",
            include_str!("skills/builtin/praxis-workflow/review.py"),
            "```\n",
        ),
    ),
    (
        "praxis-acp",
        include_str!("skills/builtin/praxis-acp/SKILL.md"),
    ),
    (
        "praxis-forum",
        include_str!("skills/builtin/praxis-forum/SKILL.md"),
    ),
];

/// Return the embedded text of a built-in skill without requiring a daemon, config, or `local` feature.
pub fn read_builtin_skill(name: &str) -> Option<&'static str> {
    BUILTIN_SKILLS
        .iter()
        .find(|(skill_name, _)| *skill_name == name)
        .map(|(_, text)| *text)
}
#[cfg(feature = "local")]
pub use provider::{Provider, ProviderResponse};
pub use refine::{Approver, accept_answer};
#[cfg(feature = "local")]
pub use undo::Approver as UndoApprover;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex_encode(&Sha256::digest(bytes))
}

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
