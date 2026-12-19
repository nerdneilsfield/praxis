//! Open workspace files shown alongside conversation tabs.

use super::theme;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    text::{Line, Span},
    widgets::{Paragraph, Widget},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Request issued by `App` for the driver to fetch a workspace file over RPC.
#[derive(Debug, Clone)]
pub struct FileReadRequest {
    pub id: u64,
    pub epoch: u64,
    pub workspace: String,
    pub path: String,
    pub fallback: Option<String>,
    pub fallback_line: Option<usize>,
    pub if_revision: Option<String>,
}

/// Request issued by `App` to read a read-only archive artifact by id.
#[derive(Debug, Clone)]
pub struct ArtifactReadRequest {
    pub id: u64,
    pub epoch: u64,
    pub session: String,
    pub reference: String,
}

pub type ArtifactReadPayload = (Option<String>, Option<String>, Vec<u8>, bool);

/// A peek overlay either borrows an already open file tab or holds a loaded doc
/// that moves directly into `App::files` when promoted (never re-reading).
#[derive(Debug, Clone)]
pub enum PeekTarget {
    Existing(u64),
    Owned(Box<FileDoc>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    Loading,
    Ready,
    Error(String),
}

/// An open workspace text file tab.
#[derive(Debug, Clone)]
pub struct FileDoc {
    pub id: u64,
    pub remote: Option<String>,
    pub workspace: String,
    /// Workspace-relative normalized path (updated to daemon canonical path on load).
    pub path: String,
    /// When `Some`, this is a read-only archived artifact and must never be written back.
    pub artifact_id: Option<String>,
    pub title: String,
    pub revision: Option<String>,
    pub text: String,
    pub line_count: usize,
    pub state: FileState,
    pub scroll: usize,
    pub left: usize,
    pub target_line: Option<usize>,
    pub origin_session: Option<u64>,
    pub epoch: u64,
    /// Last rendered body height for page scrolling.
    pub viewport_rows: usize,
}

impl FileDoc {
    pub fn new(
        id: u64,
        remote: Option<String>,
        workspace: String,
        path: String,
        target_line: Option<usize>,
        origin_session: Option<u64>,
    ) -> Self {
        let title = basename(&path);
        Self {
            id,
            remote,
            workspace,
            path,
            artifact_id: None,
            title,
            revision: None,
            text: String::new(),
            line_count: 0,
            state: FileState::Loading,
            scroll: 0,
            left: 0,
            target_line,
            origin_session,
            epoch: 1,
            viewport_rows: 20,
        }
    }

    pub fn new_artifact(
        id: u64,
        remote: Option<String>,
        workspace: String,
        reference: String,
        origin_session: Option<u64>,
    ) -> Self {
        let mut doc = Self::new(
            id,
            remote,
            workspace,
            reference.clone(),
            None,
            origin_session,
        );
        doc.artifact_id = Some(reference);
        doc
    }

    pub fn matches_key(&self, remote: &Option<String>, workspace: &str, path: &str) -> bool {
        self.artifact_id.is_none()
            && self.remote == *remote
            && self.workspace == workspace
            && self.path == path
    }

    pub fn apply_artifact_read(
        &mut self,
        name: Option<String>,
        sha256: Option<String>,
        bytes: &[u8],
        truncated: bool,
    ) {
        if let Some(name) = name.filter(|s| !s.is_empty()) {
            self.title = basename(&name);
            self.path = name;
        }
        self.revision = sha256;
        match std::str::from_utf8(bytes) {
            Ok(text) => {
                self.text = if truncated {
                    format!("{text}\n… 预览已截断（归档只读）")
                } else {
                    text.to_owned()
                };
                self.line_count = count_lines(&self.text);
                self.state = FileState::Ready;
                self.scroll = self.scroll.min(self.max_scroll());
            }
            Err(_) => {
                self.text.clear();
                self.line_count = 0;
                self.state = FileState::Error("非 UTF-8 归档产物（暂不支持二进制预览）".into());
            }
        }
    }

    pub fn apply_read(&mut self, canon_path: String, revision: String, bytes: &[u8]) {
        self.path = canon_path;
        self.title = basename(&self.path);
        self.revision = Some(revision);
        match std::str::from_utf8(bytes) {
            Ok(text) => {
                self.text = text.to_owned();
                self.line_count = count_lines(&self.text);
                self.state = FileState::Ready;
                if let Some(line) = self.target_line.take() {
                    self.jump_to_line(line);
                } else {
                    self.scroll = self.scroll.min(self.max_scroll());
                }
            }
            Err(_) => {
                self.text.clear();
                self.line_count = 0;
                self.state = FileState::Error("非 UTF-8 文本文件（暂不支持二进制预览）".into());
            }
        }
    }

    pub fn apply_error(&mut self, message: String) {
        self.state = FileState::Error(message);
    }

    pub fn jump_to_line(&mut self, line: usize) {
        let target = line.saturating_sub(1);
        self.scroll = target.min(self.max_scroll());
    }

    pub fn max_scroll(&self) -> usize {
        self.line_count.saturating_sub(1)
    }

