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

#[derive(Debug, Clone)]
pub struct TableData {
    pub delimiter: u8,
    pub rows: Vec<Vec<String>>,
    pub max_cols: usize,
    pub has_header: bool,
    /// Focused `(raw_row_idx, col_idx)`.
    pub cursor: (usize, usize),
    /// First visible data row offset (0-based within visible data rows).
    pub scroll_row: usize,
    /// First visible column index.
    pub scroll_col: usize,
    /// Active single-cell editor buffer; `Some` while editing the focused cell.
    pub cell_edit: Option<String>,
    /// Last rendered number of visible data rows (for PageUp/PageDown).
    pub viewport_rows: usize,
    /// Last rendered number of visible columns (for horizontal scroll).
    pub viewport_cols: usize,
}

impl TableData {
    pub fn parse(text: &str, delimiter: u8) -> Result<Self, String> {
        check_unclosed_quote(text, delimiter)?;
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .has_headers(false)
            .flexible(true)
            .quoting(true)
            .from_reader(text.as_bytes());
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
            rows,
            max_cols,
            has_header,
            cursor: (first_data, 0),
            scroll_row: 0,
            scroll_col: 0,
            cell_edit: None,
            viewport_rows: 16,
            viewport_cols: 4,
        })
    }

    pub fn serialize(&self) -> Result<String, String> {
        let mut writer = csv::WriterBuilder::new()
            .delimiter(self.delimiter)
            .has_headers(false)
            .flexible(true)
            .terminator(csv::Terminator::Any(b'\n'))
            .from_writer(Vec::new());
        for row in &self.rows {
            writer
                .write_record(row)
                .map_err(|e| format!("表格序列化失败: {e}"))?;
        }
        let mut bytes = writer
            .into_inner()
            .map_err(|e| format!("表格输出失败: {e}"))?;
        // FileDoc::trailing_newline governs the final newline on disk.
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        String::from_utf8(bytes).map_err(|e| format!("表格编码失败: {e}"))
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

    pub fn coord_label(&self) -> String {
        format!("{}{}", col_label(self.cursor.1), self.cursor.0 + 1)
    }

    pub fn toggle_header(&mut self) {
        self.has_header = !self.has_header;
        let min_row = self.data_start();
        if self.cursor.0 < min_row && !self.rows.is_empty() {
            self.cursor.0 = min_row.min(self.rows.len() - 1);
        }
        self.scroll_row = 0;
        self.ensure_cursor_visible();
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
            // Only pad a short row when actually editing past its end.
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

        let vc = self.viewport_cols.max(1);
        if self.cursor.1 < self.scroll_col {
            self.scroll_col = self.cursor.1;
        } else if self.cursor.1 >= self.scroll_col + vc {
            self.scroll_col = self.cursor.1 + 1 - vc;
        }
    }

    /// Handle a key in Table mode.
    /// Returns `Ok(Some(serialized))` when a cell edit committed a change.
    pub fn key(&mut self, key: KeyEvent) -> Result<Option<String>, String> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if self.cell_edit.is_some() {
            match key.code {
                KeyCode::Esc => {
                    self.cancel_edit();
                    return Ok(None);
                }
                KeyCode::Enter if key.modifiers.is_empty() => {
                    return self.commit_edit();
                }
                KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) || alt => {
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
        match key.code {
            KeyCode::Up | KeyCode::Char('k') if !ctrl => {
                self.cursor.0 = self.cursor.0.saturating_sub(1).max(start.min(max_row));
            }
            KeyCode::Down | KeyCode::Char('j') if !ctrl => {
                self.cursor.0 = (self.cursor.0 + 1).min(max_row);
            }
            KeyCode::Left | KeyCode::Char('h') if !ctrl => {
                self.cursor.1 = self.cursor.1.saturating_sub(1);
            }
            KeyCode::Right | KeyCode::Char('l') if !ctrl => {
                self.cursor.1 = (self.cursor.1 + 1).min(self.max_cols.saturating_sub(1));
            }
            KeyCode::PageUp => {
                self.cursor.0 = self.cursor.0.saturating_sub(page).max(start.min(max_row));
            }
            KeyCode::PageDown => {
                self.cursor.0 = self.cursor.0.saturating_add(page).min(max_row);
            }
            KeyCode::Home | KeyCode::Char('g') if !ctrl => {
                self.cursor.0 = start.min(max_row);
                self.cursor.1 = 0;
            }
            KeyCode::End | KeyCode::Char('G') if !ctrl => {
                self.cursor.0 = max_row;
            }
            KeyCode::Char('H') => {
                self.toggle_header();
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

fn check_unclosed_quote(text: &str, delimiter: u8) -> Result<(), String> {
    let mut in_quote = false;
    let mut at_field_start = true;
    let mut line = 1usize;
    let mut quote_line = 1usize;
    let bytes = text.as_bytes();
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
    let coord = table.coord_label();
    let bar_text = if let Some(buf) = &table.cell_edit {
        format!(
            "{coord}* [{delim_name} 编辑] │ {}▏",
            single_line_preview(buf)
        )
    } else {
        let raw = table.value_at(table.cursor.0, table.cursor.1);
        format!("{coord} [{delim_name}] │ {}", single_line_preview(raw))
    };
    let bar_line = Line::styled(fit_cell(&bar_text, usize::from(body.width)), theme::bold());
    bar_line.render(Rect::new(body.x, body.y, body.width, 1), buffer);
    if body.height == 1 {
        return;
    }

    if table.rows.is_empty() {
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
    let col_w = 16usize.min(avail.max(4));
    let vis_cols = (avail / (col_w + 1)).max(1);
    table.viewport_cols = vis_cols;
    table.ensure_cursor_visible();

    let first_col = table.scroll_col;
    let last_col = (first_col + vis_cols).min(table.max_cols.max(1));

    // Column header row (`A:id │ B:name │ ...`).
    let mut head_spans = vec![Span::styled(
        format!("{:>width$}", "", width = gutter_w),
        theme::muted(),
    )];
    for c in first_col..last_col {
        if c > first_col {
            head_spans.push(Span::styled("│", theme::divider()));
        }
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
        head_spans.push(Span::styled(fit_cell(&label, col_w), style));
    }
    Line::from(head_spans).render(Rect::new(body.x, body.y + 1, body.width, 1), buffer);

    // Data rows (viewport-only slice — never scans the full 100k table).
    let start = table.data_start();
    let row_begin = start + table.scroll_row;
    let row_end = (row_begin + data_rows_area).min(table.rows.len());
    for (idx, raw_row) in (row_begin..row_end).enumerate() {
        let y = body.y + 2 + idx as u16;
        let is_cur_row = raw_row == table.cursor.0;
        let num_style = if is_cur_row {
            theme::accent().add_modifier(Modifier::BOLD)
        } else {
            theme::muted()
        };
        let mut spans = vec![Span::styled(
            format!("{:>digits$}  ", raw_row + 1, digits = gutter_w - 2),
            num_style,
        )];
        for c in first_col..last_col {
            if c > first_col {
                spans.push(Span::styled("│", theme::divider()));
            }
            let text = table.value_at(raw_row, c);
            let cell_style = if is_cur_row && c == table.cursor.1 {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            spans.push(Span::styled(fit_cell(text, col_w), cell_style));
        }
        Line::from(spans).render(Rect::new(body.x, y, body.width, 1), buffer);
    }
}
