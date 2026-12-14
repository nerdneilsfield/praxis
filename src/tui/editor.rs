use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Frame, buffer::Buffer, layout::Rect, text::Span, widgets::Widget};
use ratatui_textarea::{TextArea, WrapMode};

const AUTO_MAX_HEIGHT: u16 = 10;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum PromptSize {
    #[default]
    Auto,
    Half,
    Full,
}

impl PromptSize {
    fn next(self) -> Self {
        match self {
            Self::Auto => Self::Half,
            Self::Half => Self::Full,
            Self::Full => Self::Auto,
        }
    }
}

pub(crate) struct PromptEditor {
    textarea: TextArea<'static>,
    size: PromptSize,
}

impl PromptEditor {
    pub(crate) fn new(mut textarea: TextArea<'static>) -> Self {
        textarea.set_wrap_mode(WrapMode::WordOrGlyph);
        Self {
            textarea,
            size: PromptSize::Auto,
        }
    }

    pub(crate) fn textarea(&self) -> &TextArea<'static> {
        &self.textarea
    }

    pub(crate) fn textarea_mut(&mut self) -> &mut TextArea<'static> {
        &mut self.textarea
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('e' | 'E'))
        {
            self.size = self.size.next();
            return true;
        }
        if key.code == KeyCode::Esc && self.size != PromptSize::Auto {
            self.size = PromptSize::Auto;
            return true;
        }
        false
    }

    pub(crate) fn height(&self, area: Rect) -> u16 {
        let height = match self.size {
            PromptSize::Auto => self
                .content_rows(area.width)
                .saturating_add(2)
                .clamp(3, AUTO_MAX_HEIGHT),
            PromptSize::Half => area.height.div_ceil(2).max(3),
            PromptSize::Full => area.height,
        };
        height.min(area.height)
    }

    fn content_rows(&self, width: u16) -> u16 {
        let width = usize::from(width.saturating_sub(2).max(1));
        self.textarea
            .lines()
            .iter()
            .map(|line| wrapped_rows(line, width))
            .sum()
    }
}

impl Widget for &PromptEditor {
    fn render(self, area: Rect, buffer: &mut Buffer) {
        Widget::render(&self.textarea, area, buffer);
    }
}

impl PromptEditor {
    pub(crate) fn render(&self, frame: &mut Frame, area: Rect) {
        frame.render_widget(self, area);
    }
}

fn wrapped_rows(line: &str, width: usize) -> u16 {
    let mut rows = 1u16;
    let mut used = 0usize;
    for character in line.chars() {
        let character_width = Span::raw(character.to_string()).width();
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
    use super::PromptEditor;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::layout::Rect;
    use ratatui_textarea::{CursorMove, TextArea};

    #[test]
    fn cjk_rows_and_size_cycle() {
        let mut textarea = TextArea::default();
        textarea.insert_str("你好世界");
        textarea.insert_newline();
        textarea.insert_str("中间");
        textarea.move_cursor(CursorMove::Top);
        let mut editor = PromptEditor::new(textarea);
        let area = Rect::new(0, 0, 6, 24);

        assert_eq!(editor.height(area), 5);

        let ctrl_e = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
        assert!(editor.handle_key(ctrl_e));
        assert_eq!(editor.height(area), 12);
        assert!(editor.handle_key(ctrl_e));
        assert_eq!(editor.height(area), 24);
        assert!(editor.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        assert_eq!(editor.height(area), 5);
    }
}
