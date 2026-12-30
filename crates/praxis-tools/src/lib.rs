//! Tools invoked by the host. The host owns session policy and event recording.
use praxis_config::{config, logging, web_search};
#[cfg(feature = "local")]
use praxis_execution::{cancel, sandbox};

#[cfg(feature = "local")]
pub mod hooks;
#[cfg(feature = "local")]
pub mod mcp;
#[cfg(feature = "local")]
pub mod skills;
pub mod web;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Embedded built-in skills available in both `local` and `--no-default-features` builds.
pub const BUILTIN_SKILLS: [(&str, &str); 14] = [
    (
        "praxis-python",
        include_str!("../../../src/skills/builtin/praxis-python/SKILL.md"),
    ),
    (
        "praxis-history",
        include_str!("../../../src/skills/builtin/praxis-history/SKILL.md"),
    ),
    (
        "praxis-jobs",
        include_str!("../../../src/skills/builtin/praxis-jobs/SKILL.md"),
    ),
    (
        "praxis-files",
        include_str!("../../../src/skills/builtin/praxis-files/SKILL.md"),
    ),
    (
        "praxis-agents",
        include_str!("../../../src/skills/builtin/praxis-agents/SKILL.md"),
    ),
    (
        "praxis-host",
        include_str!("../../../src/skills/builtin/praxis-host/SKILL.md"),
    ),
    (
        "praxis-interpreters",
        include_str!("../../../src/skills/builtin/praxis-interpreters/SKILL.md"),
    ),
    (
        "praxis-charts",
        include_str!("../../../src/skills/builtin/praxis-charts/SKILL.md"),
    ),
    (
        "praxis-handoff",
        include_str!("../../../src/skills/builtin/praxis-handoff/SKILL.md"),
    ),
    (
        "web-search",
        include_str!("../../../src/skills/builtin/web-search/SKILL.md"),
    ),
    (
        "praxis-workflow",
        concat!(
            include_str!("../../../src/skills/builtin/praxis-workflow/SKILL.md"),
            "\n```python\n",
            include_str!("../../../src/skills/builtin/praxis-workflow/review.py"),
            "```\n",
        ),
    ),
    (
        "praxis-acp",
        include_str!("../../../src/skills/builtin/praxis-acp/SKILL.md"),
    ),
    (
        "praxis-forum",
        include_str!("../../../src/skills/builtin/praxis-forum/SKILL.md"),
    ),
    (
        "answer-me-with-html",
        include_str!("../../../src/skills/builtin/answer-me-with-html/SKILL.md"),
    ),
];

/// Return the embedded text of a built-in skill without requiring a daemon, config, or `local` feature.
pub fn read_builtin_skill(name: &str) -> Option<&'static str> {
    BUILTIN_SKILLS
        .iter()
        .find(|(skill_name, _)| *skill_name == name)
        .map(|(_, text)| *text)
}
