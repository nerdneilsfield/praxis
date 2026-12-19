//! Open workspace files shown alongside conversation tabs.

use super::{
    markdown,
    pictures::{Pictures, RichRequest},
    theme,
};
use crate::images::ImageRef;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Widget},
};
use ratatui_textarea::TextArea;
use std::collections::{HashMap, HashSet};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Request issued by `App` for the driver to fetch a workspace file over RPC.
#[derive(Debug, Clone)]
pub struct FileReadRequest {
    pub id: u64,
    pub epoch: u64,
    pub base_edit_gen: u64,
    pub workspace: String,
    pub path: String,
    pub fallback: Option<String>,
    pub fallback_line: Option<usize>,
    pub if_revision: Option<String>,
}

/// Request issued by `App` for the driver to write a workspace file over RPC.
#[derive(Debug, Clone)]
pub struct FileWriteRequest {
    pub id: u64,
    pub epoch: u64,
    pub workspace: String,
    pub path: String,
    pub expected_revision: Option<String>,
    pub bytes: Vec<u8>,
}

#[derive(Clone)]
pub struct InFlightSave {
    pub snapshot_text: String,
    pub snapshot_bytes: Vec<u8>,
    pub refresh_after: bool,
    pub save_as: bool,
}

/// Decode UTF-8 text preserving BOM, CRLF, and trailing newline flags for lossless round-trip.
pub fn decode_text_bytes(bytes: &[u8]) -> Result<(String, bool, bool, bool), std::str::Utf8Error> {
    let (has_bom, body) = match bytes.strip_prefix(b"\xef\xbb\xbf") {
        Some(rest) => (true, rest),
        None => (false, bytes),
    };
    let text = std::str::from_utf8(body)?;
    let crlf = text.contains("\r\n");
    let normalized = if crlf {
        text.replace("\r\n", "\n")
    } else {
        text.to_owned()
    };
    let (trailing_newline, stripped) = match normalized.strip_suffix('\n') {
        Some(rest) => (true, rest.to_owned()),
        None => (false, normalized),
    };
    Ok((stripped, has_bom, crlf, trailing_newline))
}

/// Re-encode edited text using the file's original BOM, line-ending, and trailing-newline flags.
pub fn encode_text_bytes(text: &str, has_bom: bool, crlf: bool, trailing_newline: bool) -> Vec<u8> {
    let mut body = if crlf {
        text.replace("\n", "\r\n")
    } else {
        text.to_owned()
    };
    if trailing_newline {
        body.push_str(if crlf { "\r\n" } else { "\n" });
    }
    if has_bom {
        let mut out = Vec::with_capacity(3 + body.len());
        out.extend_from_slice(b"\xef\xbb\xbf");
        out.extend_from_slice(body.as_bytes());
        out
    } else {
        body.into_bytes()
    }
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

/// How a file tab renders its contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Source,
    Preview,
}

pub fn is_markdown(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown") || lower.ends_with(".mdx")
}

pub fn default_mode(path: &str) -> ViewMode {
    if is_markdown(path) {
        ViewMode::Preview
    } else {
        ViewMode::Source
    }
}

/// Resolve a link target relative to a workspace-relative markdown file path.
/// Returns `None` for external URLs (`scheme://` or `mailto:`).
/// Otherwise returns `(relative_path, anchor)` while preserving `..` escapes for daemon rejection.
pub fn resolve_relative_link(
    base_path: &str,
    dest: &str,
) -> Option<(Option<String>, Option<String>)> {
    let trimmed = dest.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed.starts_with("mailto:")
        || trimmed.starts_with("data:")
    {
        return None;
    }
    let (raw_path, anchor) = match trimmed.split_once('#') {
        Some((p, a)) => (p, (!a.is_empty()).then(|| a.to_owned())),
        None => (trimmed, None),
    };
    if raw_path.is_empty() {
        return Some((None, anchor));
    }
    if raw_path.starts_with('/') {
        return Some((Some(raw_path.to_owned()), anchor));
    }
    let base_norm = base_path.replace('\\', "/");
    let mut parts: Vec<&str> = base_norm
        .rsplit_once('/')
        .map_or("", |(dir, _)| dir)
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    let raw_norm = raw_path.replace('\\', "/");
    for seg in raw_norm.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(last) = parts.last()
                    && *last != ".."
                {
                    parts.pop();
                } else {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    Some((Some(parts.join("/")), anchor))
}

#[derive(Clone)]
struct PreviewCache {
    key: (u16, u16, usize, u64, bool),
    lines: Vec<Line<'static>>,
    slots: Vec<(usize, ImageRef)>,
    rich_wanted: Vec<(usize, usize, RichRequest)>,
    /// Visible-gated workspace document image placeholders/slots `(row, span, rel_path)`.
    doc_image_slots: Vec<(usize, usize, String)>,
    /// Rendered row of each heading in `FileDoc::outline`, in document order.
    heading_rows: Vec<Option<usize>>,
}

/// An open workspace text file tab.
#[derive(Clone)]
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
    pub mode: ViewMode,
    pub scroll: usize,
    pub left: usize,
    pub target_line: Option<usize>,
    pub pending_anchor: Option<String>,
    /// Relative rendered-row offset preserved below `pending_anchor` across refreshes.
    pub pending_anchor_offset: usize,
    pub jump_stack: Vec<usize>,
    pub outline: Vec<markdown::Heading>,
    pub links: Vec<markdown::DocLink>,
    /// Relative image paths resolved for Markdown preview (`None` = failed/unsupported).
    pub doc_images: HashMap<String, Option<ImageRef>>,
    /// Relative image paths currently being fetched (single-flight per doc).
    pub image_loading: HashSet<String>,
    /// Monotonic generation incremented on forced image invalidation to drop stale receipts.
    pub image_gen: u64,
    /// Relative image paths discovered in the visible viewport for the driver to fetch.
    pub image_requests: Vec<(u64, String)>,
    pub origin_session: Option<u64>,
    pub epoch: u64,
    pub content_rev: u64,
    rendered_len: usize,
    preview_cache: Option<PreviewCache>,
    /// When true, external refreshes jump to the bottom instead of keeping anchor.
    pub follow: bool,
    /// True while a background refresh `workspace/fileRead` is in flight for this doc.
    pub refreshing: bool,
    /// Timestamp of the last refresh check (used for ~1s foreground polling).
    pub last_check: Option<std::time::Instant>,
    /// Original UTF-8 BOM, CRLF, and trailing-newline metadata preserved across saves.
    pub has_bom: bool,
    pub crlf: bool,
    pub trailing_newline: bool,
    /// Exact decoded text corresponding to `baseline_bytes`, keeping mixed EOL files clean.
    pub baseline_text: String,
    /// Exact disk bytes corresponding to `revision`, used for lossless no-op saves.
    pub baseline_bytes: Vec<u8>,
    /// Monotonic edit generation, incremented on every buffer change.
    pub edit_gen: u64,
    /// True when the document is in editable `TextArea` mode.
    pub editing: bool,
    editor: Option<TextArea<'static>>,
    /// Single in-flight save snapshot.
    pub saving: Option<InFlightSave>,
    /// External disk version `(revision, bytes)` detected while dirty or on `Conflict`.
    pub conflict: Option<(String, Vec<u8>)>,
    /// Conflict revision explicitly opened and viewed in the diff view (required for `O`).
    pub conflict_viewed_rev: Option<String>,
    /// Whether the conflict unified diff view is currently displayed.
    pub conflict_diff_open: bool,
    /// Last rendered body height for page scrolling.
    pub viewport_rows: usize,
}

