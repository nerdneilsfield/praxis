//! Colors for text drawn over the terminal's own background. Nothing here
//! fills a background except code blocks, so the conversation looks right on
//! light and dark terminals alike.

use crate::config::TuiTheme;
use ratatui::style::{Color, Modifier, Style};
use std::{
    sync::{
        LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tui_markdown::CodeTheme;

/// The colors of text, from the traditional Japanese palette. Each has a
/// pale shade for dark terminals and a deep one for light terminals.
pub struct Palette {
    pub accent: Color,
    pub violet: Color,
    pub ok: Color,
    pub warn: Color,
    pub error: Color,
}

/// 白群, 藤紫, 若竹, 芥子 and 今様色.
const ON_DARK: Palette = Palette {
    accent: Color::Rgb(131, 204, 210),
    violet: Color::Rgb(165, 154, 202),
    ok: Color::Rgb(104, 190, 141),
    warn: Color::Rgb(208, 175, 76),
    error: Color::Rgb(208, 87, 107),
};

/// 納戸色, 菫色, 常磐色, 琥珀色 and 臙脂.
const ON_LIGHT: Palette = Palette {
    accent: Color::Rgb(0, 136, 153),
    violet: Color::Rgb(112, 88, 163),
    ok: Color::Rgb(0, 123, 67),
    warn: Color::Rgb(191, 120, 62),
    error: Color::Rgb(185, 64, 71),
};

static DARK_CODE: LazyLock<CodeTheme> =
    LazyLock::new(|| CodeTheme::from_textmate(include_str!("theme/dark.tmTheme")).unwrap());
static LIGHT_CODE: LazyLock<CodeTheme> =
    LazyLock::new(|| CodeTheme::from_textmate(include_str!("theme/light.tmTheme")).unwrap());

static LIGHT: AtomicBool = AtomicBool::new(false);

/// Choose the palette for the whole process. `Auto` asks the terminal for its
/// background (OSC 11) and falls back to dark when it does not answer. Call it
/// before raw mode: the reply is read from the terminal.
pub fn init(setting: TuiTheme) {
    let light = match setting {
        TuiTheme::Dark => false,
        TuiTheme::Light => true,
        TuiTheme::Auto => {
            let mut options = terminal_colorsaurus::QueryOptions::default();
            options.timeout = Duration::from_millis(200);
            terminal_colorsaurus::background_color(options)
                .is_ok_and(|color| color.perceived_lightness() > 0.5)
        }
    };
    LIGHT.store(light, Ordering::Relaxed);
}

fn light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

pub fn palette() -> &'static Palette {
    if light() { &ON_LIGHT } else { &ON_DARK }
}

pub fn code_bg() -> Color {
    if light() {
        Color::Rgb(242, 239, 230)
    } else {
        Color::Rgb(34, 39, 51)
    }
}

/// The syntax highlighting theme of code blocks, readable on `code_bg`.
pub fn code_theme() -> CodeTheme {
    if light() {
        LIGHT_CODE.clone()
    } else {
        DARK_CODE.clone()
    }
}

pub fn muted() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}

pub fn accent() -> Style {
    Style::default().fg(palette().accent)
}

pub fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

pub fn fg(color: Color) -> Style {
    Style::default().fg(color)
}

pub fn selected() -> Style {
    accent().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
}

pub fn diff_color(line: &str) -> Style {
    match line.as_bytes().first() {
        Some(b'+') => fg(palette().ok),
        Some(b'-') => fg(palette().error),
        Some(b'@') => fg(palette().violet),
        _ => Style::default(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bundled_code_themes_parse() {
        std::sync::LazyLock::force(&super::DARK_CODE);
        std::sync::LazyLock::force(&super::LIGHT_CODE);
    }
}
