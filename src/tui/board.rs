//! The state of the board: the sessions of the workspace, which of them the
//! user looks at, and the line being typed to one of them. The records shown
//! on the right come from tabs and peeks of the app.

use super::editor::Editor;
use crate::history::BoardSession;

/// The most sessions the grid shows at once.
pub const GRID: usize = 4;

pub struct BoardRow {
    pub session: BoardSession,
    pub depth: usize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Tell {
    /// `m`: queued behind the turn.
    Message,
    /// `s`: added to the running turn.
    Steer,
}

pub struct Board {
    pub rows: Vec<BoardRow>,
    pub selected: usize,
    pub grid: bool,
    /// The sessions the grid shows, in the order they were ticked.
    pub marked: Vec<String>,
    pub input: Option<(Tell, Editor)>,
    /// `a`: the question of the selected session is shown, waiting for y or n.
    pub answering: bool,
    pub hint: Option<String>,
}

impl Board {
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            selected: 0,
            grid: false,
            marked: Vec::new(),
            input: None,
            answering: false,
            hint: None,
        }
    }

    pub fn current(&self) -> Option<&str> {
        self.rows
            .get(self.selected)
            .map(|row| row.session.id.as_str())
    }

    /// Put the sessions in the order they are listed: a session is followed by
    /// its children, one level deeper. The selection stays on its session.
    pub fn set_rows(&mut self, sessions: Vec<BoardSession>) {
        let current = self.current().map(str::to_owned);
        let known: Vec<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
        let is_root = |s: &BoardSession| {
            s.parent
                .as_deref()
                .is_none_or(|parent| !known.contains(&parent))
        };
        let mut order: Vec<(usize, usize)> = Vec::new();
        let mut stack: Vec<(usize, usize)> = sessions
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, s)| is_root(s))
            .map(|(index, _)| (index, 0))
            .collect();
        while let Some((index, depth)) = stack.pop() {
            order.push((index, depth));
            let id = &sessions[index].id;
            stack.extend(
                sessions
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, s)| s.parent.as_deref() == Some(id))
                    .map(|(child, _)| (child, depth + 1)),
            );
        }
        let mut slots: Vec<Option<BoardSession>> = sessions.into_iter().map(Some).collect();
        self.rows = order
            .into_iter()
            .filter_map(|(index, depth)| {
                slots[index]
                    .take()
                    .map(|session| BoardRow { session, depth })
            })
            .collect();
        self.selected = current
            .and_then(|id| self.rows.iter().position(|row| row.session.id == id))
            .unwrap_or(self.selected)
            .min(self.rows.len().saturating_sub(1));
        self.marked
            .retain(|id| self.rows.iter().any(|row| &row.session.id == id));
    }

    pub fn step(&mut self, down: bool) {
        self.selected = if down {
            (self.selected + 1).min(self.rows.len().saturating_sub(1))
        } else {
            self.selected.saturating_sub(1)
        };
    }

    /// Tick or untick the selected session for the grid. Returns whether it
    /// was done: the grid holds `GRID` sessions.
    pub fn mark(&mut self) -> bool {
        let Some(id) = self.current().map(str::to_owned) else {
            return false;
        };
        if let Some(at) = self.marked.iter().position(|marked| *marked == id) {
            self.marked.remove(at);
        } else if self.marked.len() < GRID {
            self.marked.push(id);
        } else {
            return false;
        }
        true
    }

    /// The sessions whose progress is shown: the ticked ones in the grid, else
    /// the selected one.
    pub fn shown(&self) -> Vec<String> {
        if self.grid && !self.marked.is_empty() {
            self.marked.clone()
        } else {
            self.current().map(str::to_owned).into_iter().collect()
        }
    }
}
