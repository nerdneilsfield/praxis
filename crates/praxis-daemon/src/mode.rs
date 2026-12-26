//! The operating mode of a session: build or plan.

pub use praxis_protocol::values::Mode;

/// The rules appended as a note at the end of each request in plan mode.
#[cfg(feature = "local")]
pub(crate) const PLAN_RULES: &str = "Plan mode is active. Investigate read-only: do not modify files or run commands that write. Write the implementation steps with `await praxis.todo.set(...)`, then call `await praxis.plan.propose(summary)` with your plan. Do not start implementing until the user approves.";
