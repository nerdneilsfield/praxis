//! Colors for text drawn over the terminal's own background. Nothing here
//! fills a background except code blocks, surfaces and selected items, and
//! each of those pairs its background with a readable foreground, so the
//! conversation looks right on light and dark terminals alike.

use crate::config::TuiTheme;
use ratatui::style::{Color, Modifier, Style};
#[cfg(not(test))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::{sync::LazyLock, time::Duration};
use tui_markdown::CodeTheme;

/// The colors of marks and identifiers. Each has a pale shade for dark
/// terminals and a deep one for light terminals. `violet` is the identifier
/// color: inline code, paths, branches, model mode.
pub struct Palette {
    pub accent: Color,
    pub violet: Color,
    pub ok: Color,
    pub warn: Color,
    pub error: Color,
}

const ON_DARK: Palette = Palette {
    accent: Color::Rgb(0x70, 0xD8, 0xDC),
    violet: Color::Rgb(0xC3, 0xAF, 0xFC),
    ok: Color::Rgb(0x7A, 0xDA, 0xA4),
    warn: Color::Rgb(0xF2, 0xBC, 0x69),
    error: Color::Rgb(0xFF, 0x94, 0x9A),
};

const ON_LIGHT: Palette = Palette {
    accent: Color::Rgb(0x00, 0x68, 0x73),
    violet: Color::Rgb(0x64, 0x44, 0x9D),
    ok: Color::Rgb(0x14, 0x68, 0x39),
    warn: Color::Rgb(0x8D, 0x50, 0x05),
    error: Color::Rgb(0xAC, 0x30, 0x39),
};

static DARK_CODE: LazyLock<CodeTheme> =
    LazyLock::new(|| CodeTheme::from_textmate(include_str!("theme/dark.tmTheme")).unwrap());
static LIGHT_CODE: LazyLock<CodeTheme> =
    LazyLock::new(|| CodeTheme::from_textmate(include_str!("theme/light.tmTheme")).unwrap());

// Parallel render tests exercise both palettes in the same process.
#[cfg(test)]
thread_local! { static LIGHT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
#[cfg(not(test))]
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
    #[cfg(test)]
    LIGHT.set(light);
    #[cfg(not(test))]
    LIGHT.store(light, Ordering::Relaxed);
}

fn light() -> bool {
    #[cfg(test)]
    {
        LIGHT.get()
    }
    #[cfg(not(test))]
    {
        LIGHT.load(Ordering::Relaxed)
    }
}

pub fn palette() -> &'static Palette {
    if light() { &ON_LIGHT } else { &ON_DARK }
}

/// The background of a surface: a user block, the input box and fenced
/// code all share it.
pub fn code_bg() -> Color {
    if light() {
        Color::Rgb(0xEE, 0xF2, 0xF6)
    } else {
        Color::Rgb(0x20, 0x26, 0x30)
    }
}

/// The background of the selected surface: the active tab, the list cursor,
/// the focused input.
pub fn selected_surface() -> Color {
    if light() {
        Color::Rgb(0xE2, 0xF1, 0xF2)
    } else {
        Color::Rgb(0x19, 0x3B, 0x43)
    }
}

/// The color of a divider between the sidebar and the list preview. It
/// carries no text.
pub fn divider_color() -> Color {
    if light() {
        Color::Rgb(0xD6, 0xDD, 0xE4)
    } else {
        Color::Rgb(0x39, 0x41, 0x50)
    }
}

/// The text color of a region that has an explicit background.
pub fn body_fg() -> Color {
    if light() {
        Color::Rgb(0x20, 0x28, 0x32)
    } else {
        Color::Rgb(0xE3, 0xE8, 0xEF)
    }
}

pub fn body_fg_rgb() -> (u8, u8, u8) {
    match body_fg() {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (0xE3, 0xE8, 0xEF),
    }
}

/// Secondary text: time, exit duration, path prefix, inactive tab. A real
/// color, so it stays readable on light terminals where DIM would print
/// gray on a dark cell.
pub fn secondary_fg() -> Color {
    if light() {
        Color::Rgb(0x56, 0x62, 0x73)
    } else {
        Color::Rgb(0xA2, 0xAD, 0xBD)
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
    Style::default().fg(secondary_fg())
}

/// A surface with its background and readable text on it.
pub fn surface() -> Style {
    Style::default().bg(code_bg()).fg(body_fg())
}

/// The selected surface: background, readable text and bold, so the
/// selection is also visible without color.
pub fn selected_bg() -> Style {
    Style::default().bg(selected_surface()).fg(body_fg())
}

/// A sidebar or list boundary.
pub fn divider() -> Style {
    Style::default().fg(divider_color())
}

pub fn accent() -> Style {
    Style::default().fg(palette().accent)
}

pub fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

pub fn is_light() -> bool {
    light()
}

pub fn fg(color: Color) -> Style {
    Style::default().fg(color)
}

pub fn selected() -> Style {
    selected_bg().add_modifier(Modifier::BOLD)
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
