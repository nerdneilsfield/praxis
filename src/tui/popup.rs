//! Popups. They are kept as a stack: only the top one gets keys and Esc
//! removes it. The confirmation and the two small pickers are drawn inside the
//! bottom area; the session picker and the pagers fill the screen.

use super::theme;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::{Line, Span};

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ConfirmKind {
    Write,
    Revert,
}

pub struct Confirm {
    pub kind: ConfirmKind,
    pub path: String,
    pub diff: String,
    pub scroll: usize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum PickerKind {
    Sessions,
    Models,
    Auth,
}

pub struct PickerRow {
    /// What a pick returns: a session id, a model key or a provider id.
    pub id: String,
    /// What the filter matches.
    pub search: String,
    pub line: Line<'static>,
}

pub struct Picker {
    pub kind: PickerKind,
    pub title: String,
    pub rows: Vec<PickerRow>,
    pub filter: String,
    pub selected: usize,
}

pub enum PagerSource {
    Transcript,
    Lines(Vec<Line<'static>>),
}

pub struct Pager {
    pub title: String,
    pub source: PagerSource,
    /// First visible row. It is clamped when drawn, so `usize::MAX` is the end.
    pub scroll: usize,
    pub left: u16,
}

pub enum Popup {
    Confirm(Confirm),
    Picker(Picker),
    Pager(Pager),
}

impl Popup {
    /// Whether the popup takes the whole screen.
    pub fn fullscreen(&self) -> bool {
        match self {
            Self::Pager(_) => true,
            Self::Picker(picker) => picker.kind == PickerKind::Sessions,
            Self::Confirm(_) => false,
        }
    }
}

impl Picker {
    pub fn visible(&self) -> Vec<&PickerRow> {
        let filter = self.filter.to_lowercase();
        self.rows
            .iter()
            .filter(|row| row.search.to_lowercase().contains(&filter))
            .collect()
    }

    pub fn current(&self) -> Option<&PickerRow> {
        self.visible().get(self.selected).copied()
    }

    pub fn step(&mut self, down: bool) {
        let count = self.visible().len();
        self.selected = if down {
            (self.selected + 1).min(count.saturating_sub(1))
        } else {
            self.selected.saturating_sub(1)
        };
    }

    /// Returns whether the key was an edit of the filter.
    pub fn filter_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Backspace => {
                self.filter.pop();
            }
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.filter.push(ch);
            }
            _ => return false,
        }
        self.selected = 0;
        true
    }
}

impl Confirm {
    pub fn title(&self) -> String {
        match self.kind {
            ConfirmKind::Write => format!("确认写入 · {}", self.path),
            ConfirmKind::Revert => "确认撤销".into(),
        }
    }
}

impl Pager {
    pub fn new(title: &str, source: PagerSource) -> Self {
        Self {
            title: title.to_owned(),
            source,
            scroll: usize::MAX,
            left: 0,
        }
    }

    /// Returns whether the pager closes.
    pub fn key(&mut self, key: KeyEvent, page: usize) -> bool {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return true,
            KeyCode::Up | KeyCode::Char('k') => self.up(1),
            KeyCode::Down | KeyCode::Char('j') => self.down(1),
            KeyCode::PageUp => self.up(page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.down(page),
            KeyCode::Home | KeyCode::Char('g') => self.scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.scroll = usize::MAX,
            KeyCode::Left | KeyCode::Char('h') => self.left = self.left.saturating_sub(8),
            KeyCode::Right | KeyCode::Char('l') => self.left = self.left.saturating_add(8),
            _ => {}
        }
        false
    }

    pub fn up(&mut self, rows: usize) {
        self.scroll = self.scroll.saturating_sub(rows);
    }

    pub fn down(&mut self, rows: usize) {
        self.scroll = self.scroll.saturating_add(rows);
    }
}

pub fn model_row(key: &str, logged_in: bool, current: bool) -> PickerRow {
    let mut line = Line::from(vec![
        if logged_in {
            Span::styled("● ", theme::fg(theme::OK))
        } else {
            Span::styled("○ ", theme::muted())
        },
        Span::raw(key.to_owned()),
    ]);
    if current {
        line.push_span(Span::styled("  当前", theme::fg(theme::VIOLET)));
    }
    PickerRow {
        id: key.to_owned(),
        search: key.to_owned(),
        line,
    }
}

pub fn provider_row(id: &str, label: &str, method: &str, logged_in: bool) -> PickerRow {
    PickerRow {
        id: id.to_owned(),
        search: format!("{id} {label}"),
        line: Line::from(vec![
            if logged_in {
                Span::styled("● ", theme::fg(theme::OK))
            } else {
                Span::styled("○ ", theme::muted())
            },
            Span::styled(format!("{method:<7}"), theme::accent()),
            Span::raw(label.to_owned()),
        ]),
    }
}

/// What the session picker shows of one session.
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub workspace: String,
    pub busy: bool,
    pub failed: bool,
    pub pending: usize,
    pub children: usize,
}

pub fn session_row(info: &SessionInfo) -> PickerRow {
    let mut spans = vec![
        Span::styled(info.id.chars().take(8).collect::<String>(), theme::muted()),
        Span::raw("  "),
        Span::raw(info.title.clone()),
        Span::styled(format!("  {}", info.workspace), theme::muted()),
    ];
    if info.busy {
        spans.push(Span::styled("  运行中", theme::fg(theme::WARN)));
    }
    if info.failed {
        spans.push(Span::styled("  失败", theme::fg(theme::ERROR)));
    }
    if info.pending > 0 {
        spans.push(Span::styled(
            format!("  {} 待交付", info.pending),
            theme::fg(theme::VIOLET),
        ));
    }
    if info.children > 0 {
        spans.push(Span::styled(
            format!("  ▸ {} 个子会话", info.children),
            theme::muted(),
        ));
    }
    PickerRow {
        id: info.id.clone(),
        search: format!("{} {}", info.title, info.workspace),
        line: Line::from(spans),
    }
}
