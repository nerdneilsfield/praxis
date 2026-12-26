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
use std::cmp::Ordering;
use std::collections::HashSet;
use unicode_width::UnicodeWidthChar;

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
    Filter,
    ClearFilter,
    SortAsc,
    SortDesc,
    ClearSort,
    ApplySort,
    ColumnStats,
    ExportSubset,
    ChartLine,
    ChartBar,
    ChartScatter,
    ChartHistogram,
    HandoffSelection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartKind {
    Line,
    Bar,
    Scatter,
    Histogram,
}

impl TableAction {
    pub const ALL: &'static [(Self, &'static str, &'static str)] = &[
        (Self::InsertRowBelow, "insert_row", "在当前行下方插入空行"),
        (Self::DeleteRow, "delete_row", "删除当前行/选区"),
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
        (Self::Filter, "filter", "筛选行 (f)"),
        (Self::ClearFilter, "clear_filter", "清除筛选"),
        (Self::SortAsc, "sort_asc", "按当前列升序排序 (o)"),
        (Self::SortDesc, "sort_desc", "按当前列降序排序 (o)"),
        (Self::ClearSort, "clear_sort", "清除排序恢复原顺序"),
        (Self::ApplySort, "apply_sort", "显式应用排序写回缓冲"),
        (Self::ColumnStats, "stats", "当前列/选区统计 (t)"),
        (
            Self::ExportSubset,
            "export_subset",
            "导出筛选/选区到新文件 (E)",
        ),
        (Self::ChartLine, "chart_line", "选区绘制折线图 (P)"),
        (Self::ChartBar, "chart_bar", "选区绘制柱状图"),
        (Self::ChartScatter, "chart_scatter", "选区绘制散点图"),
        (Self::ChartHistogram, "chart_hist", "当前列/选区绘制直方图"),
        (
            Self::HandoffSelection,
            "handoff",
            "将选区交给输入/BTW/新 Agent (@)",
        ),
    ];

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, key, _)| *key == id)
            .map(|(act, _, _)| *act)
    }
}

#[derive(Debug, Clone)]
pub(super) struct CellEdit {
    pub row: usize,
    pub col: usize,
    pub prev_len: usize,
    pub prev: Option<String>,
    pub next: String,
}

