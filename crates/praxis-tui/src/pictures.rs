//! The images of the full-screen timeline. The inline layout does not draw
//! images: a line of text stands for each.

use crate::{config::ImageMode, images::ImageRef};
use image::DynamicImage;
use ratatui::{buffer::Buffer, layout::Rect, widgets::StatefulWidget};
use ratatui_image::{
    Resize, StatefulImage,
    picker::{Picker, ProtocolType},
    protocol::StatefulProtocol,
};
use std::collections::{HashMap, HashSet, VecDeque};

const MAX_CACHED_FILES: usize = 24;
const MAX_DRAWN_SLOTS: usize = 24;
const MAX_RICH_IMAGES: usize = 128;
const MAX_RICH_FAILED: usize = 256;

fn promote_lru<K: Eq + std::hash::Hash + Clone>(
    order: &mut VecDeque<K>,
    used: &HashSet<K>,
    max_len: usize,
    mut remove: impl FnMut(&K),
) {
    if !used.is_empty() {
        order.retain(|k| !used.contains(k));
        for k in used {
            order.push_back(k.clone());
        }
    }
    while order.len() > max_len {
        let Some(front) = order.front() else {
            break;
        };
        if used.contains(front) {
            break;
        }
        if let Some(evicted) = order.pop_front() {
            remove(&evicted);
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct RichRequest {
    pub key: String,
    pub kind: String,
    pub source: String,
    pub dark: bool,
    pub fg: (u8, u8, u8),
    pub dpi: u32,
}

type DrawnSlot = (Rect, (u16, u16), StatefulProtocol);

pub struct Pictures {
    picker: Picker,
    detected: ProtocolType,
    off: bool,
    levels: HashMap<String, usize>,
    pub revision: usize,
    pub viewport_rows: u16,
    pub regions: Vec<(Rect, ImageRef)>,
    pub preview: Option<ImageRef>,
    pub feedback: Option<String>,
    clipboard: Option<arboard::Clipboard>,
    pub zoom: u16,
    pub offset: (u16, u16),
    files: HashMap<String, DynamicImage>,
    files_order: VecDeque<String>,
    drawn: HashMap<(u64, String), DrawnSlot>,
    drawn_order: VecDeque<(u64, String)>,
    /// The `(pane, sha)` slots drawn in the frame being painted.
    used: HashSet<(u64, String)>,
    used_files: HashSet<String>,
    asked: HashSet<String>,
    missing: Vec<String>,
    rich_refs: HashMap<String, ImageRef>,
    rich_images: HashMap<String, DynamicImage>,
    rich_sources: HashMap<String, String>,
    rich_order: VecDeque<String>,
    rich_failed: HashSet<String>,
    rich_failed_order: VecDeque<String>,
    rich_asked: HashSet<String>,
    rich_pending: Vec<RichRequest>,
}

impl Pictures {
    pub fn new() -> Self {
        Self {
            picker: Picker::halfblocks(),
            detected: ProtocolType::Halfblocks,
            off: false,
            levels: HashMap::new(),
            revision: 0,
            viewport_rows: 0,
            regions: Vec::new(),
            preview: None,
            feedback: None,
            clipboard: None,
            zoom: 1,
            offset: (0, 0),
            files: HashMap::new(),
            files_order: VecDeque::new(),
            drawn: HashMap::new(),
            drawn_order: VecDeque::new(),
            used: HashSet::new(),
            used_files: HashSet::new(),
            asked: HashSet::new(),
            missing: Vec::new(),
            rich_refs: HashMap::new(),
            rich_images: HashMap::new(),
            rich_sources: HashMap::new(),
            rich_order: VecDeque::new(),
            rich_failed: HashSet::new(),
            rich_failed_order: VecDeque::new(),
            rich_asked: HashSet::new(),
            rich_pending: Vec::new(),
        }
    }

    /// Ask the terminal which graphics protocol and font size it has, and
    /// use halfblocks when it does not answer. Called after raw mode starts
    /// and before events are read.
    pub fn detect(&mut self, mode: ImageMode) {
        if mode == ImageMode::Auto {
            self.picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
            self.detected = self.picker.protocol_type();
        }
        self.set(mode);
    }

    pub fn set(&mut self, mode: ImageMode) {
        self.revision += 1;
        self.off = mode == ImageMode::Off;
        self.picker.set_protocol_type(match mode {
            ImageMode::Auto => self.detected,
            ImageMode::Kitty => ProtocolType::Kitty,
            ImageMode::Sixel => ProtocolType::Sixel,
            ImageMode::Iterm2 => ProtocolType::Iterm2,
            _ => ProtocolType::Halfblocks,
        });
        self.drawn.clear();
        self.drawn_order.clear();
    }

    pub fn label(&self) -> String {
        if self.off {
            "off".into()
        } else {
            format!("{:?}", self.picker.protocol_type())
        }
    }

    pub fn is_off(&self) -> bool {
        self.off
    }

    pub fn supports_rich_images(&self) -> bool {
        !self.off
            && matches!(
                self.picker.protocol_type(),
                ProtocolType::Kitty | ProtocolType::Sixel | ProtocolType::Iterm2
            )
    }

    pub fn font_height(&self) -> u16 {
        self.picker.font_size().height
    }

    pub fn rich_image(&self, key: &str) -> Option<ImageRef> {
        self.rich_refs.get(key).cloned()
    }

    pub fn has_rich_image(&self, key: &str) -> bool {
        self.rich_images.contains_key(key)
    }

    pub fn rich_source(&self, key: &str) -> Option<String> {
        self.rich_sources.get(key).cloned()
    }

    pub fn is_rich_failed(&self, key: &str) -> bool {
        self.rich_failed.contains(key)
    }

    pub fn is_rich_asked(&self, key: &str) -> bool {
        self.rich_asked.contains(key)
    }

    pub fn queue_rich(&mut self, req: RichRequest) {
        if self.rich_refs.contains_key(&req.key) || self.rich_failed.contains(&req.key) {
            return;
        }
        if self.rich_asked.insert(req.key.clone()) {
            self.rich_sources
                .entry(req.key.clone())
                .or_insert_with(|| req.source.clone());
            self.rich_pending.push(req);
        }
    }

    pub fn take_rich_pending(&mut self) -> Vec<RichRequest> {
        std::mem::take(&mut self.rich_pending)
    }

    pub(super) fn cancel_rich_asked(&mut self, key: &str) {
        self.rich_asked.remove(key);
        self.rich_sources.remove(key);
    }

    pub fn insert_rich(&mut self, key: String, outcome: Option<(ImageRef, DynamicImage)>) {
        self.rich_asked.remove(&key);
        match outcome {
            Some((img_ref, img)) => {
                if !self.rich_refs.contains_key(&key) {
                    if self.rich_order.len() >= MAX_RICH_IMAGES
                        && let Some(oldest) = self.rich_order.pop_front()
                    {
                        self.rich_refs.remove(&oldest);
                        self.rich_images.remove(&oldest);
                        self.drawn.retain(|(_, sha), _| sha != &oldest);
                        self.drawn_order.retain(|(_, sha)| sha != &oldest);
                        self.rich_sources.remove(&oldest);
                    }
                    self.rich_order.push_back(key.clone());
                }
                self.rich_failed.remove(&key);
                self.rich_refs.insert(key.clone(), img_ref);
                self.rich_images.insert(key, img);
                self.revision += 1;
            }
            None => {
                self.rich_sources.remove(&key);
                if !self.rich_failed.contains(&key) {
                    if self.rich_failed_order.len() >= MAX_RICH_FAILED
                        && let Some(oldest) = self.rich_failed_order.pop_front()
                    {
                        self.rich_failed.remove(&oldest);
                    }
                    self.rich_failed_order.push_back(key.clone());
                    self.rich_failed.insert(key);
                }
            }
        }
    }

    /// Natural cell size for rendered formula/diagram images (rasterized >=2x for HiDPI),
    /// capped to the available column and row budget without inflating small formulas.
    pub fn inline_rich(&self, image: &ImageRef, cols: u16) -> (u16, u16) {
        if self.off || cols == 0 {
            return (0, 0);
        }
        let font = self.picker.font_size();
        let fw = f64::from(font.width.max(1));
        let fh = f64::from(font.height.max(1));
        let cap = [(self.viewport_rows / 2).clamp(3, 16), 40, 200]
            [self.levels.get(&image.sha256).copied().unwrap_or_default()];
        let nat_w = (f64::from(image.width) / (fw * 2.0)).ceil().max(1.0);
        let nat_h = (f64::from(image.height) / (fh * 2.0)).ceil().max(1.0);
        let scale = (f64::from(cols) / nat_w)
            .min(f64::from(cap) / nat_h)
            .min(1.0);
        (
            (nat_w * scale).ceil().clamp(1.0, f64::from(cols)) as u16,
            (nat_h * scale).ceil().clamp(1.0, f64::from(cap)) as u16,
        )
    }

    pub fn open(&mut self, image: ImageRef) {
        self.feedback = None;
        self.preview = Some(image);
        self.zoom = 1;
        self.offset = (0, 0);
    }

    pub fn open_cached(&mut self, sha256: &str) -> bool {
        let Some(file) = self
            .rich_images
            .get(sha256)
            .or_else(|| self.files.get(sha256))
        else {
            return false;
        };
        let (width, height) = (file.width(), file.height());
        let rich = self.rich_refs.get(sha256);
        let mime = rich.map_or_else(|| "image/png".into(), |r| r.mime.clone());
        let name = rich.and_then(|r| r.name.clone());
        self.open(ImageRef {
            sha256: sha256.to_owned(),
            mime,
            width,
            height,
            name,
        });
        true
    }

    pub fn export(&mut self, copy: bool, dir: &std::path::Path) -> crate::Result<String> {
        let image = self.preview.as_ref().ok_or("没有预览图片")?;
        let file = self
            .files
            .get(&image.sha256)
            .or_else(|| self.rich_images.get(&image.sha256))
            .ok_or("图片尚未加载")?;
        if copy {
            // X11 and Wayland clipboard owners must stay alive after set_image.
            let mut clipboard = arboard::Clipboard::new()?;
            clipboard.set_image(arboard::ImageData {
                width: file.width() as usize,
                height: file.height() as usize,
                bytes: file.to_rgba8().into_raw().into(),
            })?;
            self.clipboard = Some(clipboard);
            Ok("图片已复制".into())
        } else {
            let hash: String = image
                .sha256
                .chars()
                .filter(char::is_ascii_hexdigit)
                .take(12)
                .collect();
            let path = dir.join(format!("praxis-{hash}.png"));
            let mut out = std::io::BufWriter::new(std::fs::File::create_new(&path)?);
            file.write_to(&mut out, image::ImageFormat::Png)?;
            std::io::Write::flush(&mut out)?;
            Ok(format!("已保存 {}", path.display()))
        }
    }

    pub fn cycle(&mut self, image: &ImageRef) {
        self.revision += 1;
        let level = self.levels.entry(image.sha256.clone()).or_default();
        *level = (*level + 1) % 3;
    }

    pub fn size(&self, image: &ImageRef, cols: u16, rows: u16) -> (u16, u16) {
        if self.off || cols == 0 || rows == 0 {
            return (0, 0);
        }
        let font = self.picker.font_size();
        let (w, h) = (font.width, font.height);
        let ratio = image.width as f64 * h as f64 / (image.height as f64 * w as f64);
        let height = (cols as f64 / ratio).ceil().clamp(1., rows as f64) as u16;
        (
            (height as f64 * ratio).ceil().clamp(1., cols as f64) as u16,
            height,
        )
    }

    pub fn inline(&self, image: &ImageRef, cols: u16) -> (u16, u16) {
        let cap = [(self.viewport_rows / 2).clamp(3, 16), 40, 200]
            [self.levels.get(&image.sha256).copied().unwrap_or_default()];
        self.size(image, cols, cap)
    }

    /// The image files the last frame needed and did not have.
    pub fn take_missing(&mut self) -> Vec<String> {
        std::mem::take(&mut self.missing)
    }

    pub fn insert(&mut self, sha256: String, file: Option<DynamicImage>) {
        self.asked.remove(&sha256);
        if let Some(file) = file {
            self.files_order.retain(|k| k != &sha256);
            self.files_order.push_back(sha256.clone());
            self.files.insert(sha256, file);
        }
    }

    pub fn begin_frame(&mut self) {
        self.regions.clear();
    }

    pub fn frame_done(&mut self) {
        self.used.retain(|k| self.drawn.contains_key(k));
        self.used_files.retain(|k| self.files.contains_key(k));
        let drawn = &mut self.drawn;
        promote_lru(&mut self.drawn_order, &self.used, MAX_DRAWN_SLOTS, |k| {
            drawn.remove(k);
        });
        let files = &mut self.files;
        promote_lru(
            &mut self.files_order,
            &self.used_files,
            MAX_CACHED_FILES,
            |k| {
                files.remove(k);
            },
        );
        self.used.clear();
        self.used_files.clear();
    }

    // Visible region in cells of the complete fitted image (pane 0 = chat timeline).
    pub fn draw(
        &mut self,
        image: &ImageRef,
        area: Rect,
        full: (u16, u16),
        offset: (u16, u16),
        buffer: &mut Buffer,
    ) {
        self.draw_pane(0, image, area, full, offset, buffer);
    }

    pub fn draw_pane(
        &mut self,
        pane: u64,
        image: &ImageRef,
        area: Rect,
        full: (u16, u16),
        offset: (u16, u16),
        buffer: &mut Buffer,
    ) {
        let sha = &image.sha256;
        let key = (pane, sha.clone());
        let Some(file) = self.files.get(sha).or_else(|| self.rich_images.get(sha)) else {
            if self.asked.insert(sha.clone()) {
                self.missing.push(sha.clone());
            }
            return;
        };
        if self.files.contains_key(sha) {
            self.used_files.insert(sha.clone());
        }
        self.used.insert(key.clone());
        let clip = Rect::new(offset.0, offset.1, area.width, area.height);
        if self
            .drawn
            .get(&key)
            .is_none_or(|(last, size, _)| *last != clip || *size != full)
        {
            let px =
                |v: u16, n: u16, len: u32| (u64::from(v) * u64::from(len) / u64::from(n)) as u32;
            let x = px(clip.x, full.0, image.width);
            let y = px(clip.y, full.1, image.height);
            let w = px(clip.right(), full.0, image.width)
                .saturating_sub(x)
                .max(1);
            let h = px(clip.bottom(), full.1, image.height)
                .saturating_sub(y)
                .max(1);
            let view = if x == 0 && y == 0 && w == file.width() && h == file.height() {
                file.clone()
            } else {
                file.crop_imm(x, y, w, h)
            };
            let protocol = self.picker.new_resize_protocol(view);
            if !self.drawn.contains_key(&key) {
                self.drawn_order.push_back(key.clone());
            }
            self.drawn.insert(key.clone(), (clip, full, protocol));
        }
        let (_, _, protocol) = self.drawn.get_mut(&key).unwrap();
        StatefulImage::default()
            .resize(Resize::Scale(None))
            .render(area, buffer, protocol);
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
    fn a_partial_preview_keeps_the_visible_half() {
        let mut pics = Pictures::new();
        let im = image("ab12");
        let pixels = image::RgbImage::from_fn(8, 8, |_, y| {
            if y < 4 {
                image::Rgb([255, 0, 0])
            } else {
                image::Rgb([0, 0, 255])
            }
        });
        pics.insert(im.sha256.clone(), Some(pixels.into()));
        pics.open(im.clone());
        let temp = tempfile::tempdir().unwrap();
        pics.export(false, temp.path()).unwrap();
        let saved = image::open(temp.path().join("praxis-ab12.png")).unwrap();
        assert_eq!(saved.to_rgb8()[(0, 7)], image::Rgb([0, 0, 255]));
        assert!(pics.export(false, temp.path()).is_err());
        let rect = Rect::new(0, 0, 8, 2);
        let mut buf = Buffer::empty(rect);
        for (skip, color) in [
            (0, ratatui::style::Color::Rgb(255, 0, 0)),
            (2, ratatui::style::Color::Rgb(0, 0, 255)),
        ] {
            pics.draw(&im, rect, (8, 4), (0, skip), &mut buf);
            assert_eq!(buf[(1, 0)].fg, color);
        }
    }

    #[test]
    fn a_failed_fetch_is_not_cached_and_is_asked_again() {
        let mut pictures = Pictures::new();
        let image = image("sha");
        let area = Rect::new(0, 0, 10, 10);
        let mut buffer = Buffer::empty(area);
        pictures.draw(&image, area, (10, 10), (0, 0), &mut buffer);
        assert_eq!(pictures.take_missing(), vec!["sha"]);
        pictures.insert("sha".to_owned(), None);
        assert!(!pictures.files.contains_key("sha"));
        let mut buffer = Buffer::empty(area);
        pictures.draw(&image, area, (10, 10), (0, 0), &mut buffer);
        assert_eq!(pictures.take_missing(), vec!["sha"]);
    }

    #[test]
    fn rich_cache_and_failures_evict_fifo_and_drop_failed_sources() {
        let mut pics = Pictures::new();
        let req = |k: &str| RichRequest {
            key: k.to_owned(),
            kind: "latex".into(),
            source: format!("x_{k}"),
            dark: true,
            fg: (0xE3, 0xE8, 0xEF),
            dpi: 240,
        };
        // Failures drop rich_sources, skip revision bump, and evict only oldest past cap.
        for i in 0..=MAX_RICH_FAILED {
            let k = format!("f{i}");
            pics.queue_rich(req(&k));
            let rev = pics.revision;
            pics.insert_rich(k.clone(), None);
            assert_eq!(pics.revision, rev);
            assert!(pics.rich_source(&k).is_none());
        }
        assert_eq!(pics.rich_failed.len(), MAX_RICH_FAILED);
        assert!(!pics.rich_failed.contains("f0"));
        assert!(pics.rich_failed.contains(&format!("f{MAX_RICH_FAILED}")));

        // Success cache evicts oldest image together with its source.
        for i in 0..=MAX_RICH_IMAGES {
            let k = format!("ok{i}");
            pics.queue_rich(req(&k));
            pics.insert_rich(k.clone(), Some((image(&k), DynamicImage::new_rgba8(8, 8))));
        }
        assert_eq!(pics.rich_images.len(), MAX_RICH_IMAGES);
        assert!(pics.rich_image("ok0").is_none());
        assert!(pics.rich_source("ok0").is_none());
        assert!(pics.rich_image(&format!("ok{MAX_RICH_IMAGES}")).is_some());
        assert!(pics.rich_source(&format!("ok{MAX_RICH_IMAGES}")).is_some());
    }
}
