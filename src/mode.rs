//! The operating mode of a session: build or plan.

use crate::Result;
use serde::{Deserialize, Serialize};

#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Build,
    Plan,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Plan => "plan",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "build" => Ok(Self::Build),
            "plan" => Ok(Self::Plan),
            _ => Err(format!("invalid mode {raw:?}; expected build or plan").into()),
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Build => Self::Plan,
            Self::Plan => Self::Build,
        }
    }
}

/// The rules appended as a note at the end of each request in plan mode.
#[cfg(feature = "local")]
pub(crate) const PLAN_RULES: &str = "Plan mode is active. Investigate read-only: do not modify files or run commands that write. Write the implementation steps with `await praxis.todo.set(...)`, then call `await praxis.plan.propose(summary)` with your plan. Do not start implementing until the user approves.";