type AutoWidthCache = ((usize, u64, usize), Vec<Option<usize>>);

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
    /// Active view filter (`""` = unfiltered; `col=val` / `col:val` or plain substring).
    pub filter_query: String,
    /// Active temporary view sort `(col_idx, ascending)`.
    pub sort_spec: Option<(usize, bool)>,
    /// Ordered raw row indices when `has_view_transform()` is true (empty = identity).
    pub view_rows: Vec<usize>,
    /// Reverse index mapping raw row index -> visible slot when `has_view_transform()` is true.
    raw_to_vis: Vec<Option<usize>>,
    /// Monotonic view revision bumped whenever `view_rows`, header, or cell contents change.
    view_rev: u64,
    /// Per-column auto width cache keyed by `(scroll_row, view_rev, sample_rows)`.
    auto_col_width_cache: Option<AutoWidthCache>,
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
        let has_blank = check_unclosed_quote_bytes(body, delimiter)?;
        let record_crlf = detect_record_crlf(body, delimiter);
        let (rows, max_cols) = if has_blank {
            parse_records_preserving_blanks(body, delimiter)
        } else {
            let mut rows = Vec::new();
            let mut max_cols = 0usize;
            let mut reader = csv::ReaderBuilder::new()
                .delimiter(delimiter)
                .has_headers(false)
                .flexible(true)
                .quoting(true)
                .from_reader(body);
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
            (rows, max_cols)
        };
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
            filter_query: String::new(),
            sort_spec: None,
            view_rows: Vec::new(),
            raw_to_vis: Vec::new(),
            view_rev: 0,
            auto_col_width_cache: None,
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

    pub fn has_view_transform(&self) -> bool {
        !self.filter_query.trim().is_empty() || self.sort_spec.is_some()
    }

    pub fn visible_len(&self) -> usize {
        if self.has_view_transform() {
            self.view_rows.len()
        } else {
            self.data_len()
        }
    }

    pub fn raw_row_at_vis(&self, vis: usize) -> Option<usize> {
        if self.has_view_transform() {
            self.view_rows.get(vis).copied()
        } else {
            let raw = self.data_start() + vis;
            (raw < self.rows.len()).then_some(raw)
        }
    }

    pub fn vis_pos_of_raw(&self, raw: usize) -> Option<usize> {
        if self.has_view_transform() {
            self.raw_to_vis.get(raw).copied().flatten()
        } else {
            let start = self.data_start();
            (raw >= start && raw < self.rows.len()).then(|| raw - start)
        }
    }

    pub fn visible_raw_rows(&self) -> Vec<usize> {
        if self.has_view_transform() {
            self.view_rows.clone()
        } else {
            (self.data_start()..self.rows.len()).collect()
        }
    }

    fn resolve_filter_col(&self, spec: &str) -> Option<usize> {
        let needle = spec.trim().to_lowercase();
        if needle.is_empty() {
            return None;
        }
        for c in 0..self.max_cols {
            if col_label(c).to_lowercase() == needle {
                return Some(c);
            }
            if self.has_header
                && !self.rows.is_empty()
                && self.value_at(0, c).trim().to_lowercase() == needle
            {
                return Some(c);
            }
        }
        None
    }

    /// Recompute the visible-slot -> raw-row identity mapping without mutating `self.rows`.
    pub fn recompute_view(&mut self) {
        self.view_rev = self.view_rev.wrapping_add(1);
        self.auto_col_width_cache = None;
        if !self.has_view_transform() {
            self.view_rows.clear();
            self.raw_to_vis.clear();
            return;
        }
        let query = self.filter_query.trim();
        let col_filter = query.split_once(['=', ':']).and_then(|(k, v)| {
            self.resolve_filter_col(k)
                .map(|c| (c, v.trim().to_lowercase()))
        });
        let plain_needle =
            (!query.is_empty() && col_filter.is_none()).then(|| query.to_lowercase());
        let start = self.data_start();
        let mut out = Vec::new();
        for r in start..self.rows.len() {
            let matched = if let Some((col, ref val)) = col_filter {
                val.is_empty() || self.value_at(r, col).to_lowercase().contains(val)
            } else if let Some(ref needle) = plain_needle {
                self.rows[r]
                    .iter()
                    .any(|cell| cell.to_lowercase().contains(needle))
            } else {
                true
            };
            if matched {
                out.push(r);
            }
        }
        if let Some((sort_col, asc)) = self.sort_spec {
            let rows = &self.rows;
            let mut keyed: Vec<(usize, Option<SortKey<'_>>)> = out
                .into_iter()
                .map(|r| {
                    let s = rows
                        .get(r)
                        .and_then(|row| row.get(sort_col))
                        .map_or("", String::as_str)
                        .trim();
                    let key = (!s.is_empty()).then(|| parse_sort_key(s));
                    (r, key)
                })
                .collect();
            keyed.sort_by(|(_, ka), (_, kb)| match (ka, kb) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => {
                    let ord = cmp_sort_keys(*a, *b);
                    if asc { ord } else { ord.reverse() }
                }
            });
            out = keyed.into_iter().map(|(r, _)| r).collect();
        }
        let mut raw_to_vis = vec![None; self.rows.len()];
        for (vis, &raw) in out.iter().enumerate() {
            if let Some(slot) = raw_to_vis.get_mut(raw) {
                *slot = Some(vis);
            }
        }
        self.view_rows = out;
        self.raw_to_vis = raw_to_vis;
    }

    pub fn set_filter(&mut self, query: String) {
        self.filter_query = query;
        self.anchor = None;
        self.scroll_row = 0;
        self.recompute_view();
        if let Some(first) = self.raw_row_at_vis(0)
            && self.vis_pos_of_raw(self.cursor.0).is_none()
        {
            self.cursor.0 = first;
        }
        self.ensure_cursor_visible();
    }

    pub fn set_sort(&mut self, spec: Option<(usize, bool)>) {
        self.sort_spec = spec;
        self.anchor = None;
        self.scroll_row = 0;
        self.recompute_view();
        self.ensure_cursor_visible();
    }

    pub fn cycle_sort(&mut self) -> Option<(usize, bool)> {
        let c = self.cursor.1;
        let next = match self.sort_spec {
            Some((col, true)) if col == c => Some((c, false)),
            Some((col, false)) if col == c => None,
            _ => Some((c, true)),
        };
        self.set_sort(next);
        next
    }

    /// Explicitly materialize the active sort order by permuting ONLY the visible slots.
    /// Hidden (filtered-out) rows remain untouched at their original file indices.
    pub fn apply_sort(&mut self) -> Result<Option<String>, String> {
        if self.sort_spec.is_none() {
            return Ok(None);
        }
        let visible = self.visible_raw_rows();
        if visible.len() <= 1 {
            self.sort_spec = None;
            self.recompute_view();
            return Ok(None);
        }
        let mut slots = visible.clone();
        slots.sort_unstable();
        let moved: Vec<Vec<String>> = visible.iter().map(|&r| self.rows[r].clone()).collect();
        let prev_cursor = self.cursor.0;
        for (slot, row) in slots.iter().zip(moved) {
            self.rows[*slot] = row;
        }
        if let Some(pos) = visible.iter().position(|&r| r == prev_cursor) {
            self.cursor.0 = slots[pos];
        }
        self.anchor = None;
        self.sort_spec = None;
        self.recompute_view();
        self.ensure_cursor_visible();
        self.serialize().map(Some)
    }

    pub fn selection_col_range(&self) -> (usize, usize) {
        let c0 = self.anchor.map_or(self.cursor.1, |a| a.1);
        let c1 = self.cursor.1;
        (c0.min(c1), c0.max(c1))
    }

    /// Selected visible slot range `(v0, v1)` inclusive, if at least one selected row is visible.
    pub fn selection_vis_range(&self) -> Option<(usize, usize)> {
        let vc = self.vis_pos_of_raw(self.cursor.0)?;
        let va = self
            .anchor
            .and_then(|(r, _)| self.vis_pos_of_raw(r))
            .unwrap_or(vc);
        Some((va.min(vc), va.max(vc)))
    }

    /// Selected raw row IDs in current visible order (never includes hidden rows).
    pub fn selected_raw_rows(&self) -> Vec<usize> {
        if let Some((v0, v1)) = self.selection_vis_range() {
            return (v0..=v1).filter_map(|v| self.raw_row_at_vis(v)).collect();
        }
        Vec::new()
    }

    /// Compute on-demand statistics over visible records (selection rectangle if set,
    /// otherwise the focused column). Empty and non-numeric cells are never coerced to 0.
    pub fn stats_summary(&self) -> String {
        let (c0, c1) = if self.anchor.is_some() {
            self.selection_col_range()
        } else {
            (self.cursor.1, self.cursor.1)
        };
        let target_rows = if self.anchor.is_some() {
            self.selected_raw_rows()
        } else {
            self.visible_raw_rows()
        };
        let label = if self.anchor.is_some() {
            format!("选区 {}", self.coord_label())
        } else if self.has_header && !self.rows.is_empty() && !self.value_at(0, c0).is_empty() {
            format!("{} ({})", col_label(c0), self.value_at(0, c0))
        } else {
            format!("{} 列", col_label(c0))
        };
        let mut total = 0usize;
        let mut empty = 0usize;
        let mut non_numeric = 0usize;
        let mut numeric = 0usize;
        let mut duplicates = 0usize;
        let mut seen = HashSet::new();
        let mut sum = 0.0f64;
        let mut min_v = f64::INFINITY;
        let mut max_v = f64::NEG_INFINITY;
        for r in target_rows {
            for c in c0..=c1 {
                total += 1;
                let raw = self.value_at(r, c);
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    empty += 1;
                    continue;
                }
                if !seen.insert(raw) {
                    duplicates += 1;
                }
                if let Ok(v) = trimmed.parse::<f64>()
                    && v.is_finite()
                {
                    numeric += 1;
                    sum += v;
                    if v < min_v {
                        min_v = v;
                    }
                    if v > max_v {
                        max_v = v;
                    }
                } else {
                    non_numeric += 1;
                }
            }
        }
        if numeric > 0 {
            let mean = sum / numeric as f64;
            format!(
                "{label} · 总 {total} · 有效 {numeric} · 空 {empty} · 非数值 {non_numeric} · 重复 {duplicates} · 合计 {} · 均值 {} · 最小 {} · 最大 {}",
                format_stat(sum),
                format_stat(mean),
                format_stat(min_v),
                format_stat(max_v),
            )
        } else {
            format!(
                "{label} · 总 {total} · 有效 0 · 空 {empty} · 非数值 {non_numeric} · 重复 {duplicates}"
            )
        }
    }

    /// Build a Vega-Lite JSON spec from the visible selection (or visible table),
    /// skipping empty and non-numeric cells so missing values are never coerced to 0.
    /// Returns `(vega_lite_json, plotted_points, skipped_rows)`.
    pub fn build_chart_spec(&self, kind: ChartKind) -> Result<(String, usize, usize), String> {
        let col_name = |c: usize| -> String {
            if self.has_header && !self.rows.is_empty() {
                let h = self.value_at(0, c).trim();
                if !h.is_empty() {
                    return h.to_owned();
                }
            }
            col_label(c)
        };
        let rows = if self.anchor.is_some() {
            self.selected_raw_rows()
        } else {
            self.visible_raw_rows()
        };
        if rows.is_empty() {
            return Err("当前没有可见数据行可绘图".into());
        }
        let (sel_c0, sel_c1) = self.selection_col_range();
        let (x_col, y_col) = match kind {
            ChartKind::Histogram => (
                self.cursor.1,
                if self.anchor.is_some() && sel_c1 > sel_c0 {
                    sel_c1
                } else {
                    self.cursor.1
                },
            ),
            _ if self.anchor.is_some() && sel_c1 > sel_c0 => (sel_c0, sel_c1),
            _ if self.max_cols >= 2 => {
                if self.cursor.1 > 0 {
                    (0, self.cursor.1)
                } else {
                    (0, 1)
                }
            }
            _ => return Err("折线/柱状/散点图至少需要 2 列（请选两列或改用直方图）".into()),
        };
        let x_name = col_name(x_col);
        let mut y_name = col_name(y_col);
        if kind != ChartKind::Histogram && y_name == x_name {
            y_name = format!("{y_name}_y");
        }
        let mut skipped = 0usize;
        let total_points;
        let mut values = Vec::new();
        let mut numeric_x_all = true;
        match kind {
            ChartKind::Histogram => {
                let mut nums = Vec::new();
                for r in rows {
                    let raw = self.value_at(r, y_col).trim();
                    if let Ok(v) = raw.parse::<f64>()
                        && let Some(num) = serde_json::Number::from_f64(v)
                    {
                        nums.push(num);
                    } else {
                        skipped += 1;
                    }
                }
                total_points = nums.len();
                for idx in stride_indices(nums.len(), MAX_CHART_POINTS) {
                    let mut obj = serde_json::Map::new();
                    obj.insert(y_name.clone(), serde_json::Value::Number(nums[idx].clone()));
                    values.push(serde_json::Value::Object(obj));
                }
            }
            ChartKind::Line | ChartKind::Scatter => {
                let mut pairs: Vec<(&str, Option<serde_json::Number>, serde_json::Number, f64)> =
                    Vec::new();
                for r in rows {
                    let rx = self.value_at(r, x_col).trim();
                    let ry = self.value_at(r, y_col).trim();
                    let Ok(yv) = ry.parse::<f64>() else {
                        skipped += 1;
                        continue;
                    };
                    let Some(yn) = serde_json::Number::from_f64(yv) else {
                        skipped += 1;
                        continue;
                    };
                    if let Ok(xv) = rx.parse::<f64>()
                        && let Some(xn) = serde_json::Number::from_f64(xv)
                    {
                        pairs.push((rx, Some(xn), yn, yv));
                    } else if kind == ChartKind::Scatter || rx.is_empty() {
                        skipped += 1;
                    } else {
                        numeric_x_all = false;
                        pairs.push((rx, None, yn, yv));
                    }
                }
                total_points = pairs.len();
                let keep = downsample_indices(&pairs, MAX_CHART_POINTS, |p| p.3);
                values.reserve(keep.len());
                for idx in keep {
                    let (raw_x, num_x, yv, _) = &pairs[idx];
                    // Only emit JSON numbers when EVERY kept row is numeric; otherwise
                    // keep verbatim raw strings so `001` and `1` never merge under nominal X.
                    let xv = if numeric_x_all {
                        match num_x {
                            Some(n) => serde_json::Value::Number(n.clone()),
                            None => serde_json::Value::String((*raw_x).to_owned()),
                        }
                    } else {
                        serde_json::Value::String((*raw_x).to_owned())
                    };
                    let mut obj = serde_json::Map::new();
                    obj.insert(x_name.clone(), xv);
                    obj.insert(y_name.clone(), serde_json::Value::Number(yv.clone()));
                    values.push(serde_json::Value::Object(obj));
                }
            }
            ChartKind::Bar => {
                let mut bars: Vec<(&str, serde_json::Number, f64)> = Vec::new();
                for r in rows {
                    let rx = self.value_at(r, x_col).trim();
                    let ry = self.value_at(r, y_col).trim();
                    if rx.is_empty() {
                        skipped += 1;
                        continue;
                    }
                    let Ok(yv) = ry.parse::<f64>() else {
                        skipped += 1;
                        continue;
                    };
                    let Some(yn) = serde_json::Number::from_f64(yv) else {
                        skipped += 1;
                        continue;
                    };
                    bars.push((rx, yn, yv));
                }
                total_points = bars.len();
                let keep = downsample_indices(&bars, MAX_CHART_POINTS, |b| b.2);
                values.reserve(keep.len());
                for idx in keep {
                    let (rx, yn, _) = &bars[idx];
                    let mut obj = serde_json::Map::new();
                    obj.insert(x_name.clone(), serde_json::Value::String((*rx).to_owned()));
                    obj.insert(y_name.clone(), serde_json::Value::Number(yn.clone()));
                    values.push(serde_json::Value::Object(obj));
                }
            }
        }
        if total_points == 0 {
            return Err("选区没有可绘制的有效数值（空值与非数值已跳过）".into());
        }
        let (title, spec) = match kind {
            ChartKind::Histogram => (
                format!("{y_name} 分布"),
                serde_json::json!({
                    "title": format!("{y_name} 分布"),
                    "data": { "values": values },
                    "mark": "bar",
                    "encoding": {
                        "x": { "field": y_name, "bin": true, "type": "quantitative" },
                        "y": { "aggregate": "count", "type": "quantitative" }
                    }
                }),
            ),
            ChartKind::Line => {
                let x_type = if numeric_x_all {
                    "quantitative"
                } else {
                    "nominal"
                };
                (
                    format!("{x_name} / {y_name}"),
                    serde_json::json!({
                        "title": format!("{x_name} / {y_name}"),
                        "data": { "values": values },
                        "mark": "line",
                        "encoding": {
                            "x": { "field": x_name, "type": x_type },
                            "y": { "field": y_name, "type": "quantitative" }
                        }
                    }),
                )
            }
            ChartKind::Scatter => (
                format!("{x_name} vs {y_name}"),
                serde_json::json!({
                    "title": format!("{x_name} vs {y_name}"),
                    "data": { "values": values },
                    "mark": "point",
                    "encoding": {
                        "x": { "field": x_name, "type": "quantitative" },
                        "y": { "field": y_name, "type": "quantitative" }
                    }
                }),
            ),
            ChartKind::Bar => (
                format!("{x_name} / {y_name}"),
                serde_json::json!({
                    "title": format!("{x_name} / {y_name}"),
                    "data": { "values": values },
                    "mark": "bar",
                    "encoding": {
                        "x": { "field": x_name, "type": "nominal" },
                        "y": { "field": y_name, "type": "quantitative" }
                    }
                }),
            ),
        };
        let json =
            serde_json::to_string(&spec).map_err(|e| format!("生成图表规格失败 ({title}): {e}"))?;
        Ok((json, total_points, skipped))
    }

    /// Export visible selection (when `anchor` is set) or full filtered/sorted view as CSV/TSV bytes.
    pub fn export_subset_bytes(&self, delimiter: u8) -> Result<Vec<u8>, String> {
        let mut writer = csv::WriterBuilder::new()
            .delimiter(delimiter)
            .has_headers(false)
            .flexible(true)
            .terminator(csv::Terminator::Any(b'\n'))
            .from_writer(Vec::new());
        if self.anchor.is_some() {
            let (c0, c1) = self.selection_col_range();
            let raw_rows = self.selected_raw_rows();
            if self.has_header && !self.rows.is_empty() {
                let hdr: Vec<&str> = (c0..=c1).map(|c| self.value_at(0, c)).collect();
                writer
                    .write_record(hdr)
                    .map_err(|e| format!("导出表头失败: {e}"))?;
            }
            for r in raw_rows {
                let fields: Vec<&str> = (c0..=c1).map(|c| self.value_at(r, c)).collect();
                writer
                    .write_record(fields)
                    .map_err(|e| format!("导出选区失败: {e}"))?;
            }
        } else {
            if self.has_header && !self.rows.is_empty() {
                writer
                    .write_record(&self.rows[0])
                    .map_err(|e| format!("导出表头失败: {e}"))?;
            }
            for r in self.visible_raw_rows() {
                writer
                    .write_record(&self.rows[r])
                    .map_err(|e| format!("导出筛选行失败: {e}"))?;
            }
        }
        writer
            .into_inner()
            .map_err(|e| format!("导出输出失败: {e}"))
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
        self.recompute_view();
        let min_row = self.data_start();
        if self.cursor.0 < min_row && !self.rows.is_empty() {
            self.cursor.0 = self
                .raw_row_at_vis(0)
                .unwrap_or_else(|| min_row.min(self.rows.len() - 1));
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

    fn col_width_cache_key(&self) -> (usize, u64, usize) {
        (self.scroll_row, self.view_rev, self.viewport_rows.max(16))
    }

    fn ensure_col_width_cache(&mut self) {
        let key = self.col_width_cache_key();
        if self
            .auto_col_width_cache
            .as_ref()
            .is_none_or(|(k, _)| *k != key)
        {
            self.auto_col_width_cache = Some((key, vec![None; self.max_cols]));
        }
    }

    fn cached_effective_col_width(&mut self, col: usize) -> usize {
        if let Some(w) = self.col_widths.get(col).copied().filter(|&w| w > 0) {
            return w;
        }
        self.ensure_col_width_cache();
        if let Some((_, widths)) = &self.auto_col_width_cache
            && let Some(Some(w)) = widths.get(col)
        {
            return *w;
        }
        let w = self.compute_auto_col_width(col);
        if let Some((_, widths)) = &mut self.auto_col_width_cache {
            if col >= widths.len() {
                widths.resize(col + 1, None);
            }
            widths[col] = Some(w);
        }
        w
    }

    fn compute_auto_col_width(&self, col: usize) -> usize {
        let header_w = if self.has_header && !self.rows.is_empty() {
            col_label(col).len() + 1 + preview_width(self.value_at(0, col))
        } else {
            col_label(col).len()
        };
        let vis_len = self.visible_len();
        let vis_start = self.scroll_row;
        let vis_end = (vis_start + self.viewport_rows.max(16)).min(vis_len);
        let mut best = header_w.max(8);
        for vis in vis_start..vis_end {
            if let Some(raw) = self.raw_row_at_vis(vis) {
                best = best.max(preview_width(self.value_at(raw, col)));
            }
        }
        best.clamp(6, 32)
    }

    fn auto_col_width(&self, col: usize) -> usize {
        let key = self.col_width_cache_key();
        if let Some((k, widths)) = &self.auto_col_width_cache
            && *k == key
            && let Some(Some(w)) = widths.get(col)
        {
            return *w;
        }
        self.compute_auto_col_width(col)
    }

    #[cfg(test)]
    pub fn effective_col_width(&self, col: usize) -> usize {
        match self.col_widths.get(col).copied().unwrap_or(0) {
            0 => self.auto_col_width(col),
            w => w,
        }
    }

    /// Serialize the currently selected rectangle in visible row order as RFC-compliant TSV.
    pub fn copy_selection_tsv(&self) -> Result<String, String> {
        let (c0, c1) = self.selection_col_range();
        let rows = self.selected_raw_rows();
        if rows.is_empty() {
            return Err("当前无可见行可复制".into());
        }
        let mut writer = csv::WriterBuilder::new()
            .delimiter(b'\t')
            .has_headers(false)
            .flexible(true)
            .terminator(csv::Terminator::Any(b'\n'))
            .from_writer(Vec::new());
        for r in rows {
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
        let (parsed, paste_cols) = parse_records_preserving_blanks(raw.as_bytes(), b'\t');
        if parsed.is_empty() {
            return Err("粘贴内容为空".into());
        }
        let Some((vis_start, _)) = self.selection_vis_range() else {
            return Err("当前无可见行可粘贴".into());
        };
        let (start_c, _) = self.selection_col_range();
        let vis_len = self.visible_len();
        let target_rows_end = vis_start + parsed.len();
        let target_cols = start_c + paste_cols;
        if target_rows_end > vis_len || target_cols > self.max_cols {
            return Err(format!(
                "粘贴范围超出可见表格（目标 {}×{}，可用 {}×{}），未做部分提交",
                parsed.len(),
                paste_cols,
                vis_len.saturating_sub(vis_start),
                self.max_cols.saturating_sub(start_c),
            ));
        }
        // Freeze target original record IDs BEFORE mutating any cell so sort-key edits
        // never shift subsequent rows and hidden rows are never touched.
        let target_raw_rows: Vec<usize> = (vis_start..target_rows_end)
            .filter_map(|v| self.raw_row_at_vis(v))
            .collect();
        for (dr, row_vals) in parsed.into_iter().enumerate() {
            let r = target_raw_rows[dr];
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
        self.recompute_view();
        self.ensure_cursor_visible();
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
            TableAction::ClearFilter => {
                self.set_filter(String::new());
                return Ok(None);
            }
            TableAction::SortAsc => {
                self.set_sort(Some((c, true)));
                return Ok(None);
            }
            TableAction::SortDesc => {
                self.set_sort(Some((c, false)));
                return Ok(None);
            }
            TableAction::ClearSort => {
                self.set_sort(None);
                return Ok(None);
            }
            TableAction::ApplySort => {
                return self.apply_sort();
            }
            TableAction::Filter
            | TableAction::ColumnStats
            | TableAction::ExportSubset
            | TableAction::ChartLine
            | TableAction::ChartBar
            | TableAction::ChartScatter
            | TableAction::ChartHistogram
            | TableAction::HandoffSelection => {
                return Ok(None);
            }
            TableAction::InsertRowBelow => {
                if !self.filter_query.trim().is_empty() && self.visible_len() == 0 {
                    return Err("筛选结果为空，请先清除筛选再插入行".into());
                }
                let at = if self.rows.is_empty() {
                    0
                } else if self.visible_len() == 0 {
                    self.rows.len()
                } else {
                    r + 1
                };
                let width = self.max_cols.max(1);
                self.rows.insert(at, vec![String::new(); width]);
                self.max_cols = self.max_cols.max(width);
                self.cursor.0 = at;
                self.recompute_view();
            }
            TableAction::DuplicateRow => {
                if self.visible_len() == 0 || self.vis_pos_of_raw(r).is_none() {
                    return Err("当前无可见行可复制".into());
                }
                let Some(src) = self.rows.get(r).cloned() else {
                    return Ok(None);
                };
                self.rows.insert(r + 1, src);
                self.cursor.0 = r + 1;
                self.recompute_view();
            }
            TableAction::DeleteRow => {
                let mut targets = self.selected_raw_rows();
                if targets.is_empty() {
                    return Err("当前无可见行可删除".into());
                }
                if targets.iter().any(|&ri| ri < min_row) {
                    return Err("不能删除表头行（先按 H 切为数据）".into());
                }
                targets.sort_unstable();
                targets.dedup();
                for ri in targets.into_iter().rev() {
                    if ri < self.rows.len() {
                        self.rows.remove(ri);
                    }
                }
                self.recompute_max_cols();
                self.recompute_view();
                if let Some(first) = self.raw_row_at_vis(0) {
                    self.cursor.0 = self.raw_row_at_vis(self.scroll_row).unwrap_or(first);
                } else if !self.rows.is_empty() {
                    self.cursor.0 = r.min(self.rows.len() - 1);
                }
            }
            TableAction::MoveRowUp => {
                if self.sort_spec.is_some() {
                    return Err("排序中不能直接移动行，请先应用或清除排序".into());
                }
                let Some(vis) = self.vis_pos_of_raw(r) else {
                    return Ok(None);
                };
                if vis == 0 {
                    return Ok(None);
                }
                let Some(prev_r) = self.raw_row_at_vis(vis - 1) else {
                    return Ok(None);
                };
                self.rows.swap(r, prev_r);
                self.cursor.0 = prev_r;
                self.recompute_view();
            }
            TableAction::MoveRowDown => {
                if self.sort_spec.is_some() {
                    return Err("排序中不能直接移动行，请先应用或清除排序".into());
                }
                let Some(vis) = self.vis_pos_of_raw(r) else {
                    return Ok(None);
                };
                let Some(next_r) = self.raw_row_at_vis(vis + 1) else {
                    return Ok(None);
                };
                self.rows.swap(r, next_r);
                self.cursor.0 = next_r;
                self.recompute_view();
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
                if let Some((sc, asc)) = self.sort_spec
                    && sc >= at
                {
                    self.sort_spec = Some((sc + 1, asc));
                }
                if !self.col_widths.is_empty() {
                    self.col_widths.insert(at.min(self.col_widths.len()), 0);
                }
                self.recompute_view();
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
                if let Some((sc, asc)) = self.sort_spec
                    && sc >= at
                {
                    self.sort_spec = Some((sc + 1, asc));
                }
                if !self.col_widths.is_empty() {
                    let w = self.col_widths.get(c).copied().unwrap_or(0);
                    self.col_widths.insert(at.min(self.col_widths.len()), w);
                }
                self.recompute_view();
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
                self.sort_spec = match self.sort_spec {
                    Some((sc, _)) if sc == c => None,
                    Some((sc, asc)) if sc > c => Some((sc - 1, asc)),
                    other => other,
                };
                self.frozen_cols = self.frozen_cols.min(self.max_cols.saturating_sub(1));
                self.recompute_max_cols();
                self.recompute_view();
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
                self.sort_spec = match self.sort_spec {
                    Some((sc, asc)) if sc == c => Some((c - 1, asc)),
                    Some((sc, asc)) if sc == c - 1 => Some((c, asc)),
                    other => other,
                };
                self.recompute_view();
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
                self.sort_spec = match self.sort_spec {
                    Some((sc, asc)) if sc == c => Some((c + 1, asc)),
                    Some((sc, asc)) if sc == c + 1 => Some((c, asc)),
                    other => other,
                };
                self.recompute_view();
                self.cursor.1 = c + 1;
            }
        }
        self.anchor = None;
        self.ensure_cursor_visible();
        self.serialize().map(Some)
    }

    /// Replace all cell occurrences of `find` with `with` using frozen target record IDs.
    /// When a filter is active, only visible rows are modified so hidden rows stay untouched.
    pub fn replace_all_cells(
        &mut self,
        find: &str,
        with: &str,
    ) -> Result<Option<(usize, String)>, String> {
        if find.is_empty() {
            return Ok(None);
        }
        let target_rows: Vec<usize> = if !self.filter_query.trim().is_empty() {
            self.visible_raw_rows()
        } else {
            (0..self.rows.len()).collect()
        };
        let mut count = 0usize;
        for r in target_rows {
            if let Some(row) = self.rows.get_mut(r) {
                for cell in row {
                    let hits = cell.matches(find).count();
                    if hits > 0 {
                        *cell = cell.replace(find, with);
                        count += hits;
                    }
                }
            }
        }
        if count == 0 {
            return Ok(None);
        }
        self.recompute_view();
        self.ensure_cursor_visible();
        Ok(Some((count, self.serialize()?)))
    }

    /// Jump cursor to the next/previous visible cell containing `query` (case-insensitive).
    pub fn step_search(&mut self, query: &str, forward: bool) -> bool {
        if query.is_empty() || self.rows.is_empty() {
            return false;
        }
        self.search_query = query.to_owned();
        let needle = query.to_lowercase();
        let mut hits = Vec::new();
        for (vis, r) in self.visible_raw_rows().into_iter().enumerate() {
            for (c, val) in self.rows[r].iter().enumerate() {
                if val.to_lowercase().contains(&needle) {
                    hits.push((vis, c, r));
                }
            }
        }
        if hits.is_empty() {
            return false;
        }
        let cur_pos = (
            self.vis_pos_of_raw(self.cursor.0).unwrap_or(0),
            self.cursor.1,
        );
        let next = if forward {
            hits.iter()
                .copied()
                .find(|&(v, c, _)| (v, c) > cur_pos)
                .unwrap_or(hits[0])
        } else {
            hits.iter()
                .copied()
                .rfind(|&(v, c, _)| (v, c) < cur_pos)
                .unwrap_or(*hits.last().unwrap())
        };
        self.cursor = (next.2, next.1);
        self.anchor = None;
        self.ensure_cursor_visible();
        true
    }

    fn recompute_max_cols(&mut self) {
        self.max_cols = self.rows.iter().map(Vec::len).max().unwrap_or(0);
    }

    pub fn start_edit(&mut self) {
        if self.rows.is_empty()
            || self.visible_len() == 0
            || self.vis_pos_of_raw(self.cursor.0).is_none()
        {
            return;
        }
        let val = self.value_at(self.cursor.0, self.cursor.1).to_owned();
        self.cell_edit = Some(val);
    }

    pub fn cancel_edit(&mut self) {
        self.cell_edit = None;
    }

    /// Commit any active cell edit without serializing the whole table.
    /// Returns `Some(CellEdit)` only when the field value actually changed.
    pub(super) fn commit_edit_cell(&mut self) -> Option<CellEdit> {
        let next = self.cell_edit.take()?;
        let (r, c) = self.cursor;
        if r >= self.rows.len() || self.vis_pos_of_raw(r).is_none() {
            return None;
        }
        let existing = self.rows[r].get(c).cloned();
        if existing.as_deref() == Some(next.as_str()) {
            return None;
        }
        let prev_len = self.rows[r].len();
        if c >= prev_len {
            if next.is_empty() {
                return None;
            }
            self.rows[r].resize(c + 1, String::new());
            self.max_cols = self.max_cols.max(c + 1);
        }
        self.rows[r][c] = next.clone();
        self.view_rev = self.view_rev.wrapping_add(1);
        self.auto_col_width_cache = None;
        if self.has_view_transform() {
            self.recompute_view();
        }
        Some(CellEdit {
            row: r,
            col: c,
            prev_len,
            prev: existing,
            next,
        })
    }

    pub(super) fn apply_cell_edit(&mut self, edit: &CellEdit, undo: bool) {
        if let Some(row) = self.rows.get_mut(edit.row) {
            if undo {
                if edit.col < row.len() {
                    if let Some(prev) = &edit.prev {
                        row[edit.col] = prev.clone();
                    } else {
                        row.truncate(edit.prev_len);
                    }
                }
            } else {
                if edit.col >= row.len() {
                    row.resize(edit.col + 1, String::new());
                }
                row[edit.col] = edit.next.clone();
            }
        }
        if undo {
            if edit.prev.is_none() && edit.col + 1 == self.max_cols {
                self.recompute_max_cols();
            }
        } else {
            self.max_cols = self.max_cols.max(edit.col + 1);
        }
        self.view_rev = self.view_rev.wrapping_add(1);
        self.auto_col_width_cache = None;
        if self.has_view_transform() {
            self.recompute_view();
        }
    }

    /// Commit any active cell edit. Returns `Ok(Some(serialized))` only when the
    /// field value actually changed (padding short rows only when writing beyond row end).
    pub fn commit_edit(&mut self) -> Result<Option<String>, String> {
        if self.commit_edit_cell().is_none() {
            return Ok(None);
        }
        self.serialize().map(Some)
    }

    pub fn ensure_cursor_visible(&mut self) {
        if self.rows.is_empty() {
            self.cursor = (0, 0);
            self.scroll_row = 0;
            self.scroll_col = 0;
            return;
        }
        let max_col = self.max_cols.saturating_sub(1);
        self.cursor.1 = self.cursor.1.min(max_col);

        let vis_len = self.visible_len();
        let vr = self.viewport_rows.max(1);
        if vis_len == 0 {
            self.scroll_row = 0;
            self.cursor.0 = self.data_start().min(self.rows.len() - 1);
        } else {
            let vis_row = match self.vis_pos_of_raw(self.cursor.0) {
                Some(v) => v,
                None => {
                    self.cursor.0 = self.raw_row_at_vis(0).unwrap_or(0);
                    0
                }
            };
            if vis_row < self.scroll_row {
                self.scroll_row = vis_row;
            } else if vis_row >= self.scroll_row + vr {
                self.scroll_row = vis_row + 1 - vr;
            }
            let max_scroll_row = vis_len.saturating_sub(vr);
            self.scroll_row = self.scroll_row.min(max_scroll_row);
        }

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
        let vis_idx = self.scroll_row + usize::from(row - (r.y + 2));
        let raw_idx = self.raw_row_at_vis(vis_idx)?;
        if col < r.x + self.last_gutter_w {
            // Row gutter click selects whole row.
            return Some((Some(raw_idx), None));
        }
        Some((Some(raw_idx), hit_col))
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
                let vis_len = self.visible_len();
                if let (Some(first), Some(last)) = (
                    self.raw_row_at_vis(0),
                    self.raw_row_at_vis(vis_len.saturating_sub(1)),
                ) {
                    self.anchor = Some((first, ci));
                    self.cursor = (last, ci);
                }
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
        let vis_len = self.visible_len();
        let cur_vis = self.vis_pos_of_raw(self.cursor.0).unwrap_or(0);
        let max_vis = vis_len.saturating_sub(1);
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
                if let Some(raw) = self.raw_row_at_vis(cur_vis.saturating_sub(1)) {
                    self.cursor.0 = raw;
                }
            }
            KeyCode::Down | KeyCode::Char('j') if !ctrl => {
                extend(self);
                if let Some(raw) = self.raw_row_at_vis((cur_vis + 1).min(max_vis)) {
                    self.cursor.0 = raw;
                }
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
                if let Some(raw) = self.raw_row_at_vis(cur_vis.saturating_sub(page)) {
                    self.cursor.0 = raw;
                }
            }
            KeyCode::PageDown => {
                extend(self);
                if let Some(raw) = self.raw_row_at_vis(cur_vis.saturating_add(page).min(max_vis)) {
                    self.cursor.0 = raw;
                }
            }
            KeyCode::Home | KeyCode::Char('g') if !ctrl => {
                self.anchor = None;
                if let Some(raw) = self.raw_row_at_vis(0) {
                    self.cursor.0 = raw;
                }
                self.cursor.1 = 0;
            }
            KeyCode::End | KeyCode::Char('G') if !ctrl => {
                self.anchor = None;
                if let Some(raw) = self.raw_row_at_vis(max_vis) {
                    self.cursor.0 = raw;
                }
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
                if self.visible_len() == 0 || self.vis_pos_of_raw(self.cursor.0).is_none() {
                    return Err("当前无可见行可编辑".into());
                }
                self.start_edit();
                return Ok(None);
            }
            _ => {}
        }
        self.ensure_cursor_visible();
        Ok(None)
    }
}

