//! The input box: a text area with the history of what was sent, paste
//! placeholders and three sizes.

use super::theme;
use crate::{images::ImageRef, rpc::types::ImageInput};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Widget},
};
use ratatui_textarea::{CursorMove, TextArea, WrapMode};
use unicode_width::UnicodeWidthChar;

const AUTO_MAX_HEIGHT: u16 = 10;
/// An empty bordered box shows three rows of text, but takes at most a
/// quarter of a short screen.
const MIN_HEIGHT: u16 = 5;
const PASTE_LINES: usize = 10;
const PASTE_CHARS: usize = 1000;

/// How much room the input leaves around one row of text.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Density {
    /// No padding; the box is as tall as its rows.
    Compact,
    /// One blank row above and below the text.
    #[default]
    Normal,
}

/// Columns before the text of the main input: the prompt mark and a space.
pub const PROMPT: &str = "› ";
pub const PROMPT_WIDTH: u16 = 2;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Size {
    #[default]
    Auto,
    Half,
    Full,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorImage {
    Inline(ImageInput),
    Stored(ImageRef),
}

#[derive(Clone)]
pub struct EditorSnapshot {
    pub text: String,
    pub pastes: Vec<String>,
    pub images: Vec<EditorImage>,
    pub cursor: (usize, usize),
}

impl EditorSnapshot {
    pub fn prepend(&mut self, text: &str, images: Vec<EditorImage>) {
        let draft = std::mem::take(&mut self.text);
        let draft_images = std::mem::take(&mut self.images);
        let (restored, merged) = prepend_parts(&draft, draft_images, text, images);
        self.text = restored;
        self.images = merged;
        self.cursor = (0, 0);
    }

    /// The text to send from this snapshot: image markers renumbered and
    /// paste placeholders expanded.
    pub fn expanded(&self) -> String {
        expand_text(&self.text, &self.pastes, &self.images)
    }
}

pub struct Editor {
    area: TextArea<'static>,
    size: Size,
    /// Whether the box draws a border. The main input does not; the
    /// question form, the board and the overlay editors keep theirs.
    framed: bool,
    density: Density,
    /// The original text behind each `[粘贴 #n · L 行]` placeholder.
    pastes: Vec<String>,
    /// The images behind the `[image #n]` markers, in the order they were
    /// attached. A marker that was deleted from the text drops its image.
    images: Vec<EditorImage>,
    sent: Vec<String>,
    browsing: Option<usize>,
    draft: String,
    /// The attachments of the draft while an older message is shown.
    draft_images: Vec<EditorImage>,
    /// The rect last drawn, so replacing the text keeps the wrap width.
    last_area: Rect,
}

impl Editor {
    /// A bordered box: the question form, the board and the overlays.
    pub fn new() -> Self {
        let mut editor = Self::bare();
        editor.framed = true;
        editor
    }

    /// The main input: no border, a prompt mark in the first two columns.
    pub fn bare() -> Self {
        let mut area = TextArea::default();
        area.set_wrap_mode(WrapMode::WordOrGlyph);
        area.set_cursor_line_style(Style::default());
        area.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
        area.set_placeholder_style(theme::muted());
        Self {
            area,
            size: Size::Auto,
            framed: false,
            density: Density::Normal,
            pastes: Vec::new(),
            images: Vec::new(),
            sent: Vec::new(),
            browsing: None,
            draft: String::new(),
            draft_images: Vec::new(),
            last_area: Rect::default(),
        }
    }

    pub fn text(&self) -> String {
        self.area.lines().join("\n")
    }

    /// Whether there is nothing but whitespace in the box.
    pub fn is_blank(&self) -> bool {
        self.area.lines().iter().all(|line| line.trim().is_empty())
    }

    pub fn browsing_history(&self) -> bool {
        self.browsing.is_some()
    }

    /// The single line of the box, if it has just one.
    pub fn single_line(&self) -> Option<&str> {
        match self.area.lines() {
            [line] => Some(line),
            _ => None,
        }
    }

    pub fn set(&mut self, text: &str) {
        self.area = TextArea::from(text.split('\n'));
        self.area.set_wrap_mode(WrapMode::WordOrGlyph);
        self.area.set_cursor_line_style(Style::default());
        self.area
            .set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
        self.area.set_placeholder_style(theme::muted());
        self.area.move_cursor(CursorMove::Bottom);
        self.area.move_cursor(CursorMove::End);
        self.browsing = None;
        // A new text area has no width until it is drawn, so wrapped rows
        // would collapse to logical lines. Draw it once at the last size.
        let area = self.last_area;
        if area.width > 0 && area.height > 0 {
            let mut buffer = Buffer::empty(area);
            self.render(area, &mut buffer, "");
        }
    }

    /// Put an edited text in the box. It holds the pastes in full, so the
    /// placeholders are forgotten.
    pub fn replace(&mut self, text: &str) {
        self.set(text);
        self.pastes.clear();
    }

    pub fn clear(&mut self) {
        self.set("");
        self.pastes.clear();
        self.images.clear();
    }

    pub fn snapshot(&self) -> EditorSnapshot {
        EditorSnapshot {
            text: self.text(),
            pastes: self.pastes.clone(),
            images: self.images.clone(),
            cursor: self.cursor(),
        }
    }

    pub fn restore_snapshot(&mut self, snap: EditorSnapshot) {
        self.set(&snap.text);
        self.pastes = snap.pastes;
        self.images = snap.images;
        self.area.move_cursor(CursorMove::Jump(
            u16::try_from(snap.cursor.0).unwrap_or(u16::MAX),
            u16::try_from(snap.cursor.1).unwrap_or(u16::MAX),
        ));
    }

    pub fn load_for_edit(&mut self, text: &str, existing: Vec<ImageRef>) {
        let restored = ensure_markers(text.to_owned(), existing.len());
        self.set(&restored);
        self.pastes.clear();
        self.images = existing.into_iter().map(EditorImage::Stored).collect();
    }

    /// Attach an image and put its marker at the cursor.
    pub fn attach(&mut self, image: ImageInput) {
        self.images.push(EditorImage::Inline(image));
        let marker = format!("[image #{}]", self.images.len());
        self.insert(&marker);
    }

    /// The images whose markers are still in the text, in text order of
    /// attachment.
    pub fn attached(&self) -> Vec<EditorImage> {
        let text = self.text();
        self.images
            .iter()
            .enumerate()
            .filter(|(index, _)| text.contains(&format!("[image #{}]", index + 1)))
            .map(|(_, image)| image.clone())
            .collect()
    }

    pub fn insert(&mut self, text: &str) {
        self.area.insert_str(text);
        self.browsing = None;
    }

    /// Replace `back_chars` characters immediately before the cursor with `text`.
    pub fn replace_before_cursor(&mut self, back_chars: usize, text: &str) {
        for _ in 0..back_chars {
            self.area.delete_char();
        }
        self.area.insert_str(text);
        self.browsing = None;
    }

    pub fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let lines = text.lines().count();
        if lines > PASTE_LINES || text.chars().count() > PASTE_CHARS {
            self.pastes.push(text);
            let label = format!("[粘贴 #{} · {lines} 行]", self.pastes.len());
            self.insert(&label);
        } else {
            self.insert(&text);
        }
    }

    /// Expand paste placeholders without renumbering `[image #N]` markers,
    /// so external editing preserves indices into `self.images`.
    pub fn expanded_pastes(&self) -> String {
        expand_pastes(self.text(), &self.pastes)
    }

    /// The text to send: the placeholders replaced by what was pasted, and
    /// the image markers numbered again from 1 as `attached` lists the images.
    pub fn expanded(&self) -> String {
        expand_text(&self.text(), &self.pastes, &self.images)
    }

    /// The text to send. It is kept for the Up key and the box is emptied.
    pub fn take(&mut self) -> String {
        let text = self.expanded();
        if self.sent.last() != Some(&text) {
            self.sent.push(text.clone());
        }
        self.clear();
        self.size = Size::Auto;
        text
    }

    /// Put text and its images back in front of what is being typed. Missing
    /// markers are added for restored images; the draft's markers move behind them.
    pub fn prepend(&mut self, text: &str, images: Vec<EditorImage>) {
        let draft = self.text();
        let draft_images = std::mem::take(&mut self.images);
        let (restored, merged) = prepend_parts(&draft, draft_images, text, images);
        self.set(&restored);
        self.images = merged;
    }

    /// Remember a message that was sent from somewhere else.
    pub fn remember(&mut self, text: &str) {
        if self.sent.last().is_none_or(|last| last != text) {
            self.sent.push(text.to_owned());
        }
    }

    /// The cursor position as (row, column) in characters.
    pub fn cursor(&self) -> (usize, usize) {
        let cursor = self.area.cursor();
        (cursor.0, cursor.1)
    }

    /// Move the cursor to `(row, col)` in characters.
    pub fn move_cursor_to(&mut self, row: usize, col: usize) {
        self.area.move_cursor(CursorMove::Jump(
            u16::try_from(row).unwrap_or(u16::MAX),
            u16::try_from(col).unwrap_or(u16::MAX),
        ));
    }

    pub fn lines(&self) -> &[String] {
        self.area.lines()
    }

    /// The width the box was last drawn at, or the text's own when never.
    pub fn width(&self) -> u16 {
        self.last_area.width.max(40)
    }

    pub fn is_expanded(&self) -> bool {
        self.size != Size::Auto
    }

    /// Leave the expanded size. Whether it was expanded is the result.
    pub fn shrink(&mut self) -> bool {
        std::mem::replace(&mut self.size, Size::Auto) != Size::Auto
    }

    pub fn cycle_height(&mut self) {
        self.size = match self.size {
            Size::Auto => Size::Half,
            Size::Half => Size::Full,
            Size::Full => Size::Auto,
        };
    }

    /// Handle a key that edits text. Keys that do something else, such as
    /// Enter and Esc, are for the caller.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        if key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Backspace | KeyCode::Delete)
            && !self.images.is_empty()
            && self.area.selection_range().is_none()
        {
            let (row, col) = self.cursor();
            let line = &self.lines()[row];
            let byte = line.char_indices().nth(col).map_or(line.len(), |(i, _)| i);
            let back = key.code == KeyCode::Backspace;
            for number in 1..=self.images.len() {
                let marker = format!("[image #{number}]");
                if (back && line[..byte].ends_with(&marker))
                    || (!back && line[byte..].starts_with(&marker))
                {
                    self.area.start_selection();
                    self.area.move_cursor(CursorMove::Jump(
                        row as u16,
                        if back {
                            col - marker.len()
                        } else {
                            col + marker.len()
                        } as u16,
                    ));
                    self.area.delete_char();
                    self.browsing = None;
                    return true;
                }
            }
        }
        match key.code {
            KeyCode::Char('a') if ctrl => self.area.move_cursor(CursorMove::Head),
            KeyCode::Char('e') if ctrl => self.area.move_cursor(CursorMove::End),
            KeyCode::Char('b') if ctrl => self.area.move_cursor(CursorMove::Back),
            KeyCode::Char('f') if ctrl => self.area.move_cursor(CursorMove::Forward),
            KeyCode::Char('p') if ctrl => self.move_up_or_older(),
            KeyCode::Char('n') if ctrl => self.move_down_or_newer(),
            KeyCode::Char('b' | 'B') if alt => self.area.move_cursor(CursorMove::WordBack),
            KeyCode::Char('f' | 'F') if alt => self.area.move_cursor(CursorMove::WordForward),
            KeyCode::Left if ctrl => self.area.move_cursor(CursorMove::WordBack),
            KeyCode::Right if ctrl => self.area.move_cursor(CursorMove::WordForward),
            KeyCode::Char('d') if ctrl => {
                self.area.delete_next_char();
            }
            KeyCode::Char('d' | 'D') if alt => {
                self.area.delete_next_word();
            }
            KeyCode::Char('y') if ctrl => {
                self.area.paste();
            }
            KeyCode::Backspace if alt || ctrl => {
                self.area.delete_word();
            }
            KeyCode::Delete if alt || ctrl => {
                self.area.delete_next_word();
            }
            KeyCode::Char('e' | 'E') if alt => self.cycle_height(),
            KeyCode::Char('u') if ctrl => {
                self.area.delete_line_by_head();
            }
            KeyCode::Char('k') if ctrl => {
                self.area.delete_line_by_end();
            }
            KeyCode::Char('w') if ctrl => {
                self.area.delete_word();
            }
            // Ctrl+_ is the byte 0x1f, which crossterm reports as Ctrl+7.
            KeyCode::Char('_' | '7') if ctrl => {
                self.area.undo();
            }
            // Terminals whose Backspace sends ^H report it as Ctrl+H.
            KeyCode::Char('h') if ctrl => {
                self.area.delete_char();
            }
            KeyCode::Char('j') if ctrl => self.area.insert_newline(),
            KeyCode::Enter if alt || shift => self.area.insert_newline(),
            KeyCode::Enter => return false,
            KeyCode::Up => self.move_up_or_older(),
            KeyCode::Down => self.move_down_or_newer(),
            KeyCode::Char(_) if ctrl || alt => return false,
            KeyCode::Esc | KeyCode::Tab | KeyCode::BackTab => return false,
            _ => {
                if !self.area.input(key) {
                    return false;
                }
            }
        }
        if !matches!(key.code, KeyCode::Up | KeyCode::Down)
            && !(ctrl && matches!(key.code, KeyCode::Char('p' | 'n')))
        {
            self.browsing = None;
        }
        true
    }

    // Up and Down follow wrapped screen rows. History moves only from
    // the first or the last of those rows.
    fn move_up_or_older(&mut self) {
        if !self.sent.is_empty() && (self.is_blank() || self.area.screen_cursor().row == 0) {
            self.older();
        } else {
            self.area.move_cursor(CursorMove::Up);
        }
    }

    fn move_down_or_newer(&mut self) {
        let row = self.area.screen_cursor().row;
        self.area.move_cursor(CursorMove::Down);
        if self.browsing.is_some() && self.area.screen_cursor().row == row {
            self.newer();
        }
    }

    fn show_history(&mut self, index: usize) {
        let text = self.sent[index].clone();
        self.set(&text);
        self.images.clear();
        self.browsing = Some(index);
    }

    fn older(&mut self) {
        let index = match self.browsing {
            Some(index) => index.saturating_sub(1),
            None => {
                self.draft = self.text();
                self.draft_images = std::mem::take(&mut self.images);
                self.sent.len() - 1
            }
        };
        self.show_history(index);
    }

    fn newer(&mut self) {
        let Some(index) = self.browsing else { return };
        if index + 1 < self.sent.len() {
            self.show_history(index + 1);
        } else {
            let draft = std::mem::take(&mut self.draft);
            self.set(&draft);
            self.images = std::mem::take(&mut self.draft_images);
            self.browsing = None;
        }
    }

    /// Rows the box takes in a terminal of `screen` rows and `width` columns.
    /// The tab bar, the status line, the info bar and the hints stay.
    pub fn height(&self, width: u16, screen: u16) -> u16 {
        let room = screen.saturating_sub(6).max(3);
        match self.size {
            Size::Auto => {
                let rows = self.content_rows(width);
                let padding = match (self.framed(), self.density) {
                    (true, _) => 2,
                    (false, Density::Compact) => 0,
                    (false, Density::Normal) => 2,
                };
                let least = if self.framed() {
                    MIN_HEIGHT.min(screen / 4).max(3)
                } else {
                    match self.density {
                        Density::Compact => 1,
                        Density::Normal => 3,
                    }
                };
                rows.saturating_add(padding)
                    .max(least)
                    .min(AUTO_MAX_HEIGHT)
                    .min(room)
            }
            Size::Half => (screen / 2).clamp(3, room),
            Size::Full => room,
        }
    }

    /// Whether the box draws a border. The main input only does so once the
    /// user expands it to half or full screen; the other editors always do.
    fn framed(&self) -> bool {
        self.framed || self.size != Size::Auto
    }

    /// Rows of the bordered box. Auto grows with the text. Half and full use
    /// the same heights as the main input, then stop at `max`.
    pub fn box_height(&self, width: u16, screen: u16, max: u16) -> u16 {
        self.height(width, screen).min(max)
    }

    /// The columns the text wraps in: the box without its border, or
    /// without the prompt of the main input.
    fn text_width(&self, width: u16) -> usize {
        let inset = if self.framed() { 2 } else { PROMPT_WIDTH };
        usize::from(width.saturating_sub(inset).max(1))
    }

    fn content_rows(&self, width: u16) -> u16 {
        let width = self.text_width(width);
        self.area
            .lines()
            .iter()
            .map(|line| wrapped_rows(line, width))
            .sum()
    }

    pub fn set_density(&mut self, density: Density) {
        self.density = density;
    }

    pub fn render(&mut self, area: Rect, buffer: &mut Buffer, placeholder: &str) {
        self.last_area = area;
        self.area.set_placeholder_text(placeholder);
        if self.framed() {
            let border = if self.is_expanded() {
                theme::accent()
            } else {
                theme::muted()
            };
            self.area.set_block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .border_style(border),
            );
            (&self.area).render(area, buffer);
            return;
        }
        self.area.set_block(Block::default());
        let style = theme::surface();
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                buffer[(x, y)].set_style(style);
            }
            buffer[(area.left(), y)].set_style(theme::accent());
        }
        // Normal density leaves a blank row above and below the text, so the
        // prompt and the text sit on the row after the padding.
        let pad = self.padding(area.height);
        let text = Rect::new(
            area.x + PROMPT_WIDTH,
            area.y + pad,
            area.width.saturating_sub(PROMPT_WIDTH),
            area.height.saturating_sub(2 * pad),
        );
        Line::from(Span::styled(
            PROMPT,
            theme::accent().add_modifier(Modifier::BOLD),
        ))
        .render(
            Rect::new(area.x, area.y + pad, PROMPT_WIDTH, area.height.min(1)),
            buffer,
        );
        (&self.area).render(text, buffer);
    }

    /// The blank rows the main input leaves above its text: one in normal
    /// density when there is room, none when compact, framed or expanded.
    fn padding(&self, height: u16) -> u16 {
        u16::from(!self.framed() && self.density == Density::Normal && height >= 3)
    }
}

