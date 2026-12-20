//! Pure-Rust vector SVG and high-resolution PNG rendering for Mermaid and Vega-Lite diagrams.
//!
//! Layout comes from the vendored `mermaid-to-svg` crate (for Mermaid diagrams) and
//! [`super::chart_svg`] (for Vega-Lite and Mermaid `pie`/`xychart-beta` bar charts).
//! Rasterization uses `resvg` 0.51 with system font fallback for CJK labels and no
//! external image/file/network resolvers so untrusted diagram source stays hermetic.

use super::{chart_svg, latex_image};
use crate::{Result, images::ImageRef};
use image::DynamicImage;
use mermaid_to_svg::render_mermaid_to_svg;
use resvg::{tiny_skia, usvg};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fs,
    io::Write,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        mpsc::{Receiver, Sender, channel},
    },
    thread,
};

/// Default PNG raster scale (at least 2x for crisp HiDPI viewing).
pub(super) const DEFAULT_PNG_SCALE: f32 = 2.0;
/// Minimum PNG width so small diagrams stay readable in OS viewers and terminal previews.
const MIN_PNG_WIDTH_PX: u32 = 1280;
/// Smaller floor for inline chat diagrams so small figures aren't inflated needlessly.
const MIN_INLINE_WIDTH_PX: u32 = 720;
const VECTOR_WORKERS: usize = 2;
const LATEX_WORKERS: usize = 2;
const MAX_QUEUED_JOBS: usize = 32;
/// Hard ceiling on output area (32 MP) and per-axis dimension to bound memory.
const MAX_OUTPUT_MEGAPIXELS: f32 = 32.0;
const MAX_OUTPUT_DIMENSION: u32 = 8192;
/// Guard against pathologically huge diagram source strings.
const MAX_SOURCE_BYTES: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum DiagramAction {
    /// Decode rendered PNG into a `DynamicImage` for terminal preview.
    Preview,
    /// Render inline conversation media (`mermaid`, `vega-lite`, `latex`, or `svg`) without touching hints.
    Inline,
    /// Write high-res PNG (`praxis-<hash12>.png`) without overwriting.
    SavePng,
    /// Write self-contained SVG (`praxis-<hash12>.svg`) without overwriting.
    SaveSvg,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct DiagramJob {
    pub tab: u64,
    pub kind: String,
    pub source: String,
    pub dark: bool,
    pub fg: (u8, u8, u8),
    pub dpi: u32,
    pub action: DiagramAction,
    pub dir: PathBuf,
}

pub(super) struct DiagramResult {
    pub tab: u64,
    pub key: String,
    pub action: DiagramAction,
    pub outcome: std::result::Result<DiagramOutput, String>,
}

pub(super) enum DiagramOutput {
    Preview(ImageRef, DynamicImage),
    Saved(String),
    Dropped,
}

pub(super) fn source_hash12(source: &str) -> String {
    let digest = format!("{:x}", Sha256::digest(source.as_bytes()));
    digest[..12].to_owned()
}

pub(super) fn render_key(kind: &str, source: &str, dark: bool) -> String {
    let mode = if dark { "dark" } else { "light" };
    let mut hasher = Sha256::new();
    hasher.update(kind.as_bytes());
    hasher.update(b"\0");
    hasher.update(mode.as_bytes());
    hasher.update(b"\0");
    hasher.update(source.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn chart_has_bar_in_xychart(source: &str) -> bool {
    let trimmed = source.trim_start();
    trimmed.starts_with("xychart-beta")
        && source
            .lines()
            .any(|line| line.trim_start().starts_with("bar "))
}

/// Produce a self-contained SVG string with no external resource references.
pub(super) fn render_svg(
    kind: &str,
    source: &str,
    dark: bool,
) -> std::result::Result<String, String> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(format!("图表源码超出 {} KiB 上限", MAX_SOURCE_BYTES / 1024));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        if kind != "mermaid" {
            return chart_svg::render_svg(kind, source, dark)
                .ok_or_else(|| "不支持的 Vega-Lite 图表或语法错误".to_owned());
        }
        // mermaid-to-svg ignores `bar` series in xychart-beta; route those through chart_svg.
        if chart_has_bar_in_xychart(source)
            && let Some(svg) = chart_svg::render_svg(kind, source, dark)
        {
            return Ok(svg);
        }
        let theme = super::diagram::mermaid_theme(dark);
        render_mermaid_to_svg(source, Some(&theme)).map_err(|e| e.to_string())
    }));
    let svg = match result {
        Ok(inner) => inner?,
        Err(_) => return Err("图表布局引擎发生内部异常".into()),
    };
    let svg = ensure_self_contained_svg(&svg, dark);
    if !svg.contains("<svg") {
        return Err("生成的 SVG 无效".into());
    }
    Ok(svg)
}

