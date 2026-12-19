//! CSV/TSV grid viewer and editor backed by the `csv` crate.
//!
//! Fields stay verbatim strings (no type coercion), short rows are never
//! padded unless a cell beyond the row end is actually edited, and only the
//! visible viewport is formatted each frame so 100k-row files scroll cleanly.

use super::theme;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Widget},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub fn is_tabular(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".csv") || lower.ends_with(".tsv")
}

pub fn delimiter_for(path: &str) -> u8 {
    if path.to_ascii_lowercase().ends_with(".tsv") {
        b'\t'
    } else {
        b','
    }
}

/// Convert a 0-based column index into Excel-style letters (`A`, `B`, ..., `Z`, `AA`, ...).
pub fn col_label(mut col: usize) -> String {
    let mut chars = Vec::new();
    loop {
        chars.push((b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

/// Structural or view actions discoverable through the local table menu (`m`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAction {
    InsertRowBelow,
    DeleteRow,
    MoveRowUp,
    MoveRowDown,
    DuplicateRow,
    InsertColRight,
    DeleteCol,
    MoveColLeft,
    MoveColRight,
    DuplicateCol,
    WidenCol,
    NarrowCol,
    AutoWidthCol,
    ToggleFreeze,
    ToggleHeader,
}

impl TableAction {
    pub const ALL: &'static [(Self, &'static str, &'static str)] = &[
        (Self::InsertRowBelow, "insert_row", "在当前行下方插入空行"),
        (Self::DeleteRow, "delete_row", "删除当前行"),
        (Self::MoveRowUp, "move_row_up", "上移当前行"),
        (Self::MoveRowDown, "move_row_down", "下移当前行"),
        (Self::DuplicateRow, "dup_row", "复制当前行"),
        (Self::InsertColRight, "insert_col", "在当前列右侧插入空列"),
        (Self::DeleteCol, "delete_col", "删除当前列"),
        (Self::MoveColLeft, "move_col_left", "左移当前列"),
        (Self::MoveColRight, "move_col_right", "右移当前列"),
        (Self::DuplicateCol, "dup_col", "复制当前列"),
        (Self::WidenCol, "widen_col", "加宽当前列 (])"),
        (Self::NarrowCol, "narrow_col", "缩窄当前列 ([)"),
        (Self::AutoWidthCol, "auto_width", "自动列宽 (0)"),
        (Self::ToggleFreeze, "toggle_freeze", "冻结/解冻至当前列 (F)"),
        (Self::ToggleHeader, "toggle_header", "切换首行表头 (H)"),
    ];

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, key, _)| *key == id)
            .map(|(act, _, _)| *act)
    }
}

#[derive(Debug, Clone)]
pub struct TableData {
    pub delimiter: u8,
    /// True when the source file uses CRLF (`\r\n`) as its record separator.
    /// Kept separate from quoted in-field LF (`\n`) so saves never rewrite untouched field values.
    pub record_crlf: bool,
    pub rows: Vec<Vec<String>>,
    pub max_cols: usize,
    pub has_header: bool,
    /// Focused `(raw_row_idx, col_idx)`.
    pub cursor: (usize, usize),
    /// Selection anchor `(raw_row_idx, col_idx)` for Shift+arrows / row / col / drag selection.
    pub anchor: Option<(usize, usize)>,
    /// First visible data row offset (0-based within visible data rows).
    pub scroll_row: usize,
    /// First visible scrollable column index (past `frozen_cols`).
    pub scroll_col: usize,
    /// Number of leading columns pinned on the left during horizontal scroll.
    pub frozen_cols: usize,
    /// Optional manual column widths (`0` = auto).
    pub col_widths: Vec<usize>,
    /// Active single-cell editor buffer; `Some` while editing the focused cell.
    pub cell_edit: Option<String>,
    /// Last search query highlighted inside grid cells.
    pub search_query: String,
    /// Last rendered number of visible data rows (for PageUp/PageDown).
    pub viewport_rows: usize,
    /// Last rendered number of scrollable columns (for horizontal scroll).
    pub viewport_cols: usize,
    /// Last rendered layout geometry for mouse hit-testing `(body_rect, gutter_w, col_spans)`.
    pub last_rect: Rect,
    pub last_gutter_w: u16,
    pub last_cols: Vec<(usize, u16, u16)>,
}

impl TableData {
    /// Parse raw CSV/TSV bytes without normalizing CRLF globally so quoted in-field
    /// LF (`\n`) stays distinct from CRLF (`\r\n`) record terminators.
    pub fn parse_bytes(bytes: &[u8], delimiter: u8) -> Result<Self, String> {
        let body = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        if let Err(err) = std::str::from_utf8(body) {
            return Err(format!("表格编码无效（非 UTF-8）: {err}"));
        }
        check_unclosed_quote_bytes(body, delimiter)?;
        let record_crlf = detect_record_crlf(body, delimiter);
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .has_headers(false)
            .flexible(true)
            .quoting(true)
            .from_reader(body);
        let mut rows = Vec::new();
        let mut max_cols = 0usize;
        for result in reader.records() {
            let record = result.map_err(|err| {
                let loc = err
                    .position()
                    .map(|p| format!("第 {} 行（字节 {}）", p.line(), p.byte()))
                    .unwrap_or_else(|| "未知位置".to_owned());
                format!("表格解析失败 · {loc}: {err}")
            })?;
            max_cols = max_cols.max(record.len());
            rows.push(record.iter().map(str::to_owned).collect());
        }
        let has_header = true;
        let first_data = if has_header && rows.len() > 1 { 1 } else { 0 };
        Ok(Self {
            delimiter,
            record_crlf,
            rows,
            max_cols,
            has_header,
            cursor: (first_data, 0),
            anchor: None,
            scroll_row: 0,
            scroll_col: 0,
            frozen_cols: 0,
            col_widths: Vec::new(),
            cell_edit: None,
            search_query: String::new(),
            viewport_rows: 16,
            viewport_cols: 4,
            last_rect: Rect::default(),
            last_gutter_w: 0,
            last_cols: Vec::new(),
        })
    }

