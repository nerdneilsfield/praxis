//! History search leaves the live tab, its draft and its subscriptions alone.
use super::{
    popup::{Pager, PagerSource, Picker, PickerKind, PickerRow, Popup, workspace_label},
    state::{Effect, Tab},
    theme,
};
use crate::rpc::types::{
    ForumGetResult, ForumListResult, ForumPostSummary, SearchHit, SearchScope, SearchSort,
    SessionEvent, SessionSearchParams, SessionSearchResult,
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

pub const FORUM_LOAD_MORE_ID: &str = "__forum_load_more__";

static NEXT_FORUM_READ_REQ_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Clone)]
pub struct ForumSearch {
    pub query: String,
    pub offset: usize,
    pub total: usize,
    pub posts: Vec<ForumPostSummary>,
    pub loading_more: bool,
    pub pending_req: Option<u64>,
}

impl PartialEq for ForumSearch {
    fn eq(&self, other: &Self) -> bool {
        self.query == other.query
            && self.offset == other.offset
            && self.total == other.total
            && self.loading_more == other.loading_more
            && self.pending_req == other.pending_req
            && self.posts.len() == other.posts.len()
            && self
                .posts
                .iter()
                .zip(&other.posts)
                .all(|(a, b)| a.id == b.id && a.updated_at == b.updated_at)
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

    /// Handle search-specific keys inside `PickerKind::Search` or `PickerKind::ForumSearch`.
    /// Returns `Some(effects)` when consumed, or `None` to fall through to default picker keys.
    pub fn handle_key(picker: &mut Picker, key: KeyEvent) -> Option<(bool, Vec<Effect>)> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if matches!(picker.kind, PickerKind::ForumSearch(_)) {
            let current_id = match key.code {
                KeyCode::Enter => picker.current().map(|row| row.id.clone()),
                _ => None,
            };
            let PickerKind::ForumSearch(state) = &mut picker.kind else {
                return None;
            };
            return match key.code {
                KeyCode::Char('r') if ctrl => {
                    let typed = picker.filter.trim();
                    if !typed.is_empty() {
                        state.query = typed.to_owned();
                        picker.filter.clear();
                    }
                    state.offset = 0;
                    state.total = 0;
                    state.posts.clear();
                    state.loading_more = false;
                    state.pending_req = None;
                    let query = state.query.clone();
                    picker.rows.clear();
                    picker.selected = 0;
                    picker.title = if query.is_empty() {
                        "论坛搜索中…".to_owned()
                    } else {
                        format!("论坛搜索中 · {query}")
                    };
                    Some((false, vec![Effect::SearchForum { query, offset: 0 }]))
                }
                KeyCode::Enter => match current_id {
                    Some(id) if id == FORUM_LOAD_MORE_ID => {
                        if state.loading_more {
                            return Some((false, Vec::new()));
                        }
                        state.loading_more = true;
                        state.offset = state.posts.len();
                        let query = state.query.clone();
                        let offset = state.offset;
                        picker.title = if query.trim().is_empty() {
                            format!("论坛与收藏（加载更多 {}/{}）", offset, state.total)
                        } else {
                            format!(
                                "论坛与收藏 · {}（加载更多 {}/{}）",
                                query.trim(),
                                offset,
                                state.total
                            )
                        };
                        Some((false, vec![Effect::SearchForum { query, offset }]))
                    }
                    Some(post_id) => {
                        let req_id = NEXT_FORUM_READ_REQ_ID
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        state.pending_req = Some(req_id);
                        Some((false, vec![Effect::ReadForumPost { req_id, post_id }]))
                    }
                    None => {
                        let typed = picker.filter.trim();
                        if typed.is_empty() {
                            return Some((false, Vec::new()));
                        }
                        state.query = typed.to_owned();
                        state.offset = 0;
                        state.total = 0;
                        state.posts.clear();
                        state.loading_more = false;
                        state.pending_req = None;
                        picker.filter.clear();
                        let query = state.query.clone();
                        picker.rows.clear();
                        picker.selected = 0;
                        picker.title = format!("论坛搜索中 · {query}");
                        Some((false, vec![Effect::SearchForum { query, offset: 0 }]))
                    }
                },
                _ => None,
            };
        }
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

    pub fn start_forum_search(&mut self, query: String) -> Vec<Effect> {
        let q = query.trim().to_owned();
        let title = if q.is_empty() {
            "论坛与收藏搜索中…".to_owned()
        } else {
            format!("论坛搜索中 · {q}")
        };
        self.show_picker(
            PickerKind::ForumSearch(Box::new(ForumSearch {
                query: q.clone(),
                offset: 0,
                total: 0,
                posts: Vec::new(),
                loading_more: false,
                pending_req: None,
            })),
            &title,
            Vec::new(),
            0,
        );
        vec![Effect::SearchForum {
            query: q,
            offset: 0,
        }]
    }

    pub fn forum_search_page(
        &mut self,
        query: String,
        offset: usize,
        result: Result<ForumListResult, String>,
    ) {
        let Some(Popup::Picker(picker)) = self.popups.last_mut() else {
            return;
        };
        let PickerKind::ForumSearch(state) = &mut picker.kind else {
            return;
        };
        if state.query != query || state.offset != offset {
            return;
        }
        state.loading_more = false;
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                picker.title = format!("论坛搜索失败 · {error}");
                return;
            }
        };
        state.total = page.total;
        if offset == 0 {
            state.posts = page.posts;
            picker.selected = 0;
        } else {
            for post in page.posts {
                if !state.posts.iter().any(|existing| existing.id == post.id) {
                    state.posts.push(post);
                }
            }
        }
        picker.rows.clear();
        let q = query.trim();
        let loaded = state.posts.len();
        let total = state.total;
        picker.title = if state.posts.is_empty() {
            if q.is_empty() {
                "论坛与收藏 · 暂无帖子".to_owned()
            } else {
                format!("论坛与收藏 · {q} · 没有匹配")
            }
        } else if q.is_empty() {
            if loaded < total {
                format!("论坛与收藏（已加载 {loaded}/{total} 条）")
            } else {
                format!("论坛与收藏（共 {total} 条）")
            }
        } else if loaded < total {
            format!("论坛与收藏 · {q}（已加载 {loaded}/{total} 条）")
        } else {
            format!("论坛与收藏 · {q}（{loaded} 条）")
        };

