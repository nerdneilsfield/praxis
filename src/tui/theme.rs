//! Colors for text drawn over the terminal's own background. Nothing here
//! fills a background except code blocks, so the conversation looks right on
//! light and dark terminals alike.

use crate::config::TuiTheme;
use ratatui::style::{Color, Modifier, Style};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tui_markdown::BuiltinCodeTheme;

pub const ACCENT: Color = Color::Rgb(60, 190, 170);
pub const VIOLET: Color = Color::Rgb(160, 140, 230);
pub const OK: Color = Color::Rgb(90, 180, 90);
pub const WARN: Color = Color::Rgb(220, 160, 60);
pub const ERROR: Color = Color::Rgb(230, 90, 110);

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

pub fn code_bg() -> Color {
    if light() {
        Color::Rgb(232, 235, 242)
    } else {
        Color::Rgb(40, 44, 56)
    }
}

/// The syntax highlighting theme of code blocks, readable on `code_bg`.
pub fn code_theme() -> BuiltinCodeTheme {
    if light() {
        BuiltinCodeTheme::InspiredGitHub
    } else {
        BuiltinCodeTheme::Base16OceanDark
    }
}

pub fn muted() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}

pub fn accent() -> Style {
    Style::default().fg(ACCENT)
}

pub fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

pub fn fg(color: Color) -> Style {
    Style::default().fg(color)
}

pub fn selected() -> Style {
    Style::default().add_modifier(Modifier::REVERSED)
}

pub fn diff_color(line: &str) -> Style {
    match line.as_bytes().first() {
        Some(b'+') => fg(OK),
        Some(b'-') => fg(ERROR),
        Some(b'@') => fg(VIOLET),
        _ => Style::default(),
    }
}