    pub fn serialize(&self) -> Result<String, String> {
        let bytes = self.serialize_with_terminator(csv::Terminator::Any(b'\n'), false, false)?;
        String::from_utf8(bytes).map_err(|e| format!("表格编码失败: {e}"))
    }

    /// Serialize to disk bytes using the original record separator (`CRLF` or `LF`)
    /// while leaving quoted in-field newlines untouched.
    pub fn serialize_bytes(
        &self,
        has_bom: bool,
        trailing_newline: bool,
    ) -> Result<Vec<u8>, String> {
        let term = if self.record_crlf {
            csv::Terminator::CRLF
        } else {
            csv::Terminator::Any(b'\n')
        };
        self.serialize_with_terminator(term, has_bom, trailing_newline)
    }

    fn serialize_with_terminator(
        &self,
        term: csv::Terminator,
        has_bom: bool,
        trailing_newline: bool,
    ) -> Result<Vec<u8>, String> {
        let mut writer = csv::WriterBuilder::new()
            .delimiter(self.delimiter)
            .has_headers(false)
            .flexible(true)
            .terminator(term)
            .from_writer(Vec::new());
        for row in &self.rows {
            writer
                .write_record(row)
                .map_err(|e| format!("表格序列化失败: {e}"))?;
        }
        let mut bytes = writer
            .into_inner()
            .map_err(|e| format!("表格输出失败: {e}"))?;
        if !trailing_newline {
            if matches!(term, csv::Terminator::CRLF) && bytes.ends_with(b"\r\n") {
                bytes.truncate(bytes.len() - 2);
            } else if bytes.last() == Some(&b'\n') {
                bytes.pop();
            }
        }
        if has_bom {
            let mut out = Vec::with_capacity(3 + bytes.len());
            out.extend_from_slice(b"\xef\xbb\xbf");
            out.extend_from_slice(&bytes);
            return Ok(out);
        }
        Ok(bytes)
    }

    pub fn data_start(&self) -> usize {
        if self.has_header && !self.rows.is_empty() {
            1
        } else {
            0
        }
    }

    pub fn data_len(&self) -> usize {
        self.rows.len().saturating_sub(self.data_start())
    }

    pub fn value_at(&self, raw_row: usize, col: usize) -> &str {
        self.rows
            .get(raw_row)
            .and_then(|r| r.get(col))
            .map_or("", String::as_str)
    }

    pub fn selection_rect(&self) -> ((usize, usize), (usize, usize)) {
        let (r0, c0) = self.anchor.unwrap_or(self.cursor);
        let (r1, c1) = self.cursor;
        ((r0.min(r1), c0.min(c1)), (r0.max(r1), c0.max(c1)))
    }

    pub fn coord_label(&self) -> String {
        if self.anchor.is_some() {
            let ((r0, c0), (r1, c1)) = self.selection_rect();
            format!("{}{}:{}{}", col_label(c0), r0 + 1, col_label(c1), r1 + 1)
        } else {
            format!("{}{}", col_label(self.cursor.1), self.cursor.0 + 1)
        }
    }

    pub fn toggle_header(&mut self) {
        self.has_header = !self.has_header;
        let min_row = self.data_start();
        if self.cursor.0 < min_row && !self.rows.is_empty() {
            self.cursor.0 = min_row.min(self.rows.len() - 1);
        }
        self.anchor = None;
        self.scroll_row = 0;
        self.ensure_cursor_visible();
    }

    pub fn toggle_freeze(&mut self) {
        let target = self.cursor.1 + 1;
        if self.frozen_cols == target {
            self.frozen_cols = 0;
        } else {
            self.frozen_cols = target.min(self.max_cols);
        }
        if self.scroll_col < self.frozen_cols {
            self.scroll_col = self.frozen_cols;
        }
        self.ensure_cursor_visible();
    }

    pub fn adjust_col_width(&mut self, col: usize, delta: isize) {
        if col >= self.max_cols {
            return;
        }
        if self.col_widths.len() < self.max_cols {
            self.col_widths.resize(self.max_cols, 0);
        }
        let current = if self.col_widths[col] > 0 {
            self.col_widths[col]
        } else {
            self.auto_col_width(col)
        };
        let next = if delta == 0 {
            0
        } else {
            (current as isize + delta).clamp(6, 48) as usize
        };
        self.col_widths[col] = next;
    }

