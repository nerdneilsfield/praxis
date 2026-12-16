//! The images of the full-screen timeline. The inline layout does not draw
//! images: a line of text stands for each.

use crate::images::ImageRef;
use ratatui::{buffer::Buffer, layout::Rect, widgets::StatefulWidget};
use ratatui_image::{StatefulImage, picker::Picker, protocol::StatefulProtocol};
use std::collections::{HashMap, HashSet};

/// Rows the timeline keeps free below a message for each of its images.
pub const ROWS: u16 = 10;
/// Columns an image is at most drawn in.
const COLUMNS: u16 = 60;
/// How many image files are kept while they are not on screen.
const KEPT_FILES: usize = 32;

pub struct Pictures {
    picker: Picker,
    /// Image files by content hash, as the daemon has them.
    files: HashMap<String, Vec<u8>>,
    /// Decoded for drawing, only while on screen. `None` is a file that does
    /// not decode.
    drawn: HashMap<String, Option<StatefulProtocol>>,
    /// The hashes drawn in the frame being painted.
    used: HashSet<String>,
    asked: HashSet<String>,
    missing: Vec<String>,
}

impl Pictures {
    pub fn new() -> Self {
        Self {
            picker: Picker::halfblocks(),
            files: HashMap::new(),
            drawn: HashMap::new(),
            used: HashSet::new(),
            asked: HashSet::new(),
            missing: Vec::new(),
        }
    }

    /// Ask the terminal which graphics protocol and font size it has, and
    /// use halfblocks when it does not answer. Called after raw mode starts
    /// and before events are read.
    pub fn detect(&mut self) {
        self.picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    }

    /// The image files the last frame needed and did not have.
    pub fn take_missing(&mut self) -> Vec<String> {
        std::mem::take(&mut self.missing)
    }

    /// An image file arrived; an empty one stands for a failed fetch, so it
    /// is not cached and the next frame asks for it again.
    pub fn insert(&mut self, sha256: String, file: Vec<u8>) {
        if file.is_empty() {
            self.asked.remove(&sha256);
            return;
        }
        self.files.insert(sha256, file);
    }

    /// The frame is painted: what was not drawn in it is let go.
    pub fn frame_done(&mut self) {
        let used = std::mem::take(&mut self.used);
        self.drawn.retain(|sha, _| used.contains(sha));
        if self.files.len() > KEPT_FILES {
            self.files.retain(|sha, _| used.contains(sha));
            self.asked.retain(|sha| self.files.contains_key(sha));
        }
    }

    pub fn draw(&mut self, image: &ImageRef, area: Rect, buffer: &mut Buffer) {
        let sha = &image.sha256;
        self.used.insert(sha.clone());
        if !self.drawn.contains_key(sha) {
            let Some(file) = self.files.get(sha) else {
                if self.asked.insert(sha.clone()) {
                    self.missing.push(sha.clone());
                }
                return;
            };
            let decoded = image::load_from_memory(file)
                .ok()
                .map(|decoded| self.picker.new_resize_protocol(decoded));
            self.drawn.insert(sha.clone(), decoded);
        }
        if let Some(protocol) = self.drawn.get_mut(sha).and_then(Option::as_mut) {
            let area = Rect::new(area.x, area.y, area.width.min(COLUMNS), area.height);
            StatefulImage::default().render(area, buffer, protocol);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(sha: &str) -> ImageRef {
        ImageRef {
            sha256: sha.to_owned(),
            mime: "image/png".to_owned(),
            width: 8,
            height: 8,
            name: None,
        }
    }

    #[test]
    fn a_failed_fetch_is_not_cached_and_is_asked_again() {
        let mut pictures = Pictures::new();
        let image = image("sha");
        let area = Rect::new(0, 0, 10, 10);
        let mut buffer = Buffer::empty(area);
        pictures.draw(&image, area, &mut buffer);
        assert_eq!(pictures.take_missing(), vec!["sha"]);
        pictures.insert("sha".to_owned(), Vec::new());
        assert!(!pictures.files.contains_key("sha"));
        let mut buffer = Buffer::empty(area);
        pictures.draw(&image, area, &mut buffer);
        assert_eq!(pictures.take_missing(), vec!["sha"]);
    }
}
