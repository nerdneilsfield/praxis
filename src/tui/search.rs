//! History search leaves the live tab, its draft and its subscriptions alone.
use super::{
    popup::{Pager, PagerSource, Picker, PickerKind, PickerRow, Popup, workspace_label},
    state::{Effect, Tab},
    theme,
};
use crate::rpc::types::{
    SearchHit, SearchScope, SearchSort, SessionEvent, SessionSearchParams, SessionSearchResult,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeMode {
    CurrentSession,
    CurrentProject,
    All,
}

impl ScopeMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::CurrentSession => "当前会话",
            Self::CurrentProject => "当前项目",
            Self::All => "全部",
        }
    }

    fn next(self, has_session: bool) -> Self {
        match self {
            Self::CurrentSession => Self::CurrentProject,
            Self::CurrentProject => Self::All,
            Self::All if has_session => Self::CurrentSession,
            Self::All => Self::CurrentProject,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KindFilter {
    All,
    Question,
    Answer,
    Report,
    Error,
}

impl KindFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部类型",
            Self::Question => "问题",
            Self::Answer => "回答",
            Self::Report => "报告",
            Self::Error => "错误",
        }
    }

    fn as_param(self) -> Option<Vec<String>> {
        let kind = match self {
            Self::All => return None,
            Self::Question => "question",
            Self::Answer => "answer",
            Self::Report => "report",
            Self::Error => "error",
        };
        Some(vec![kind.to_owned()])
    }

    fn next(self) -> Self {
        match self {
            Self::All => Self::Question,
            Self::Question => Self::Answer,
            Self::Answer => Self::Report,
            Self::Report => Self::Error,
            Self::Error => Self::All,
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Search {
    pub params: SessionSearchParams,
    pub hits: Vec<SearchHit>,
    pub scope_mode: ScopeMode,
    pub kind_filter: KindFilter,
    pub sort: SearchSort,
    pub current_session: Option<String>,
    pub current_project: Option<String>,
}

impl Search {
    pub fn hit_by_id(&self, id: &str) -> Option<&SearchHit> {
        let cursor = id.parse::<i64>().ok()?;
        self.hits.iter().find(|hit| hit.cursor == cursor)
    }

    fn badges(&self) -> String {
        let sort = match self.sort {
            SearchSort::Recent => "按时间",
            SearchSort::Relevance => "按相关度",
        };
        format!(
            "[{} · {} · {sort}]",
            self.scope_mode.label(),
            self.kind_filter.label()
        )
    }

    pub fn title(&self, state: &str) -> String {
        let q = self.params.query.trim();
        if q.is_empty() {
            format!("{state} {}", self.badges())
        } else {
            format!("{state} · {q} {}", self.badges())
        }
    }

    fn apply_scope(&mut self) {
        match self.scope_mode {
            ScopeMode::CurrentSession => {
                self.params.scope.session_id = self.current_session.clone();
                self.params.scope.project = None;
            }
            ScopeMode::CurrentProject => {
                self.params.scope.session_id = None;
                self.params.scope.project = self.current_project.clone();
            }
            ScopeMode::All => {
                self.params.scope.session_id = None;
                self.params.scope.project = None;
            }
        }
    }

    fn apply_filters(&mut self) {
        self.params.kinds = self.kind_filter.as_param();
        self.params.sort = Some(self.sort);
    }

    fn reset_query(&mut self, picker_rows: &mut Vec<PickerRow>, picker_selected: &mut usize) {
        self.params.before = None;
        self.hits.clear();
        picker_rows.clear();
        *picker_selected = 0;
    }

    /// Build a styled snippet line using UTF-8 byte ranges relative to `snippet`.
    /// Replacing single-byte `\n`/`\r` with single-byte `' '` preserves all byte offsets.
    pub fn highlight_line(
        prefix: String,
        snippet: &str,
        ranges: &[(usize, usize)],
    ) -> Line<'static> {
        let clean = snippet.replace(['\n', '\r'], " ");
        let mut spans = vec![Span::styled(prefix, theme::muted())];
        let highlight = Style::default()
            .fg(theme::palette().warn)
            .add_modifier(Modifier::BOLD);
        let mut cursor = 0;
        for &(start, end) in ranges {
            if start < cursor || start >= end || end > clean.len() {
                continue;
            }
            if !clean.is_char_boundary(start) || !clean.is_char_boundary(end) {
                continue;
            }
            if start > cursor {
                spans.push(Span::raw(clean[cursor..start].to_owned()));
            }
            spans.push(Span::styled(clean[start..end].to_owned(), highlight));
            cursor = end;
        }
        if cursor < clean.len() {
            spans.push(Span::raw(clean[cursor..].to_owned()));
        }
        Line::from(spans)
    }

    /// Handle search-specific keys inside `PickerKind::Search`.
    /// Returns `Some(effects)` when consumed, or `None` to fall through to default picker keys.
    pub fn handle_key(picker: &mut Picker, key: KeyEvent) -> Option<(bool, Vec<Effect>)> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if !matches!(picker.kind, PickerKind::Search(_)) {
            return None;
        }
        let current_id = match key.code {
            KeyCode::Enter => picker.current().map(|row| row.id.clone()),
            KeyCode::Char('p' | 'o') if ctrl => picker.current().map(|row| row.id.clone()),
            _ => None,
        };
        let PickerKind::Search(search) = &mut picker.kind else {
            return None;
        };
        match key.code {
            KeyCode::Tab => {
                if search.params.query.trim().is_empty() && !picker.filter.trim().is_empty() {
                    search.params.query = picker.filter.trim().to_owned();
                    picker.filter.clear();
                }
                search.scope_mode = search.scope_mode.next(search.current_session.is_some());
                search.apply_scope();
                search.apply_filters();
                search.reset_query(&mut picker.rows, &mut picker.selected);
                picker.title = search.title("搜索中");
                Some((false, vec![Effect::Search(search.params.clone())]))
            }
            KeyCode::BackTab => {
                if search.params.query.trim().is_empty() && !picker.filter.trim().is_empty() {
                    search.params.query = picker.filter.trim().to_owned();
                    picker.filter.clear();
                }
                search.kind_filter = search.kind_filter.next();
                search.apply_filters();
                search.reset_query(&mut picker.rows, &mut picker.selected);
                picker.title = search.title("搜索中");
                Some((false, vec![Effect::Search(search.params.clone())]))
            }
            KeyCode::Char('s') if ctrl => {
                if search.params.query.trim().is_empty() && !picker.filter.trim().is_empty() {
                    search.params.query = picker.filter.trim().to_owned();
                    picker.filter.clear();
                }
                search.sort = match search.sort {
                    SearchSort::Recent => SearchSort::Relevance,
                    SearchSort::Relevance => SearchSort::Recent,
                };
                search.apply_filters();
                search.reset_query(&mut picker.rows, &mut picker.selected);
                picker.title = search.title("搜索中");
                Some((false, vec![Effect::Search(search.params.clone())]))
            }
            KeyCode::Char('r') if ctrl => {
                let typed = picker.filter.trim();
                if !typed.is_empty() {
                    search.params.query = typed.to_owned();
                    picker.filter.clear();
                }
                search.apply_scope();
                search.apply_filters();
                search.reset_query(&mut picker.rows, &mut picker.selected);
                picker.title = search.title("搜索中");
                Some((false, vec![Effect::Search(search.params.clone())]))
            }
            KeyCode::Char('p') if ctrl => {
                let Some(id) = current_id else {
                    return Some((false, Vec::new()));
                };
                if id.is_empty() {
                    return Some((false, Vec::new()));
                }
                let Some(hit) = search.hit_by_id(&id).cloned() else {
                    return Some((false, Vec::new()));
                };
                Some((false, vec![Effect::ReadHit(hit)]))
            }
            KeyCode::Char('o') if ctrl => {
                let Some(id) = current_id else {
                    return Some((false, Vec::new()));
                };
                if id.is_empty() {
                    return Some((false, Vec::new()));
                }
                let Some(hit) = search.hit_by_id(&id).cloned() else {
                    return Some((false, Vec::new()));
                };
                Some((true, vec![Effect::JumpHit { hit, new_tab: true }]))
            }
            KeyCode::Enter => match current_id {
                None => {
                    let typed = picker.filter.trim();
                    if typed.is_empty() {
                        return Some((false, Vec::new()));
                    }
                    search.params.query = typed.to_owned();
                    picker.filter.clear();
                    search.apply_scope();
                    search.apply_filters();
                    search.reset_query(&mut picker.rows, &mut picker.selected);
                    picker.title = search.title("搜索中");
                    Some((false, vec![Effect::Search(search.params.clone())]))
                }
                Some(id) if id.is_empty() => {
                    Some((false, vec![Effect::Search(search.params.clone())]))
                }
                Some(id) => {
                    let Some(hit) = search.hit_by_id(&id).cloned() else {
                        return Some((false, Vec::new()));
                    };
                    Some((
                        true,
                        vec![Effect::JumpHit {
                            hit,
                            new_tab: false,
                        }],
                    ))
                }
            },
            _ => None,
        }
    }
}

