//! Host-side schedule adapter.
//!
//! Pure scheduling/time/parsing computation lives in `praxis-schedule`.
//! Protocol value types stay re-exported here so the rest of the root crate
//! keeps using `crate::schedule::*`; history-backed delivery and quota-park
//! orchestration stay in `daemon`/`history`.

pub use praxis_schedule::{
    ScheduleKind, SchedulePurpose, first_run, format_local, next_run, now_millis, parse_tui_add,
};