fn expand_pastes(mut text: String, pastes: &[String]) -> String {
    for (index, paste) in pastes.iter().enumerate() {
        let lines = paste.lines().count();
        text = text.replace(&format!("[粘贴 #{} · {lines} 行]", index + 1), paste);
    }
    text
}

fn expand_text(raw: &str, pastes: &[String], images: &[EditorImage]) -> String {
    let mut text = raw.to_owned();
    let mut number = 0;
    for index in 0..images.len() {
        let marker = format!("[image #{}]", index + 1);
        if text.contains(&marker) {
            number += 1;
            text = text.replace(&marker, &format!("[image #{number}]"));
        }
    }
    expand_pastes(text, pastes)
}

fn prepend_parts(
    draft: &str,
    draft_images: Vec<EditorImage>,
    text: &str,
    mut images: Vec<EditorImage>,
) -> (String, Vec<EditorImage>) {
    let shift = images.len();
    let restored = ensure_markers(text.to_owned(), shift);
    let restored = if draft.trim().is_empty() {
        restored
    } else {
        format!("{restored}\n\n{}", shift_markers(draft, shift))
    };
    images.extend(draft_images);
    (restored, images)
}

fn ensure_markers(mut text: String, count: usize) -> String {
    for index in 1..=count {
        let marker = format!("[image #{index}]");
        if !text.contains(&marker) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&marker);
        }
    }
    text
}

