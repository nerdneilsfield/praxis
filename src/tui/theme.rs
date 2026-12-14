use ratatui::style::Color;

pub const BG: Color = Color::Rgb(16, 20, 30);
pub const PANEL: Color = Color::Rgb(25, 31, 45);
pub const RAISED: Color = Color::Rgb(35, 43, 61);
pub const EDGE: Color = Color::Rgb(76, 92, 119);
pub const TEXT: Color = Color::Rgb(228, 234, 245);
pub const MUTED: Color = Color::Rgb(158, 173, 198);
pub const ACCENT: Color = Color::Rgb(105, 229, 202);
pub const VIOLET: Color = Color::Rgb(192, 172, 255);
pub const OK: Color = Color::Rgb(151, 221, 151);
pub const WARN: Color = Color::Rgb(255, 199, 119);
pub const ERROR: Color = Color::Rgb(255, 136, 151);
pub const SELECT: Color = Color::Rgb(31, 72, 77);
pub const INK: Color = BG;
pub const SKY: Color = Color::Rgb(143, 205, 236);

pub fn output_color(line: &str) -> Color {
    match line.as_bytes().first() {
        Some(b'+') => OK,
        Some(b'-') => ERROR,
        Some(b'@') => VIOLET,
        _ => TEXT,
    }
}
