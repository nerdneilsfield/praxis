//! Open workspace files shown alongside conversation tabs.

use super::{
    markdown,
    pictures::{Pictures, RichRequest},
    table::{self, TableData},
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

const MAX_UNDO_ENTRIES: usize = 128;
const MAX_UNDO_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
struct TextDelta {
    start: usize,
    removed: String,
    inserted: String,
    before_cursor: (usize, usize),
    after_cursor: (usize, usize),
}

impl TextDelta {
    fn byte_len(&self) -> usize {
        self.removed.len() + self.inserted.len()
    }
}

#[derive(Debug, Clone)]
enum UndoEntry {
    Text(TextDelta),
    Cell(table::CellEdit),
}

impl UndoEntry {
    fn byte_len(&self) -> usize {
        match self {
            Self::Text(d) => d.byte_len(),
            Self::Cell(c) => c.prev.as_deref().map_or(0, str::len) + c.next.len(),
        }
    }
}

fn line_at<'a>(text: &'a str, offsets: &[usize], idx: usize) -> Option<&'a str> {
    let &start = offsets.get(idx)?;
    let end = offsets.get(idx + 1).copied().unwrap_or(text.len());
    let slice = &text[start..end];
    Some(
        slice
            .strip_suffix('\n')
            .unwrap_or(slice)
            .trim_end_matches('\r'),
    )
}

fn compute_delta(
    before: &str,
    after: &str,
    before_cursor: (usize, usize),
    after_cursor: (usize, usize),
) -> Option<TextDelta> {
    if before == after {
        return None;
    }
    let bb = before.as_bytes();
    let ab = after.as_bytes();
    let min_len = bb.len().min(ab.len());
    let mut prefix = 0;
    while prefix < min_len && bb[prefix] == ab[prefix] {
        prefix += 1;
    }
    while prefix > 0 && !(before.is_char_boundary(prefix) && after.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let rem = min_len - prefix;
    let mut suffix = 0;
    while suffix < rem && bb[bb.len() - 1 - suffix] == ab[ab.len() - 1 - suffix] {
        suffix += 1;
    }
    while suffix > 0
        && !(before.is_char_boundary(bb.len() - suffix)
            && after.is_char_boundary(ab.len() - suffix))
    {
        suffix -= 1;
    }
    Some(TextDelta {
        start: prefix,
        removed: before[prefix..bb.len() - suffix].to_owned(),
        inserted: after[prefix..ab.len() - suffix].to_owned(),
        before_cursor,
        after_cursor,
    })
}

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
    pub save_as_target: Option<String>,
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
    Table,
}

pub fn is_markdown(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown") || lower.ends_with(".mdx")
}

pub fn is_json(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".json")
}

pub fn is_mermaid(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".mmd") || lower.ends_with(".mermaid")
}

pub fn is_svg(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".svg")
}

pub fn is_image(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
}

pub fn is_diff(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".diff") || lower.ends_with(".patch")
}

pub fn is_log(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".log")
}