impl std::fmt::Debug for FileDoc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileDoc")
            .field("id", &self.id)
            .field("path", &self.path)
            .field("artifact_id", &self.artifact_id)
            .field("mode", &self.mode)
            .field("state", &self.state)
            .field("scroll", &self.scroll)
            .finish()
    }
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
        let mode = default_mode(&path);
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
            mode,
            scroll: 0,
            left: 0,
            target_line,
            pending_anchor: None,
            pending_anchor_offset: 0,
            jump_stack: Vec::new(),
            outline: Vec::new(),
            links: Vec::new(),
            doc_images: HashMap::new(),
            image_loading: HashSet::new(),
            image_gen: 0,
            image_requests: Vec::new(),
            origin_session,
            epoch: 1,
            content_rev: 0,
            rendered_len: 0,
            preview_cache: None,
            follow: false,
            refreshing: false,
            last_check: None,
            has_bom: false,
            crlf: false,
            trailing_newline: false,
            baseline_text: String::new(),
            baseline_bytes: Vec::new(),
            edit_gen: 0,
            editing: false,
            editor: None,
            saving: None,
            conflict: None,
            conflict_viewed_rev: None,
            conflict_diff_open: false,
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
        let decoded = match std::str::from_utf8(bytes) {
            Ok(text) => Some(text),
            // A capped read can split a trailing multi-byte UTF-8 character.
            Err(err) if truncated && err.error_len().is_none() => {
                std::str::from_utf8(&bytes[..err.valid_up_to()]).ok()
            }
            Err(_) => None,
        };
        match decoded {
            Some(text) => {
                self.text = if truncated {
                    format!("{text}\n… 预览已截断（归档只读）")
                } else {
                    text.to_owned()
                };
                self.line_count = count_lines(&self.text);
                self.content_rev += 1;
                self.preview_cache = None;
                self.refresh_markdown_index();
                self.state = FileState::Ready;
                self.scroll = self.scroll.min(self.max_scroll());
            }
            None => {
                self.text.clear();
                self.line_count = 0;
                self.state = FileState::Error("非 UTF-8 归档产物（暂不支持二进制预览）".into());
            }
        }
    }

    pub fn apply_read(&mut self, canon_path: String, revision: String, bytes: &[u8]) {
        self.refreshing = false;
        self.path = canon_path;
        self.title = basename(&self.path);
        self.revision = Some(revision);
        match decode_text_bytes(bytes) {
            Ok((text, has_bom, crlf, trailing_newline)) => {
                self.has_bom = has_bom;
                self.crlf = crlf;
                self.trailing_newline = trailing_newline;
                self.baseline_text = text.clone();
                self.baseline_bytes = bytes.to_vec();
                self.text = text;
                self.line_count = count_lines(&self.text);
                self.content_rev += 1;
                self.preview_cache = None;
                self.conflict = None;
                self.conflict_viewed_rev = None;
                self.conflict_diff_open = false;
                if self.editing {
                    let mut area = TextArea::from(self.text.split('\n'));
                    area.set_line_number_style(theme::muted());
                    area.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
                    self.editor = Some(area);
                } else {
                    self.editor = None;
                }
                self.refresh_markdown_index();
                self.state = FileState::Ready;
                if self.mode == ViewMode::Source {
                    self.resolve_pending_anchor_source();
                    if let Some(line) = self.target_line.take() {
                        self.jump_to_line(line);
                    } else if self.follow {
                        self.scroll = self.max_scroll();
                    } else {
                        self.scroll = self.scroll.min(self.max_scroll());
                    }
                } else if self.follow {
                    self.target_line = None;
                    self.scroll = self.max_scroll();
                } else {
                    self.scroll = self.scroll.min(self.max_scroll());
                }
            }
            Err(_) => {
                self.text.clear();
                self.line_count = 0;
                self.preview_cache = None;
                self.editor = None;
                self.editing = false;
                self.state = FileState::Error("非 UTF-8 文本文件（暂不支持二进制预览）".into());
            }
        }
    }

    pub fn current_bytes(&self) -> Vec<u8> {
        if self.text == self.baseline_text {
            return self.baseline_bytes.clone();
        }
        encode_text_bytes(&self.text, self.has_bom, self.crlf, self.trailing_newline)
    }

    pub fn is_dirty(&self) -> bool {
        self.state == FileState::Ready
            && self.artifact_id.is_none()
            && self.text != self.baseline_text
    }

    /// Discard unsaved local edits and restore the buffer to the saved baseline.
    pub fn discard_edits(&mut self) {
        if let Ok((text, has_bom, crlf, trailing_newline)) = decode_text_bytes(&self.baseline_bytes)
        {
            self.has_bom = has_bom;
            self.crlf = crlf;
            self.trailing_newline = trailing_newline;
            self.baseline_text = text.clone();
            self.text = text;
            self.line_count = count_lines(&self.text);
            self.edit_gen += 1;
            self.content_rev += 1;
            self.preview_cache = None;
            self.conflict = None;
            self.conflict_viewed_rev = None;
            self.conflict_diff_open = false;
            if self.editing {
                let mut area = TextArea::from(self.text.split('\n'));
                area.set_line_number_style(theme::muted());
                area.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
                self.editor = Some(area);
            } else {
                self.editor = None;
            }
            self.refresh_markdown_index();
        }
    }

    pub fn enter_edit(&mut self) -> Result<(), &'static str> {
        if self.artifact_id.is_some() {
            return Err("归档产物为只读，不能编辑");
        }
        if self.state != FileState::Ready {
            return Err("文件未就绪，暂不可编辑");
        }
        if self.editor.is_none() {
            let mut area = TextArea::from(self.text.split('\n'));
            area.set_line_number_style(theme::muted());
            area.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
            self.editor = Some(area);
        }
        self.editing = true;
        self.conflict_diff_open = false;
        Ok(())
    }

    pub fn exit_edit(&mut self) {
        self.editing = false;
        self.preview_cache = None;
        self.refresh_markdown_index();
    }

    /// Feed a key event into the `TextArea`, preserving a single undo/redo stack.
    pub fn edit_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(area) = self.editor.as_mut() else {
            return false;
        };
        let changed = match key.code {
            KeyCode::Char('z' | '_' | '7') if ctrl => area.undo(),
            KeyCode::Char('y') if ctrl => area.redo(),
            _ => area.input(key),
        };
        if changed {
            self.text = area.lines().join("\n");
            self.line_count = count_lines(&self.text);
            self.edit_gen += 1;
            self.content_rev += 1;
            self.preview_cache = None;
        }
        changed
    }

    pub fn paste_edit(&mut self, text: &str) {
        let Some(area) = self.editor.as_mut() else {
            return;
        };
        let clean = text.replace("\r\n", "\n").replace('\r', "\n");
        area.insert_str(clean);
        self.text = area.lines().join("\n");
        self.line_count = count_lines(&self.text);
        self.edit_gen += 1;
        self.content_rev += 1;
        self.preview_cache = None;
    }

    pub fn begin_save(
        &mut self,
        override_revision: Option<String>,
        save_as_path: Option<String>,
    ) -> Result<FileWriteRequest, &'static str> {
        if self.artifact_id.is_some() {
            return Err("归档产物为只读，不能写回");
        }
        if self.state != FileState::Ready {
            return Err("文件未就绪");
        }
        if self.saving.is_some() {
            return Err("正在保存中，请稍候");
        }
        let bytes = self.current_bytes();
        if bytes.len() > crate::rpc::types::MAX_FILE_RPC_BYTES {
            return Err("文件超出 RPC 大小限制，无法保存");
        }
        let save_as = save_as_path.is_some();
        let target_path = save_as_path.unwrap_or_else(|| self.path.clone());
        let expected_revision = if save_as {
            None
        } else {
            override_revision.or_else(|| self.revision.clone())
        };
        self.saving = Some(InFlightSave {
            snapshot_text: self.text.clone(),
            snapshot_bytes: bytes.clone(),
            refresh_after: false,
            save_as,
        });
        Ok(FileWriteRequest {
            id: self.id,
            epoch: self.epoch,
            workspace: self.workspace.clone(),
            path: target_path,
            expected_revision,
            bytes,
        })
    }

    /// Advance baseline to the saved snapshot; only clears dirty when current bytes match it.
    /// Returns `(refresh_after, is_now_clean)`.
    pub fn finish_save_ok(&mut self, canon_path: String, new_rev: String) -> (bool, bool) {
        let Some(save) = self.saving.take() else {
            return (false, !self.is_dirty());
        };
        self.revision = Some(new_rev);
        self.baseline_text = save.snapshot_text;
        self.baseline_bytes = save.snapshot_bytes;
        if save.save_as {
            // Invalidate in-flight reads/images tied to the old path before switching.
            self.epoch += 1;
            self.refreshing = false;
            self.image_loading.clear();
            self.image_requests.clear();
            self.image_gen += 1;
            self.path = canon_path;
            self.title = basename(&self.path);
            self.refresh_markdown_index();
        }
        self.conflict = None;
        self.conflict_viewed_rev = None;
        self.conflict_diff_open = false;
        (save.refresh_after, !self.is_dirty())
    }

    /// Record a failed save without clearing dirty state. Returns `true` on `conflict`.
    pub fn finish_save_err(&mut self, code: Option<&str>) -> bool {
        let _ = self.saving.take();
        let is_conflict = code == Some("conflict");
        if is_conflict {
            self.conflict_viewed_rev = None;
            self.conflict_diff_open = false;
        }
        is_conflict
    }

    /// Resolve a pending `#anchor` immediately when in Source mode.
    pub fn resolve_pending_anchor_source(&mut self) -> bool {
        if self.mode != ViewMode::Source {
            return false;
        }
        let Some(anchor) = self.pending_anchor.take() else {
            return false;
        };
        self.pending_anchor_offset = 0;
        let slug = markdown::slugify(&anchor);
        if let Some(h) = self
            .outline
            .iter()
            .find(|h| h.anchor == anchor || h.anchor == slug)
        {
            self.jump_to_line(h.source_line);
            true
        } else {
            false
        }
    }

    fn refresh_markdown_index(&mut self) {
        if is_markdown(&self.path) {
            self.outline = markdown::headings(&self.text);
            self.links = markdown::links(&self.text);
        } else {
            self.outline.clear();
            self.links.clear();
        }
    }

    pub fn toggle_mode(&mut self) -> Option<ViewMode> {
        if !is_markdown(&self.path) {
            return None;
        }
        self.mode = match self.mode {
            ViewMode::Preview => ViewMode::Source,
            ViewMode::Source => ViewMode::Preview,
        };
        self.preview_cache = None;
        self.scroll = self.scroll.min(self.max_scroll());
        Some(self.mode)
    }

    pub fn jump_to_heading(&mut self, source_line: usize, anchor: Option<String>) {
        self.jump_stack.push(self.scroll);
        self.pending_anchor_offset = 0;
        if self.mode == ViewMode::Preview {
            if let Some(anchor) = anchor {
                self.pending_anchor = Some(anchor);
            } else if let Some(h) = self.outline.iter().find(|h| h.source_line == source_line) {
                self.pending_anchor = Some(h.anchor.clone());
            } else {
                self.target_line = Some(source_line);
            }
        } else {
            self.jump_to_line(source_line);
        }
    }

    pub fn jump_to_anchor(&mut self, anchor: &str) -> bool {
        let slug = markdown::slugify(anchor);
        let found = self
            .outline
            .iter()
            .find(|h| h.anchor == anchor || h.anchor == slug)
            .map(|h| (h.source_line, h.anchor.clone()));
        if let Some((line, canon)) = found {
            self.jump_to_heading(line, Some(canon));
            true
        } else {
            false
        }
    }

    pub fn pop_jump(&mut self) -> bool {
        if let Some(prev) = self.jump_stack.pop() {
            self.scroll = prev.min(self.max_scroll());
            true
        } else {
            false
        }
    }

    /// Apply an external refresh while keeping the user's anchor + relative offset unless `follow`.
    pub fn apply_refresh(&mut self, canon_path: String, revision: String, bytes: &[u8]) {
        let was_preview = self.mode == ViewMode::Preview;
        let anchor_and_offset = if was_preview && !self.follow {
            self.preview_cache.as_ref().and_then(|cache| {
                self.outline
                    .iter()
                    .enumerate()
                    .filter_map(|(i, h)| {
                        cache.heading_rows.get(i).copied().flatten().map(|r| (h, r))
                    })
                    .rfind(|(_, row)| *row <= self.scroll)
                    .map(|(h, row)| (h.anchor.clone(), self.scroll - row))
            })
        } else {
            None
        };
        let saved_scroll = self.scroll;
        self.apply_read(canon_path, revision, bytes);
        if self.state != FileState::Ready {
            return;
        }
        if self.follow {
            self.scroll = self.max_scroll();
        } else if let Some((anchor, rel_offset)) = anchor_and_offset {
            if self.outline.iter().any(|h| h.anchor == anchor) {
                self.pending_anchor = Some(anchor);
                self.pending_anchor_offset = rel_offset;
            } else {
                self.scroll = saved_scroll.min(self.max_scroll());
            }
        } else {
            self.scroll = saved_scroll.min(self.max_scroll());
        }
    }

    pub fn apply_refresh_unchanged(&mut self) {
        self.refreshing = false;
    }

    pub fn apply_error(&mut self, message: String) {
        self.refreshing = false;
        self.state = FileState::Error(message);
    }

    pub fn apply_doc_image(&mut self, rel_path: String, img_ref: Option<ImageRef>) {
        self.image_loading.remove(&rel_path);
        self.doc_images.insert(rel_path, img_ref);
        self.preview_cache = None;
    }

    pub fn invalidate_images(&mut self) {
        self.doc_images.clear();
        self.image_loading.clear();
        self.image_requests.clear();
        self.image_gen += 1;
        self.preview_cache = None;
    }

    pub fn jump_to_line(&mut self, line: usize) {
        let target = line.saturating_sub(1);
        self.scroll = target.min(self.max_scroll());
    }

    /// Enter conflict diff view and lock the currently shown revision for explicit `O`.
    pub fn open_conflict_diff(&mut self) -> bool {
        let Some((rev, _)) = &self.conflict else {
            return false;
        };
        self.conflict_viewed_rev = Some(rev.clone());
        self.conflict_diff_open = true;
        self.scroll = 0;
        self.left = 0;
        true
    }

    /// Reload the buffered text from the last fetched external conflict bytes.
    pub fn reload_conflict(&mut self) -> bool {
        let Some((rev, bytes)) = self.conflict.take() else {
            return false;
        };
        let path = self.path.clone();
        self.edit_gen += 1;
        self.apply_read(path, rev, &bytes);
        true
    }

    /// True when the conflict diff view is open and has scrollable lines.
    pub fn conflict_diff_lines(&self) -> Vec<Line<'static>> {
        let Some((disk_rev, disk_bytes)) = &self.conflict else {
            return Vec::new();
        };
        let disk_text = decode_text_bytes(disk_bytes)
            .map(|(t, ..)| t)
            .unwrap_or_else(|_| "（磁盘内容非 UTF-8）".into());
        let diff = similar::TextDiff::from_lines(&disk_text, &self.text);
        let mut rows = vec![Line::styled(
            format!(
                "冲突对比（- 磁盘 {}  /  + 本地缓冲）",
                &disk_rev[..disk_rev.len().min(8)]
            ),
            theme::bold(),
        )];
        for change in diff.iter_all_changes() {
            let (prefix, style) = match change.tag() {
                similar::ChangeTag::Delete => ("- ", theme::fg(theme::palette().error)),
                similar::ChangeTag::Insert => ("+ ", theme::fg(theme::palette().ok)),
                similar::ChangeTag::Equal => ("  ", theme::muted()),
            };
            rows.push(Line::styled(
                format!("{prefix}{}", change.value().trim_end_matches('\n')),
                style,
            ));
        }
        rows
    }

    pub fn max_scroll(&self) -> usize {
        let total = if self.conflict_diff_open {
            self.conflict_diff_lines().len()
        } else if self.mode == ViewMode::Preview && self.rendered_len > 0 {
            self.rendered_len
        } else {
            self.line_count
        };
        total.saturating_sub(self.viewport_rows.max(1))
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
            KeyCode::Up | KeyCode::Char('k') if !ctrl => {
                self.follow = false;
                self.scroll_by(-1);
            }
            KeyCode::Down | KeyCode::Char('j') if !ctrl => {
                self.scroll_by(1);
                if self.scroll < self.max_scroll() {
                    self.follow = false;
                }
            }
            KeyCode::PageUp => {
                self.follow = false;
                self.scroll_by(-(page as isize));
            }
            KeyCode::PageDown => {
                self.scroll_by(page as isize);
                if self.scroll < self.max_scroll() {
                    self.follow = false;
                }
            }
            KeyCode::Char('u') if ctrl => {
                self.follow = false;
                self.scroll_by(-((page / 2).max(1) as isize));
            }
            KeyCode::Char('d') if ctrl => {
                self.scroll_by((page / 2).max(1) as isize);
                if self.scroll < self.max_scroll() {
                    self.follow = false;
                }
            }
            KeyCode::Left | KeyCode::Char('h') if !ctrl => self.left = self.left.saturating_sub(4),
            KeyCode::Right | KeyCode::Char('l') if !ctrl => self.left = self.left.saturating_add(4),
            KeyCode::Char('g') | KeyCode::Home => {
                self.follow = false;
                self.scroll = 0;
                self.left = 0;
            }
            KeyCode::Char('G') | KeyCode::End => {
                self.scroll = self.max_scroll();
                self.follow = true;
            }
            KeyCode::Char('f') if !ctrl => {
                self.follow = !self.follow;
                if self.follow {
                    self.scroll = self.max_scroll();
                }
            }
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

pub fn draw(doc: &mut FileDoc, pics: Option<&mut Pictures>, area: Rect, buffer: &mut Buffer) {
    draw_inner(doc, pics, area, buffer, false);
}

pub fn draw_peek(doc: &mut FileDoc, pics: Option<&mut Pictures>, area: Rect, buffer: &mut Buffer) {
    draw_inner(doc, pics, area, buffer, true);
}

/// Map each `outline` heading to its exact rendered row in document order.
/// Only bold heading lines produced by `markdown::render_rich` match, skipping TOC links.
fn map_heading_rows(lines: &[Line<'static>], outline: &[markdown::Heading]) -> Vec<Option<usize>> {
    let mut rows = Vec::with_capacity(outline.len());
    let mut search_from = 0usize;
    for heading in outline {
        let needle = heading.text.trim();
        let found = if needle.is_empty() {
            None
        } else {
            lines[search_from..]
                .iter()
                .enumerate()
                .find_map(|(i, line)| {
                    if !line.style.add_modifier.contains(Modifier::BOLD) {
                        return None;
                    }
                    let joined: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                    (joined.trim() == needle).then_some(search_from + i)
                })
        };
        if let Some(pos) = found {
            search_from = pos + 1;
        }
        rows.push(found);
    }
    rows
}

/// Map a 1-based source line number to a rendered preview row using heading anchors
/// and exact duplicate ordinal matching. Returns `None` when duplicate lines cannot be
/// disambiguated in Preview, signaling the caller to fall back to exact Source positioning.
fn map_source_line_to_preview(
    source_text: &str,
    source_line: usize,
    outline: &[markdown::Heading],
    cache: &PreviewCache,
) -> Option<usize> {
    if let Some((idx, _)) = outline
        .iter()
        .enumerate()
        .find(|(_, h)| h.source_line == source_line)
        && let Some(row) = cache.heading_rows.get(idx).copied().flatten()
    {
        return Some(row);
    }
    let anchors: Vec<(usize, usize)> = outline
        .iter()
        .enumerate()
        .filter_map(|(i, h)| {
            cache
                .heading_rows
                .get(i)
                .copied()
                .flatten()
                .map(|r| (h.source_line, r))
        })
        .collect();
    let total_src = source_text.lines().count().max(1);
    let total_ren = cache.lines.len().max(1);
    let (prev_src, prev_ren) = anchors
        .iter()
        .copied()
        .rfind(|(s, _)| *s <= source_line)
        .unwrap_or((1, 0));
    let (next_src, next_ren) = anchors
        .iter()
        .copied()
        .find(|(s, _)| *s > source_line)
        .unwrap_or((total_src.max(prev_src) + 1, total_ren));
    if let Some(raw_line) = source_text.lines().nth(source_line.saturating_sub(1)) {
        let needle = raw_line.trim().trim_start_matches('#').trim();
        if !needle.is_empty() && prev_ren < next_ren && next_ren <= cache.lines.len() {
            let src_matches: Vec<usize> = source_text
                .lines()
                .enumerate()
                .filter_map(|(i, line)| {
                    let lineno = i + 1;
                    (lineno >= prev_src
                        && lineno < next_src
                        && line.trim().trim_start_matches('#').trim() == needle)
                        .then_some(lineno)
                })
                .collect();
            let ren_exact: Vec<usize> = cache.lines[prev_ren..next_ren]
                .iter()
                .enumerate()
                .filter_map(|(off, line)| {
                    let joined: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                    (joined.trim() == needle).then_some(prev_ren + off)
                })
                .collect();
            if src_matches.len() > 1 {
                if ren_exact.len() == src_matches.len()
                    && let Some(ord) = src_matches.iter().position(|&n| n == source_line)
                {
                    return Some(ren_exact[ord]);
                }
                return None;
            }
            if src_matches.len() == 1 {
                if ren_exact.len() == 1 {
                    return Some(ren_exact[0]);
                }
                let ren_contains: Vec<usize> = cache.lines[prev_ren..next_ren]
                    .iter()
                    .enumerate()
                    .filter_map(|(off, line)| {
                        let joined: String =
                            line.spans.iter().map(|s| s.content.as_ref()).collect();
                        joined.trim().contains(needle).then_some(prev_ren + off)
                    })
                    .collect();
                if ren_contains.len() == 1 {
                    return Some(ren_contains[0]);
                }
            }
        }
    }
    let src_span = next_src.saturating_sub(prev_src).max(1);
    let ren_span = next_ren.saturating_sub(prev_ren);
    Some(prev_ren + (source_line.saturating_sub(prev_src) * ren_span) / src_span)
}

fn build_preview_cache(
    doc: &FileDoc,
    width: u16,
    height: u16,
    pics: Option<&Pictures>,
    key: (u16, u16, usize, u64, bool),
) -> PreviewCache {
    let (rewritten, doc_imgs) = markdown::extract_doc_images(&doc.text);
    let resolved_rels: Vec<Option<String>> = doc_imgs
        .iter()
        .map(|img| {
            resolve_relative_link(&doc.path, &img.dest)
                .and_then(|(rel, _)| rel)
                .filter(|rel| !rel.is_empty())
        })
        .collect();
    let (raw_lines, raw_slots, raw_wanted) =
        markdown::render_rich(&rewritten, width, Some(height), pics);
    if doc_imgs.is_empty() {
        let heading_rows = map_heading_rows(&raw_lines, &doc.outline);
        return PreviewCache {
            key,
            lines: raw_lines,
            slots: raw_slots.into_iter().map(|s| (s.line, s.image)).collect(),
            rich_wanted: raw_wanted,
            doc_image_slots: Vec::new(),
            heading_rows,
        };
    }

    let rich_ok = pics.is_some_and(Pictures::supports_rich_images);
    let slot_cols = width.saturating_sub(3);
    let mut slot_map: HashMap<usize, ImageRef> =
        raw_slots.into_iter().map(|s| (s.line, s.image)).collect();
    let mut wanted_map: HashMap<usize, (usize, RichRequest)> = raw_wanted
        .into_iter()
        .map(|(start, span, req)| (start, (span, req)))
        .collect();
    let mut lines = Vec::with_capacity(raw_lines.len());
    let mut slots = Vec::new();
    let mut rich_wanted = Vec::new();
    let mut doc_image_slots = Vec::new();

    for (orig_row, line) in raw_lines.into_iter().enumerate() {
        if let Some(img) = slot_map.remove(&orig_row) {
            slots.push((lines.len(), img));
        }
        if let Some((span, req)) = wanted_map.remove(&orig_row) {
            rich_wanted.push((lines.len(), span, req));
        }
        let joined: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        if let Some(rest) = joined.trim().strip_prefix("\u{e000}docimg-")
            && let Ok(idx) = rest.parse::<usize>()
            && let Some(info) = doc_imgs.get(idx)
        {
            let rel = resolved_rels.get(idx).and_then(Option::as_deref);
            let loaded = rel.and_then(|r| doc.doc_images.get(r));
            match (rich_ok, loaded, pics) {
                (true, Some(Some(img_ref)), Some(pics)) if pics.has_rich_image(&img_ref.sha256) => {
                    let n = usize::from(pics.inline_rich(img_ref, slot_cols).1.max(1));
                    let row = lines.len();
                    slots.push((row, img_ref.clone()));
                    if let Some(rel) = rel {
                        doc_image_slots.push((row, n, rel.to_owned()));
                    }
                    lines.extend((0..n).map(|_| Line::raw("")));
                }
                (_, Some(None), _) => {
                    lines.push(Line::styled(
                        format!("[图片加载失败 · {} ({})]", info.alt, info.dest),
                        theme::muted(),
                    ));
                }
                _ => {
                    let row = lines.len();
                    if let Some(rel) = rel {
                        doc_image_slots.push((row, 1, rel.to_owned()));
                    }
                    lines.push(Line::styled(
                        format!("[图片 · {} ({})]", info.alt, info.dest),
                        theme::muted(),
                    ));
                }
            }
            continue;
        }
        lines.push(line);
    }
    let heading_rows = map_heading_rows(&lines, &doc.outline);
    PreviewCache {
        key,
        lines,
        slots,
        rich_wanted,
        doc_image_slots,
        heading_rows,
    }
}

fn draw_source_body(doc: &mut FileDoc, body: Rect, buffer: &mut Buffer) {
    doc.resolve_pending_anchor_source();
    if let Some(line) = doc.target_line.take() {
        doc.jump_to_line(line);
    }
    if doc.follow {
        doc.scroll = doc.max_scroll();
    } else {
        doc.scroll = doc.scroll.min(doc.max_scroll());
    }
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

fn draw_inner(
    doc: &mut FileDoc,
    pics: Option<&mut Pictures>,
    area: Rect,
    buffer: &mut Buffer,
    peek: bool,
) {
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
        .map(|r| r[..r.len().min(8)].to_owned())
        .unwrap_or_else(|| "-".to_owned());
    let tag = if doc.artifact_id.is_some() {
        "[只读归档] "
    } else if peek {
        "[快看] "
    } else {
        ""
    };
    let dirty_mark = if doc.is_dirty() { " *" } else { "" };
    let saving_tag = if doc.saving.is_some() {
        " [保存中]"
    } else {
        ""
    };
    let conflict_tag = if doc.conflict.is_some() {
        " [冲突!]"
    } else {
        ""
    };
    let mode_tag = if doc.editing {
        "编辑"
    } else if is_markdown(&doc.path) {
        if doc.mode == ViewMode::Preview {
            "预览"
        } else {
            "源码"
        }
    } else {
        "源码"
    };
    let follow_tag = if doc.follow { " [跟随]" } else { "" };
    let header_text = match &doc.state {
        FileState::Loading => format!("{tag}{} · 正在读取…", doc.path),
        FileState::Ready => format!(
            "{tag}{}{dirty_mark} [{mode_tag}]{saving_tag}{conflict_tag}{follow_tag} · {} 行 · rev {} · 第 {} 行",
            doc.path,
            doc.line_count,
            rev,
            doc.scroll
                .saturating_add(1)
                .min(doc.max_scroll().saturating_add(1))
        ),
        FileState::Error(_) => format!("{tag}{} · 读取失败", doc.path),
    };
    super::view::header(buffer, area, &header_text);

    let mut pics = pics;
    let saved_pics_vp = pics.as_deref_mut().map(|p| {
        let prev = p.viewport_rows;
        p.viewport_rows = body.height;
        prev
    });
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
        FileState::Ready if body.height > 0 && doc.conflict_diff_open => {
            let rows = doc.conflict_diff_lines();
            let visible: Vec<Line<'static>> = rows
                .into_iter()
                .skip(doc.scroll)
                .take(usize::from(body.height))
                .collect();
            Paragraph::new(visible).render(body, buffer);
        }
        FileState::Ready if body.height > 0 && doc.editing => {
            if let Some(area) = &doc.editor {
                area.render(body, buffer);
            }
        }
        FileState::Ready if body.height > 0 && doc.mode == ViewMode::Preview => {
            let pics_rev = pics.as_deref().map_or(0, |p| p.revision);
            let width = body.width.max(1);
            let height = body.height.max(1);
            let key = (width, height, pics_rev, doc.content_rev, theme::is_light());
            if doc
                .preview_cache
                .as_ref()
                .is_none_or(|cache| cache.key != key)
            {
                let cache = build_preview_cache(doc, width, height, pics.as_deref(), key);
                doc.rendered_len = cache.lines.len();
                doc.preview_cache = Some(cache);
            }
            if let Some(anchor) = doc.pending_anchor.take() {
                let rel_offset = std::mem::take(&mut doc.pending_anchor_offset);
                let slug = markdown::slugify(&anchor);
                if let Some(cache) = &doc.preview_cache
                    && let Some(idx) = doc
                        .outline
                        .iter()
                        .position(|h| h.anchor == anchor || h.anchor == slug)
                    && let Some(row) = cache.heading_rows.get(idx).copied().flatten()
                {
                    doc.scroll = row.saturating_add(rel_offset).min(doc.max_scroll());
                }
            }
            if let Some(line) = doc.target_line.take()
                && let Some(cache) = &doc.preview_cache
            {
                match map_source_line_to_preview(&doc.text, line, &doc.outline, cache) {
                    Some(row) => doc.scroll = row.min(doc.max_scroll()),
                    None => {
                        doc.mode = ViewMode::Source;
                        doc.preview_cache = None;
                        doc.jump_to_line(line);
                        let src_header = format!(
                            "{tag}{}{dirty_mark} [源码]{saving_tag}{conflict_tag}{follow_tag} · {} 行 · rev {} · 第 {} 行",
                            doc.path,
                            doc.line_count,
                            rev,
                            doc.scroll
                                .saturating_add(1)
                                .min(doc.max_scroll().saturating_add(1))
                        );
                        super::view::header(buffer, area, &src_header);
                        draw_source_body(doc, body, buffer);
                        if let (Some(pics), Some(prev)) = (pics, saved_pics_vp) {
                            pics.viewport_rows = prev;
                        }
                        if area.height >= 2 {
                            super::view::footer(
                                buffer,
                                area,
                                "检测到重复行，已切到源码精确定位 · p/Tab 切预览 · Esc 返回",
                            );
                        }
                        return;
                    }
                }
            }
            if doc.follow {
                doc.scroll = doc.max_scroll();
            } else {
                doc.scroll = doc.scroll.min(doc.max_scroll());
            }
            let top = doc.scroll;
            let bottom = top + usize::from(body.height);
            if let Some(cache) = &doc.preview_cache {
                let mut visible: Vec<Line<'static>> = cache
                    .lines
                    .iter()
                    .skip(top)
                    .take(usize::from(body.height))
                    .cloned()
                    .collect();
                if visible.is_empty() {
                    visible.push(Line::styled("（空文件）", theme::muted()));
                }
                Paragraph::new(visible).render(body, buffer);
                if let Some(ref mut pics) = pics {
                    let saved_vp = pics.viewport_rows;
                    pics.viewport_rows = body.height;
                    for (start, span, req) in &cache.rich_wanted {
                        if *start < bottom && *start + *span > top {
                            pics.queue_rich(req.clone());
                        }
                    }
                    if pics.supports_rich_images() {
                        for (start, span, rel) in &cache.doc_image_slots {
                            if *start < bottom && *start + *span > top {
                                let cached_ok = doc
                                    .doc_images
                                    .get(rel)
                                    .and_then(Option::as_ref)
                                    .is_some_and(|r| pics.has_rich_image(&r.sha256));
                                let failed = matches!(doc.doc_images.get(rel), Some(None));
                                if !cached_ok && !failed && doc.image_loading.insert(rel.clone()) {
                                    doc.image_requests.push((doc.image_gen, rel.clone()));
                                }
                            }
                        }
                    }
                    let cols = body.width.saturating_sub(3);
                    for (start, image) in &cache.slots {
                        if !pics.has_rich_image(&image.sha256) {
                            continue;
                        }
                        let size = pics.inline_rich(image, cols);
                        let first = (*start).max(top);
                        let last = (*start + usize::from(size.1)).min(bottom);
                        if first >= last {
                            continue;
                        }
                        let rect = Rect::new(
                            body.x + 2,
                            body.y + (first - top) as u16,
                            size.0,
                            (last - first) as u16,
                        );
                        pics.draw_pane(
                            doc.id,
                            image,
                            rect,
                            size,
                            (0, (first - *start) as u16),
                            buffer,
                        );
                    }
                    pics.viewport_rows = saved_vp;
                }
            }
        }
        FileState::Ready => {
            if body.height > 0 {
                draw_source_body(doc, body, buffer);
            }
        }
    }

    if let (Some(pics), Some(prev)) = (pics, saved_pics_vp) {
        pics.viewport_rows = prev;
    }
    if area.height >= 2 {
        let md = is_markdown(&doc.path);
        let hint = if doc.conflict_diff_open {
            "R 重载磁盘 · O 覆盖已查看版本 · A 另存 · Esc 返回"
        } else if doc.editing {
            "编辑态 · Ctrl+S 保存 · Ctrl+Z/Ctrl+_ 撤销 · Ctrl+Y 重做 · Esc 退出编辑"
        } else if peek {
            if md {
                "Enter 固定 · e 编辑 · p 预览↔源码 · o 目录 · l 链接 · f 跟随 · r 刷新 · @ 引用 · Esc 关闭"
            } else {
                "Enter 固定为标签 · e 编辑 · f 跟随 · r 刷新 · @ 引用 · Esc 关闭"
            }
        } else if doc.conflict.is_some() {
            if doc.conflict_viewed_rev.is_some() {
                "外部冲突 · c 对比 · R 重载 · O 覆盖已查看版本 · A 另存 · Ctrl+X w 关闭"
            } else {
                "外部冲突 · c 对比 · R 重载 · A 另存 · e 编辑 · Ctrl+X w 关闭"
            }
        } else if md {
            "Esc 返回 · e 编辑 · Ctrl+S 保存 · p/Tab 预览↔源码 · v 并排 · o 目录 · f 跟随 · r 刷新"
        } else {
            "Esc 返回 · e 编辑 · Ctrl+S 保存 · A 另存 · v 并排 · f 跟随 · r 刷新 · Ctrl+X w 关闭"
        };
        let shown = if hint.width() > usize::from(area.width) {
            if peek {
                "Enter 固定 · @ 引用 · Esc 关闭"
            } else if md {
                "Esc 返回 · p 切模式 · o 目录 · Ctrl+X w 关闭"
            } else {
                "Esc 返回 · Ctrl+X w 关闭"
            }
        } else {
            hint
        };
        super::view::footer(buffer, area, shown);
    }
}