fn is_external_ref(value: &str) -> bool {
    let trimmed = value.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || lower.starts_with("//")
}

fn style_has_external_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find("url(") {
        let after = rest[pos + 4..].trim_start().trim_start_matches(['"', '\'']);
        if is_external_ref(after) {
            return true;
        }
        rest = &rest[pos + 4..];
    }
    false
}

/// Remove external resource attributes (`href`/`xlink:href` and external CSS `url(...)`)
/// inside XML tags while leaving visible text nodes and `xmlns` declarations verbatim.
fn strip_external_resource_refs(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let tag_start = &rest[lt..];
        if tag_start.starts_with("<!--")
            && let Some(end) = tag_start.find("-->")
        {
            out.push_str(&tag_start[..end + 3]);
            rest = &tag_start[end + 3..];
            continue;
        }
        if tag_start.starts_with("<?") || tag_start.starts_with("<!") {
            let Some(gt) = tag_start.find('>') else {
                out.push_str(tag_start);
                return out;
            };
            out.push_str(&tag_start[..=gt]);
            rest = &tag_start[gt + 1..];
            continue;
        }
        let mut quote = None;
        let mut end = None;
        for (idx, ch) in tag_start.char_indices() {
            match quote {
                Some(q) if ch == q => quote = None,
                None if ch == '"' || ch == '\'' => quote = Some(ch),
                None if ch == '>' => {
                    end = Some(idx);
                    break;
                }
                _ => {}
            }
        }
        let Some(gt) = end else {
            out.push_str(tag_start);
            return out;
        };
        let tag = &tag_start[..=gt];
        out.push_str(&sanitize_tag_attrs(tag));
        rest = &tag_start[gt + 1..];
    }
    out.push_str(rest);
    out
}

fn sanitize_tag_attrs(tag: &str) -> String {
    if tag.starts_with("</") {
        return tag.to_owned();
    }
    let inner = &tag[1..tag.len() - 1];
    let (body, self_closing) = match inner.strip_suffix('/') {
        Some(stripped) => (stripped, true),
        None => (inner, false),
    };
    let name_end = body
        .find(|c: char| c.is_ascii_whitespace())
        .unwrap_or(body.len());
    let mut out = String::with_capacity(tag.len());
    out.push('<');
    out.push_str(&body[..name_end]);
    let mut cursor = &body[name_end..];
    while !cursor.is_empty() {
        let ws_end = cursor
            .find(|c: char| !c.is_ascii_whitespace())
            .unwrap_or(cursor.len());
        let ws = &cursor[..ws_end];
        cursor = &cursor[ws_end..];
        if cursor.is_empty() {
            out.push_str(ws);
            break;
        }
        let attr_end = cursor
            .find(|c: char| c == '=' || c.is_ascii_whitespace())
            .unwrap_or(cursor.len());
        let name = &cursor[..attr_end];
        cursor = &cursor[attr_end..];
        let after_name = cursor.trim_start();
        let Some(after_eq) = after_name.strip_prefix('=') else {
            out.push_str(ws);
            out.push_str(name);
            continue;
        };
        let after_eq = after_eq.trim_start();
        let Some(q) = after_eq.chars().next().filter(|&c| c == '"' || c == '\'') else {
            out.push_str(ws);
            out.push_str(name);
            out.push('=');
            cursor = after_eq;
            continue;
        };
        let val_rest = &after_eq[q.len_utf8()..];
        let Some(close) = val_rest.find(q) else {
            out.push_str(ws);
            out.push_str(name);
            out.push('=');
            out.push_str(after_eq);
            break;
        };
        let value = &val_rest[..close];
        let drop_attr = ((name.eq_ignore_ascii_case("href")
            || name.eq_ignore_ascii_case("xlink:href"))
            && is_external_ref(value))
            || (name.eq_ignore_ascii_case("style") && style_has_external_url(value));
        if !drop_attr {
            out.push_str(ws);
            out.push_str(name);
            out.push('=');
            out.push(q);
            out.push_str(value);
            out.push(q);
        }
        cursor = &val_rest[close + q.len_utf8()..];
    }
    if self_closing {
        out.push('/');
    }
    out.push('>');
    out
}