    fn auto_col_width(&self, col: usize) -> usize {
        let header_w = if self.has_header && !self.rows.is_empty() {
            col_label(col).len() + 1 + single_line_preview(self.value_at(0, col)).width()
        } else {
            col_label(col).len()
        };
        let start = self.data_start();
        let sample_end =
            (start + self.scroll_row + self.viewport_rows.max(16)).min(self.rows.len());
        let mut best = header_w.max(8);
        for row in start + self.scroll_row..sample_end {
            let w = single_line_preview(self.value_at(row, col)).width();
            best = best.max(w);
        }
        best.clamp(6, 32)
    }

    pub fn effective_col_width(&self, col: usize) -> usize {
        match self.col_widths.get(col).copied().unwrap_or(0) {
            0 => self.auto_col_width(col),
            w => w,
        }
    }

    /// Serialize the currently selected rectangle as RFC-compliant TSV via the `csv` crate.
    pub fn copy_selection_tsv(&self) -> Result<String, String> {
        let ((r0, c0), (r1, c1)) = self.selection_rect();
        let mut writer = csv::WriterBuilder::new()
            .delimiter(b'\t')
            .has_headers(false)
            .flexible(true)
            .terminator(csv::Terminator::Any(b'\n'))
            .from_writer(Vec::new());
        for r in r0..=r1.min(self.rows.len().saturating_sub(1)) {
            let fields: Vec<&str> = (c0..=c1).map(|c| self.value_at(r, c)).collect();
            writer
                .write_record(fields)
                .map_err(|e| format!("复制 TSV 失败: {e}"))?;
        }
        let mut bytes = writer
            .into_inner()
            .map_err(|e| format!("复制输出失败: {e}"))?;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        String::from_utf8(bytes).map_err(|e| format!("复制编码失败: {e}"))
    }

    /// Paste a TSV rectangle starting at `self.cursor` atomically using the `csv` crate.
    /// Rejects out-of-range pastes without making any partial edits, and preserves empty
    /// lines (e.g. single-column Excel paste `甲\n\n乙`) while honoring quoted newlines.
    pub fn paste_tsv(&mut self, raw: &str) -> Result<String, String> {
        if raw.is_empty() || self.rows.is_empty() {
            return Err("粘贴内容为空或表格为空".into());
        }
        check_unclosed_quote_bytes(raw.as_bytes(), b'\t')?;
        let mut parsed: Vec<Vec<String>> = Vec::new();
        let mut paste_cols = 0usize;
        for rec_bytes in split_tsv_records(raw.as_bytes()) {
            let row = if rec_bytes.is_empty() {
                vec![String::new()]
            } else {
                let mut reader = csv::ReaderBuilder::new()
                    .delimiter(b'\t')
                    .has_headers(false)
                    .flexible(true)
                    .quoting(true)
                    .from_reader(rec_bytes);
                let Some(rec) = reader.records().next() else {
                    parsed.push(vec![String::new()]);
                    paste_cols = paste_cols.max(1);
                    continue;
                };
                let rec = rec.map_err(|e| format!("TSV 粘贴解析失败: {e}"))?;
                rec.iter().map(str::to_owned).collect()
            };
            paste_cols = paste_cols.max(row.len());
            parsed.push(row);
        }
        if parsed.is_empty() {
            return Err("粘贴内容为空".into());
        }
        let (start_r, start_c) = self.selection_rect().0;
        let target_rows = start_r + parsed.len();
        let target_cols = start_c + paste_cols;
        if target_rows > self.rows.len() || target_cols > self.max_cols {
            return Err(format!(
                "粘贴范围超出表格（目标 {}×{}，可用 {}×{}），未做部分提交",
                parsed.len(),
                paste_cols,
                self.rows.len().saturating_sub(start_r),
                self.max_cols.saturating_sub(start_c),
            ));
        }
        // Apply atomically only after full bounds validation passes.
        for (dr, row_vals) in parsed.into_iter().enumerate() {
            let r = start_r + dr;
            for (dc, val) in row_vals.into_iter().enumerate() {
                let c = start_c + dc;
                if c >= self.rows[r].len() {
                    if val.is_empty() {
                        continue;
                    }
                    self.rows[r].resize(c + 1, String::new());
                }
                self.rows[r][c] = val;
            }
        }
        self.serialize()
    }

