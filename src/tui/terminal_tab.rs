//! Standalone daemon-backed PTY terminal tab (`TabEntry::Terminal`).

use super::theme;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::Line,
    widgets::Widget,
};
use std::{num::NonZeroU16, path::PathBuf};

const DEFAULT_SCROLLBACK: usize = 2000;
pub const MIN_TERMINAL_ROWS: u16 = 4;
pub const MAX_TERMINAL_ROWS: u16 = 200;
pub const MIN_TERMINAL_COLS: u16 = 10;
pub const MAX_TERMINAL_COLS: u16 = 400;

pub struct TerminalTab {
    pub id: u64,
    pub terminal_id: Option<String>,
    pub workspace: PathBuf,
    pub title: String,
    pub shell: String,
    pub alive: bool,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub parser: vt100::Parser,
    pub rows: u16,
    pub cols: u16,
    pub scroll_offset: usize,
}

impl TerminalTab {
    pub fn new(id: u64, workspace: PathBuf, rows: u16, cols: u16) -> Self {
        let rows = rows.clamp(MIN_TERMINAL_ROWS, MAX_TERMINAL_ROWS);
        let cols = cols.clamp(MIN_TERMINAL_COLS, MAX_TERMINAL_COLS);
        let ws_name = workspace
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("终端");
        let title = format!("终端 · {ws_name}");
        Self {
            id,
            terminal_id: None,
            workspace,
            title,
            shell: String::new(),
            alive: true,
            exit_code: None,
            error: None,
            parser: new_parser(rows, cols),
            rows,
            cols,
            scroll_offset: 0,
        }
    }

    pub fn reset_parser(&mut self) {
        self.parser = new_parser(self.rows, self.cols);
        self.scroll_offset = 0;
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
        if self.scroll_offset > 0 {
            self.parser.screen_mut().set_scrollback(self.scroll_offset);
            self.scroll_offset = self.parser.screen().scrollback();
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16) -> bool {
        let rows = rows.clamp(MIN_TERMINAL_ROWS, MAX_TERMINAL_ROWS);
        let cols = cols.clamp(MIN_TERMINAL_COLS, MAX_TERMINAL_COLS);
        if rows == self.rows && cols == self.cols {
            return false;
        }
        self.rows = rows;
        self.cols = cols;
        if let (Some(r), Some(c)) = (NonZeroU16::new(rows), NonZeroU16::new(cols)) {
            self.parser.screen_mut().set_size(r, c);
        }
        if self.scroll_offset > 0 {
            self.scroll_offset = self.parser.screen().scrollback();
        }
        true
    }

    pub fn scroll_up(&mut self, lines: usize) {
        let target = self.scroll_offset.saturating_add(lines);
        self.parser.screen_mut().set_scrollback(target);
        self.scroll_offset = self.parser.screen().scrollback();
    }

    pub fn scroll_down(&mut self, lines: usize) {
        let target = self.scroll_offset.saturating_sub(lines);
        self.parser.screen_mut().set_scrollback(target);
        self.scroll_offset = self.parser.screen().scrollback();
    }

    pub fn reset_scroll(&mut self) {
        if self.scroll_offset != 0 {
            self.parser.screen_mut().set_scrollback(0);
            self.scroll_offset = 0;
        }
    }

    pub fn encode_key(key: KeyEvent) -> Option<Vec<u8>> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let mod_param = xterm_modifier(key.modifiers);

        match key.code {
            KeyCode::Char(c) => {
                let mut out = Vec::with_capacity(4);
                if ctrl {
                    let byte = match c {
                        ' ' | '@' => Some(0x00),
                        c if c.is_ascii_alphabetic() => {
                            Some((c.to_ascii_lowercase() as u8) - b'a' + 1)
                        }
                        '[' => Some(0x1b),
                        '\\' => Some(0x1c),
                        ']' => Some(0x1d),
                        '^' => Some(0x1e),
                        '_' => Some(0x1f),
                        '?' => Some(0x7f),
                        _ => None,
                    }?;
                    if alt {
                        out.push(0x1b);
                    }
                    out.push(byte);
                    Some(out)
                } else {
                    if alt {
                        out.push(0x1b);
                    }
                    let mut buf = [0u8; 4];
                    let encoded = c.encode_utf8(&mut buf);
                    out.extend_from_slice(encoded.as_bytes());
                    Some(out)
                }
            }
            KeyCode::Enter => Some(if alt { vec![0x1b, b'\r'] } else { vec![b'\r'] }),
            KeyCode::Tab => Some(if shift {
                b"\x1b[Z".to_vec()
            } else if alt {
                b"\x1b\t".to_vec()
            } else {
                vec![b'\t']
            }),
            KeyCode::BackTab => Some(b"\x1b[Z".to_vec()),
            KeyCode::Backspace => Some(if alt { vec![0x1b, 0x7f] } else { vec![0x7f] }),
            KeyCode::Esc => Some(if alt { vec![0x1b, 0x1b] } else { vec![0x1b] }),
            KeyCode::Up => Some(csi_letter(b'A', mod_param)),
            KeyCode::Down => Some(csi_letter(b'B', mod_param)),
            KeyCode::Right => Some(csi_letter(b'C', mod_param)),
            KeyCode::Left => Some(csi_letter(b'D', mod_param)),
            KeyCode::Home => Some(csi_letter(b'H', mod_param)),
            KeyCode::End => Some(csi_letter(b'F', mod_param)),
            KeyCode::Insert => Some(csi_tilde(2, mod_param)),
            KeyCode::Delete => Some(csi_tilde(3, mod_param)),
            KeyCode::PageUp => Some(csi_tilde(5, mod_param)),
            KeyCode::PageDown => Some(csi_tilde(6, mod_param)),
            KeyCode::F(n @ 1..=12) => Some(encode_fn_key(n, mod_param)),
            _ => None,
        }
    }