/// Ensure the emitted SVG has an explicit CJK-friendly font stack and no external hrefs.
fn ensure_self_contained_svg(svg: &str, dark: bool) -> String {
    let bg = if dark { "#202630" } else { "#EEF2F6" };
    let sanitized = strip_external_resource_refs(svg);
    // mermaid-to-svg emits a fixed light edge-label pill and Latin-only font stack.
    let pill = if dark {
        r#"fill="rgba(32,38,48,0.92)""#
    } else {
        r#"fill="rgba(238,242,246,0.92)""#
    };
    let sanitized = sanitized
        .replace(r#"fill="rgba(232,232,232,0.8)""#, pill)
        .replace(
            r#"font-family="Trebuchet MS, verdana, arial, sans-serif""#,
            r#"font-family="PingFang SC, Hiragino Sans GB, Noto Sans CJK SC, Microsoft YaHei, Trebuchet MS, sans-serif""#,
        );
    // Guarantee an explicit background rect isn't missing in viewers that default to transparent.
    if sanitized.contains("background:") || sanitized.contains("<rect ") {
        sanitized
    } else if let Some(pos) = sanitized.find('>') {
        let mut out = String::with_capacity(sanitized.len() + 64);
        out.push_str(&sanitized[..=pos]);
        out.push_str(&format!(
            r#"<rect width="100%" height="100%" fill="{bg}"/>"#
        ));
        out.push_str(&sanitized[pos + 1..]);
        out
    } else {
        sanitized
    }
}

struct FontCache {
    db: Arc<usvg::fontdb::Database>,
    family: String,
}

fn font_cache() -> &'static FontCache {
    static CACHE: OnceLock<FontCache> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        let preferred = [
            "PingFang SC",
            "Hiragino Sans GB",
            "Noto Sans CJK SC",
            "Noto Sans SC",
            "Microsoft YaHei",
            "WenQuanYi Zen Hei",
            "Arial Unicode MS",
        ];
        let mut chosen = None;
        for name in preferred {
            let exists = db.faces().any(|f| {
                f.families
                    .iter()
                    .any(|(fam, _)| fam.eq_ignore_ascii_case(name))
            });
            if exists {
                chosen = Some(name.to_owned());
                break;
            }
        }
        let family = chosen
            .or_else(|| {
                db.faces()
                    .next()
                    .and_then(|f| f.families.first().map(|(n, _)| n.clone()))
            })
            .unwrap_or_else(|| "sans-serif".into());
        db.set_sans_serif_family(&family);
        db.set_serif_family(&family);
        db.set_monospace_family(&family);
        FontCache {
            db: Arc::new(db),
            family,
        }
    })
}

fn compute_png_size(base_w: f32, base_h: f32, scale: f32, min_width_px: u32) -> (u32, u32) {
    let mut s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        DEFAULT_PNG_SCALE
    };
    if min_width_px > 0 {
        let min_s = min_width_px as f32 / base_w;
        if min_s.is_finite() && min_s > s {
            s = min_s;
        }
    }
    let max_area = MAX_OUTPUT_MEGAPIXELS * 1_000_000.0;
    let area = (base_w * s) * (base_h * s);
    if area > max_area {
        s *= (max_area / area).sqrt();
    }
    let mut w = ((base_w * s).floor() as u32).clamp(1, MAX_OUTPUT_DIMENSION);
    let mut h = ((base_h * s).floor() as u32).clamp(1, MAX_OUTPUT_DIMENSION);
    let area_cap = (MAX_OUTPUT_MEGAPIXELS * 1_000_000.0) as u64;
    if u64::from(w) * u64::from(h) > area_cap {
        if w >= h {
            w = ((area_cap / u64::from(h)) as u32).max(1);
        } else {
            h = ((area_cap / u64::from(w)) as u32).max(1);
        }
    }
    (w, h)
}

fn rasterize_svg_pixmap(
    svg: &str,
    dark: bool,
    scale: f32,
    min_width_px: u32,
) -> std::result::Result<tiny_skia::Pixmap, String> {
    let cache = font_cache();
    let opt = usvg::Options {
        font_family: cache.family.clone(),
        ..Default::default()
    };
    let db = Arc::clone(&cache.db);
    let font_resolver = usvg::FontdbResolver::new(move || db);
    // Security: block any local file or network image href resolution.
    let mut resolvers = usvg::Resolvers {
        font: &font_resolver,
        ..Default::default()
    };
    resolvers.image_href.resolve_string = Box::new(|_, _, _| None);

    let tree =
        usvg::Tree::from_str(svg, &opt, &resolvers).map_err(|e| format!("SVG 解析失败：{e}"))?;
    let size = tree.size();
    let (base_w, base_h) = (size.width(), size.height());
    if base_w <= 0.0 || base_h <= 0.0 {
        return Err("图表尺寸为空".into());
    }
    let (w, h) = compute_png_size(base_w, base_h, scale, min_width_px);
    let mut pixmap =
        tiny_skia::Pixmap::new(w, h).ok_or_else(|| format!("无效的 PNG 尺寸 {w}x{h}"))?;
    let bg = if dark {
        tiny_skia::Color::from_rgba8(0x20, 0x26, 0x30, 0xFF)
    } else {
        tiny_skia::Color::from_rgba8(0xEE, 0xF2, 0xF6, 0xFF)
    };
    pixmap.fill(bg);
    let transform = tiny_skia::Transform::from_scale(w as f32 / base_w, h as f32 / base_h);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Ok(pixmap)
}

