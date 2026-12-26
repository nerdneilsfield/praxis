//! The state of the board: the sessions of the workspace, which of them the
//! user looks at, and the line being typed to one of them. The records shown
//! on the right come from tabs and peeks of the app.

use super::editor::Editor;
use crate::rpc::types::SessionSummary;
use praxis_store::BoardSession;
use std::collections::{HashMap, HashSet};

/// Convert a session summary into a board row. This is a free function rather
/// than `From<&SessionSummary> for BoardSession` because both types live in
/// other crates after the workspace split.
pub fn from_summary(s: &SessionSummary) -> BoardSession {
    BoardSession {
        id: s.session_id.clone(),
        parent: s.parent.clone(),
        title: s.title.clone(),
        name: s.name.clone(),
        group: s.group.clone(),
        workspace: s.workspace.clone(),
        waiting: s.waiting,
        unread: s.unread_count,
        own_cost_usd: s.own_cost_usd,
        failed: s.failed,
        pending: s.pending,
        depth: s.depth,
        unattended: s.unattended,
        limited: s.limited,
    }
}

#[derive(Default)]
pub struct Preferences {
    pub pins: HashSet<String>,
    pub tags: HashMap<String, String>,
    pub folded: HashSet<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Search,
    Tag,
    Filter,
}
impl Edit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Search => "名称或目录",
            Self::Tag => "设置标签",
            Self::Filter => "筛选标签",
        }
    }
}

/// The most sessions the grid shows at once.
pub const GRID: usize = 4;

pub struct BoardRow {
    /// A group heading. It is not a session and the keys skip it.
    pub heading: Option<String>,
    pub session: Option<BoardSession>,
    pub depth: usize,
}

#[derive(Clone, Eq, PartialEq)]
pub enum Tell {
    /// `m`: queued behind the turn.
    Message,
    /// `s`: added to the running turn.
    Steer(String),
}

#[derive(Default)]
pub struct Board {
    pub prefs: Preferences,
    pub sessions: Vec<BoardSession>,
    pub acp_sessions: HashSet<String>,
    pub search: String,
    pub tag: String,
    pub edit: Option<(Edit, String)>,
    pub total: Option<f64>,
    pub rows: Vec<BoardRow>,
    pub selected: usize,
    pub grid: bool,
    /// The sessions the grid shows, in the order they were ticked.
    pub marked: Vec<String>,
    pub input: Option<(String, Tell, Editor)>,
    /// `a`: the question of the selected session is shown, waiting for y or n.
    pub answering: Option<(String, String)>,
    pub hint: Option<String>,
}

impl Board {
    pub fn edit_key(&mut self, code: crossterm::event::KeyCode) -> bool {
        use crossterm::event::KeyCode::*;
        if let Some((_, text)) = &mut self.edit {
            match code {
                Esc => self.edit = None,
                Backspace => {
                    text.pop();
                }
                Char(ch) => text.push(ch),
                Enter => {
                    let (kind, value) = self.edit.take().unwrap();
                    match kind {
                        Edit::Search => self.search = value,
                        Edit::Filter => self.tag = value,
                        Edit::Tag => {
                            if let Some(id) = self.current().map(str::to_owned) {
                                if value.is_empty() {
                                    self.prefs.tags.remove(&id);
                                } else {
                                    self.prefs.tags.insert(id, value);
                                }
                            }
                        }
                    }
                    self.rebuild(true);
                }
                _ => {}
            }
            return true;
        }
        let id = self.current().map(str::to_owned);
        match code {
            Char('/') => self.edit = Some((Edit::Search, self.search.clone())),
            Char('#') => self.edit = Some((Edit::Filter, self.tag.clone())),
            Char('t') => {
                if let Some(id) = id {
                    self.edit = Some((
                        Edit::Tag,
                        self.prefs.tags.get(&id).cloned().unwrap_or_default(),
                    ));
                }
            }
            Char('p') | Left | Right => {
                if let Some(id) = id {
                    match code {
                        Left => {
                            self.prefs.folded.insert(id);
                        }
                        Right => {
                            self.prefs.folded.remove(&id);
                        }
                        _ => {
                            if !self.prefs.pins.remove(&id) {
                                self.prefs.pins.insert(id);
                            }
                        }
                    }
                    self.rebuild(true);
                }
            }
            Esc if !self.search.is_empty() || !self.tag.is_empty() => {
                self.search.clear();
                self.tag.clear();
                self.rebuild(true);
            }
            _ => return false,
        }
        true
    }

    pub fn subtree(&self, id: &str) -> Vec<&BoardSession> {
        let mut tree = Vec::new();
        if let Some(root) = self.sessions.iter().find(|s| s.id == id) {
            tree.push(root);
        }
        let mut i = 0;
        while i < tree.len() {
            let parent = tree[i].id.as_str();
            tree.extend(
                self.sessions
                    .iter()
                    .filter(|s| s.parent.as_deref() == Some(parent)),
            );
            i += 1;
        }
        tree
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
        self.sessions = sessions;
        self.rebuild(false);
    }

    fn rebuild(&mut self, filtering: bool) {
        let query = self.search.to_lowercase();
        let sessions: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| {
                (self.tag.is_empty() || self.prefs.tags.get(&s.id) == Some(&self.tag))
                    && (query.is_empty()
                        || [
                            &s.id,
                            &s.title,
                            &s.workspace,
                            s.name.as_ref().unwrap_or(&s.id),
                        ]
                        .iter()
                        .any(|v| v.to_lowercase().contains(&query)))
            })
            .cloned()
            .collect();
        self.total = sessions.iter().map(|s| s.own_cost_usd).sum();
        // Move whole branches so a pinned parent can still fold its children.
        let pinned: HashSet<_> = self
            .prefs
            .pins
            .iter()
            .flat_map(|id| self.subtree(id))
            .map(|s| s.id.as_str())
            .collect();
        let (pins, sessions): (Vec<_>, Vec<_>) = sessions
            .into_iter()
            .partition(|s| pinned.contains(s.id.as_str()));
        let current = self.current().map(str::to_owned);
        let mut names: Vec<&str> = sessions
            .iter()
            .filter_map(|session| session.group.as_deref())
            .collect();
        names.sort_unstable();
        names.dedup();
        let grouped = !names.is_empty();
        let mut rows = group_rows(None, &pins);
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
        let mut hidden = None;
        rows.retain(|row| {
            if hidden.is_some_and(|depth| row.depth > depth) {
                return false;
            }
            hidden = row
                .session
                .as_ref()
                .filter(|s| self.prefs.folded.contains(&s.id))
                .map(|_| row.depth);
            true
        });
        let selected = current.as_ref().and_then(|id| {
            rows.iter()
                .position(|r| r.session.as_ref().is_some_and(|s| &s.id == id))
        });
        if current.is_some() && selected.is_none() {
            self.input = None;
            self.answering = None;
            self.edit = None;
        }
        // A background refresh must not silently arm another target.
        self.selected = match selected {
            Some(index) => index,
            None if filtering || self.rows.is_empty() => rows
                .iter()
                .position(|r| r.session.is_some())
                .unwrap_or(rows.len()),
            None => rows.len(),
        };
        self.rows = rows;
        self.marked
            .retain(|id| pins.iter().chain(&sessions).any(|s| &s.id == id));
    }

    pub fn step(&mut self, down: bool) {
        if self.selected == self.rows.len() && down {
            self.selected = self
                .rows
                .iter()
                .position(|r| r.session.is_some())
                .unwrap_or(self.rows.len());
            return;
        }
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