pub fn default_mode(path: &str) -> ViewMode {
    if is_markdown(path) || is_json(path) || is_mermaid(path) || is_svg(path) || is_image(path) {
        ViewMode::Preview
    } else if table::is_tabular(path) {
        ViewMode::Table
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
    key: (u16, u16, usize, u64, bool, bool),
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
    pub checkboxes: Vec<markdown::Checkbox>,
    /// Case-insensitive in-file search state (`(1-based line, start_byte, end_byte)`).
    pub search_query: String,
    pub search_matches: Vec<(usize, usize, usize)>,
    pub search_current: usize,
    /// Highlighted 1-based source line number (from `:line`, search, or checkbox jump).
    pub highlight_line: Option<usize>,
    /// Parsed CSV/TSV grid state when viewing tabular files.
    pub table: Option<TableData>,
    /// Last table parse error when falling back to Source mode.
    pub table_error: Option<String>,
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
    /// Cached `self.text != self.baseline_text`, updated whenever either field changes.
    dirty: bool,
    /// True when `self.text` is synchronized with `self.table` (or no table edit is pending).
    table_text_synced: bool,
    /// Net un-saved single-cell edits relative to baseline (`Some(0)` = clean, `None` = diverged).
    table_cell_delta: Option<isize>,
    /// `edit_gen` snapshot captured at `begin_save`.
    save_edit_gen: u64,
    /// Exact disk bytes corresponding to `revision`, used for lossless no-op saves.
    pub baseline_bytes: Vec<u8>,
    /// Monotonic edit generation, incremented on every buffer change.
    pub edit_gen: u64,
    /// True when the document is in editable `TextArea` mode.
    pub editing: bool,
    editor: Option<TextArea<'static>>,
    /// Single cross-operation delta undo/redo stack (bounded by count and total byte budget).
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    undo_bytes: usize,
    /// Single in-flight save snapshot.
    pub saving: Option<InFlightSave>,
    /// External disk version `(revision, bytes)` detected while dirty or on `Conflict`.
    pub conflict: Option<(String, Vec<u8>)>,
    /// Cached conflict unified diff keyed by `(content_rev, disk_rev)`.
    conflict_diff_cache: Option<((u64, String), Vec<Line<'static>>)>,
    /// Conflict revision explicitly opened and viewed in the diff view (required for `O`).
    pub conflict_viewed_rev: Option<String>,
    /// Whether the conflict unified diff view is currently displayed.
    pub conflict_diff_open: bool,
    /// Last rendered body height for page scrolling.
    pub viewport_rows: usize,
    /// Decoded metadata `(width, height, byte_len, format)` for raster image files.
    pub image_meta: Option<(u32, u32, usize, String)>,
    /// Cached `ImageRef` for standalone raster image preview.
    pub image_ref: Option<ImageRef>,
    /// Current zoom factor (`0.25..=4.0`) for standalone image preview.
    pub image_zoom: f32,
    /// Decoded raster image waiting to be inserted into `Pictures` on the next draw.
    pending_image: Option<(String, image::DynamicImage)>,
    /// Non-destructive case-insensitive line filter for `.log` files.
    pub log_filter: String,
    /// Cached 0-based matching line indices keyed by `(content_rev, log_filter)`.
    log_filter_cache: Option<((u64, String), Vec<usize>)>,
    /// Cached line start byte offsets keyed by `content_rev`.
    line_offsets: Option<(u64, Vec<usize>)>,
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
            checkboxes: Vec::new(),
            search_query: String::new(),
            search_matches: Vec::new(),
            search_current: 0,
            highlight_line: target_line,
            table: None,
            table_error: None,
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
            dirty: false,
            table_text_synced: true,
            table_cell_delta: Some(0),
            save_edit_gen: 0,
            baseline_bytes: Vec::new(),
            edit_gen: 0,
            editing: false,
            editor: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            undo_bytes: 0,
            saving: None,
            conflict: None,
            conflict_diff_cache: None,
            conflict_viewed_rev: None,
            conflict_diff_open: false,
            viewport_rows: 20,
            image_meta: None,
            image_ref: None,
            image_zoom: 1.0,
            pending_image: None,
            log_filter: String::new(),
            log_filter_cache: None,
            line_offsets: None,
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

    pub fn new_readonly_markdown(
        id: u64,
        remote: Option<String>,
        workspace: String,
        key: String,
        title: String,
        content: &str,
        origin_session: Option<u64>,
    ) -> Self {
        let mut doc = Self::new_artifact(id, remote, workspace, key, origin_session);
        doc.mode = ViewMode::Preview;
        doc.apply_artifact_read(Some(title), None, content.as_bytes(), false);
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
            if self.state == FileState::Loading {
                self.mode = default_mode(&self.path);
            }
        }
        if is_image(&self.path) {
            self.load_image_bytes(bytes);
            return;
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
                self.sync_dirty();
                self.table_text_synced = true;
                self.table_cell_delta = Some(0);
                self.line_count = count_lines(&self.text);
                self.content_rev += 1;
                self.preview_cache = None;
                self.refresh_markdown_index();
                if !self.search_query.is_empty() {
                    self.refresh_search_matches();
                }
                if self.mode == ViewMode::Table {
                    self.sync_table_from_text(false);
                } else {
                    self.table = None;
                    self.table_error = None;
                }
                self.state = FileState::Ready;
                self.scroll = self.scroll.min(self.max_scroll());
            }
            None => {
                self.text.clear();
                self.sync_dirty();
                self.line_count = 0;
                self.search_matches.clear();
                self.state = FileState::Error("非 UTF-8 归档产物（暂不支持二进制预览）".into());
            }
        }
    }

    pub fn apply_read(&mut self, canon_path: String, revision: String, bytes: &[u8]) {
        self.refreshing = false;
        self.path = canon_path;
        self.title = basename(&self.path);
        self.revision = Some(revision);
        if is_image(&self.path) {
            self.load_image_bytes(bytes);
            return;
        }
        match decode_text_bytes(bytes) {
            Ok((text, has_bom, crlf, trailing_newline)) => {
                self.has_bom = has_bom;
                self.crlf = crlf;
                self.trailing_newline = trailing_newline;
                self.baseline_text = text.clone();
                self.baseline_bytes = bytes.to_vec();
                self.text = text;
                self.dirty = false;
                self.table_text_synced = true;
                self.table_cell_delta = Some(0);
                self.line_count = count_lines(&self.text);
                self.content_rev += 1;
                self.preview_cache = None;
                self.conflict = None;
                self.conflict_diff_cache = None;
                self.conflict_viewed_rev = None;
                self.conflict_diff_open = false;
                self.undo_stack.clear();
                self.redo_stack.clear();
                self.undo_bytes = 0;
                if self.editing {
                    let mut area = TextArea::from(self.text.split('\n'));
                    area.set_line_number_style(theme::muted());
                    area.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
                    self.editor = Some(area);
                } else {
                    self.editor = None;
                }
                self.refresh_markdown_index();
                if !self.search_query.is_empty() {
                    self.refresh_search_matches();
                }
                if self.mode == ViewMode::Table {
                    self.sync_table_from_bytes(bytes, false);
                } else {
                    self.table = None;
                    self.table_error = None;
                }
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
                } else if self.mode == ViewMode::Table {
                    if let Some(line) = self.target_line.take()
                        && let Some(t) = self.table.as_mut()
                        && !t.rows.is_empty()
                    {
                        t.cursor.0 = line.saturating_sub(1).min(t.rows.len() - 1);
                        t.anchor = None;
                        t.ensure_cursor_visible();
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
                self.sync_dirty();
                self.line_count = 0;
                self.search_matches.clear();
                self.preview_cache = None;
                self.editor = None;
                self.editing = false;
                self.state = FileState::Error("非 UTF-8 文本文件（暂不支持二进制预览）".into());
            }
        }
    }

    pub fn current_bytes(&self) -> Vec<u8> {
        if table::is_tabular(&self.path)
            && let Some(table) = &self.table
            && !self.table_text_synced
        {
            if self.table_cell_delta == Some(0) {
                return self.baseline_bytes.clone();
            }
            if let Ok(bytes) = table.serialize_bytes(self.has_bom, self.trailing_newline) {
                return bytes;
            }
        }
        if self.text == self.baseline_text {
            return self.baseline_bytes.clone();
        }
        if table::is_tabular(&self.path)
            && let Some(table) = &self.table
            && (self.mode == ViewMode::Table
                || (!self.editing && table.serialize().ok().as_deref() == Some(self.text.as_str())))
            && let Ok(bytes) = table.serialize_bytes(self.has_bom, self.trailing_newline)
        {
            return bytes;
        }
        encode_text_bytes(&self.text, self.has_bom, self.crlf, self.trailing_newline)
    }

    fn sync_dirty(&mut self) {
        self.dirty = self.text != self.baseline_text;
    }

    fn flush_table_text_only(&mut self) {
        if self.table_text_synced {
            return;
        }
        let Some(table) = &self.table else {
            self.table_text_synced = true;
            return;
        };
        if self.table_cell_delta == Some(0) {
            self.text = self.baseline_text.clone();
            self.line_count = count_lines(&self.text);
            self.sync_dirty();
            self.table_text_synced = true;
            self.preview_cache = None;
            return;
        }
        if let Ok(serialized) = table.serialize() {
            self.text = serialized;
            self.line_count = count_lines(&self.text);
            self.sync_dirty();
            self.table_text_synced = true;
            self.preview_cache = None;
            if !self.search_query.is_empty() {
                self.refresh_search_matches();
            }
        }
    }

    pub fn is_dirty(&self) -> bool {
        if self.state != FileState::Ready || self.artifact_id.is_some() {
            return false;
        }
        if self.table_editing() {
            return true;
        }
        if self.table.is_some() && !self.table_text_synced {
            return self.table_cell_delta != Some(0);
        }
        self.dirty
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
            self.dirty = false;
            self.table_text_synced = true;
            self.table_cell_delta = Some(0);
            self.line_count = count_lines(&self.text);
            self.edit_gen += 1;
            self.content_rev += 1;
            self.preview_cache = None;
            self.conflict = None;
            self.conflict_diff_cache = None;
            self.conflict_viewed_rev = None;
            self.conflict_diff_open = false;
            self.undo_stack.clear();
            self.redo_stack.clear();
            self.undo_bytes = 0;
            if self.editing {
                let mut area = TextArea::from(self.text.split('\n'));
                area.set_line_number_style(theme::muted());
                area.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
                self.editor = Some(area);
            } else {
                self.editor = None;
            }
            self.refresh_markdown_index();
            if !self.search_query.is_empty() {
                self.refresh_search_matches();
            }
            if self.mode == ViewMode::Table {
                let raw = self.baseline_bytes.clone();
                self.sync_table_from_bytes(&raw, true);
            }
        }
    }

    pub fn ensure_editor(&mut self) {
        if self.editor.is_none() {
            let mut area = TextArea::from(self.text.split('\n'));
            area.set_line_number_style(theme::muted());
            area.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
            self.editor = Some(area);
        }
    }

    fn apply_editor_text(&mut self, next: String) {
        self.text = next;
        self.table_text_synced = true;
        self.table_cell_delta = None;
        self.sync_dirty();
        self.line_count = count_lines(&self.text);
        self.edit_gen += 1;
        self.content_rev += 1;
        self.preview_cache = None;
        if is_markdown(&self.path) {
            self.refresh_markdown_index();
        }
        if !self.search_query.is_empty() {
            self.refresh_search_matches();
        }
    }

    fn load_image_bytes(&mut self, bytes: &[u8]) {
        use sha2::{Digest, Sha256};
        self.baseline_bytes = bytes.to_vec();
        self.text.clear();
        self.sync_dirty();
        self.line_count = 0;
        self.editing = false;
        self.editor = None;
        self.preview_cache = None;
        let fmt_name = image::guess_format(bytes)
            .map(|f| format!("{f:?}").to_ascii_uppercase())
            .unwrap_or_else(|_| "IMAGE".into());
        match image::load_from_memory(bytes) {
            Ok(img) => {
                let sha = format!("{:x}", Sha256::digest(bytes));
                let w = img.width();
                let h = img.height();
                let img_ref = ImageRef {
                    sha256: sha.clone(),
                    mime: match fmt_name.as_str() {
                        "JPEG" => "image/jpeg".into(),
                        "WEBP" => "image/webp".into(),
                        "GIF" => "image/gif".into(),
                        _ => "image/png".into(),
                    },
                    width: w,
                    height: h,
                    name: Some(self.title.clone()),
                };
                self.image_meta = Some((w, h, bytes.len(), fmt_name));
                self.image_ref = Some(img_ref);
                self.pending_image = Some((sha, img));
                self.content_rev += 1;
                self.mode = ViewMode::Preview;
                self.state = FileState::Ready;
            }
            Err(err) => {
                self.image_meta = None;
                self.image_ref = None;
                self.pending_image = None;
                self.state = FileState::Error(format!("图片解码失败：{err}"));
            }
        }
    }

    pub fn zoom_image(&mut self, factor: Option<f32>) -> f32 {
        self.image_zoom = match factor {
            Some(mult) => (self.image_zoom * mult).clamp(0.25, 4.0),
            None => 1.0,
        };
        self.content_rev += 1;
        self.preview_cache = None;
        self.image_zoom
    }

    pub fn set_log_filter(&mut self, query: String) -> usize {
        self.log_filter = query;
        self.scroll = 0;
        self.ensure_log_filter_cache();
        self.filtered_line_count()
    }

    fn ensure_log_filter_cache(&mut self) {
        if !is_log(&self.path) || self.log_filter.is_empty() {
            self.log_filter_cache = None;
            return;
        }
        if self
            .log_filter_cache
            .as_ref()
            .is_some_and(|((rev, q), _)| *rev == self.content_rev && q == &self.log_filter)
        {
            return;
        }
        let needle = self.log_filter.to_lowercase();
        let indices: Vec<usize> = self
            .text
            .lines()
            .enumerate()
            .filter_map(|(i, line)| line.to_lowercase().contains(&needle).then_some(i))
            .collect();
        self.log_filter_cache = Some(((self.content_rev, self.log_filter.clone()), indices));
    }

    fn ensure_line_offsets(&mut self) {
        if self
            .line_offsets
            .as_ref()
            .is_some_and(|(rev, _)| *rev == self.content_rev)
        {
            return;
        }
        let mut offsets = Vec::with_capacity(self.line_count.saturating_add(1));
        if !self.text.is_empty() {
            offsets.push(0);
            for (i, b) in self.text.bytes().enumerate() {
                if b == b'\n' && i + 1 < self.text.len() {
                    offsets.push(i + 1);
                }
            }
        }
        self.line_offsets = Some((self.content_rev, offsets));
    }

    fn filtered_line_count(&self) -> usize {
        if !is_log(&self.path) || self.log_filter.is_empty() {
            return self.line_count;
        }
        if let Some(((rev, q), indices)) = &self.log_filter_cache
            && *rev == self.content_rev
            && q == &self.log_filter
        {
            return indices.len();
        }
        let needle = self.log_filter.to_lowercase();
        self.text
            .lines()
            .filter(|line| line.to_lowercase().contains(&needle))
            .count()
    }

    pub fn enter_edit(&mut self) -> Result<(), &'static str> {
        if self.artifact_id.is_some() {
            return Err("归档产物为只读，不能编辑");
        }
        if is_image(&self.path) {
            return Err("图片文件为只读，不支持文本编辑");
        }
        if self.state != FileState::Ready {
            return Err("文件未就绪，暂不可编辑");
        }
        self.flush_table_text_only();
        self.ensure_editor();
        self.editing = true;
        self.conflict_diff_open = false;
        Ok(())
    }

    pub fn exit_edit(&mut self) {
        self.editing = false;
        self.preview_cache = None;
        self.refresh_markdown_index();
    }

    fn editor_cursor(&self) -> (usize, usize) {
        self.editor
            .as_ref()
            .map(|a| (a.cursor().0, a.cursor().1))
            .unwrap_or((0, 0))
    }

    #[cfg(test)]
    pub fn undo_bytes(&self) -> usize {
        self.undo_bytes
    }

    fn push_undo_entry(&mut self, entry: UndoEntry) {
        for dropped in self.redo_stack.drain(..) {
            self.undo_bytes = self.undo_bytes.saturating_sub(dropped.byte_len());
        }
        let cost = entry.byte_len();
        if cost > MAX_UNDO_BYTES {
            self.undo_stack.clear();
            self.undo_bytes = 0;
            return;
        }
        while self.undo_stack.len() >= MAX_UNDO_ENTRIES
            || (self.undo_bytes + cost > MAX_UNDO_BYTES && !self.undo_stack.is_empty())
        {
            let oldest = self.undo_stack.remove(0);
            self.undo_bytes = self.undo_bytes.saturating_sub(oldest.byte_len());
        }
        self.undo_bytes += cost;
        self.undo_stack.push(entry);
    }

    fn push_undo_delta(&mut self, delta: TextDelta) {
        self.push_undo_entry(UndoEntry::Text(delta));
    }

    fn set_text_and_sync(&mut self, next: String, cursor: (usize, usize)) {
        self.text = next;
        self.sync_dirty();
        if self.editor.is_some() || self.editing {
            let mut area = TextArea::from(self.text.split('\n'));
            area.set_line_number_style(theme::muted());
            area.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
            let max_row = self.text.split('\n').count().saturating_sub(1);
            let row = cursor.0.min(max_row);
            let line_chars = self
                .text
                .split('\n')
                .nth(row)
                .map_or(0, |l| l.chars().count());
            let col = cursor.1.min(line_chars);
            area.move_cursor(ratatui_textarea::CursorMove::Jump(row as u16, col as u16));
            self.editor = Some(area);
        }
        self.line_count = count_lines(&self.text);
        self.edit_gen += 1;
        self.content_rev += 1;
        self.preview_cache = None;
        if is_markdown(&self.path) {
            self.refresh_markdown_index();
        }
        if !self.search_query.is_empty() {
            self.refresh_search_matches();
        }
        if self.mode == ViewMode::Table {
            self.sync_table_from_text(true);
        }
    }

    fn sync_table_from_text(&mut self, preserve_view: bool) {
        let raw = self.text.clone();
        self.sync_table_from_bytes(raw.as_bytes(), preserve_view);
    }

    fn sync_table_from_bytes(&mut self, bytes: &[u8], preserve_view: bool) {
        let prev = preserve_view
            .then(|| {
                self.table.as_ref().map(|t| {
                    (
                        t.record_crlf,
                        t.has_header,
                        t.cursor,
                        t.anchor,
                        t.scroll_row,
                        t.scroll_col,
                        t.frozen_cols,
                        t.col_widths.clone(),
                        t.search_query.clone(),
                        t.filter_query.clone(),
                        t.sort_spec,
                    )
                })
            })
            .flatten();
        match TableData::parse_bytes(bytes, table::delimiter_for(&self.path)) {
            Ok(mut parsed) => {
                if let Some((
                    record_crlf,
                    has_header,
                    cursor,
                    anchor,
                    scroll_row,
                    scroll_col,
                    frozen_cols,
                    col_widths,
                    search_query,
                    filter_query,
                    sort_spec,
                )) = prev
                {
                    // When re-parsing normalized `self.text` (undo/redo/Source->Table), keep original CRLF flag.
                    parsed.record_crlf = record_crlf;
                    parsed.has_header = has_header;
                    parsed.cursor = cursor;
                    parsed.anchor = anchor;
                    parsed.scroll_row = scroll_row;
                    parsed.scroll_col = scroll_col;
                    parsed.frozen_cols = frozen_cols;
                    parsed.col_widths = col_widths;
                    parsed.search_query = search_query;
                    parsed.filter_query = filter_query;
                    parsed.sort_spec = sort_spec;
                    parsed.recompute_view();
                    parsed.ensure_cursor_visible();
                }
                self.table = Some(parsed);
                self.table_error = None;
            }
            Err(err) => {
                self.table = None;
                self.table_error = Some(err);
                self.mode = ViewMode::Source;
            }
        }
    }

    fn apply_table_serialized(&mut self, next: String) {
        let cursor = self.editor_cursor();
        if let Some(delta) = compute_delta(&self.text, &next, cursor, cursor) {
            self.push_undo_delta(delta);
        }
        self.text = next;
        self.table_text_synced = true;
        self.table_cell_delta = None;
        self.sync_dirty();
        self.editor = None;
        self.line_count = count_lines(&self.text);
        self.edit_gen += 1;
        self.content_rev += 1;
        self.preview_cache = None;
        if !self.search_query.is_empty() {
            self.refresh_search_matches();
        }
    }

    pub fn table_copy_tsv(&self) -> Result<String, String> {
        let Some(table) = self.table.as_ref() else {
            return Err("当前不是表格视图".into());
        };
        table.copy_selection_tsv()
    }

    pub fn table_paste_cell(&mut self, raw: &str) -> Result<(), String> {
        if self.artifact_id.is_some() {
            return Err("归档产物为只读，不能编辑".into());
        }
        let Some(table) = self.table.as_mut() else {
            return Err("当前不是表格视图".into());
        };
        let Some(buf) = table.cell_edit.as_mut() else {
            return Err("当前未在编辑单元格".into());
        };
        buf.push_str(&raw.replace("\r\n", "\n").replace('\r', "\n"));
        Ok(())
    }

    pub fn table_paste_tsv(&mut self, raw: &str) -> Result<(), String> {
        if self.artifact_id.is_some() {
            return Err("归档产物为只读，不能编辑".into());
        }
        if self.table_editing() {
            return Err("正在编辑单元格，不能执行区域粘贴".into());
        }
        self.flush_table_text_only();
        let Some(table) = self.table.as_mut() else {
            return Err("当前不是表格视图".into());
        };
        let serialized = table.paste_tsv(raw)?;
        self.apply_table_serialized(serialized);
        Ok(())
    }

    pub fn table_set_filter(&mut self, query: String) -> Option<usize> {
        let table = self.table.as_mut()?;
        table.set_filter(query);
        Some(table.visible_len())
    }

    pub fn table_cycle_sort(&mut self) -> Option<Option<(usize, bool)>> {
        let table = self.table.as_mut()?;
        Some(table.cycle_sort())
    }

    pub fn table_chart_spec(
        &self,
        kind: table::ChartKind,
    ) -> Result<(String, usize, usize), String> {
        let Some(table) = self.table.as_ref() else {
            return Err("当前不是表格视图".into());
        };
        table.build_chart_spec(kind)
    }

    pub fn table_stats_summary(&self) -> Option<String> {
        self.table.as_ref().map(TableData::stats_summary)
    }

    pub fn export_table_subset(&self, target_path: String) -> Result<FileWriteRequest, String> {
        let Some(table) = self.table.as_ref() else {
            return Err("当前不是表格视图".into());
        };
        let bytes = table.export_subset_bytes(table::delimiter_for(&target_path))?;
        if bytes.len() > crate::rpc::types::MAX_FILE_RPC_BYTES {
            return Err("导出内容超出 RPC 大小限制".into());
        }
        Ok(FileWriteRequest {
            id: self.id,
            epoch: self.epoch,
            workspace: self.workspace.clone(),
            path: target_path,
            expected_revision: None,
            bytes,
        })
    }

    pub fn table_action(&mut self, action: table::TableAction) -> Result<(), String> {
        let view_only = matches!(
            action,
            table::TableAction::ToggleHeader
                | table::TableAction::ToggleFreeze
                | table::TableAction::WidenCol
                | table::TableAction::NarrowCol
                | table::TableAction::AutoWidthCol
                | table::TableAction::Filter
                | table::TableAction::ClearFilter
                | table::TableAction::SortAsc
                | table::TableAction::SortDesc
                | table::TableAction::ClearSort
                | table::TableAction::ColumnStats
                | table::TableAction::ExportSubset
                | table::TableAction::ChartLine
                | table::TableAction::ChartBar
                | table::TableAction::ChartScatter
                | table::TableAction::ChartHistogram
                | table::TableAction::HandoffSelection
        );
        if self.artifact_id.is_some() && !view_only {
            return Err("归档产物为只读，不能编辑".into());
        }
        if !view_only {
            self.flush_table_text_only();
        }
        let Some(table) = self.table.as_mut() else {
            return Err("当前不是表格视图".into());
        };
        if let Some(serialized) = table.apply_action(action)? {
            self.apply_table_serialized(serialized);
        }
        Ok(())
    }

    pub fn table_editing(&self) -> bool {
        self.mode == ViewMode::Table && self.table.as_ref().is_some_and(|t| t.cell_edit.is_some())
    }

    /// Commit any active table cell edit without re-serializing the entire CSV/TSV buffer.
    pub fn commit_table_edit(&mut self) -> Result<bool, String> {
        if self.artifact_id.is_some() {
            let has_edit = self.table.as_ref().is_some_and(|t| t.cell_edit.is_some());
            if has_edit
                && let Some(table) = self.table.as_mut()
                && table.commit_edit_cell().is_some()
            {
                return Err("归档产物为只读，不能编辑".into());
            }
            return Ok(false);
        }
        let Some(table) = self.table.as_mut() else {
            return Ok(false);
        };
        let Some(edit) = table.commit_edit_cell() else {
            return Ok(false);
        };
        self.push_undo_entry(UndoEntry::Cell(edit));
        self.table_cell_delta = self.table_cell_delta.filter(|&d| d >= 0).map(|d| d + 1);
        self.table_text_synced = false;
        self.dirty = true;
        self.edit_gen += 1;
        self.content_rev += 1;
        self.preview_cache = None;
        Ok(true)
    }

    /// Forward a key to the CSV/TSV grid; commits changes into the shared undo stack.
    pub fn table_key(&mut self, key: KeyEvent) -> Result<bool, String> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if self.artifact_id.is_some()
            && matches!(key.code, KeyCode::Enter | KeyCode::Char('e' | 'i'))
            && !ctrl
            && !alt
            && !self.table_editing()
        {
            return Err("归档产物为只读，不能编辑".into());
        }
        if self.table_editing() && key.code == KeyCode::Enter && key.modifiers.is_empty() {
            return self.commit_table_edit();
        }
        let Some(table) = self.table.as_mut() else {
            return Ok(false);
        };
        let committed = table.key(key)?;
        if let Some(serialized) = committed {
            self.apply_table_serialized(serialized);
            return Ok(true);
        }
        Ok(false)
    }

    fn apply_atomic_text(&mut self, next: String) {
        self.flush_table_text_only();
        let cursor = self.editor_cursor();
        let Some(delta) = compute_delta(&self.text, &next, cursor, cursor) else {
            return;
        };
        self.push_undo_delta(delta);
        self.table_text_synced = true;
        self.table_cell_delta = None;
        self.set_text_and_sync(next, cursor);
    }

    /// Undo the latest edit on the single delta undo stack (works in both view and edit mode).
    pub fn undo_edit(&mut self) -> bool {
        let Some(entry) = self.undo_stack.pop() else {
            return false;
        };
        match entry {
            UndoEntry::Text(delta) => {
                let mut prev = self.text.clone();
                prev.replace_range(
                    delta.start..delta.start + delta.inserted.len(),
                    &delta.removed,
                );
                let cursor = delta.before_cursor;
                self.redo_stack.push(UndoEntry::Text(delta));
                self.table_text_synced = true;
                self.table_cell_delta = None;
                self.set_text_and_sync(prev, cursor);
            }
            UndoEntry::Cell(edit) => {
                if let Some(table) = self.table.as_mut() {
                    table.apply_cell_edit(&edit, true);
                }
                self.table_cell_delta = self.table_cell_delta.map(|d| d - 1);
                self.table_text_synced = false;
                self.dirty = self.table_cell_delta != Some(0);
                self.edit_gen += 1;
                self.content_rev += 1;
                self.preview_cache = None;
                if self.mode != ViewMode::Table || self.editor.is_some() {
                    self.flush_table_text_only();
                    if self.editor.is_some() {
                        let cursor = self.editor_cursor();
                        self.set_text_and_sync(self.text.clone(), cursor);
                    }
                }
                self.redo_stack.push(UndoEntry::Cell(edit));
            }
        }
        true
    }

    /// Redo the latest undone edit on the single delta undo stack.
    pub fn redo_edit(&mut self) -> bool {
        let Some(entry) = self.redo_stack.pop() else {
            return false;
        };
        match entry {
            UndoEntry::Text(delta) => {
                let mut next = self.text.clone();
                next.replace_range(
                    delta.start..delta.start + delta.removed.len(),
                    &delta.inserted,
                );
                let cursor = delta.after_cursor;
                self.undo_stack.push(UndoEntry::Text(delta));
                self.table_text_synced = true;
                self.table_cell_delta = None;
                self.set_text_and_sync(next, cursor);
            }
            UndoEntry::Cell(edit) => {
                if let Some(table) = self.table.as_mut() {
                    table.apply_cell_edit(&edit, false);
                }
                self.table_cell_delta = self.table_cell_delta.map(|d| d + 1);
                self.table_text_synced = false;
                self.dirty = self.table_cell_delta != Some(0);
                self.edit_gen += 1;
                self.content_rev += 1;
                self.preview_cache = None;
                if self.mode != ViewMode::Table || self.editor.is_some() {
                    self.flush_table_text_only();
                    if self.editor.is_some() {
                        let cursor = self.editor_cursor();
                        self.set_text_and_sync(self.text.clone(), cursor);
                    }
                }
                self.undo_stack.push(UndoEntry::Cell(edit));
            }
        }
        true
    }

    /// Feed a key event into the `TextArea`, preserving a single delta undo/redo stack.
    pub fn edit_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('z' | '_' | '7') if ctrl => return self.undo_edit(),
            KeyCode::Char('y') if ctrl => return self.redo_edit(),
            _ => {}
        }
        let Some(area) = self.editor.as_mut() else {
            return false;
        };
        let before = area.cursor();
        let before_cursor = (before.0, before.1);
        if !area.input(key) {
            return false;
        }
        let next = area.lines().join("\n");
        let after = area.cursor();
        let after_cursor = (after.0, after.1);
        if let Some(delta) = compute_delta(&self.text, &next, before_cursor, after_cursor) {
            self.push_undo_delta(delta);
        }
        self.apply_editor_text(next);
        true
    }

    pub fn paste_edit(&mut self, text: &str) {
        let Some(area) = self.editor.as_mut() else {
            return;
        };
        let before = area.cursor();
        let before_cursor = (before.0, before.1);
        let clean = text.replace("\r\n", "\n").replace('\r', "\n");
        area.insert_str(clean);
        let next = area.lines().join("\n");
        let after = area.cursor();
        let after_cursor = (after.0, after.1);
        if let Some(delta) = compute_delta(&self.text, &next, before_cursor, after_cursor) {
            self.push_undo_delta(delta);
        }
        self.apply_editor_text(next);
    }

    /// Toggle a single Markdown task checkbox (`- [ ]` <-> `- [x]`) on the single undo stack.
    pub fn toggle_checkbox_at(&mut self, index: usize) -> bool {
        if self.artifact_id.is_some() || self.state != FileState::Ready {
            return false;
        }
        let Some(cb) = self.checkboxes.get(index).cloned() else {
            return false;
        };
        let mut lines: Vec<String> = self.text.split('\n').map(str::to_owned).collect();
        let Some(line) = lines.get_mut(cb.source_line.saturating_sub(1)) else {
            return false;
        };
        let Some((byte_idx, _)) = line.char_indices().nth(cb.col_char) else {
            return false;
        };
        let next_mark = if cb.checked { " " } else { "x" };
        line.replace_range(byte_idx..byte_idx + 1, next_mark);
        self.apply_atomic_text(lines.join("\n"));
        self.highlight_line = Some(cb.source_line);
        true
    }

    /// Replace all literal occurrences of `find` with `with` in a single undo step.
    pub fn replace_all(&mut self, find: &str, with: &str) -> usize {
        if find.is_empty() || self.artifact_id.is_some() || self.state != FileState::Ready {
            return 0;
        }
        if self.mode == ViewMode::Table && self.table.is_some() {
            self.flush_table_text_only();
            if let Some(table) = self.table.as_mut() {
                return match table.replace_all_cells(find, with) {
                    Ok(Some((count, serialized))) => {
                        self.apply_table_serialized(serialized);
                        count
                    }
                    _ => 0,
                };
            }
        }
        let count = self.text.matches(find).count();
        if count == 0 {
            return 0;
        }
        let replaced = self.text.replace(find, with);
        self.apply_atomic_text(replaced);
        count
    }

    /// Case-insensitive literal search across `self.text`, jumping to the first match at/after scroll.
    pub fn run_search(&mut self, query: &str) -> usize {
        self.search_query = query.to_owned();
        if self.mode == ViewMode::Table
            && let Some(table) = self.table.as_mut()
        {
            table.search_query = query.to_owned();
            if query.is_empty() {
                return 0;
            }
            let needle = query.to_lowercase();
            let count = table
                .rows
                .iter()
                .skip(table.data_start())
                .flat_map(|r| r.iter())
                .filter(|v| v.to_lowercase().contains(&needle))
                .count();
            let _ = table.step_search(query, true);
            return count;
        }
        self.refresh_search_matches();
        if self.search_matches.is_empty() {
            return 0;
        }
        let from_line = self.scroll.saturating_add(1);
        self.search_current = self
            .search_matches
            .iter()
            .position(|(line, _, _)| *line >= from_line)
            .unwrap_or(0);
        self.jump_to_search_match();
        self.search_matches.len()
    }

    pub fn step_search(&mut self, forward: bool) -> bool {
        if self.mode == ViewMode::Table
            && let Some(table) = self.table.as_mut()
        {
            return table.step_search(&self.search_query, forward);
        }
        if self.search_matches.is_empty() {
            return false;
        }
        let len = self.search_matches.len();
        self.search_current = if forward {
            (self.search_current + 1) % len
        } else {
            (self.search_current + len - 1) % len
        };
        self.jump_to_search_match();
        true
    }

    fn refresh_search_matches(&mut self) {
        self.search_matches.clear();
        if self.search_query.is_empty() {
            self.search_current = 0;
            return;
        }
        let needle = self.search_query.to_lowercase();
        if needle.is_empty() {
            self.search_current = 0;
            return;
        }
        for (idx, line) in self.text.lines().enumerate() {
            let mut lower = String::with_capacity(line.len());
            let mut orig_ranges: Vec<(usize, usize)> = Vec::with_capacity(line.len());
            for (orig_start, ch) in line.char_indices() {
                let orig_end = orig_start + ch.len_utf8();
                for lc in ch.to_lowercase() {
                    let lc_start = lower.len();
                    lower.push(lc);
                    for _ in lc_start..lower.len() {
                        orig_ranges.push((orig_start, orig_end));
                    }
                }
            }
            let mut from = 0usize;
            while let Some(pos) = lower[from..].find(&needle) {
                let start = from + pos;
                let end = start + needle.len();
                let orig_start = orig_ranges[start].0;
                let orig_end = orig_ranges[end - 1].1;
                if line.is_char_boundary(orig_start)
                    && line.is_char_boundary(orig_end)
                    && self
                        .search_matches
                        .last()
                        .is_none_or(|&(l, _, prev_end)| l != idx + 1 || orig_start >= prev_end)
                {
                    self.search_matches.push((idx + 1, orig_start, orig_end));
                }
                from = end;
            }
        }
        if self.search_current >= self.search_matches.len() {
            self.search_current = 0;
        }
    }

    fn jump_to_search_match(&mut self) {
        let Some(&(line, _, _)) = self.search_matches.get(self.search_current) else {
            return;
        };
        self.highlight_line = Some(line);
        self.follow = false;
        if self.mode == ViewMode::Preview {
            self.target_line = Some(line);
        } else {
            self.jump_to_line(line);
        }
    }

    pub fn begin_save(
        &mut self,
        override_revision: Option<String>,
        save_as_path: Option<String>,
    ) -> Result<FileWriteRequest, &'static str> {
        if self.artifact_id.is_some() {
            return Err("归档产物为只读，不能写回");
        }
        if is_image(&self.path) {
            return Err("图片文件为只读，不支持文本写回");
        }
        if self.state != FileState::Ready {
            return Err("文件未就绪");
        }
        if self.saving.is_some() {
            return Err("正在保存中，请稍候");
        }
        self.flush_table_text_only();
        let bytes = self.current_bytes();
        if bytes.len() > crate::rpc::types::MAX_FILE_RPC_BYTES {
            return Err("文件超出 RPC 大小限制，无法保存");
        }
        let save_as_target = save_as_path.clone();
        let target_path = save_as_path.unwrap_or_else(|| self.path.clone());
        let expected_revision = if save_as_target.is_some() {
            None
        } else {
            override_revision.or_else(|| self.revision.clone())
        };
        self.save_edit_gen = self.edit_gen;
        self.saving = Some(InFlightSave {
            snapshot_text: self.text.clone(),
            snapshot_bytes: bytes.clone(),
            refresh_after: false,
            save_as_target,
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
        if self.edit_gen == self.save_edit_gen {
            self.table_cell_delta = Some(0);
            self.table_text_synced = true;
            self.dirty = false;
        } else {
            self.table_cell_delta = None;
            self.sync_dirty();
        }
        if save.save_as_target.is_some() {
            // Invalidate in-flight reads and image/preview caches tied to the old directory/path.
            self.epoch += 1;
            self.refreshing = false;
            self.invalidate_images();
            self.path = canon_path;
            self.title = basename(&self.path);
            self.refresh_markdown_index();
        }
        self.conflict = None;
        self.conflict_diff_cache = None;
        self.conflict_viewed_rev = None;
        self.conflict_diff_open = false;
        (save.refresh_after, !self.is_dirty())
    }

    /// Record a failed save without clearing dirty state.
    /// Returns `(is_conflict, save_as_target)` so Save-As conflicts never enter original-file conflict flow.
    pub fn finish_save_err(&mut self, code: Option<&str>) -> (bool, Option<String>) {
        let save_as_target = self.saving.take().and_then(|s| s.save_as_target);
        let is_conflict = code == Some("conflict");
        if is_conflict && save_as_target.is_none() {
            self.conflict_viewed_rev = None;
            self.conflict_diff_open = false;
        }
        (is_conflict, save_as_target)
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
            self.checkboxes = markdown::checkboxes(&self.text);
        } else if is_json(&self.path) {
            let (outline, ..) = build_json_tree(&self.text);
            self.outline = outline;
            self.links.clear();
            self.checkboxes.clear();
        } else {
            self.outline.clear();
            self.links.clear();
            self.checkboxes.clear();
        }
    }

    fn switch_to_table(&mut self) -> Result<(), String> {
        let preserve = self.table.is_some();
        if self.editing {
            self.exit_edit();
        }
        if self.text == self.baseline_text && !self.baseline_bytes.is_empty() {
            let raw = self.baseline_bytes.clone();
            self.sync_table_from_bytes(&raw, preserve);
        } else {
            self.sync_table_from_text(preserve);
        }
        if let Some(err) = self.table_error.clone() {
            return Err(err);
        }
        self.mode = ViewMode::Table;
        self.preview_cache = None;
        Ok(())
    }

    pub fn set_mode(&mut self, mode: ViewMode) -> Result<(), String> {
        if self.state != FileState::Ready {
            self.mode = mode;
            self.preview_cache = None;
            return Ok(());
        }
        if self.mode == ViewMode::Table && self.table_editing() {
            if let Err(err) = self.commit_table_edit() {
                self.table_error = Some(err.clone());
                return Err(err);
            }
            self.table_error = None;
        }
        if mode == ViewMode::Table && table::is_tabular(&self.path) {
            if self.mode != ViewMode::Table || self.table.is_none() {
                return self.switch_to_table();
            }
            return Ok(());
        }
        if self.mode == ViewMode::Table && mode == ViewMode::Source {
            self.flush_table_text_only();
            self.table_error = None;
            self.mode = ViewMode::Source;
            self.preview_cache = None;
            self.scroll = self.scroll.min(self.max_scroll());
            return Ok(());
        }
        if self.mode != mode {
            self.mode = mode;
            self.preview_cache = None;
        }
        Ok(())
    }

    pub fn toggle_mode(&mut self) -> Option<ViewMode> {
        if is_markdown(&self.path)
            || is_json(&self.path)
            || is_mermaid(&self.path)
            || is_svg(&self.path)
        {
            self.mode = match self.mode {
                ViewMode::Preview => ViewMode::Source,
                _ => ViewMode::Preview,
            };
            self.preview_cache = None;
            self.scroll = self.scroll.min(self.max_scroll());
            return Some(self.mode);
        }
        if table::is_tabular(&self.path) {
            if self.mode == ViewMode::Table {
                return self.set_mode(ViewMode::Source).ok().map(|()| self.mode);
            }
            return self.switch_to_table().ok().map(|()| self.mode);
        }
        None
    }

    pub fn jump_to_heading(&mut self, source_line: usize, anchor: Option<String>) {
        self.jump_stack.push(self.scroll);
        self.pending_anchor_offset = 0;
        if source_line == 0 && is_json(&self.path) {
            if self.mode == ViewMode::Source {
                self.mode = ViewMode::Preview;
                self.preview_cache = None;
            }
            self.pending_anchor = anchor;
            return;
        }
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
        self.highlight_line = Some(line.max(1));
        self.scroll = target.min(self.max_scroll());
    }

    /// Enter conflict diff view and lock the currently shown revision for explicit `O`.
    pub fn open_conflict_diff(&mut self) -> bool {
        let Some((rev, _)) = &self.conflict else {
            return false;
        };
        self.conflict_viewed_rev = Some(rev.clone());
        self.conflict_diff_open = true;
        self.conflict_diff_cache = None;
        self.ensure_conflict_diff_cache();
        self.scroll = 0;
        self.left = 0;
        true
    }

    /// Reload the buffered text from the last fetched external conflict bytes.
    pub fn reload_conflict(&mut self) -> bool {
        let Some((rev, bytes)) = self.conflict.take() else {
            return false;
        };
        self.conflict_diff_cache = None;
        let path = self.path.clone();
        self.edit_gen += 1;
        self.apply_read(path, rev, &bytes);
        true
    }

    fn compute_conflict_diff_lines(&self) -> Vec<Line<'static>> {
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

    fn ensure_conflict_diff_cache(&mut self) {
        self.flush_table_text_only();
        let Some((disk_rev, _)) = &self.conflict else {
            self.conflict_diff_cache = None;
            return;
        };
        if self
            .conflict_diff_cache
            .as_ref()
            .is_some_and(|((rev, d_rev), _)| *rev == self.content_rev && d_rev == disk_rev)
        {
            return;
        }
        let disk_rev = disk_rev.clone();
        let rows = self.compute_conflict_diff_lines();
        self.conflict_diff_cache = Some(((self.content_rev, disk_rev), rows));
    }

    pub fn max_scroll(&self) -> usize {
        let total = if self.conflict_diff_open {
            if let Some((disk_rev, _)) = &self.conflict
                && let Some(((rev, d_rev), rows)) = &self.conflict_diff_cache
                && *rev == self.content_rev
                && d_rev == disk_rev
            {
                rows.len()
            } else {
                self.compute_conflict_diff_lines().len()
            }
        } else if self.mode == ViewMode::Preview && self.rendered_len > 0 {
            self.rendered_len
        } else if is_log(&self.path) && !self.log_filter.is_empty() {
            self.filtered_line_count()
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

pub const MAX_INLINE_HANDOFF_BYTES: usize = 2048;

/// Compress contiguous ascending 1-based numbers into ranges (e.g. `[2,3,4,7,9,8]` -> `"2-4,7,9,8"`).
fn compress_ranges(nums: &[usize]) -> String {
    let mut parts = Vec::new();
    let mut i = 0;
    while i < nums.len() {
        let start = nums[i];
        let mut end = start;
        while i + 1 < nums.len() && nums[i + 1] == end + 1 {
            end = nums[i + 1];
            i += 1;
        }
        if start == end {
            parts.push(start.to_string());
        } else {
            parts.push(format!("{start}-{end}"));
        }
        i += 1;
    }
    parts.join(",")
}

fn slice_chars(line: &str, start_char: usize, end_char: Option<usize>) -> &str {
    let start_b = line
        .char_indices()
        .nth(start_char)
        .map_or(line.len(), |(b, _)| b);
    let end_b = match end_char {
        Some(ec) => line.char_indices().nth(ec).map_or(line.len(), |(b, _)| b),
        None => line.len(),
    };
    if start_b <= end_b {
        &line[start_b..end_b]
    } else {
        ""
    }
}

impl FileDoc {
    /// Build a structured F5 citation for the active selection/viewport.
    /// Small selections attach content inline; oversized selections only reference
    /// saved disk coordinates within the 2 KiB budget, and dirty oversized selections
    /// refuse to silently cite stale disk contents.
    pub fn handoff_citation(&self) -> Result<(String, bool), &'static str> {
        let rev_label = if self.is_dirty() {
            format!(
                "rev {}（未保存本地缓冲）",
                self.revision
                    .as_deref()
                    .map(|r| &r[..r.len().min(8)])
                    .unwrap_or("无")
            )
        } else {
            format!(
                "rev {}",
                self.revision
                    .as_deref()
                    .map(|r| &r[..r.len().min(8)])
                    .unwrap_or("无")
            )
        };
        let path_label = match &self.artifact_id {
            Some(id) => format!("artifact:{id} ({})", self.path),
            None => self.path.clone(),
        };
        if self.mode == ViewMode::Table
            && let Some(table) = &self.table
        {
            let raw_rows = table.selected_raw_rows();
            if raw_rows.is_empty() {
                return Err("当前无可见记录可引用");
            }
            let (c0, c1) = table.selection_col_range();
            let one_based: Vec<usize> = raw_rows.iter().map(|r| r + 1).collect();
            let row_ids = compress_ranges(&one_based);
            let cols_desc: String = (c0..=c1)
                .map(|c| {
                    let letter = table::col_label(c);
                    if table.has_header && !table.rows.is_empty() {
                        let h = table.value_at(0, c);
                        if !h.is_empty() {
                            return format!("{letter}:{h}");
                        }
                    }
                    letter
                })
                .collect::<Vec<_>>()
                .join(", ");
            let snippet = table.copy_selection_tsv().unwrap_or_default();
            let inline = format!(
                "[引用 {path_label} · {rev_label} · 原始记录 [{row_ids}] · 列 {cols_desc}]\n```tsv\n{snippet}\n```"
            );
            if inline.len() <= MAX_INLINE_HANDOFF_BYTES {
                return Ok((inline, false));
            }
            if self.is_dirty() {
                return Err("选区超出内联预算且存在未保存修改，请先 Ctrl+S 保存或缩小选区");
            }
            let loc_ref = format!(
                "[引用 {path_label} · {rev_label} · 原始记录 [{row_ids}] · 列 {cols_desc}（已超出内联预算，请从磁盘按上述记录与列读取）]"
            );
            if loc_ref.len() > MAX_INLINE_HANDOFF_BYTES {
                return Err("位置引用超出 2 KiB 预算（非连续记录过多），请缩小选区或导出筛选结果");
            }
            return Ok((loc_ref, true));
        }
        if is_image(&self.path) {
            let meta = self
                .image_meta
                .as_ref()
                .map(|(w, h, b, f)| format!("{f} {w}×{h} px · {b} B"))
                .unwrap_or_else(|| "图片".into());
            return Ok((format!("[引用 {path_label} · {rev_label} · {meta}]"), false));
        }
        if self.mode == ViewMode::Preview
            && (is_markdown(&self.path)
                || is_json(&self.path)
                || is_mermaid(&self.path)
                || is_svg(&self.path))
        {
            return Err("预览行号与源码行号不一一对应，请按 p 切到源码选择准确行范围");
        }

        // 1. Filtered log view (outside edit mode) always wins over any stale TextArea selection.
        let (line_nums, snippet) =
            if !self.editing && is_log(&self.path) && !self.log_filter.is_empty() {
                let needle = self.log_filter.to_lowercase();
                let span = self.viewport_rows.clamp(1, 20);
                let mut nums = Vec::new();
                let mut parts = Vec::new();
                for (idx, line) in self
                    .text
                    .lines()
                    .enumerate()
                    .filter(|(_, l)| l.to_lowercase().contains(&needle))
                    .skip(self.scroll)
                    .take(span)
                {
                    nums.push(idx + 1);
                    parts.push(line.to_owned());
                }
                if nums.is_empty() {
                    return Err("当前日志过滤无可见行可引用");
                }
                (nums, parts.join("\n"))
            } else if let Some(area) = &self.editor
                && let Some(((r0, c0), (r1, c1))) = area.selection_range()
            {
                // 2. Real TextArea selection takes precedence over highlight/viewport.
                let lines = area.lines();
                let mut nums = Vec::new();
                let mut parts = Vec::new();
                let end_r = r1.min(lines.len().saturating_sub(1));
                for (r, line) in lines.iter().enumerate().take(end_r + 1).skip(r0) {
                    nums.push(r + 1);
                    let slice = if r0 == r1 {
                        slice_chars(line, c0, Some(c1))
                    } else if r == r0 {
                        slice_chars(line, c0, None)
                    } else if r == r1 {
                        slice_chars(line, 0, Some(c1))
                    } else {
                        line.as_str()
                    };
                    parts.push(slice.to_owned());
                }
                (nums, parts.join("\n"))
            } else if let Some(hl) = self.highlight_line {
                // 3. Explicit single-line highlight never pulls in neighboring lines.
                let line_no = hl.clamp(1, self.line_count.max(1));
                let text = self
                    .text
                    .lines()
                    .nth(line_no - 1)
                    .unwrap_or_default()
                    .to_owned();
                (vec![line_no], text)
            } else {
                // 4. Unfiltered Source viewport slice.
                let total = self.line_count.max(1);
                let start = self.scroll.saturating_add(1).clamp(1, total);
                let span = self.viewport_rows.clamp(1, 20);
                let mut nums = Vec::new();
                let mut parts = Vec::new();
                for (off, line) in self.text.lines().skip(start - 1).take(span).enumerate() {
                    nums.push(start + off);
                    parts.push(line.to_owned());
                }
                if nums.is_empty() {
                    return Err("当前无文本可引用");
                }
                (nums, parts.join("\n"))
            };

        let range_label = format!("L{}", compress_ranges(&line_nums));
        let inline =
            format!("[引用 {path_label} · {rev_label} · {range_label}]\n```\n{snippet}\n```");
        if inline.len() <= MAX_INLINE_HANDOFF_BYTES {
            return Ok((inline, false));
        }
        if self.is_dirty() {
            return Err("选区超出内联预算且存在未保存修改，请先 Ctrl+S 保存或缩小选区");
        }
        let loc_ref = format!(
            "[引用 {path_label} · {rev_label} · {range_label}（已超出内联预算，请从磁盘按行号读取）]"
        );
        if loc_ref.len() > MAX_INLINE_HANDOFF_BYTES {
            return Err("位置引用超出 2 KiB 预算（非连续行过多），请缩小选区后再引用");
        }
        Ok((loc_ref, true))
    }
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

pub(super) fn svg_cache_key(source: &str, light: bool) -> String {
    super::vector_diagram::render_key("svg", source, !light)
}

pub(super) fn standalone_image_size(
    pics: &Pictures,
    image: &ImageRef,
    base_cols: u16,
    zoom: f32,
) -> (u16, u16) {
    let (base_w, base_h) = pics.inline_rich(image, base_cols);
    if base_w == 0 || base_h == 0 {
        return (0, 0);
    }
    let max_h = pics.viewport_rows.max(1).saturating_mul(4);
    let w = ((f32::from(base_w) * zoom).round() as u16).clamp(2, base_cols.max(2));
    let h = ((f32::from(base_h) * zoom).round() as u16).clamp(1, max_h);
    (w, h)
}

fn build_json_tree(
    source: &str,
) -> (
    Vec<markdown::Heading>,
    Vec<Line<'static>>,
    Vec<Option<usize>>,
) {
    const MAX_JSON_PATHS: usize = 512;
    let Ok(val) = serde_json::from_str::<serde_json::Value>(source) else {
        return (
            Vec::new(),
            vec![Line::styled(
                "JSON 解析失败（按 p 切换到源码查看）",
                theme::fg(theme::palette().error),
            )],
            Vec::new(),
        );
    };
    struct Acc {
        outline: Vec<markdown::Heading>,
        lines: Vec<Line<'static>>,
        heading_rows: Vec<Option<usize>>,
        truncated: bool,
    }

    fn walk(val: &serde_json::Value, path: String, label: &str, depth: usize, acc: &mut Acc) {
        if acc.lines.len() >= MAX_JSON_PATHS {
            acc.truncated = true;
            return;
        }
        let indent = "  ".repeat(depth);
        let row = acc.lines.len();
        match val {
            serde_json::Value::Object(map) => {
                acc.lines.push(Line::from(vec![
                    Span::styled(
                        format!("{indent}{label}"),
                        theme::accent().add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!(" {{{}}}", map.len()), theme::muted()),
                ]));
                acc.outline.push(markdown::Heading {
                    level: (depth + 1).min(6) as u8,
                    anchor: path.clone(),
                    text: format!("{path} {{{}}}", map.len()),
                    // `serde_json::Value` drops line spans; keep 0 so outline jumps by tree path.
                    source_line: 0,
                });
                acc.heading_rows.push(Some(row));
                for (k, v) in map {
                    let child_path = format!("{path}.{k}");
                    walk(v, child_path, k, depth + 1, acc);
                }
            }
            serde_json::Value::Array(arr) => {
                acc.lines.push(Line::from(vec![
                    Span::styled(
                        format!("{indent}{label}"),
                        theme::accent().add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!(" [{}]", arr.len()), theme::muted()),
                ]));
                acc.outline.push(markdown::Heading {
                    level: (depth + 1).min(6) as u8,
                    anchor: path.clone(),
                    text: format!("{path} [{}]", arr.len()),
                    source_line: 0,
                });
                acc.heading_rows.push(Some(row));
                for (idx, v) in arr.iter().enumerate() {
                    let child_path = format!("{path}[{idx}]");
                    let child_label = format!("[{idx}]");
                    walk(v, child_path, &child_label, depth + 1, acc);
                }
            }
            other => {
                let preview = match other {
                    serde_json::Value::String(s) => format!("\"{s}\""),
                    other => other.to_string(),
                };
                acc.lines.push(Line::from(vec![
                    Span::styled(format!("{indent}{label}: "), theme::accent()),
                    Span::raw(preview.clone()),
                ]));
                acc.outline.push(markdown::Heading {
                    level: (depth + 1).min(6) as u8,
                    anchor: path.clone(),
                    text: format!("{path} = {preview}"),
                    source_line: 0,
                });
                acc.heading_rows.push(Some(row));
            }
        }
    }

    let mut acc = Acc {
        outline: Vec::new(),
        lines: Vec::new(),
        heading_rows: Vec::new(),
        truncated: false,
    };
    walk(&val, "$".into(), "$", 0, &mut acc);
    if acc.truncated {
        acc.lines.push(Line::styled(
            format!("… 已截断（仅显示前 {MAX_JSON_PATHS} 条路径，按 p 切换源码查看完整内容）"),
            theme::muted(),
        ));
    }
    (acc.outline, acc.lines, acc.heading_rows)
}

fn build_preview_cache(
    doc: &FileDoc,
    width: u16,
    height: u16,
    pics: Option<&Pictures>,
    key: (u16, u16, usize, u64, bool, bool),
) -> PreviewCache {
    if is_json(&doc.path) {
        let (_, lines, heading_rows) = build_json_tree(&doc.text);
        return PreviewCache {
            key,
            lines,
            slots: Vec::new(),
            rich_wanted: Vec::new(),
            doc_image_slots: Vec::new(),
            heading_rows,
        };
    }
    if is_mermaid(&doc.path) {
        let wrapped = format!("```mermaid\n{}\n```", doc.text);
        let (lines, slots, rich_wanted) =
            markdown::render_rich(&wrapped, width, Some(height), pics);
        return PreviewCache {
            key,
            lines,
            slots: slots.into_iter().map(|s| (s.line, s.image)).collect(),
            rich_wanted,
            doc_image_slots: Vec::new(),
            heading_rows: Vec::new(),
        };
    }
    if is_svg(&doc.path) {
        let slot_cols = width.saturating_sub(3);
        let svg_key = svg_cache_key(&doc.text, theme::is_light());
        let rich_ok = pics.is_some_and(Pictures::supports_rich_images);
        if let Some(pics) = pics
            && rich_ok
            && let Some(img_ref) = pics.rich_image(&svg_key)
            && pics.has_rich_image(&img_ref.sha256)
        {
            let n = usize::from(pics.inline_rich(&img_ref, slot_cols).1.max(1));
            let mut lines = vec![Line::styled(
                format!(
                    "[SVG · {}×{} px · {} B · p 源码]",
                    img_ref.width,
                    img_ref.height,
                    doc.text.len()
                ),
                theme::muted(),
            )];
            let slot_row = lines.len();
            lines.extend((0..n).map(|_| Line::raw("")));
            return PreviewCache {
                key,
                lines,
                slots: vec![(slot_row, img_ref)],
                rich_wanted: Vec::new(),
                doc_image_slots: Vec::new(),
                heading_rows: Vec::new(),
            };
        }
        let header = if rich_ok && pics.is_some_and(|p| p.is_rich_failed(&svg_key)) {
            format!(
                "[SVG 预览 · {} B · 渲染失败，显示源码，按 p 切源码]",
                doc.text.len()
            )
        } else if rich_ok {
            format!(
                "[SVG 预览 · {} B · 正在渲染 SVG 预览…，按 p 切源码]",
                doc.text.len()
            )
        } else {
            format!(
                "[SVG 预览 · {} B · 图形不可用或未就绪时显示源码，按 p 切源码]",
                doc.text.len()
            )
        };
        let mut lines = vec![Line::styled(header, theme::muted())];
        for line in doc.text.lines().take(20) {
            lines.push(Line::raw(line.to_owned()));
        }
        return PreviewCache {
            key,
            lines,
            slots: Vec::new(),
            rich_wanted: Vec::new(),
            doc_image_slots: Vec::new(),
            heading_rows: Vec::new(),
        };
    }
    if is_image(&doc.path) {
        let Some((w, h, bytes_len, ref fmt)) = doc.image_meta else {
            return PreviewCache {
                key,
                lines: vec![Line::styled("（图片未就绪）", theme::muted())],
                slots: Vec::new(),
                rich_wanted: Vec::new(),
                doc_image_slots: Vec::new(),
                heading_rows: Vec::new(),
            };
        };
        let mut lines = vec![Line::styled(
            format!(
                "[图片 · {fmt} · {w}×{h} px · {bytes_len} B · 缩放 {:.0}% · +/-/0 缩放 · c 复制引用 · @ 引用]",
                doc.image_zoom * 100.0
            ),
            theme::bold(),
        )];
        let slot_cols = width.saturating_sub(3);
        if let Some(img_ref) = doc.image_ref.clone()
            && let Some(pics) = pics
            && pics.supports_rich_images()
            && pics.has_rich_image(&img_ref.sha256)
        {
            let (_, n) = standalone_image_size(pics, &img_ref, slot_cols, doc.image_zoom);
            let n = usize::from(n.max(1));
            let row = lines.len();
            lines.extend((0..n).map(|_| Line::raw("")));
            return PreviewCache {
                key,
                lines,
                slots: vec![(row, img_ref)],
                rich_wanted: Vec::new(),
                doc_image_slots: Vec::new(),
                heading_rows: Vec::new(),
            };
        }
        lines.push(Line::styled(
            "当前终端未启用图片协议（已降级为元数据视图）",
            theme::muted(),
        ));
        return PreviewCache {
            key,
            lines,
            slots: Vec::new(),
            rich_wanted: Vec::new(),
            doc_image_slots: Vec::new(),
            heading_rows: Vec::new(),
        };
    }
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

fn highlight_spans(
    line: &str,
    matches: &[(usize, usize, usize)],
    left: usize,
    room: usize,
) -> Vec<Span<'static>> {
    if matches.is_empty() {
        return vec![Span::raw(slice_columns(line, left, room))];
    }
    let mut spans = Vec::new();
    let mut cursor = 0usize;
    let mut col = 0usize;
    let mut used = 0usize;
    let mut push_segment = |seg: &str, style: Style| {
        let mut out_start: Option<usize> = None;
        let mut out_end = 0usize;
        let mut clipped_left = false;
        let mut hit_limit = false;
        for (idx, ch) in seg.char_indices() {
            let w = ch.width().unwrap_or(0);
            if col + w <= left {
                col += w;
                continue;
            }
            if col < left {
                if used < room {
                    clipped_left = true;
                    used += 1;
                }
                col += w;
                continue;
            }
            if used + w > room {
                hit_limit = true;
                break;
            }
            if out_start.is_none() {
                out_start = Some(idx);
            }
            out_end = idx + ch.len_utf8();
            used += w;
            col += w;
        }
        if clipped_left {
            if let Some(s) = out_start {
                let mut text = String::with_capacity(1 + out_end - s);
                text.push(' ');
                text.push_str(&seg[s..out_end]);
                spans.push(Span::styled(text, style));
            } else {
                spans.push(Span::styled(" ", style));
            }
        } else if let Some(s) = out_start {
            spans.push(Span::styled(seg[s..out_end].to_owned(), style));
        }
        !hit_limit
    };
    let hl = Style::default().add_modifier(Modifier::REVERSED);
    for &(_, start, end) in matches {
        if start > cursor
            && start <= line.len()
            && !push_segment(&line[cursor..start], Style::default())
        {
            return spans;
        }
        if start <= end && end <= line.len() {
            if !push_segment(&line[start..end], hl) {
                return spans;
            }
            cursor = end;
        }
    }
    if cursor < line.len() {
        let _ = push_segment(&line[cursor..], Style::default());
    }
    spans
}

fn draw_source_body(doc: &mut FileDoc, body: Rect, buffer: &mut Buffer) {
    doc.resolve_pending_anchor_source();
    if let Some(line) = doc.target_line.take() {
        doc.jump_to_line(line);
    }
    let filtered_log = is_log(&doc.path) && !doc.log_filter.is_empty();
    if filtered_log {
        doc.ensure_log_filter_cache();
    }
    doc.ensure_line_offsets();
    if doc.follow {
        doc.scroll = doc.max_scroll();
    } else {
        doc.scroll = doc.scroll.min(doc.max_scroll());
    }
    let gutter_digits = doc.line_count.max(1).to_string().len();
    let gutter_width = gutter_digits + 2;
    let text_room = usize::from(body.width).saturating_sub(gutter_width);
    let diff_mode = is_diff(&doc.path);
    let take = usize::from(body.height);
    let mut rendered = Vec::with_capacity(take);
    let Some((_, offsets)) = doc.line_offsets.as_ref() else {
        return;
    };
    let visible_indices: Vec<usize> = if filtered_log {
        doc.log_filter_cache
            .as_ref()
            .map(|(_, indices)| {
                indices
                    .iter()
                    .skip(doc.scroll)
                    .take(take)
                    .copied()
                    .collect()
            })
            .unwrap_or_default()
    } else {
        let end = (doc.scroll + take).min(offsets.len());
        (doc.scroll..end).collect()
    };
    for zero_idx in visible_indices {
        let Some(clean) = line_at(&doc.text, offsets, zero_idx) else {
            continue;
        };
        let num = zero_idx + 1;
        let match_start = doc.search_matches.partition_point(|&(l, _, _)| l < num);
        let match_end =
            match_start + doc.search_matches[match_start..].partition_point(|&(l, _, _)| l == num);
        let line_matches = &doc.search_matches[match_start..match_end];
        let is_hl = doc.highlight_line == Some(num) || !line_matches.is_empty();
        let num_style = if is_hl {
            theme::accent().add_modifier(Modifier::BOLD)
        } else {
            theme::muted()
        };
        let mut row_spans = vec![Span::styled(format!("{num:>gutter_digits$}  "), num_style)];
        if diff_mode && line_matches.is_empty() {
            let style = if clean.starts_with("diff --git")
                || clean.starts_with("index ")
                || clean.starts_with("--- ")
                || clean.starts_with("+++ ")
            {
                theme::bold()
            } else if clean.starts_with("@@") {
                theme::accent()
            } else if clean.starts_with('+') {
                theme::fg(theme::palette().ok)
            } else if clean.starts_with('-') {
                theme::fg(theme::palette().error)
            } else {
                Style::default()
            };
            row_spans.push(Span::styled(
                slice_columns(clean, doc.left, text_room),
                style,
            ));
        } else {
            row_spans.extend(highlight_spans(clean, line_matches, doc.left, text_room));
        }
        rendered.push(Line::from(row_spans));
    }
    if rendered.is_empty() {
        let msg = if filtered_log {
            "（无匹配日志行）"
        } else {
            "（空文件）"
        };
        rendered.push(Line::styled(msg, theme::muted()));
    }
    Paragraph::new(rendered).render(body, buffer);
}

/// Minimum body width for side-by-side Markdown source + live preview (collapses at 80 cols).
pub const LIVE_SPLIT_MIN_WIDTH: u16 = 120;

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
    } else if doc.mode == ViewMode::Table {
        "表格"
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
    if doc.state == FileState::Ready {
        if doc.conflict_diff_open {
            doc.ensure_conflict_diff_cache();
        } else if is_log(&doc.path) && !doc.log_filter.is_empty() {
            doc.ensure_log_filter_cache();
        }
    }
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
            let visible: Vec<Line<'static>> = doc
                .conflict_diff_cache
                .as_ref()
                .map(|(_, rows)| {
                    rows.iter()
                        .skip(doc.scroll)
                        .take(usize::from(body.height))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            Paragraph::new(visible).render(body, buffer);
        }
        FileState::Ready if body.height > 0 && doc.editing => {
            if is_markdown(&doc.path) && body.width >= LIVE_SPLIT_MIN_WIDTH {
                let left_w = (body.width - 1) / 2;
                let right_w = body.width - 1 - left_w;
                let left_area = Rect::new(body.x, body.y, left_w, body.height);
                let divider_x = left_area.right();
                let right_area = Rect::new(divider_x + 1, body.y, right_w, body.height);
                if let Some(area) = &doc.editor {
                    area.render(left_area, buffer);
                }
                for y in body.y..body.bottom() {
                    Line::styled("│", theme::divider())
                        .render(Rect::new(divider_x, y, 1, 1), buffer);
                }
                let pics_rev = pics.as_deref().map_or(0, |p| p.revision);
                let key = (
                    right_area.width.max(1),
                    right_area.height.max(1),
                    pics_rev,
                    doc.content_rev,
                    theme::is_light(),
                    false,
                );
                if doc
                    .preview_cache
                    .as_ref()
                    .is_none_or(|cache| cache.key != key)
                {
                    let cache = build_preview_cache(
                        doc,
                        right_area.width.max(1),
                        right_area.height.max(1),
                        pics.as_deref(),
                        key,
                    );
                    doc.rendered_len = cache.lines.len();
                    doc.preview_cache = Some(cache);
                }
                let cursor_line = doc.editor.as_ref().map_or(0, |a| a.cursor().0) + 1;
                if let Some(cache) = &doc.preview_cache {
                    let target_row =
                        map_source_line_to_preview(&doc.text, cursor_line, &doc.outline, cache)
                            .unwrap_or_else(|| {
                                let total_src = doc.line_count.max(1);
                                (cursor_line.saturating_sub(1) * cache.lines.len()) / total_src
                            });
                    let max_top = cache
                        .lines
                        .len()
                        .saturating_sub(usize::from(right_area.height));
                    let top = target_row
                        .saturating_sub(usize::from(right_area.height) / 3)
                        .min(max_top);
                    let visible: Vec<Line<'static>> = cache
                        .lines
                        .iter()
                        .skip(top)
                        .take(usize::from(right_area.height))
                        .cloned()
                        .collect();
                    Paragraph::new(visible).render(right_area, buffer);
                }
            } else if let Some(area) = &doc.editor {
                area.render(body, buffer);
            }
        }
        FileState::Ready if body.height > 0 && doc.mode == ViewMode::Table => {
            if let Some(table) = doc.table.as_mut() {
                table::draw(table, body, buffer);
            }
        }
        FileState::Ready if body.height > 0 && doc.mode == ViewMode::Preview => {
            let mut svg_failed = false;
            if let Some(ref mut pics) = pics {
                if let Some((sha, img)) = doc.pending_image.take()
                    && let Some(img_ref) = doc.image_ref.clone()
                {
                    pics.insert_rich(sha, Some((img_ref, img)));
                }
                if is_svg(&doc.path) && pics.supports_rich_images() {
                    let dark = !theme::is_light();
                    let svg_key = svg_cache_key(&doc.text, !dark);
                    if pics.is_rich_failed(&svg_key) {
                        svg_failed = true;
                    } else if pics.rich_image(&svg_key).is_none() && !pics.is_rich_asked(&svg_key) {
                        pics.queue_rich(RichRequest {
                            key: svg_key,
                            kind: "svg".into(),
                            source: doc.text.clone(),
                            dark,
                            fg: (0, 0, 0),
                            dpi: 0,
                        });
                    }
                }
            }
            let pics_rev = pics.as_deref().map_or(0, |p| p.revision);
            let width = body.width.max(1);
            let height = body.height.max(1);
            let key = (
                width,
                height,
                pics_rev,
                doc.content_rev,
                theme::is_light(),
                svg_failed,
            );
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
                        let size = if is_image(&doc.path) {
                            standalone_image_size(pics, image, cols, doc.image_zoom)
                        } else {
                            pics.inline_rich(image, cols)
                        };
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
        } else if doc.mode == ViewMode::Table {
            if doc.table_editing() {
                "编辑单元格 · Enter 提交 · Shift+Enter 换行 · Ctrl+S 保存 · Esc 取消"
            } else if doc.artifact_id.is_some() {
                "只读表格 · m 菜单 · f 筛选 · o 排序 · t 统计 · P 绘图 · E 导出 · p 源码"
            } else {
                "Esc 返回 · m 菜单 · Enter 改格 · f 筛选 · o 排序 · P 绘图 · @ 引用 · p 源码"
            }
        } else if doc.editing {
            if is_markdown(&doc.path) && body.width >= LIVE_SPLIT_MIN_WIDTH {
                "编辑+实时预览 · Ctrl+S 保存 · Alt+R 替换 · Ctrl+Z 撤销 · Ctrl+Y 重做 · Esc 退出编辑"
            } else {
                "编辑态 · Ctrl+S 保存 · Alt+R 替换 · Ctrl+Z/Ctrl+_ 撤销 · Ctrl+Y 重做 · Esc 退出编辑"
            }
        } else if peek {
            if md {
                "Enter 固定 · e 编辑 · p 预览↔源码 · / 搜索 · o 目录 · l 链接 · x 任务 · @ 引用 · Esc 关闭"
            } else {
                "Enter 固定为标签 · e 编辑 · / 搜索 · f 跟随 · r 刷新 · @ 引用 · Esc 关闭"
            }
        } else if doc.conflict.is_some() {
            if doc.conflict_viewed_rev.is_some() {
                "外部冲突 · c 对比 · R 重载 · O 覆盖已查看版本 · A 另存 · Ctrl+X w 关闭"
            } else {
                "外部冲突 · c 对比 · R 重载 · A 另存 · e 编辑 · Ctrl+X w 关闭"
            }
        } else if md {
            "Esc 返回 · e 编辑 · Ctrl+S 保存 · / 搜索 · p 模式 · x 任务 · Ctrl+X w 关闭"
        } else if is_json(&doc.path) {
            "Esc 返回 · e 编辑 · p 树↔源码 · o 路径定位 · / 搜索 · Ctrl+X w 关闭"
        } else if is_mermaid(&doc.path) || is_svg(&doc.path) {
            "Esc 返回 · e 编辑 · p 预览↔源码 · Ctrl+S 保存 · Ctrl+X w 关闭"
        } else if is_image(&doc.path) {
            "Esc 返回 · +/-/0 缩放 · c 复制引用 · @ 引用 · Ctrl+X w 关闭"
        } else if is_diff(&doc.path) {
            "Esc 返回 · / 搜索 · f 跟随 · r 刷新 · Ctrl+X w 关闭"
        } else if is_log(&doc.path) {
            if doc.log_filter.is_empty() {
                "Esc 返回 · F 过滤 · f 跟随 · / 搜索 · r 刷新 · Ctrl+X w 关闭"
            } else {
                "Esc 返回 · F 改过滤(空清除) · f 跟随 · / 搜索 · Ctrl+X w 关闭"
            }
        } else {
            "Esc 返回 · e 编辑 · Ctrl+S 保存 · / 搜索 · S 替换 · A 另存 · Ctrl+X w 关闭"
        };
        let shown = if hint.width() > usize::from(area.width) {
            if peek {
                "Enter 固定 · @ 引用 · Esc 关闭"
            } else if md {
                "Esc 返回 · p 模式 · Ctrl+X w 关闭"
            } else {
                "Esc 返回 · Ctrl+X w 关闭"
            }
        } else {
            hint
        };
        super::view::footer(buffer, area, shown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_key_cursor_move_and_revert_keep_dirty_and_undo_in_sync() {
        let mut doc = FileDoc::new(1, None, "/ws".into(), "note.txt".into(), None, None);
        doc.apply_read("note.txt".into(), "rev1".into(), b"abc");
        assert!(!doc.is_dirty());
        doc.enter_edit().unwrap();

        assert!(!doc.edit_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE)));
        assert!(!doc.is_dirty());
        assert_eq!(doc.undo_bytes(), 0);
        assert_eq!(doc.edit_gen, 0);

        assert!(doc.edit_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE)));
        assert_eq!(doc.text, "aXbc");
        assert!(doc.is_dirty());
        assert!(doc.undo_bytes() > 0);

        assert!(doc.edit_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)));
        assert_eq!(doc.text, "abc");
        assert!(!doc.is_dirty());

        assert!(doc.edit_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL)));
        assert_eq!(doc.text, "aXbc");
        assert!(doc.is_dirty());

        assert!(doc.edit_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL)));
        assert_eq!(doc.text, "abc");
        assert!(!doc.is_dirty());
    }

    #[test]
    fn search_matches_map_variable_length_non_ascii_case_offsets() {
        let mut doc = FileDoc::new(1, None, "/ws".into(), "note.txt".into(), None, None);
        doc.apply_read("note.txt".into(), "rev1".into(), "İabc\nẞxyz\n".as_bytes());
        assert_eq!(doc.run_search("ABC"), 1);
        assert_eq!(doc.search_matches, vec![(1, 2, 5)]);
        assert_eq!(doc.run_search("ß"), 1);
        assert_eq!(doc.search_matches, vec![(2, 0, 3)]);
        assert_eq!(doc.run_search("XYZ"), 1);
        assert_eq!(doc.search_matches, vec![(2, 3, 6)]);
    }
}