fn pixmap_to_image(pixmap: tiny_skia::Pixmap) -> std::result::Result<DynamicImage, String> {
    let (w, h) = (pixmap.width(), pixmap.height());
    let mut rgba = pixmap.take();
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a == 255 {
            continue;
        }
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else {
            let a16 = u16::from(a);
            let half = a16 / 2;
            px[0] = ((u16::from(px[0]) * 255 + half) / a16).min(255) as u8;
            px[1] = ((u16::from(px[1]) * 255 + half) / a16).min(255) as u8;
            px[2] = ((u16::from(px[2]) * 255 + half) / a16).min(255) as u8;
        }
    }
    image::RgbaImage::from_raw(w, h, rgba)
        .map(DynamicImage::ImageRgba8)
        .ok_or_else(|| format!("无效的 RGBA 图像尺寸 {w}x{h}"))
}

/// Rasterize self-contained SVG directly to an RGBA `DynamicImage` (no PNG round-trip).
pub(super) fn rasterize_svg_rgba(
    svg: &str,
    dark: bool,
    scale: f32,
    min_width_px: u32,
) -> std::result::Result<DynamicImage, String> {
    let pixmap = rasterize_svg_pixmap(svg, dark, scale, min_width_px)?;
    pixmap_to_image(pixmap)
}

/// Rasterize self-contained SVG into PNG bytes with at least 2x scale and bounded dimensions.
pub(super) fn rasterize_svg(
    svg: &str,
    dark: bool,
    scale: f32,
    min_width_px: u32,
) -> std::result::Result<(Vec<u8>, u32, u32), String> {
    let pixmap = rasterize_svg_pixmap(svg, dark, scale, min_width_px)?;
    let (w, h) = (pixmap.width(), pixmap.height());
    let png = pixmap
        .encode_png()
        .map_err(|e| format!("PNG 编码失败：{e}"))?;
    Ok((png, w, h))
}

pub(super) fn render_png(
    kind: &str,
    source: &str,
    dark: bool,
) -> std::result::Result<(Vec<u8>, u32, u32), String> {
    let svg = render_svg(kind, source, dark)?;
    rasterize_svg(&svg, dark, DEFAULT_PNG_SCALE, MIN_PNG_WIDTH_PX)
}

fn render_rgba(
    kind: &str,
    source: &str,
    dark: bool,
    min_width_px: u32,
) -> std::result::Result<DynamicImage, String> {
    let svg = render_svg(kind, source, dark)?;
    rasterize_svg_rgba(&svg, dark, DEFAULT_PNG_SCALE, min_width_px)
}

fn save_bytes(dir: &Path, source: &str, ext: &str, bytes: &[u8]) -> Result<PathBuf> {
    let path = dir.join(format!("praxis-{}.{ext}", source_hash12(source)));
    fs::File::create_new(&path)?.write_all(bytes)?;
    Ok(path)
}

fn job_key(job: &DiagramJob) -> String {
    if job.kind == "latex" {
        latex_image::render_key(&job.source, job.dark, job.fg, job.dpi)
    } else {
        render_key(&job.kind, &job.source, job.dark)
    }
}