const MAX_CHART_POINTS: usize = 2_000;

fn stride_indices(len: usize, max_points: usize) -> Vec<usize> {
    if len <= max_points || max_points <= 1 {
        return (0..len).collect();
    }
    (0..max_points)
        .map(|i| i * (len - 1) / (max_points - 1))
        .collect()
}

fn downsample_indices<T>(items: &[T], max_points: usize, y_of: impl Fn(&T) -> f64) -> Vec<usize> {
    let n = items.len();
    if n <= max_points {
        return (0..n).collect();
    }
    // Keep min and max Y per bucket in original order so peaks and troughs stay visible.
    let buckets = (max_points / 2).max(1);
    let mut out = Vec::with_capacity(buckets * 2);
    for b in 0..buckets {
        let start = b * n / buckets;
        let end = ((b + 1) * n / buckets).max(start + 1).min(n);
        let mut min_i = start;
        let mut max_i = start;
        let mut min_y = y_of(&items[start]);
        let mut max_y = min_y;
        for (i, item) in items.iter().enumerate().take(end).skip(start + 1) {
            let y = y_of(item);
            if y < min_y {
                min_y = y;
                min_i = i;
            }
            if y > max_y {
                max_y = y;
                max_i = i;
            }
        }
        if min_i <= max_i {
            out.push(min_i);
            if max_i != min_i {
                out.push(max_i);
            }
        } else {
            out.push(max_i);
            out.push(min_i);
        }
    }
    out
}