    pub fn scroll_by(&mut self, delta: isize) {
        if delta < 0 {
            self.scroll = self.scroll.saturating_sub(delta.unsigned_abs());
        } else {
            self.scroll = self
                .scroll
                .saturating_add(delta as usize)
                .min(self.max_scroll());
        }
    }

    /// Handle keys local to the read-only file view. Tab switching and Esc are handled by `App`.
    pub fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.viewport_rows.saturating_sub(1).max(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') if !ctrl => self.scroll_by(-1),
            KeyCode::Down | KeyCode::Char('j') if !ctrl => self.scroll_by(1),
            KeyCode::PageUp => self.scroll_by(-(page as isize)),
            KeyCode::PageDown => self.scroll_by(page as isize),
            KeyCode::Char('u') if ctrl => self.scroll_by(-((page / 2).max(1) as isize)),
            KeyCode::Char('d') if ctrl => self.scroll_by((page / 2).max(1) as isize),
            KeyCode::Left | KeyCode::Char('h') if !ctrl => self.left = self.left.saturating_sub(4),
            KeyCode::Right | KeyCode::Char('l') if !ctrl => self.left = self.left.saturating_add(4),
            KeyCode::Char('g') | KeyCode::Home => {
                self.scroll = 0;
                self.left = 0;
            }
            KeyCode::Char('G') | KeyCode::End => self.scroll = self.max_scroll(),
            _ => {}
        }
    }
}

/// Normalize a workspace-relative path for client-side deduplication before daemon confirms.
/// Preserves absolute paths outside `workspace` and `..` segments so the daemon rejects escapes.
pub fn normalize_rel(raw: &str, workspace: &str) -> String {
    let slash = raw.replace('\\', "/");
    let ws = workspace.replace('\\', "/");
    let ws = ws.trim_end_matches('/');
    let stripped = if !ws.is_empty() && slash.starts_with(ws) {
        let rest = &slash[ws.len()..];
        if let Some(after) = rest.strip_prefix('/') {
            after
        } else {
            return slash;
        }
    } else if slash.starts_with('/') {
        return slash;
    } else {
        slash.as_str()
    };
    let mut parts = Vec::new();
    for part in stripped.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        stripped.to_owned()
    } else {
        parts.join("/")
    }
}

/// Split `/open` argument into `(primary_path, line_hint, fallback_raw_path)`.
/// Supports spaces, Chinese characters, and surrounding single/double quotes.
pub fn split_path_line(raw: &str) -> (String, Option<usize>, Option<String>) {
    let trimmed = raw.trim();
    if let Some(first) = trimmed.chars().next()
        && matches!(first, '"' | '\'')
    {
        let rest = &trimmed[first.len_utf8()..];
        if let Some(end) = rest.find(first) {
            let quoted = rest[..end].to_owned();
            let after = rest[end + first.len_utf8()..].trim();
            if let Some(line) = after.strip_prefix(':').and_then(parse_positive_line) {
                return (quoted, Some(line), None);
            }
            if after.is_empty() {
                return (quoted, None, None);
            }
        }
    }
    if let Some((prefix, suffix)) = trimmed.rsplit_once(':')
        && !prefix.is_empty()
        && let Some(line) = parse_positive_line(suffix)
    {
        return (prefix.to_owned(), Some(line), Some(trimmed.to_owned()));
    }
    (trimmed.to_owned(), None, None)
}

fn parse_positive_line(raw: &str) -> Option<usize> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<usize>().ok().filter(|&n| n >= 1)
}

fn basename(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    normalized
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

/// Slice a single line by display columns (`left` offset, at most `max_width` columns).
fn slice_columns(text: &str, left: usize, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut col = 0usize;
    let mut used = 0usize;
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if col + w <= left {
            col += w;
            continue;
        }
        if col < left {
            // Skip a wide character straddling the left crop boundary.
            if used < max_width {
                out.push(' ');
                used += 1;
            }
            col += w;
            continue;
        }
        if used + w > max_width {
            break;
        }
        out.push(ch);
        used += w;
        col += w;
    }
    out
}

pub fn cite_text(doc: &FileDoc) -> String {
    if let Some(id) = &doc.artifact_id {
        format!("@artifact:{id}")
    } else if doc.path.contains(char::is_whitespace) {
        format!("@\"{}\"", doc.path)
    } else {
        format!("@{}", doc.path)
    }
}