fn run_job(job: DiagramJob) -> DiagramResult {
    let key = job_key(&job);
    let outcome = match job.action {
        DiagramAction::SaveSvg => render_svg(&job.kind, &job.source, job.dark).and_then(|svg| {
            save_bytes(&job.dir, &job.source, "svg", svg.as_bytes())
                .map(|p| DiagramOutput::Saved(format!("已保存 {}", p.display())))
                .map_err(|e| format!("保存 SVG 失败：{e}"))
        }),
        DiagramAction::SavePng => {
            render_png(&job.kind, &job.source, job.dark).and_then(|(png, w, h)| {
                save_bytes(&job.dir, &job.source, "png", &png)
                    .map(|p| DiagramOutput::Saved(format!("已保存 {} ({w}×{h})", p.display())))
                    .map_err(|e| format!("保存 PNG 失败：{e}"))
            })
        }
        DiagramAction::Preview => render_rgba(&job.kind, &job.source, job.dark, MIN_PNG_WIDTH_PX)
            .map(|image| {
                let img_ref = ImageRef {
                    sha256: key.clone(),
                    mime: "image/png".into(),
                    width: image.width(),
                    height: image.height(),
                    name: Some(format!("diagram-{}.png", source_hash12(&job.source))),
                };
                DiagramOutput::Preview(img_ref, image)
            }),
        DiagramAction::Inline if job.kind == "latex" => {
            latex_image::render_png(&job.source, job.fg, job.dpi).map(|(_, image)| {
                let img_ref = ImageRef {
                    sha256: key.clone(),
                    mime: "image/png".into(),
                    width: image.width(),
                    height: image.height(),
                    name: Some(format!("latex-{}.png", source_hash12(&job.source))),
                };
                DiagramOutput::Preview(img_ref, image)
            })
        }
        DiagramAction::Inline => {
            let rendered = if job.kind == "svg" {
                rasterize_svg_rgba(
                    &job.source,
                    job.dark,
                    DEFAULT_PNG_SCALE,
                    MIN_INLINE_WIDTH_PX,
                )
            } else {
                render_rgba(&job.kind, &job.source, job.dark, MIN_INLINE_WIDTH_PX)
            };
            rendered.map(|image| {
                let prefix = if job.kind == "svg" { "svg" } else { "diagram" };
                let img_ref = ImageRef {
                    sha256: key.clone(),
                    mime: "image/png".into(),
                    width: image.width(),
                    height: image.height(),
                    name: Some(format!("{prefix}-{}.png", source_hash12(&job.source))),
                };
                DiagramOutput::Preview(img_ref, image)
            })
        }
    };
    DiagramResult {
        tab: job.tab,
        key,
        action: job.action,
        outcome,
    }
}

struct QueueState {
    jobs: VecDeque<DiagramJob>,
    closed: bool,
}

struct BoundedQueue {
    state: Mutex<QueueState>,
    cond: Condvar,
}

impl BoundedQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(QueueState {
                jobs: VecDeque::new(),
                closed: false,
            }),
            cond: Condvar::new(),
        }
    }

    fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            self.cond.notify_all();
        }
    }

    fn pop(&self) -> Option<DiagramJob> {
        let mut state = self.state.lock().ok()?;
        loop {
            if let Some(job) = state.jobs.pop_front() {
                return Some(job);
            }
            if state.closed {
                return None;
            }
            state = self.cond.wait(state).ok()?;
        }
    }
}

pub(super) struct DiagramSender {
    vec: Arc<BoundedQueue>,
    latex: Arc<BoundedQueue>,
    res_tx: Sender<DiagramResult>,
}

impl Drop for DiagramSender {
    fn drop(&mut self) {
        self.vec.close();
        self.latex.close();
    }
}

fn same_job(a: &DiagramJob, b: &DiagramJob) -> bool {
    a.tab == b.tab
        && a.action == b.action
        && a.kind == b.kind
        && a.source == b.source
        && a.dark == b.dark
        && a.fg == b.fg
        && a.dpi == b.dpi
}

fn notify_dropped(res_tx: &Sender<DiagramResult>, dropped: DiagramJob) {
    let _ = res_tx.send(DiagramResult {
        tab: dropped.tab,
        key: job_key(&dropped),
        action: dropped.action,
        outcome: Ok(DiagramOutput::Dropped),
    });
}

impl DiagramSender {
    pub(super) fn send(&self, job: DiagramJob) -> std::result::Result<(), ()> {
        let queue = if job.kind == "latex" {
            &self.latex
        } else {
            &self.vec
        };
        let mut dropped = None;
        {
            let mut state = queue.state.lock().map_err(|_| ())?;
            if state.closed {
                return Err(());
            }
            if job.action == DiagramAction::Preview {
                state.jobs.retain(|queued| {
                    !(queued.action == DiagramAction::Preview && queued.tab == job.tab)
                });
            }
            state.jobs.retain(|queued| !same_job(queued, &job));
            if state.jobs.len() >= MAX_QUEUED_JOBS {
                let victim = state
                    .jobs
                    .iter()
                    .position(|queued| queued.action == DiagramAction::Inline)
                    .or_else(|| {
                        state
                            .jobs
                            .iter()
                            .position(|queued| queued.action == DiagramAction::Preview)
                    });
                if let Some(idx) = victim {
                    if let Some(evicted) = state.jobs.remove(idx)
                        && evicted.action == DiagramAction::Inline
                    {
                        dropped = Some(evicted);
                    }
                } else if matches!(job.action, DiagramAction::Inline | DiagramAction::Preview) {
                    if job.action == DiagramAction::Inline {
                        dropped = Some(job);
                    }
                    drop(state);
                    if let Some(evicted) = dropped {
                        notify_dropped(&self.res_tx, evicted);
                    }
                    return Ok(());
                }
            }
            state.jobs.push_back(job);
            queue.cond.notify_one();
        }
        if let Some(evicted) = dropped {
            notify_dropped(&self.res_tx, evicted);
        }
        Ok(())
    }
}