    pub fn render(&self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                buf[(x, y)].reset();
            }
        }
        if self.terminal_id.is_none() {
            let msg = match &self.error {
                Some(err) => Line::styled(
                    format!("终端启动失败: {err} · Ctrl+X w 关闭"),
                    theme::fg(theme::palette().error),
                ),
                None => Line::styled("正在启动终端...", theme::muted()),
            };
            let pad_x = u16::from(area.width > 2);
            let pad_y = u16::from(area.height > 2);
            msg.render(
                Rect::new(
                    area.x + pad_x,
                    area.y + pad_y,
                    area.width.saturating_sub(pad_x * 2),
                    1,
                ),
                buf,
            );
            return;
        }

        let screen = self.parser.screen();
        let (s_rows, s_cols) = screen.size();
        let rows = area.height.min(u16::from(s_rows));
        let cols = area.width.min(u16::from(s_cols));

        for r in 0..rows {
            for c in 0..cols {
                let Some(cell) = screen.cell(r, c) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let mut style = Style::default()
                    .fg(map_color(cell.fgcolor()))
                    .bg(map_color(cell.bgcolor()));
                if cell.bold() {
                    style = style.add_modifier(Modifier::BOLD);
                }
                if cell.italic() {
                    style = style.add_modifier(Modifier::ITALIC);
                }
                if cell.underline() {
                    style = style.add_modifier(Modifier::UNDERLINED);
                }
                if cell.inverse() {
                    style = style.add_modifier(Modifier::REVERSED);
                }
                let contents = cell.contents();
                let sym = if contents.is_empty() || (c + 1 == cols && cell.is_wide()) {
                    " "
                } else {
                    contents
                };
                buf[(area.x + c, area.y + r)]
                    .set_symbol(sym)
                    .set_style(style);
            }
        }

        if self.scroll_offset == 0 && !screen.hide_cursor() && self.alive {
            let (cr, cc) = screen.cursor_position();
            if cr < area.height && cc < area.width {
                let target = &mut buf[(area.x + cc, area.y + cr)];
                let style = target.style().add_modifier(Modifier::REVERSED);
                target.set_style(style);
            }
        }
    }
}

fn new_parser(rows: u16, cols: u16) -> vt100::Parser {
    let r =
        NonZeroU16::new(rows.clamp(MIN_TERMINAL_ROWS, MAX_TERMINAL_ROWS)).expect("non-zero rows");
    let c =
        NonZeroU16::new(cols.clamp(MIN_TERMINAL_COLS, MAX_TERMINAL_COLS)).expect("non-zero cols");
    vt100::Parser::new(r, c, DEFAULT_SCROLLBACK)
}

fn map_color(color: vt100::Color) -> Color {
    match color {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(idx) => Color::Indexed(idx),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn xterm_modifier(mods: KeyModifiers) -> Option<u8> {
    let mut code = 1u8;
    if mods.contains(KeyModifiers::SHIFT) {
        code += 1;
    }
    if mods.contains(KeyModifiers::ALT) {
        code += 2;
    }
    if mods.contains(KeyModifiers::CONTROL) {
        code += 4;
    }
    (code > 1).then_some(code)
}

fn csi_letter(letter: u8, mod_param: Option<u8>) -> Vec<u8> {
    match mod_param {
        Some(m) => format!("\x1b[1;{m}{}", letter as char).into_bytes(),
        None => vec![0x1b, b'[', letter],
    }
}

fn csi_tilde(code: u8, mod_param: Option<u8>) -> Vec<u8> {
    match mod_param {
        Some(m) => format!("\x1b[{code};{m}~").into_bytes(),
        None => format!("\x1b[{code}~").into_bytes(),
    }
}

fn encode_fn_key(n: u8, mod_param: Option<u8>) -> Vec<u8> {
    if n <= 4 {
        let letter = match n {
            1 => b'P',
            2 => b'Q',
            3 => b'R',
            _ => b'S',
        };
        return match mod_param {
            Some(m) => format!("\x1b[1;{m}{}", letter as char).into_bytes(),
            None => vec![0x1b, b'O', letter],
        };
    }
    let code = match n {
        5 => 15,
        6 => 17,
        7 => 18,
        8 => 19,
        9 => 20,
        10 => 21,
        11 => 23,
        _ => 24,
    };
    csi_tilde(code, mod_param)
}