/// Hit-test a rendered timeline row (`layout.cells[y]`) at display column `col`.
/// Prefers known `workspace_files` (handling spaces and Chinese names), then falls
/// back to slash-containing relative path tokens (excluding URLs).
pub fn path_at_column(row: &[String], col: usize, workspace_files: &[String]) -> Option<String> {
    if col >= row.len() {
        return None;
    }
    let mut text = String::new();
    let mut col_to_byte = Vec::with_capacity(row.len());
    for cell in row {
        col_to_byte.push(text.len());
        text.push_str(cell);
    }
    let target_byte = col_to_byte[col];
    let target_end = col_to_byte.get(col + 1).copied().unwrap_or(text.len());
    if text[target_byte..target_end].trim().is_empty() {
        return None;
    }

    // 1. Exact match against known workspace files (longest match wins).
    let mut best: Option<(usize, String)> = None;
    for file in workspace_files {
        if file.is_empty() {
            continue;
        }
        let mut from = 0;
        while let Some(pos) = text[from..].find(file.as_str()) {
            let start = from + pos;
            let mut end = start + file.len();
            if target_byte >= start && target_byte < end {
                // Include an immediately following `:line` suffix when present.
                if let Some(rest) = text[end..].strip_prefix(':') {
                    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
                    if digits > 0 {
                        end += 1 + digits;
                    }
                }
                if best.as_ref().is_none_or(|(len, _)| file.len() > *len) {
                    best = Some((file.len(), text[start..end].to_owned()));
                }
            }
            from = start + file.len().max(1);
        }
    }
    if let Some((_, hit)) = best {
        return Some(hit);
    }

    // 2. Fallback: token containing `/` around `target_byte`, excluding URLs.
    let is_delim = |ch: char| {
        ch.is_whitespace() || matches!(ch, '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>')
    };
    let start = text[..target_byte]
        .char_indices()
        .rev()
        .find(|(_, ch)| is_delim(*ch))
        .map_or(0, |(idx, ch)| idx + ch.len_utf8());
    let end = text[target_byte..]
        .char_indices()
        .find(|(_, ch)| is_delim(*ch))
        .map_or(text.len(), |(idx, _)| target_byte + idx);
    let token = text[start..end].trim_end_matches(['.', ',', ';', '。', '，', '；']);
    if token.is_empty() || token.contains("://") || !token.contains('/') {
        return None;
    }
    if token.starts_with('/') && !token.starts_with("./") {
        return None;
    }
    Some(token.to_owned())
}

pub fn draw(doc: &mut FileDoc, area: Rect, buffer: &mut Buffer) {
    draw_inner(doc, area, buffer, false);
}

pub fn draw_peek(doc: &mut FileDoc, area: Rect, buffer: &mut Buffer) {
    draw_inner(doc, area, buffer, true);
}

fn draw_inner(doc: &mut FileDoc, area: Rect, buffer: &mut Buffer, peek: bool) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let body = Rect::new(
        area.x,
        area.y + 1,
        area.width,
        area.height.saturating_sub(2),
    );
    doc.viewport_rows = usize::from(body.height);
    let rev = doc
        .revision
        .as_deref()
        .map(|r| &r[..r.len().min(8)])
        .unwrap_or("-");
    let tag = if doc.artifact_id.is_some() {
        "[只读归档] "
    } else if peek {
        "[快看] "
    } else {
        ""
    };
    let header_text = match &doc.state {
        FileState::Loading => format!("{tag}{} · 正在读取…", doc.path),
        FileState::Ready => format!(
            "{tag}{} · {} 行 · rev {} · 第 {} 行",
            doc.path,
            doc.line_count,
            rev,
            doc.scroll.saturating_add(1).min(doc.line_count.max(1))
        ),
        FileState::Error(_) => format!("{tag}{} · 读取失败", doc.path),
    };
    super::view::header(buffer, area, &header_text);

    match &doc.state {
        FileState::Loading => {
            if body.height > 0 {
                Paragraph::new(Line::styled("正在读取文件…", theme::muted())).render(body, buffer);
            }
        }
        FileState::Error(err) => {
            if body.height > 0 {
                Paragraph::new(Line::styled(err.clone(), theme::fg(theme::palette().error)))
                    .render(body, buffer);
            }
        }
        FileState::Ready => {
            if body.height > 0 {
                let gutter_digits = doc.line_count.max(1).to_string().len();
                let gutter_width = gutter_digits + 2;
                let text_room = usize::from(body.width).saturating_sub(gutter_width);
                let mut rendered = Vec::with_capacity(usize::from(body.height));
                for (offset, line) in doc
                    .text
                    .lines()
                    .skip(doc.scroll)
                    .take(usize::from(body.height))
                    .enumerate()
                {
                    let num = doc.scroll + offset + 1;
                    let clean = line.trim_end_matches('\r');
                    let num_span = Span::styled(format!("{num:>gutter_digits$}  "), theme::muted());
                    let visible = slice_columns(clean, doc.left, text_room);
                    rendered.push(Line::from(vec![num_span, Span::raw(visible)]));
                }
                if rendered.is_empty() {
                    rendered.push(Line::styled("（空文件）", theme::muted()));
                }
                Paragraph::new(rendered).render(body, buffer);
            }
        }
    }

    if area.height >= 2 {
        let hint = if peek {
            "Enter 固定为标签 · @ 引用 · ↑↓/PgUp/PgDn 滚动 · Esc 关闭"
        } else {
            "Esc 返回 · ↑↓/j/k/PgUp/PgDn 滚动 · ←→ 横向 · g/G 首尾 · Ctrl+X w 关闭"
        };
        let shown = if hint.width() > usize::from(area.width) {
            if peek {
                "Enter 固定 · @ 引用 · Esc 关闭"
            } else {
                "Esc 返回 · Ctrl+X w 关闭"
            }
        } else {
            hint
        };
        super::view::footer(buffer, area, shown);
    }
}