fn spawn_pool(prefix: &str, count: usize, queue: Arc<BoundedQueue>, res_tx: Sender<DiagramResult>) {
    for i in 0..count {
        let queue = Arc::clone(&queue);
        let res_tx = res_tx.clone();
        let _ = thread::Builder::new()
            .name(format!("{prefix}-{i}"))
            .spawn(move || {
                while let Some(job) = queue.pop() {
                    if res_tx.send(run_job(job)).is_err() {
                        queue.close();
                        return;
                    }
                }
            });
    }
}

/// Spawn background render pools so slow external `latex` jobs never block fast pure-Rust
/// vector diagrams (`mermaid`, `vega-lite`, `svg`), keeping UI drawing non-blocking.
pub(super) fn spawn_worker() -> (DiagramSender, Receiver<DiagramResult>) {
    let (res_tx, res_rx) = channel::<DiagramResult>();
    let vec = Arc::new(BoundedQueue::new());
    let latex = Arc::new(BoundedQueue::new());
    spawn_pool(
        "diagram-vec",
        VECTOR_WORKERS,
        Arc::clone(&vec),
        res_tx.clone(),
    );
    spawn_pool(
        "diagram-tex",
        LATEX_WORKERS,
        Arc::clone(&latex),
        res_tx.clone(),
    );
    (DiagramSender { vec, latex, res_tx }, res_rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mermaid_cjk_branch_cycle_and_sequence_produce_self_contained_svg_and_png() {
        let flowchart = "flowchart TD\n\
            A([用户发起长文本请求：分布式任务调度与异常恢复流程]) --> B{参数校验与权限审核是否全部通过？}\n\
            B -->|通过并进入执行队列| C[启动受管后台任务并持久化日志引用]\n\
            B -->|校验失败返回原因| D[记录失败原因与排查建议供用户确认]\n\
            D -->|重试提交| B\n\
            C --> E[发布产物与结果汇总]";
        let light_svg = render_svg("mermaid", flowchart, false).unwrap();
        let dark_svg = render_svg("mermaid", flowchart, true).unwrap();
        assert!(light_svg.contains("<svg") && light_svg.contains("分布式任务调度"));
        assert_ne!(light_svg, dark_svg);
        assert!(!light_svg.contains("<image"));
        assert!(!light_svg.contains("file://"));
        assert!(!dark_svg.contains("rgba(232,232,232,0.8)"));

        let (light_png, lw, lh) = render_png("mermaid", flowchart, false).unwrap();
        let (dark_png, dw, dh) = render_png("mermaid", flowchart, true).unwrap();
        assert_eq!((lw, lh), (dw, dh));
        assert!(lw >= MIN_PNG_WIDTH_PX);
        assert_ne!(light_png, dark_png);
        let decoded = image::load_from_memory(&light_png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (lw, lh));

        let seq = "sequenceDiagram\n\
            participant 用户 as 用户终端\n\
            participant 守护 as Daemon 守护进程\n\
            用户->>守护: 提交包含中文长标签的持久任务\n\
            守护-->>用户: 返回任务 ID 与日志游标\n";
        let (seq_png, sw, sh) = render_png("mermaid", seq, true).unwrap();
        assert!(sw >= MIN_PNG_WIDTH_PX && sh > 0);
        assert!(image::load_from_memory(&seq_png).is_ok());
    }

    #[test]
    fn bounded_queue_caps_inline_dedups_preview_and_preserves_exports() {
        let make = |tab: u64, kind: &str, source: &str, action: DiagramAction| DiagramJob {
            tab,
            kind: kind.into(),
            source: source.into(),
            dark: true,
            fg: (255, 255, 255),
            dpi: 144,
            action,
            dir: PathBuf::from("."),
        };
        let (res_tx, res_rx) = channel();
        let vec = Arc::new(BoundedQueue::new());
        let tx = DiagramSender {
            vec: Arc::clone(&vec),
            latex: Arc::new(BoundedQueue::new()),
            res_tx,
        };

        tx.send(make(1, "mermaid", "export-1", DiagramAction::SavePng))
            .unwrap();
        tx.send(make(1, "mermaid", "prev-old", DiagramAction::Preview))
            .unwrap();
        tx.send(make(1, "mermaid", "prev-new", DiagramAction::Preview))
            .unwrap();
        tx.send(make(2, "mermaid", "prev-other-tab", DiagramAction::Preview))
            .unwrap();

        let total_inline = MAX_QUEUED_JOBS + 5;
        for i in 0..total_inline {
            tx.send(make(
                0,
                "mermaid",
                &format!("inline-{i}"),
                DiagramAction::Inline,
            ))
            .unwrap();
            let len = vec.state.lock().unwrap().jobs.len();
            assert!(len <= MAX_QUEUED_JOBS);
        }

        let jobs: Vec<_> = vec.state.lock().unwrap().jobs.iter().cloned().collect();
        assert_eq!(jobs.len(), MAX_QUEUED_JOBS);
        assert!(
            jobs.iter()
                .any(|j| j.action == DiagramAction::SavePng && j.source == "export-1")
        );
        assert!(!jobs.iter().any(|j| j.source == "prev-old"));
        assert!(jobs.iter().any(|j| j.source == "prev-new"));
        assert!(jobs.iter().any(|j| j.source == "prev-other-tab"));

        let mut dropped_keys = Vec::new();
        while let Ok(res) = res_rx.try_recv() {
            assert_eq!(res.action, DiagramAction::Inline);
            assert!(matches!(res.outcome, Ok(DiagramOutput::Dropped)));
            dropped_keys.push(res.key);
        }
        let expected_dropped = 3 + total_inline - MAX_QUEUED_JOBS;
        assert_eq!(dropped_keys.len(), expected_dropped);
        assert!(dropped_keys.contains(&render_key("mermaid", "inline-0", true)));
        assert!(dropped_keys.contains(&render_key(
            "mermaid",
            &format!("inline-{}", expected_dropped - 1),
            true
        )));
    }

    #[test]
    fn save_never_overwrites_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let src = "flowchart LR\nA-->B";
        save_bytes(dir.path(), src, "svg", b"<svg/>").unwrap();
        assert!(save_bytes(dir.path(), src, "svg", b"<svg/>").is_err());
    }

    #[test]
    fn invalid_svg_and_external_href_are_safe() {
        assert!(rasterize_svg("not svg", false, 2.0, 0).is_err());
        let with_ext = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><image href="file:///etc/passwd" width="100" height="50"/></svg>"#;
        let (png, w, h) = rasterize_svg(with_ext, false, 2.0, 0).unwrap();
        assert_eq!((w, h), (200, 100));
        assert!(image::load_from_memory(&png).is_ok());

        let mixed = r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><image href="https://example.org/x.png"/><a xlink:href="file:///etc/passwd">https://example.org/b</a><rect style="fill: url(https://example.org/bg.png)"/></svg>"#;
        let cleaned = ensure_self_contained_svg(mixed, true);
        assert!(cleaned.contains(r#"xmlns="http://www.w3.org/2000/svg""#));
        assert!(cleaned.contains(r#"xmlns:xlink="http://www.w3.org/1999/xlink""#));
        assert!(cleaned.contains(">https://example.org/b</a>"));
        assert!(!cleaned.contains("href="));
        assert!(!cleaned.contains("example.org/x.png"));
        assert!(!cleaned.contains("example.org/bg.png"));
        assert!(!cleaned.contains("/etc/passwd"));

        let url_label = "flowchart LR\nA[\"访问 https://example.org/a 与 http://localhost:8080/api\"] --> B[完成]";
        let svg = render_svg("mermaid", url_label, false).unwrap();
        assert!(svg.contains("https://example.org/a"));
        assert!(svg.contains("http://localhost:8080/api"));
        assert!(rasterize_svg(&svg, false, DEFAULT_PNG_SCALE, MIN_PNG_WIDTH_PX).is_ok());
    }

    #[test]
    fn vega_lite_and_xychart_bar_render_vector_svg_and_png() {
        let vega = r#"{
            "title": "各节点阶段耗时对比（毫秒）",
            "data": {"values": [
                {"阶段": "任务入队", "类型": "优化前", "耗时": 42},
                {"阶段": "任务入队", "类型": "优化后", "耗时": 18},
                {"阶段": "日志落盘", "类型": "优化前", "耗时": 95},
                {"阶段": "日志落盘", "类型": "优化后", "耗时": 31},
                {"阶段": "产物发布", "类型": "优化前", "耗时": 64},
                {"阶段": "产物发布", "类型": "优化后", "耗时": 22}
            ]},
            "mark": "bar",
            "encoding": {
                "x": {"field": "阶段", "type": "nominal"},
                "y": {"field": "耗时", "type": "quantitative"},
                "color": {"field": "类型", "type": "nominal"}
            }
        }"#;
        let svg = render_svg("vega-lite", vega, true).unwrap();
        assert!(svg.contains("<rect") && svg.contains("任务入队"));
        let (png, w, h) = render_png("vega-lite", vega, true).unwrap();
        assert!(w >= MIN_PNG_WIDTH_PX && h > 0);
        assert!(image::load_from_memory(&png).is_ok());

        let xy = "xychart-beta\n\
            title \"吞吐量趋势\"\n\
            x-axis [一月, 二月, 三月, 四月]\n\
            y-axis \"请求数\" 0 --> 120\n\
            bar [35, 68, 92, 110]\n\
            line [28, 55, 84, 102]\n";
        let xy_svg = render_svg("mermaid", xy, false).unwrap();
        assert!(xy_svg.contains("<rect") && xy_svg.contains("一月"));
    }

    #[test]
    #[ignore = "writes inspectable sample PNG/SVG files to target/diagram-samples"]
    fn export_diagram_samples() {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/diagram-samples");
        fs::create_dir_all(&out).unwrap();
        let samples = [
            (
                "mermaid-flowchart-cjk",
                "mermaid",
                "flowchart TD\n\
                  A([用户发起长文本请求：分布式任务调度、状态持久化与异常恢复完整流程]) --> B{参数校验、工作区信任与权限审核是否全部通过？}\n\
                  B -->|通过审核并分配运行槽位| C[启动受管后台作业进程并记录独立日志游标]\n\
                  B -->|校验失败返回明确原因| D[记录失败原因、审计上下文与排查建议等待用户确认]\n\
                  D -->|修正参数后重新提交| B\n\
                  C --> E[实时推送进度通知、拦截停止分支并登记生成产物]\n\
                  E --> F([汇总执行结果并唤醒对应会话继续后续步骤])",
            ),
            (
                "mermaid-sequence-cjk",
                "mermaid",
                "sequenceDiagram\n\
                  participant 用户 as 用户终端 (TUI)\n\
                  participant 守护 as Daemon 守护进程\n\
                  participant 作业 as 后台持久作业\n\
                  用户->>守护: 提交包含中文长标签的异步任务请求\n\
                  守护->>作业: 拉起独立进程组并绑定环境过滤与沙箱\n\
                  作业-->>守护: 持续上报阶段进度与日志绝对偏移量\n\
                  守护-->>用户: 转发状态事件与产物下载引用\n\
                  作业->>守护: 进程正常退出并触发完成唤醒\n\
                  守护-->>用户: 展示汇总报告与可交互结果面板",
            ),
            (
                "vega-lite-grouped-bar-cjk",
                "vega-lite",
                r#"{
                    "title": "跨回合任务链路各阶段耗时对比（毫秒）",
                    "data": {"values": [
                        {"阶段": "权限校验", "方案": "优化前", "耗时": 42},
                        {"阶段": "权限校验", "方案": "优化后", "耗时": 18},
                        {"阶段": "矢量布局", "方案": "优化前", "耗时": 96},
                        {"阶段": "矢量布局", "方案": "优化后", "耗时": 34},
                        {"阶段": "PNG 栅格化", "方案": "优化前", "耗时": 128},
                        {"阶段": "PNG 栅格化", "方案": "优化后", "耗时": 47},
                        {"阶段": "预览显示", "方案": "优化前", "耗时": 54},
                        {"阶段": "预览显示", "方案": "优化后", "耗时": 16}
                    ]},
                    "mark": "bar",
                    "encoding": {
                        "x": {"field": "阶段", "type": "nominal"},
                        "y": {"field": "耗时", "type": "quantitative"},
                        "color": {"field": "方案", "type": "nominal"}
                    }
                }"#,
            ),
        ];
        for (name, kind, src) in samples {
            for (mode, dark) in [("light", false), ("dark", true)] {
                let svg = render_svg(kind, src, dark).unwrap();
                let (png, w, h) = render_png(kind, src, dark).unwrap();
                fs::write(out.join(format!("{name}-{mode}.svg")), svg.as_bytes()).unwrap();
                fs::write(out.join(format!("{name}-{mode}.png")), &png).unwrap();
                eprintln!(
                    "{name}-{mode}: {w}x{h} ({} bytes SVG, {} bytes PNG)",
                    svg.len(),
                    png.len()
                );
            }
        }
    }
}