fn shift_markers(text: &str, offset: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("[image #") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "[image #".len()..];
        if let Some((digits, tail)) = after.split_once(']')
            && !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit())
            && let Ok(number) = digits.parse::<usize>()
        {
            out.push_str(&format!("[image #{}]", number + offset));
            rest = tail;
            continue;
        }
        out.push_str("[image #");
        rest = after;
    }
    out.push_str(rest);
    out
}

fn wrapped_rows(line: &str, width: usize) -> u16 {
    let mut rows = 1u16;
    let mut used = 0usize;
    for character in line.chars() {
        let character_width = UnicodeWidthChar::width(character).unwrap_or(0);
        if used > 0 && used.saturating_add(character_width) > width {
            rows = rows.saturating_add(1);
            used = 0;
        }
        used = used.saturating_add(character_width);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_rows_count_by_display_width() {
        let mut editor = Editor::new();
        editor.insert("你好世界你好世界");
        assert_eq!(editor.height(6, 24), 6);
    }

    #[test]
    fn terminal_cursor_and_editing_shortcuts() {
        let ctrl = |code| KeyEvent::new(code, KeyModifiers::CONTROL);
        let alt = |code| KeyEvent::new(code, KeyModifiers::ALT);

        let mut editor = Editor::new();
        editor.insert("hello world");
        assert_eq!(editor.cursor(), (0, 11));

        assert!(editor.key(ctrl(KeyCode::Char('a'))));
        assert_eq!(editor.cursor(), (0, 0));

        assert!(editor.key(ctrl(KeyCode::Char('e'))));
        assert_eq!(editor.cursor(), (0, 11));

        assert!(editor.key(ctrl(KeyCode::Char('b'))));
        assert_eq!(editor.cursor(), (0, 10));
        assert!(editor.key(ctrl(KeyCode::Char('f'))));
        assert_eq!(editor.cursor(), (0, 11));

        assert!(editor.key(alt(KeyCode::Char('b'))));
        assert_eq!(editor.cursor(), (0, 6));
        assert!(editor.key(ctrl(KeyCode::Left)));
        assert_eq!(editor.cursor(), (0, 0));
        assert!(editor.key(alt(KeyCode::Char('f'))));
        assert_eq!(editor.cursor(), (0, 6));
        assert!(editor.key(ctrl(KeyCode::Right)));
        assert_eq!(editor.cursor(), (0, 11));

        assert!(editor.key(ctrl(KeyCode::Char('a'))));
        assert!(editor.key(ctrl(KeyCode::Char('d'))));
        assert_eq!(editor.text(), "ello world");

        assert!(editor.key(alt(KeyCode::Char('d'))));
        assert_eq!(editor.text(), " world");

        assert!(editor.key(ctrl(KeyCode::Char('e'))));
        assert!(editor.key(alt(KeyCode::Backspace)));
        assert_eq!(editor.text(), " ");

        assert!(editor.key(ctrl(KeyCode::Char('y'))));
        assert_eq!(editor.text(), " world");

        editor.set("abc def");
        assert!(editor.key(ctrl(KeyCode::Char('w'))));
        assert_eq!(editor.text(), "abc ");
        assert!(editor.key(ctrl(KeyCode::Char('u'))));
        assert_eq!(editor.text(), "");
        assert!(editor.key(ctrl(KeyCode::Char('y'))));
        assert_eq!(editor.text(), "abc ");
        assert!(editor.key(ctrl(KeyCode::Char('a'))));
        assert!(editor.key(ctrl(KeyCode::Char('k'))));
        assert_eq!(editor.text(), "");
        assert!(editor.key(ctrl(KeyCode::Char('y'))));
        assert_eq!(editor.text(), "abc ");

        assert!(!editor.is_expanded());
        assert!(editor.key(alt(KeyCode::Char('e'))));
        assert!(editor.is_expanded());
        assert!(editor.key(alt(KeyCode::Char('e'))));
        assert!(editor.key(alt(KeyCode::Char('e'))));
        assert!(!editor.is_expanded());

        assert!(!editor.key(alt(KeyCode::Char('x'))));
        assert_eq!(editor.text(), "abc ");
    }
}