impl Tab {
    pub fn start_search(&mut self, scope: SearchScope, query: String) -> Vec<Effect> {
        let scope_mode = if scope.session_id.is_some() {
            ScopeMode::CurrentSession
        } else if scope.project.is_some() {
            ScopeMode::CurrentProject
        } else {
            ScopeMode::All
        };
        let sort = SearchSort::Recent;
        let params = SessionSearchParams {
            query: query.clone(),
            scope: scope.clone(),
            sort: Some(sort),
            ..Default::default()
        };
        let search = Search {
            params: params.clone(),
            hits: Vec::new(),
            scope_mode,
            kind_filter: KindFilter::All,
            sort,
            current_session: self.session.clone(),
            current_project: None,
        };
        let empty_open = query.trim().is_empty()
            && scope.session_id.is_none()
            && scope.project.is_none()
            && scope.group.is_none();
        let title = if empty_open {
            search.title("历史搜索")
        } else {
            search.title("搜索中")
        };
        self.show_picker(PickerKind::Search(Box::new(search)), &title, Vec::new(), 0);
        if empty_open {
            Vec::new()
        } else {
            vec![Effect::Search(params)]
        }
    }

    pub fn search_page(
        &mut self,
        params: SessionSearchParams,
        result: Result<SessionSearchResult, String>,
    ) {
        let Some(Popup::Picker(picker)) = self.popups.last_mut() else {
            return;
        };
        let PickerKind::Search(search) = &mut picker.kind else {
            return;
        };
        if search.params != params {
            return;
        }
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                picker.title = search.title(&format!("搜索失败 · {error}"));
                return;
            }
        };
        if params.before.is_some() {
            picker.rows.pop(); // Replace the "more" row in place.
        } else {
            picker.rows.clear();
            search.hits.clear();
            picker.selected = 0;
        }
        picker.title = search.title("历史");
        for hit in page.items {
            let project = workspace_label(&hit.project);
            let name = hit.name.as_deref().unwrap_or(&hit.session_id);
            let kind = match hit.kind.as_str() {
                "question" => "问题",
                "answer" => "回答",
                "report" => "报告",
                _ => "错误",
            };
            let prefix = format!("{kind} · {project} · {name}  ");
            let snippet_plain = hit.snippet.replace(['\n', '\r'], " ");
            let line = Search::highlight_line(prefix.clone(), &hit.snippet, &hit.match_ranges);
            picker.rows.push(PickerRow {
                id: hit.cursor.to_string(),
                search: format!("{prefix}{snippet_plain} {} {}", hit.project, hit.session_id),
                line,
                group: None,
            });
            search.hits.push(hit);
        }
        search.params.before = page.next_before;
        if page.next_before.is_some() {
            picker.rows.push(PickerRow {
                id: String::new(),
                search: String::new(),
                line: "更早的结果…".into(),
                group: None,
            });
        }
        if picker.rows.is_empty() {
            picker.title = search.title("没有匹配的历史");
        }
    }

    pub fn show_hit(&mut self, hit: SearchHit, result: Result<SessionEvent, String>) {
        let Some(Popup::Picker(picker)) = self.popups.last_mut() else {
            return;
        };
        let PickerKind::Search(search) = &picker.kind else {
            return;
        };
        if picker
            .current()
            .is_none_or(|row| row.id != hit.cursor.to_string())
        {
            return;
        }
        let event = match result {
            Ok(event) => event,
            Err(error) => {
                picker.title = search.title(&format!("读取失败 · {error}"));
                return;
            }
        };
        let data = &event.payload;
        let fields: &[&str] = match event.kind.as_str() {
            "user_message" => &["content"],
            "turn_finished" => &["text"],
            "agent_report" => &["summary", "validation", "blockers"],
            "turn_failed" => &["reason"],
            _ => &["error"],
        };
        let text = fields
            .iter()
            .filter_map(|key| data[*key].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let title = format!(
            "{} · {} · seq {} · {}",
            hit.at, hit.session_id, hit.seq, hit.turn_id
        );
        let mut pager = Pager::new(&title, PagerSource::Message(text));
        pager.scroll = 0;
        self.popups.push(Popup::Pager(pager));
    }
}