#[derive(Clone, Copy)]
enum SortKey<'a> {
    Num(f64, Option<i128>),
    Text(&'a str),
}

fn parse_sort_key(s: &str) -> SortKey<'_> {
    if let Ok(i) = s.parse::<i128>() {
        SortKey::Num(if i == 0 { 0.0 } else { i as f64 }, Some(i))
    } else if let Ok(f) = s.parse::<f64>()
        && f.is_finite()
    {
        SortKey::Num(if f == 0.0 { 0.0 } else { f }, None)
    } else {
        SortKey::Text(s)
    }
}

fn cmp_sort_keys(a: SortKey<'_>, b: SortKey<'_>) -> Ordering {
    match (a, b) {
        (SortKey::Num(fa, ia), SortKey::Num(fb, ib)) => fa.total_cmp(&fb).then_with(|| ia.cmp(&ib)),
        (SortKey::Num(..), SortKey::Text(_)) => Ordering::Less,
        (SortKey::Text(_), SortKey::Num(..)) => Ordering::Greater,
        (SortKey::Text(ta), SortKey::Text(tb)) => ta.cmp(tb),
    }
}

fn format_stat(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{v:.0}")
    } else {
        let s = format!("{v:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

fn parse_records_preserving_blanks(bytes: &[u8], delimiter: u8) -> (Vec<Vec<String>>, usize) {
    let mut rows = Vec::new();
    let mut max_cols = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let mut row = Vec::new();
        loop {
            let field = if bytes.get(i) == Some(&b'"') {
                i += 1;
                let mut buf = Vec::new();
                while i < bytes.len() {
                    let b = bytes[i];
                    if b == b'"' {
                        if bytes.get(i + 1) == Some(&b'"') {
                            buf.push(b'"');
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        buf.push(b);
                        i += 1;
                    }
                }
                while i < bytes.len()
                    && bytes[i] != delimiter
                    && bytes[i] != b'\n'
                    && bytes[i] != b'\r'
                {
                    buf.push(bytes[i]);
                    i += 1;
                }
                String::from_utf8(buf)
                    .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
            } else {
                let start = i;
                while i < bytes.len()
                    && bytes[i] != delimiter
                    && bytes[i] != b'\n'
                    && bytes[i] != b'\r'
                {
                    i += 1;
                }
                std::str::from_utf8(&bytes[start..i])
                    .unwrap_or_default()
                    .to_owned()
            };
            row.push(field);
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == delimiter {
                i += 1;
            } else if bytes[i] == b'\r' {
                i += 1;
                if bytes.get(i) == Some(&b'\n') {
                    i += 1;
                }
                break;
            } else if bytes[i] == b'\n' {
                i += 1;
                break;
            }
        }
        max_cols = max_cols.max(row.len());
        rows.push(row);
    }
    (rows, max_cols)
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

fn check_unclosed_quote_bytes(bytes: &[u8], delimiter: u8) -> Result<bool, String> {
    let mut in_quote = false;
    let mut at_field_start = true;
    let mut line_start = true;
    let mut has_blank_line = false;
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
            line_start = false;
        } else if b == delimiter {
            at_field_start = true;
            line_start = false;
        } else if b == b'\n' {
            if line_start {
                has_blank_line = true;
            }
            line += 1;
            at_field_start = true;
            line_start = true;
        } else if b == b'\r' && line_start && bytes.get(i + 1) == Some(&b'\n') {
            has_blank_line = true;
        } else {
            at_field_start = false;
            line_start = false;
        }
        i += 1;
    }
    if in_quote {
        return Err(format!("表格解析失败 · 第 {quote_line} 行: 未闭合引号"));
    }
    Ok(has_blank_line)
}

fn single_line_preview(raw: &str) -> String {
    raw.replace("\r\n", "↵").replace(['\n', '\r'], "↵")
}

fn preview_width(raw: &str) -> usize {
    let mut w = 0usize;
    let mut prev_cr = false;
    for ch in raw.chars() {
        match ch {
            '\r' => {
                w += 1;
                prev_cr = true;
            }
            '\n' => {
                if !prev_cr {
                    w += 1;
                }
                prev_cr = false;
            }
            _ => {
                w += ch.width().unwrap_or(0);
                prev_cr = false;
            }
        }
    }
    w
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

fn fit_scroll_cols(table: &mut TableData, start_col: usize, avail: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut used = 0usize;
    let max_cols = table.max_cols.max(1);
    for c in start_col..max_cols {
        let sep = usize::from(!out.is_empty());
        let w = table.cached_effective_col_width(c);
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
    let filter_tag = if !table.filter_query.trim().is_empty() {
        format!(
            " · 筛选:{} ({}/{})",
            table.filter_query.trim(),
            table.visible_len(),
            table.data_len()
        )
    } else {
        String::new()
    };
    let sort_tag = match table.sort_spec {
        Some((col, true)) => format!(" · 排序:{}↑", col_label(col)),
        Some((col, false)) => format!(" · 排序:{}↓", col_label(col)),
        None => String::new(),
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
            "{coord} [{delim_name}{freeze_tag}{filter_tag}{sort_tag}] │ {}",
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

    // Clamp cursor and vertical scroll in visible slot space before laying out columns.
    let vis_len = table.visible_len();
    table.cursor.1 = table.cursor.1.min(total_cols - 1);
    let vr = table.viewport_rows;
    if vis_len == 0 {
        table.scroll_row = 0;
    } else {
        let vis_row = match table.vis_pos_of_raw(table.cursor.0) {
            Some(v) => v,
            None => {
                table.cursor.0 = table.raw_row_at_vis(0).unwrap_or(0);
                0
            }
        };
        if vis_row < table.scroll_row {
            table.scroll_row = vis_row;
        } else if vis_row >= table.scroll_row + vr {
            table.scroll_row = vis_row + 1 - vr;
        }
        table.scroll_row = table.scroll_row.min(vis_len.saturating_sub(vr));
    }

    // Lay out frozen leading columns first, reserving space for `┃` when scrollable columns remain.
    let mut frozen_cols_list = Vec::new();
    let mut frozen_used = 0usize;
    let reserve_sep = usize::from(frozen < total_cols);
    let frozen_budget = avail.saturating_sub(reserve_sep + usize::from(frozen < total_cols) * 4);
    for c in 0..frozen {
        let sep = usize::from(!frozen_cols_list.is_empty());
        let w = table.cached_effective_col_width(c);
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
        let sort_arrow = match table.sort_spec {
            Some((sc, true)) if sc == c => "↑",
            Some((sc, false)) if sc == c => "↓",
            _ => "",
        };
        let label = if table.has_header && !table.rows.is_empty() {
            let h = table.value_at(0, c);
            if h.is_empty() {
                format!("{letter}{sort_arrow}")
            } else {
                format!("{letter}:{h}{sort_arrow}")
            }
        } else {
            format!("{letter}{sort_arrow}")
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

    // Data rows (viewport-only slice over visible slots — never scans 100k unfiltered tables).
    if vis_len == 0 {
        Paragraph::new(Line::styled("（无匹配筛选结果）", theme::muted())).render(
            Rect::new(body.x, body.y + 2, body.width, data_rows_area as u16),
            buffer,
        );
        return;
    }
    let vis_begin = table.scroll_row;
    let vis_end = (vis_begin + data_rows_area).min(vis_len);
    let sel_vis = table.anchor.and_then(|_| table.selection_vis_range());
    let (sel_c0, sel_c1) = table.selection_col_range();
    let needle = table.search_query.to_lowercase();
    for (idx, vis_idx) in (vis_begin..vis_end).enumerate() {
        let Some(raw_row) = table.raw_row_at_vis(vis_idx) else {
            continue;
        };
        let y = body.y + 2 + idx as u16;
        let is_cur_row = raw_row == table.cursor.0;
        let in_sel_row = sel_vis.is_some_and(|(v0, v1)| vis_idx >= v0 && vis_idx <= v1);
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
