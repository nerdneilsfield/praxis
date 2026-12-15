//! The state of the board: the sessions of the workspace, which of them the
//! user looks at, and the line being typed to one of them. The records shown
//! on the right come from tabs and peeks of the app.

use super::editor::Editor;
use crate::history::BoardSession;

/// The most sessions the grid shows at once.
pub const GRID: usize = 4;

pub struct BoardRow {
    /// A group heading. It is not a session and the keys skip it.
    pub heading: Option<String>,
    pub session: Option<BoardSession>,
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
            .and_then(|row| row.session.as_ref().map(|session| session.id.as_str()))
    }

    /// Put the sessions in the order they are listed. A group is a heading
    /// followed by its members, parents before their children. Sessions with
    /// no group come last. With no groups at all there is no heading. The
    /// selection stays on its session.
    pub fn set_rows(&mut self, sessions: Vec<BoardSession>) {
        let current = self.current().map(str::to_owned);
        let mut names: Vec<&str> = sessions
            .iter()
            .filter_map(|session| session.group.as_deref())
            .collect();
        names.sort_unstable();
        names.dedup();
        let grouped = !names.is_empty();
        let mut rows = Vec::new();
        if grouped {
            for name in names {
                let members: Vec<BoardSession> = sessions
                    .iter()
                    .filter(|session| session.group.as_deref() == Some(name))
                    .cloned()
                    .collect();
                rows.extend(group_rows(Some(name.to_owned()), &members));
            }
            let ungrouped: Vec<BoardSession> = sessions
                .iter()
                .filter(|session| session.group.is_none())
                .cloned()
                .collect();
            rows.extend(group_rows(Some("未分组".to_owned()), &ungrouped));
        } else {
            rows.extend(group_rows(None, &sessions));
        }
        self.rows = rows;
        self.selected = current
            .and_then(|id| {
                self.rows
                    .iter()
                    .position(|row| row.session.as_ref().is_some_and(|session| session.id == id))
            })
            .unwrap_or(0);
        if self
            .rows
            .get(self.selected)
            .and_then(|row| row.session.as_ref())
            .is_none()
            && let Some(index) = self.rows.iter().position(|row| row.session.is_some())
        {
            self.selected = index;
        }
        if !self.rows.is_empty() {
            self.selected = self.selected.min(self.rows.len() - 1);
        }
        self.marked.retain(|id| {
            self.rows.iter().any(|row| {
                row.session
                    .as_ref()
                    .is_some_and(|session| &session.id == id)
            })
        });
    }

    pub fn step(&mut self, down: bool) {
        let mut index = self.selected;
        loop {
            if down {
                if index + 1 >= self.rows.len() {
                    return;
                }
                index += 1;
            } else if index == 0 {
                return;
            } else {
                index -= 1;
            }
            if self.rows[index].session.is_some() {
                self.selected = index;
                return;
            }
        }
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

/// A heading, when this partition is one group among others, then the members
/// with each parent before its children.
fn group_rows(heading: Option<String>, members: &[BoardSession]) -> Vec<BoardRow> {
    if members.is_empty() {
        return Vec::new();
    }
    let mut rows = Vec::new();
    if let Some(heading) = heading {
        rows.push(BoardRow {
            heading: Some(heading),
            session: None,
            depth: 0,
        });
    }
    let known: Vec<&str> = members.iter().map(|session| session.id.as_str()).collect();
    let mut order = Vec::new();
    let mut stack: Vec<(usize, usize)> = members
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, session)| {
            session
                .parent
                .as_deref()
                .is_none_or(|parent| !known.contains(&parent))
        })
        .map(|(index, _)| (index, 0))
        .collect();
    while let Some((index, depth)) = stack.pop() {
        order.push((index, depth));
        let id = &members[index].id;
        stack.extend(
            members
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, session)| session.parent.as_deref() == Some(id.as_str()))
                .map(|(child, _)| (child, depth + 1)),
        );
    }
    rows.extend(order.into_iter().map(|(index, depth)| BoardRow {
        heading: None,
        session: Some(members[index].clone()),
        depth,
    }));
    rows
}