    pub fn apply_action(&mut self, action: TableAction) -> Result<Option<String>, String> {
        let (r, c) = self.cursor;
        let min_row = self.data_start();
        match action {
            TableAction::ToggleHeader => {
                self.toggle_header();
                return Ok(None);
            }
            TableAction::ToggleFreeze => {
                self.toggle_freeze();
                return Ok(None);
            }
            TableAction::WidenCol => {
                self.adjust_col_width(c, 4);
                return Ok(None);
            }
            TableAction::NarrowCol => {
                self.adjust_col_width(c, -4);
                return Ok(None);
            }
            TableAction::AutoWidthCol => {
                self.adjust_col_width(c, 0);
                return Ok(None);
            }
            TableAction::InsertRowBelow => {
                let at = if self.rows.is_empty() { 0 } else { r + 1 };
                let width = self.max_cols.max(1);
                self.rows.insert(at, vec![String::new(); width]);
                self.max_cols = self.max_cols.max(width);
                self.cursor.0 = at;
            }
            TableAction::DuplicateRow => {
                let Some(src) = self.rows.get(r).cloned() else {
                    return Ok(None);
                };
                self.rows.insert(r + 1, src);
                self.cursor.0 = r + 1;
            }
            TableAction::DeleteRow => {
                if self.rows.is_empty() || r < min_row {
                    return Err("不能删除表头行（先按 H 切为数据）".into());
                }
                self.rows.remove(r);
                self.recompute_max_cols();
                if !self.rows.is_empty() {
                    self.cursor.0 = r.min(self.rows.len() - 1);
                }
            }
            TableAction::MoveRowUp => {
                if r <= min_row || r >= self.rows.len() {
                    return Ok(None);
                }
                self.rows.swap(r, r - 1);
                self.cursor.0 = r - 1;
            }
            TableAction::MoveRowDown => {
                if r + 1 >= self.rows.len() || r < min_row {
                    return Ok(None);
                }
                self.rows.swap(r, r + 1);
                self.cursor.0 = r + 1;
            }
            TableAction::InsertColRight => {
                let at = if self.max_cols == 0 { 0 } else { c + 1 };
                for row in &mut self.rows {
                    if row.len() < at {
                        row.resize(at, String::new());
                    }
                    row.insert(at, String::new());
                }
                self.max_cols += 1;
                if !self.col_widths.is_empty() {
                    self.col_widths.insert(at.min(self.col_widths.len()), 0);
                }
                self.cursor.1 = at;
            }
            TableAction::DuplicateCol => {
                if c >= self.max_cols {
                    return Ok(None);
                }
                let at = c + 1;
                for row in &mut self.rows {
                    let val = row.get(c).cloned().unwrap_or_default();
                    if row.len() < at {
                        row.resize(at, String::new());
                    }
                    row.insert(at, val);
                }
                self.max_cols += 1;
                if !self.col_widths.is_empty() {
                    let w = self.col_widths.get(c).copied().unwrap_or(0);
                    self.col_widths.insert(at.min(self.col_widths.len()), w);
                }
                self.cursor.1 = at;
            }
            TableAction::DeleteCol => {
                if self.max_cols == 0 {
                    return Ok(None);
                }
                for row in &mut self.rows {
                    if c < row.len() {
                        row.remove(c);
                    }
                }
                if c < self.col_widths.len() {
                    self.col_widths.remove(c);
                }
                self.frozen_cols = self.frozen_cols.min(self.max_cols.saturating_sub(1));
                self.recompute_max_cols();
                self.cursor.1 = c.min(self.max_cols.saturating_sub(1));
            }
            TableAction::MoveColLeft => {
                if c == 0 || c >= self.max_cols {
                    return Ok(None);
                }
                for row in &mut self.rows {
                    if row.len() <= c {
                        row.resize(c + 1, String::new());
                    }
                    row.swap(c, c - 1);
                }
                if c < self.col_widths.len() {
                    self.col_widths.swap(c, c - 1);
                }
                self.cursor.1 = c - 1;
            }
            TableAction::MoveColRight => {
                if c + 1 >= self.max_cols {
                    return Ok(None);
                }
                for row in &mut self.rows {
                    if row.len() <= c + 1 {
                        row.resize(c + 2, String::new());
                    }
                    row.swap(c, c + 1);
                }
                if c + 1 < self.col_widths.len() {
                    self.col_widths.swap(c, c + 1);
                }
                self.cursor.1 = c + 1;
            }
        }
        self.anchor = None;
        self.ensure_cursor_visible();
        self.serialize().map(Some)
    }

    /// Replace all cell occurrences of `find` with `with` using proper CSV field values.
    pub fn replace_all_cells(
        &mut self,
        find: &str,
        with: &str,
    ) -> Result<Option<(usize, String)>, String> {
        if find.is_empty() {
            return Ok(None);
        }
        let mut count = 0usize;
        for row in &mut self.rows {
            for cell in row {
                let hits = cell.matches(find).count();
                if hits > 0 {
                    *cell = cell.replace(find, with);
                    count += hits;
                }
            }
        }
        if count == 0 {
            return Ok(None);
        }
        Ok(Some((count, self.serialize()?)))
    }

    /// Jump cursor to the next/previous cell containing `query` (case-insensitive).
    pub fn step_search(&mut self, query: &str, forward: bool) -> bool {
        if query.is_empty() || self.rows.is_empty() {
            return false;
        }
        self.search_query = query.to_owned();
        let needle = query.to_lowercase();
        let mut hits = Vec::new();
        for (r, row) in self.rows.iter().enumerate() {
            if r < self.data_start() {
                continue;
            }
            for (c, val) in row.iter().enumerate() {
                if val.to_lowercase().contains(&needle) {
                    hits.push((r, c));
                }
            }
        }
        if hits.is_empty() {
            return false;
        }
        let next = if forward {
            hits.iter()
                .copied()
                .find(|&pos| pos > self.cursor)
                .unwrap_or(hits[0])
        } else {
            hits.iter()
                .copied()
                .rfind(|&pos| pos < self.cursor)
                .unwrap_or(*hits.last().unwrap())
        };
        self.cursor = next;
        self.anchor = None;
        self.ensure_cursor_visible();
        true
    }

    fn recompute_max_cols(&mut self) {
        self.max_cols = self.rows.iter().map(Vec::len).max().unwrap_or(0);
    }

    pub fn start_edit(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        let val = self.value_at(self.cursor.0, self.cursor.1).to_owned();
        self.cell_edit = Some(val);
    }