        for post in &state.posts {
            let is_fav = post.category == "favorites";
            let badge = if is_fav {
                "[收藏] ".to_owned()
            } else if post.category.is_empty() {
                "[论坛] ".to_owned()
            } else {
                format!("[{}] ", post.category)
            };
            let (snippet_raw, from_reply) = match post
                .matched_reply_excerpt
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                Some(reply_excerpt) => (reply_excerpt, true),
                None => (post.excerpt.as_str(), false),
            };
            let snippet = snippet_raw.replace(['\n', '\r'], " ");
            let snippet_preview: String = snippet.chars().take(80).collect();
            let mut spans = vec![
                Span::styled(
                    badge,
                    if is_fav {
                        theme::accent()
                    } else {
                        theme::muted()
                    },
                ),
                Span::raw(post.title.clone()),
                Span::styled(format!(" · {}回复", post.reply_count), theme::muted()),
            ];
            if !snippet_preview.is_empty() {
                let sep = if from_reply { " — 回复: " } else { " — " };
                spans.push(Span::styled(
                    format!("{sep}{snippet_preview}"),
                    theme::muted(),
                ));
            }
            picker.rows.push(PickerRow {
                id: post.id.clone(),
                search: format!(
                    "{} {} {} {} {} {}",
                    if is_fav {
                        "[收藏] favorites"
                    } else {
                        &post.category
                    },
                    post.title,
                    post.tags.join(" "),
                    post.author_name,
                    post.workspace.as_deref().unwrap_or_default(),
                    snippet
                ),
                line: Line::from(spans),
                group: None,
            });
        }
        if loaded < total {
            let label = format!("加载更多 (已加载 {loaded} / 共 {total})");
            picker.rows.push(PickerRow {
                id: FORUM_LOAD_MORE_ID.to_owned(),
                search: format!("加载更多 load more {label}"),
                line: Line::from(vec![
                    Span::styled("↻ ", theme::accent()),
                    Span::styled(label, theme::accent()),
                ]),
                group: None,
            });
        }
        picker.selected = picker.selected.min(picker.rows.len().saturating_sub(1));
    }

    pub fn show_forum_post(&mut self, req_id: u64, result: Result<ForumGetResult, String>) {
        let Some(Popup::Picker(picker)) = self.popups.last_mut() else {
            return;
        };
        let PickerKind::ForumSearch(state) = &mut picker.kind else {
            return;
        };
        if state.pending_req != Some(req_id) {
            return;
        }
        state.pending_req = None;
        let res = match result {
            Ok(res) => res,
            Err(error) => {
                picker.title = format!("读取帖子失败 · {error}");
                self.hint = Some(error);
                return;
            }
        };
        let post = &res.post;
        let badge = if post.category == "favorites" {
            "[收藏]"
        } else {
            post.category.as_str()
        };
        let mut sections = Vec::new();
        let mut meta = vec![
            format!("分类: {badge}"),
            format!("状态: {}", post.status),
            format!("作者: {}", post.author_name),
        ];
        if let Some(ws) = post.workspace.as_deref().filter(|s| !s.is_empty()) {
            meta.push(format!("工作区: {ws}"));
        }
        if !post.tags.is_empty() {
            meta.push(format!("标签: {}", post.tags.join(", ")));
        }
        sections.push(format!("{}\n{}", post.title, meta.join(" · ")));
        if !post.body.trim().is_empty() {
            sections.push(post.body.trim().to_owned());
        }
        if res.replies.is_empty() {
            sections.push("（暂无回复）".to_owned());
        } else {
            sections.push(format!("--- 回复（{}） ---", res.replies.len()));
            for (idx, reply) in res.replies.iter().enumerate() {
                sections.push(format!(
                    "#{} {}:\n{}",
                    idx + 1,
                    reply.author_name,
                    reply.body.trim()
                ));
            }
        }
        let title = if post.category == "favorites" {
            format!("[收藏] {}", post.title)
        } else {
            post.title.clone()
        };
        let mut pager = Pager::new(&title, PagerSource::Message(sections.join("\n\n")));
        pager.scroll = 0;
        self.popups.push(Popup::Pager(pager));
    }
}
