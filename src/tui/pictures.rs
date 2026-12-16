//! The images of the full-screen timeline. The inline layout does not draw
//! images: a line of text stands for each.

use crate::images::ImageRef;
use ratatui::{buffer::Buffer, layout::Rect, widgets::StatefulWidget};
use ratatui_image::{
    StatefulImage,
    picker::{Picker, ProtocolType},
    protocol::StatefulProtocol,
};
use std::{collections::HashMap, path::PathBuf};

/// Rows the timeline keeps free below a message for each of its images.
pub const ROWS: u16 = 10;
/// Columns an image is at most drawn in.
const COLUMNS: u16 = 60;

pub struct Pictures {
    picker: Picker,
    state_dir: PathBuf,
    /// By content hash. `None` is a blob that could not be read or decoded.
    loaded: HashMap<String, Option<StatefulProtocol>>,
}

impl Pictures {
    pub fn new(state_dir: PathBuf) -> Self {
        Self {
            picker: Picker::halfblocks(),
            state_dir,
            loaded: HashMap::new(),
        }
    }

    /// Pick the graphics protocol of the terminal: the one its environment
    /// names, confirmed by the font size it reports, and halfblocks when it
    /// names none. Called after raw mode starts and before events are read.
    pub fn detect(&mut self) {
        if let Some(protocol) = protocol_from_env(|name| std::env::var(name).ok()) {
            let mut picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
            picker.set_protocol_type(protocol);
            self.picker = picker;
        }
    }

    pub fn draw(&mut self, image: &ImageRef, area: Rect, buffer: &mut Buffer) {
        let Self {
            picker,
            state_dir,
            loaded,
        } = self;
        let entry = loaded.entry(image.sha256.clone()).or_insert_with(|| {
            let decoded = image::ImageReader::open(image.path(state_dir))
                .ok()?
                .decode()
                .ok()?;
            Some(picker.new_resize_protocol(decoded))
        });
        if let Some(protocol) = entry {
            let area = Rect::new(area.x, area.y, area.width.min(COLUMNS), area.height);
            StatefulImage::default().render(area, buffer, protocol);
        }
    }
}

fn protocol_from_env(var: impl Fn(&str) -> Option<String>) -> Option<ProtocolType> {
    let lower = |name| var(name).unwrap_or_default().to_ascii_lowercase();
    let (term, program, lc) = (lower("TERM"), lower("TERM_PROGRAM"), lower("LC_TERMINAL"));
    if program.contains("wezterm") || lc.contains("wezterm") {
        Some(ProtocolType::Iterm2)
    } else if var("KITTY_WINDOW_ID").is_some()
        || term.contains("kitty")
        || program.contains("ghostty")
        || program.contains("kitty")
    {
        Some(ProtocolType::Kitty)
    } else if program.contains("iterm") || lc.contains("iterm") {
        Some(ProtocolType::Iterm2)
    } else if term.starts_with("foot") || term.contains("sixel") {
        Some(ProtocolType::Sixel)
    } else {
        None
    }
}