    pub fn cancel_edit(&mut self) {
        self.cell_edit = None;
    }

    /// Commit any active cell edit. Returns `Ok(Some(serialized))` only when the
    /// field value actually changed (padding short rows only when writing beyond row end).
    pub fn commit_edit(&mut self) -> Result<Option<String>, String> {
        let Some(next) = self.cell_edit.take() else {
            return Ok(None);
        };
        let (r, c) = self.cursor;
        if r >= self.rows.len() {
            return Ok(None);
        }
        let existing = self.rows[r].get(c).map(String::as_str);
        if existing == Some(next.as_str()) {
            return Ok(None);
        }
        if c >= self.rows[r].len() {
            if next.is_empty() {
                return Ok(None);
            }
            self.rows[r].resize(c + 1, String::new());
            self.max_cols = self.max_cols.max(c + 1);
        }
        self.rows[r][c] = next;
        self.serialize().map(Some)
    }

    pub fn ensure_cursor_visible(&mut self) {
        let start = self.data_start();
        if self.rows.is_empty() {
            self.cursor = (0, 0);
            self.scroll_row = 0;
            self.scroll_col = 0;
            return;
        }
        let max_row = self.rows.len() - 1;
        let min_row = start.min(max_row);
        self.cursor.0 = self.cursor.0.clamp(min_row, max_row);
        let max_col = self.max_cols.saturating_sub(1);
        self.cursor.1 = self.cursor.1.min(max_col);

        let vis_row = self.cursor.0.saturating_sub(start);
        let vr = self.viewport_rows.max(1);
        if vis_row < self.scroll_row {
            self.scroll_row = vis_row;
        } else if vis_row >= self.scroll_row + vr {
            self.scroll_row = vis_row + 1 - vr;
        }
        let max_scroll_row = self.data_len().saturating_sub(vr);
        self.scroll_row = self.scroll_row.min(max_scroll_row);

        let frozen = self.frozen_cols.min(self.max_cols);
        if self.scroll_col < frozen {
            self.scroll_col = frozen;
        }
        if self.cursor.1 >= frozen {
            let vc = self.viewport_cols.max(1);
            if self.cursor.1 < self.scroll_col {
                self.scroll_col = self.cursor.1;
            } else if self.cursor.1 >= self.scroll_col + vc {
                self.scroll_col = self.cursor.1 + 1 - vc;
            }
        }
    }

    /// Hit-test a mouse coordinate against the last rendered grid layout.
    pub fn hit_test(&self, col: u16, row: u16) -> Option<(Option<usize>, Option<usize>)> {
        let r = self.last_rect;
        if !r.contains(ratatui::layout::Position::new(col, row)) || row == r.y {
            return None;
        }
        let hit_col = self
            .last_cols
            .iter()
            .find(|&&(_, x0, x1)| col >= x0 && col < x1)
            .map(|&(c, _, _)| c);
        if row == r.y + 1 {
            // Column header click selects whole column.
            return Some((None, hit_col));
        }
        let data_idx = self.data_start() + self.scroll_row + usize::from(row - (r.y + 2));
        if data_idx >= self.rows.len() {
            return None;
        }
        if col < r.x + self.last_gutter_w {
            // Row gutter click selects whole row.
            return Some((Some(data_idx), None));
        }
        Some((Some(data_idx), hit_col))
    }

    pub fn mouse_down(&mut self, col: u16, row: u16) {
        if self.cell_edit.is_some() {
            return;
        }
        let Some((r_opt, c_opt)) = self.hit_test(col, row) else {
            return;
        };
        match (r_opt, c_opt) {
            (Some(ri), Some(ci)) => {
                self.cursor = (ri, ci);
                self.anchor = None;
            }
            (None, Some(ci)) => {
                let start = self.data_start();
                let end = self.rows.len().saturating_sub(1);
                self.anchor = Some((start, ci));
                self.cursor = (end, ci);
            }
            (Some(ri), None) => {
                self.anchor = Some((ri, 0));
                self.cursor = (ri, self.max_cols.saturating_sub(1));
            }
            (None, None) => {}
        }
    }

    pub fn mouse_drag(&mut self, col: u16, row: u16) {
        if self.cell_edit.is_some() {
            return;
        }
        if let Some((Some(ri), Some(ci))) = self.hit_test(col, row) {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
            self.cursor = (ri, ci);
        }
    }

