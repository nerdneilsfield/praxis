use super::{Result, pages};
use hayro::{
    hayro_interpret::{
        font::{Glyph, GlyphRun},
        hayro_cmap::BfString,
        *,
    },
    hayro_syntax::Pdf,
    kurbo::{BezPath, Rect},
};
use krilla::{
    Document,
    geom::Point,
    page::PageSettings,
    text::{Font, TextDirection},
};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Arc};

#[derive(Default)]
struct TextPage {
    body: String,
    glyphs: Vec<(usize, Rect)>,
}
impl Device<'_> for TextPage {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'_>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'_>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_image(&mut self, _: Image<'_, '_>, _: ImageDrawProps<'_>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, '_>, props: DrawProps<'_>, _: &DrawMode) {
        for glyph in run.glyphs() {
            let Some(value) = glyph.as_unicode() else {
                continue;
            };
            let width = match &**glyph {
                Glyph::Outline(g) => g.advance_width(),
                Glyph::Type3(g) => g.advance_width(),
            }
            .unwrap_or(500.);
            let transform = props.transform * glyph.transform();
            let rect = transform.transform_rect_bbox(Rect::new(0., -200., width as f64, 800.));
            if let Some((_, prev)) = self.glyphs.last() {
                let em = prev.height().max(rect.height());
                if (rect.y0 - prev.y0).abs() > 0.6 * em {
                    self.body.push('\n');
                } else if rect.x0 - prev.x1 > 0.22 * em && !self.body.ends_with(' ') {
                    self.body.push(' ');
                }
            }
            self.glyphs.push((self.body.len(), rect));
            match value {
                BfString::Char(c) => self.body.push(c),
                BfString::String(s) => self.body.push_str(&s),
            }
        }
    }
}
impl TextPage {
    fn rects(&self, offset: usize, end: usize) -> Vec<[f64; 4]> {
        let start = self
            .glyphs
            .partition_point(|(at, _)| *at <= offset)
            .saturating_sub(1);
        let mut lines: Vec<Rect> = vec![];
        for (_, r) in self.glyphs[start..].iter().take_while(|(i, _)| *i < end) {
            if let Some(last) = lines.last_mut()
                && (last.y0 - r.y0).abs() < r.height() * 0.6
            {
                *last = last.union(*r)
            } else {
                lines.push(*r)
            }
        }
        lines
            .into_iter()
            .map(|r| [r.x0, r.y0, r.x1, r.y1])
            .collect()
    }
}
pub fn read(path: &Path, opts: &Value) -> Result<Value> {
    let doc = Pdf::new(fs::read(path)?)?;
    let cache = InterpreterCache::new();
    let limit = opts["limit"].as_u64().unwrap_or(30) as usize;
    let query = opts["query"].as_str();
    if query == Some("") || limit == 0 {
        return Err("nonempty query and positive limit required".into());
    }
    let pattern = query
        .map(|q| {
            regex::RegexBuilder::new(&regex::escape(q))
                .case_insensitive(opts["case_sensitive"] != true)
                .build()
        })
        .transpose()?;
    let mut rows = vec![];
    for n in pages(&opts["pages"], doc.pages().len())? {
        let page = &doc.pages()[n - 1];
        let (w, h) = page.render_dimensions();
        let mut ctx = Context::new(
            page.initial_transform(false).to_kurbo(),
            Rect::new(0., 0., w.into(), h.into()),
            &cache,
            page.xref(),
            InterpreterSettings::default(),
        );
        let mut text = TextPage::default();
        interpret_page(page, &mut ctx, &mut text);
        if let Some(re) = &pattern {
            for m in re.find_iter(&text.body) {
                let before = text.body[..m.start()]
                    .char_indices()
                    .rev()
                    .nth(64)
                    .map_or(0, |(idx, _)| idx);
                let end = m.end()
                    + text.body[m.end()..]
                        .char_indices()
                        .nth(65)
                        .map_or(text.body.len() - m.end(), |(idx, _)| idx);
                rows.push(json!({"page":n,"excerpt":&text.body[before..end],"rects":text.rects(m.start(),m.end())}));
                if rows.len() == limit {
                    return Ok(Value::Array(rows));
                }
            }
        } else {
            rows.push(json!([n, text.body]));
        }
    }
    Ok(Value::Array(rows))
}
pub fn render(path: &Path, n: usize, dpi: f32) -> Result<(usize, Vec<u8>)> {
    let doc = Pdf::new(fs::read(path)?)?;
    let pages = doc.pages();
    let page = pages
        .get(n.wrapping_sub(1))
        .ok_or("page outside document")?;
    let scale = dpi / 72.;
    let (w, h) = page.render_dimensions();
    if !(1.0..=32768.).contains(&(w * scale))
        || !(1.0..=32768.).contains(&(h * scale))
        || w * h * scale * scale > 32_000_000.
    {
        return Err("invalid or excessive PDF bitmap size, reduce dpi".into());
    }
    let pix = hayro::render(
        page,
        &hayro::RenderCache::new(),
        &InterpreterSettings::default(),
        &hayro::RenderSettings::default(),
        &hayro::PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: hayro::vello_cpu::color::palette::css::WHITE,
        },
    );
    Ok((pages.len(), pix.into_png()?))
}
fn typeface(font: Option<&str>) -> Result<(Vec<u8>, u32)> {
    if let Some(path) = font {
        return Ok((fs::read(path)?, 0));
    }
    use fontdb::{Database, Family, Query};
    let mut db = Database::new();
    db.load_system_fonts();
    let families = [
        "Noto Sans CJK SC",
        "Noto Sans SC",
        "Hiragino Sans GB",
        "PingFang SC",
        "Microsoft YaHei",
        "WenQuanYi Zen Hei",
        "DejaVu Sans",
        "Arial",
    ]
    .map(Family::Name);
    db.query(&Query {
        families: &families,
        ..Default::default()
    })
    .and_then(|id| db.with_face_data(id, |b, i| (b.to_vec(), i)))
    .ok_or_else(|| "no suitable system font, pass font=path to a TTF or OTF file".into())
}
fn markdown(source: &str) -> Vec<(f32, String)> {
    let mut lines = vec![];
    let mut buf = String::new();
    let mut size = 11.;
    for e in Parser::new_ext(
        source,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    ) {
        match e {
            Event::Start(Tag::Heading { level, .. }) => {
                size = match level as u8 {
                    1 => 22.,
                    2 => 17.,
                    _ => 14.,
                }
            }
            Event::Start(Tag::CodeBlock(_)) => size = 9.,
            Event::Start(Tag::Item) => buf.push_str("• "),
            Event::Text(t) | Event::Code(t) | Event::Html(t) | Event::InlineHtml(t) => {
                buf.push_str(&t)
            }
            Event::SoftBreak | Event::HardBreak => buf.push('\n'),
            Event::End(TagEnd::TableCell) => buf.push_str("   |   "),
            Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::Item
                | TagEnd::TableRow
                | TagEnd::TableHead
                | TagEnd::CodeBlock,
            ) if !buf.is_empty() => {
                lines.push((size, std::mem::take(&mut buf)));
                size = 11.;
            }
            _ => (),
        }
    }
    lines
}
pub fn write(input: &Value) -> Result<Vec<u8>> {
    let (bytes, index) = typeface(input["font"].as_str())?;
    let bytes = Arc::new(bytes);
    let face = ttf_parser::Face::parse(&bytes, index)?;
    let font = Font::new(bytes.clone().into(), index).ok_or("unsupported font")?;
    let pages = if let Some(md) = input["markdown"].as_str() {
        vec![markdown(md)]
    } else {
        input["pages"]
            .as_array()
            .ok_or("expected pages")?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(|s| vec![(11., s.to_owned())])
                    .ok_or("expected text")
            })
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    if pages.is_empty() {
        return Err("empty PDF".into());
    }
    let mut doc = Document::new();
    for blocks in pages {
        let mut lines = vec![];
        for (size, block) in blocks {
            for raw in block.split('\n') {
                let mut width = 0.;
                let mut line = String::new();
                for ch in raw.chars() {
                    if ch == '\r' {
                        continue;
                    }
                    let ch = if ch == '\t' { ' ' } else { ch };
                    let glyph = face.glyph_index(ch).ok_or_else(|| {
                        format!(
                            "font missing U+{:04X}, supply font= with coverage",
                            ch as u32
                        )
                    })?;
                    let advance = f32::from(face.glyph_hor_advance(glyph).unwrap_or_default())
                        * size
                        / f32::from(face.units_per_em());
                    if width + advance > 495. {
                        lines.push((size, std::mem::take(&mut line)));
                        width = 0.;
                    }
                    width += advance;
                    line.push(ch);
                }
                lines.push((size, line));
            }
        }
        let mut it = lines.into_iter().peekable();
        loop {
            let mut page = doc.start_page_with(PageSettings::from_wh(595., 842.).unwrap());
            let mut out = page.surface();
            let mut y = 44.;
            while let Some((size, _)) = it.peek() {
                if y + size * 1.65 > 800. {
                    break;
                }
                let (size, line) = it.next().unwrap();
                y += size * 1.65;
                if !line.is_empty() {
                    out.draw_text(
                        Point::from_xy(48., y),
                        font.clone(),
                        size,
                        &line,
                        false,
                        TextDirection::Auto,
                    );
                }
            }
            if it.peek().is_none() {
                break;
            }
        }
    }
    Ok(doc.finish()?)
}