    /// Handle a key in Table mode.
    /// Returns `Ok(Some(serialized))` when a cell edit committed a change.
    pub fn key(&mut self, key: KeyEvent) -> Result<Option<String>, String> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        if self.cell_edit.is_some() {
            match key.code {
                KeyCode::Esc => {
                    self.cancel_edit();
                    return Ok(None);
                }
                KeyCode::Enter if key.modifiers.is_empty() => {
                    return self.commit_edit();
                }
                KeyCode::Enter if shift || alt => {
                    if let Some(buf) = &mut self.cell_edit {
                        buf.push('\n');
                    }
                    return Ok(None);
                }
                KeyCode::Backspace => {
                    if let Some(buf) = &mut self.cell_edit {
                        buf.pop();
                    }
                    return Ok(None);
                }
                KeyCode::Char(ch) if !ctrl && !alt => {
                    if let Some(buf) = &mut self.cell_edit {
                        buf.push(ch);
                    }
                    return Ok(None);
                }
                _ => return Ok(None),
            }
        }
        let page = self.viewport_rows.saturating_sub(1).max(1);
        let start = self.data_start();
        let max_row = self.rows.len().saturating_sub(1);
        let max_col = self.max_cols.saturating_sub(1);
        let extend = |this: &mut Self| {
            if shift {
                if this.anchor.is_none() {
                    this.anchor = Some(this.cursor);
                }
            } else {
                this.anchor = None;
            }
        };
        match key.code {
            KeyCode::Up | KeyCode::Char('k') if !ctrl => {
                extend(self);
                self.cursor.0 = self.cursor.0.saturating_sub(1).max(start.min(max_row));
            }
            KeyCode::Down | KeyCode::Char('j') if !ctrl => {
                extend(self);
                self.cursor.0 = (self.cursor.0 + 1).min(max_row);
            }
            KeyCode::Left | KeyCode::Char('h') if !ctrl => {
                extend(self);
                self.cursor.1 = self.cursor.1.saturating_sub(1);
            }
            KeyCode::Right | KeyCode::Char('l') if !ctrl => {
                extend(self);
                self.cursor.1 = (self.cursor.1 + 1).min(max_col);
            }
            KeyCode::Tab if !ctrl => {
                self.anchor = None;
                self.cursor.1 = (self.cursor.1 + 1).min(max_col);
            }
            KeyCode::BackTab if !ctrl => {
                self.anchor = None;
                self.cursor.1 = self.cursor.1.saturating_sub(1);
            }
            KeyCode::PageUp => {
                extend(self);
                self.cursor.0 = self.cursor.0.saturating_sub(page).max(start.min(max_row));
            }
            KeyCode::PageDown => {
                extend(self);
                self.cursor.0 = self.cursor.0.saturating_add(page).min(max_row);
            }
            KeyCode::Home | KeyCode::Char('g') if !ctrl => {
                self.anchor = None;
                self.cursor.0 = start.min(max_row);
                self.cursor.1 = 0;
            }
            KeyCode::End | KeyCode::Char('G') if !ctrl => {
                self.anchor = None;
                self.cursor.0 = max_row;
            }
            KeyCode::Char('H') => {
                self.toggle_header();
            }
            KeyCode::Char('F') => {
                self.toggle_freeze();
            }
            KeyCode::Char(']') => {
                self.adjust_col_width(self.cursor.1, 4);
            }
            KeyCode::Char('[') => {
                self.adjust_col_width(self.cursor.1, -4);
            }
            KeyCode::Char('0') => {
                self.adjust_col_width(self.cursor.1, 0);
            }
            KeyCode::Enter | KeyCode::Char('e' | 'i') if !ctrl && !alt => {
                self.start_edit();
                return Ok(None);
            }
            _ => {}
        }
        self.ensure_cursor_visible();
        Ok(None)
    }
}

fn split_tsv_records(bytes: &[u8]) -> Vec<&[u8]> {
    let mut records = Vec::new();
    let mut in_quote = false;
    let mut at_field_start = true;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quote {
            if b == b'"' {
                if bytes.get(i + 1) == Some(&b'"') {
                    i += 2;
                    continue;
                }
                in_quote = false;
            }
        } else if b == b'"' && at_field_start {
            in_quote = true;
            at_field_start = false;
        } else if b == b'\t' {
            at_field_start = true;
        } else if b == b'\n' {
            let end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            records.push(&bytes[start..end]);
            start = i + 1;
            at_field_start = true;
        } else if b == b'\r' {
            // Standalone CR outside quotes (old Mac paste) acts as record separator when not CRLF.
            if bytes.get(i + 1) != Some(&b'\n') {
                records.push(&bytes[start..i]);
                start = i + 1;
                at_field_start = true;
            }
        } else {
            at_field_start = false;
        }
        i += 1;
    }
    if start < bytes.len() {
        records.push(&bytes[start..]);
    }
    records
}

fn detect_record_crlf(bytes: &[u8], delimiter: u8) -> bool {
    let mut in_quote = false;
    let mut at_field_start = true;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quote {
            if b == b'"' {
                if bytes.get(i + 1) == Some(&b'"') {
                    i += 2;
                    continue;
                }
                in_quote = false;
            }
        } else if b == b'"' && at_field_start {
            in_quote = true;
            at_field_start = false;
        } else if b == delimiter {
            at_field_start = true;
        } else if b == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            return true;
        } else if b == b'\n' {
            return false;
        } else {
            at_field_start = false;
        }
        i += 1;
    }
    false
}

fn check_unclosed_quote_bytes(bytes: &[u8], delimiter: u8) -> Result<(), String> {
    let mut in_quote = false;
    let mut at_field_start = true;
    let mut line = 1usize;
    let mut quote_line = 1usize;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quote {
            if b == b'"' {
                if bytes.get(i + 1) == Some(&b'"') {
                    i += 2;
                    continue;
                }
                in_quote = false;
            } else if b == b'\n' {
                line += 1;
            }
        } else if b == b'"' && at_field_start {
            in_quote = true;
            quote_line = line;
            at_field_start = false;
        } else if b == delimiter {
            at_field_start = true;
        } else if b == b'\n' {
            line += 1;
            at_field_start = true;
        } else {
            at_field_start = false;
        }
        i += 1;
    }
    if in_quote {
        return Err(format!("表格解析失败 · 第 {quote_line} 行: 未闭合引号"));
    }
    Ok(())
}

fn single_line_preview(raw: &str) -> String {
    raw.replace("\r\n", "↵").replace(['\n', '\r'], "↵")
}

fn fit_cell(text: &str, width: usize) -> String {
    let flat = single_line_preview(text);
    let mut out = String::new();
    let mut used = 0usize;
    let chars: Vec<char> = flat.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        let w = ch.width().unwrap_or(0);
        if used + w > width {
            break;
        }
        if used + w == width && i + 1 < chars.len() && width >= 1 {
            out.push('…');
            used += 1;
            break;
        }
        out.push(ch);
        used += w;
    }
    if used < width {
        out.push_str(&" ".repeat(width - used));
    }
    out
}

fn fit_scroll_cols(table: &TableData, start_col: usize, avail: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for c in start_col..table.max_cols.max(1) {
        let sep = usize::from(!out.is_empty());
        let w = table.effective_col_width(c);
        if !out.is_empty() && used + sep + w > avail {
            break;
        }
        let clamped = if out.is_empty() {
            w.min(avail.max(2))
        } else {
            w
        };
        used += sep + clamped;
        out.push((c, clamped));
        if used >= avail {
            break;
        }
    }
    out
}

/// Render only the visible slice of `table` into `body`.
pub fn draw(table: &mut TableData, body: Rect, buffer: &mut Buffer) {
    if body.height == 0 || body.width == 0 {
        return;
    }
    let delim_name = if table.delimiter == b'\t' {
        "TSV"
    } else {
        "CSV"
    };
    let freeze_tag = if table.frozen_cols > 0 {
        format!(" · 冻结 {} 列", table.frozen_cols)
    } else {
        String::new()
    };
    let coord = table.coord_label();
    let bar_text = if let Some(buf) = &table.cell_edit {
        format!(
            "{coord}* [{delim_name} 编辑] │ {}▏",
            single_line_preview(buf)
        )
    } else {
        let raw = table.value_at(table.cursor.0, table.cursor.1);
        format!(
            "{coord} [{delim_name}{freeze_tag}] │ {}",
            single_line_preview(raw)
        )
    };
    let bar_line = Line::styled(fit_cell(&bar_text, usize::from(body.width)), theme::bold());
    bar_line.render(Rect::new(body.x, body.y, body.width, 1), buffer);
    if body.height == 1 {
        table.last_rect = Rect::default();
        table.last_cols.clear();
        return;
    }

    if table.rows.is_empty() {
        table.last_rect = Rect::default();
        table.last_cols.clear();
        Paragraph::new(Line::styled("（空表格）", theme::muted())).render(
            Rect::new(body.x, body.y + 1, body.width, body.height - 1),
            buffer,
        );
        return;
    }

    let data_rows_area = usize::from(body.height.saturating_sub(2));
    table.viewport_rows = data_rows_area.max(1);
    let gutter_w = table.rows.len().max(1).to_string().len().max(2) + 2;
    let avail = usize::from(body.width).saturating_sub(gutter_w);
    let total_cols = table.max_cols.max(1);
    let frozen = table.frozen_cols.min(total_cols);

    // Clamp cursor and vertical scroll before laying out variable-width columns.
    let start = table.data_start();
    let max_row = table.rows.len() - 1;
    let min_row = start.min(max_row);
    table.cursor.0 = table.cursor.0.clamp(min_row, max_row);
    table.cursor.1 = table.cursor.1.min(total_cols - 1);
    let vis_row = table.cursor.0.saturating_sub(start);
    let vr = table.viewport_rows;
    if vis_row < table.scroll_row {
        table.scroll_row = vis_row;
    } else if vis_row >= table.scroll_row + vr {
        table.scroll_row = vis_row + 1 - vr;
    }
    table.scroll_row = table.scroll_row.min(table.data_len().saturating_sub(vr));

    // Lay out frozen leading columns first, reserving space for `┃` when scrollable columns remain.
    let mut frozen_cols_list = Vec::new();
    let mut frozen_used = 0usize;
    let reserve_sep = usize::from(frozen < total_cols);
    let frozen_budget = avail.saturating_sub(reserve_sep + usize::from(frozen < total_cols) * 4);
    for c in 0..frozen {
        let sep = usize::from(!frozen_cols_list.is_empty());
        let w = table.effective_col_width(c);
        if !frozen_cols_list.is_empty() && frozen_used + sep + w > frozen_budget {
            break;
        }
        let clamped = if frozen_cols_list.is_empty() {
            w.min(frozen_budget.max(4)).min(avail.max(2))
        } else {
            w
        };
        frozen_used += sep + clamped;
        frozen_cols_list.push((c, clamped));
        if frozen_used >= frozen_budget {
            break;
        }
    }

    let scroll_avail = avail
        .saturating_sub(frozen_used)
        .saturating_sub(usize::from(
            !frozen_cols_list.is_empty() && frozen < total_cols,
        ));
    if table.scroll_col < frozen {
        table.scroll_col = frozen;
    }
    let mut scroll_cols = if frozen < total_cols && scroll_avail > 0 {
        if table.cursor.1 >= frozen && table.cursor.1 < table.scroll_col {
            table.scroll_col = table.cursor.1;
        }
        let mut cols = fit_scroll_cols(table, table.scroll_col, scroll_avail);
        if table.cursor.1 >= frozen {
            while cols
                .last()
                .is_some_and(|&(last_c, _)| last_c < table.cursor.1)
                && table.scroll_col < table.cursor.1
            {
                table.scroll_col += 1;
                cols = fit_scroll_cols(table, table.scroll_col, scroll_avail);
            }
        }
        cols
    } else {
        Vec::new()
    };
    if scroll_cols.is_empty() && frozen < total_cols && frozen_cols_list.is_empty() {
        scroll_cols.push((table.scroll_col.min(total_cols - 1), avail.max(2)));
    }
    table.viewport_cols = scroll_cols.len().max(1);

    // Record exact rendered column spans for mouse hit-testing.
    let mut col_spans = Vec::with_capacity(frozen_cols_list.len() + scroll_cols.len());
    let mut cur_x = body.x.saturating_add(gutter_w as u16);
    for (i, &(c, w)) in frozen_cols_list.iter().enumerate() {
        if i > 0 {
            cur_x = cur_x.saturating_add(1);
        }
        let end_x = cur_x.saturating_add(w as u16);
        col_spans.push((c, cur_x, end_x));
        cur_x = end_x;
    }
    let draw_freeze_sep = !frozen_cols_list.is_empty() && !scroll_cols.is_empty();
    if draw_freeze_sep {
        cur_x = cur_x.saturating_add(1);
    }
    for (i, &(c, w)) in scroll_cols.iter().enumerate() {
        if i > 0 {
            cur_x = cur_x.saturating_add(1);
        }
        let end_x = cur_x.saturating_add(w as u16);
        col_spans.push((c, cur_x, end_x));
        cur_x = end_x;
    }
    table.last_rect = body;
    table.last_gutter_w = gutter_w as u16;
    table.last_cols = col_spans;

    // Column header row (`A:id │ B:name ┃ C:score │ ...`).
    let mut head_spans = vec![Span::styled(
        format!("{:>width$}", "", width = gutter_w),
        theme::muted(),
    )];
    let push_head_col = |spans: &mut Vec<Span<'static>>, c: usize, w: usize| {
        let letter = col_label(c);
        let label = if table.has_header && !table.rows.is_empty() {
            let h = table.value_at(0, c);
            if h.is_empty() {
                letter
            } else {
                format!("{letter}:{h}")
            }
        } else {
            letter
        };
        let style = if c == table.cursor.1 {
            theme::accent().add_modifier(Modifier::BOLD)
        } else {
            theme::bold()
        };
        spans.push(Span::styled(fit_cell(&label, w), style));
    };
    for (i, &(c, w)) in frozen_cols_list.iter().enumerate() {
        if i > 0 {
            head_spans.push(Span::styled("│", theme::divider()));
        }
        push_head_col(&mut head_spans, c, w);
    }
    if draw_freeze_sep {
        head_spans.push(Span::styled("┃", theme::accent()));
    }
    for (i, &(c, w)) in scroll_cols.iter().enumerate() {
        if i > 0 {
            head_spans.push(Span::styled("│", theme::divider()));
        }
        push_head_col(&mut head_spans, c, w);
    }
    Line::from(head_spans).render(Rect::new(body.x, body.y + 1, body.width, 1), buffer);

    // Data rows (viewport-only slice — never scans the full 100k table).
    let row_begin = start + table.scroll_row;
    let row_end = (row_begin + data_rows_area).min(table.rows.len());
    let ((sel_r0, sel_c0), (sel_r1, sel_c1)) = table.selection_rect();
    let has_sel = table.anchor.is_some();
    let needle = table.search_query.to_lowercase();
    for (idx, raw_row) in (row_begin..row_end).enumerate() {
        let y = body.y + 2 + idx as u16;
        let is_cur_row = raw_row == table.cursor.0;
        let in_sel_row = has_sel && raw_row >= sel_r0 && raw_row <= sel_r1;
        let num_style = if is_cur_row || in_sel_row {
            theme::accent().add_modifier(Modifier::BOLD)
        } else {
            theme::muted()
        };
        let mut spans = vec![Span::styled(
            format!("{:>digits$}  ", raw_row + 1, digits = gutter_w - 2),
            num_style,
        )];
        let push_data_cell = |spans: &mut Vec<Span<'static>>, c: usize, w: usize| {
            let text = table.value_at(raw_row, c);
            let is_cur = is_cur_row && c == table.cursor.1;
            let in_sel = in_sel_row && c >= sel_c0 && c <= sel_c1;
            let is_hit = !needle.is_empty() && text.to_lowercase().contains(&needle);
            let cell_style = if is_cur {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else if in_sel {
                Style::default().add_modifier(Modifier::REVERSED)
            } else if is_hit {
                theme::accent().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            spans.push(Span::styled(fit_cell(text, w), cell_style));
        };
        for (i, &(c, w)) in frozen_cols_list.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled("│", theme::divider()));
            }
            push_data_cell(&mut spans, c, w);
        }
        if draw_freeze_sep {
            spans.push(Span::styled("┃", theme::accent()));
        }
        for (i, &(c, w)) in scroll_cols.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled("│", theme::divider()));
            }
            push_data_cell(&mut spans, c, w);
        }
        Line::from(spans).render(Rect::new(body.x, y, body.width, 1), buffer);
    }
}
