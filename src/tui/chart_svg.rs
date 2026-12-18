//! Vector SVG renderer for `chart::Chart` (mermaid `pie`/`xychart-beta` and
//! supported Vega-Lite specs). Produces self-contained SVGs with dark and light
//! themes matching Praxis palettes.

use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::fmt::Write;

use ratatui::style::Color;
use tui_chart::PALETTE;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::chart::{BarData, Chart, LineKind, LineSeries, Orientation};

const FONT_FAMILY: &str =
    "PingFang SC, Hiragino Sans GB, Noto Sans CJK SC, Microsoft YaHei, sans-serif";
const PAD_X: f64 = 24.0;
const CHAR_WIDTH_FACTOR: f64 = 0.58;

struct Theme {
    bg: &'static str,
    fg: &'static str,
    muted: &'static str,
    grid: &'static str,
    series: [(u8, u8, u8); 8],
    dark: bool,
}

const DARK: Theme = Theme {
    bg: "#202630",
    fg: "#E3E8EF",
    muted: "#8B98AB",
    grid: "#394150",
    series: [
        (0x60, 0xA5, 0xFA),
        (0x34, 0xD3, 0x99),
        (0xFB, 0xBF, 0x24),
        (0xF8, 0x71, 0x71),
        (0xC0, 0x84, 0xFC),
        (0x22, 0xD3, 0xEE),
        (0xFB, 0x92, 0x3C),
        (0xA3, 0xE6, 0x35),
    ],
    dark: true,
};

const LIGHT: Theme = Theme {
    bg: "#EEF2F6",
    fg: "#202832",
    muted: "#566273",
    grid: "#D6DDE4",
    series: [
        (0x25, 0x63, 0xEB),
        (0x05, 0x96, 0x69),
        (0xD9, 0x77, 0x06),
        (0xDC, 0x26, 0x26),
        (0x7C, 0x3A, 0xED),
        (0x08, 0x91, 0xB2),
        (0xEA, 0x58, 0x0C),
        (0x65, 0xA3, 0x0D),
    ],
    dark: false,
};

/// Renders a supported mermaid or Vega-Lite code block to a self-contained SVG.
/// Returns `None` when `chart::parse` rejects the block.
pub(super) fn render_svg(info: &str, source: &str, dark: bool) -> Option<String> {
    let (title, chart) = super::chart::parse(info, source)?;
    Some(chart_to_svg(title.as_deref(), &chart, dark))
}

/// Converts a parsed `Chart` model into a self-contained vector SVG string.
pub(super) fn chart_to_svg(title: Option<&str>, chart: &Chart, dark: bool) -> String {
    let theme = if dark { &DARK } else { &LIGHT };
    let title = title.map(str::trim).filter(|t| !t.is_empty());
    let top_y = if title.is_some() { 48.0 } else { 22.0 };
    let title_min_w = title.map_or(0.0, |t| PAD_X * 2.0 + text_px(t, 15.5));
    let mut body = String::new();
    let (chart_w, total_h) = match chart {
        Chart::Pie(slices) => render_pie(&mut body, slices, top_y, theme),
        Chart::Lines {
            mode,
            series,
            labels,
            y_bounds,
        } => render_lines(
            &mut body,
            *mode,
            series,
            labels.as_deref(),
            *y_bounds,
            top_y,
            theme,
        ),
        Chart::Bars {
            orientation,
            names,
            groups,
        } => render_bars(&mut body, *orientation, names, groups, top_y, theme),
        Chart::Heat { rows, cols, cells } => {
            render_heat(&mut body, rows, cols, cells, top_y, theme)
        }
        Chart::Hist(values) => render_hist(&mut body, values, top_y, theme),
    };
    let width = chart_w.max(title_min_w).clamp(320.0, 960.0).ceil() as u32;
    let height = total_h.max(top_y + 60.0).ceil() as u32;
    let mut svg = String::with_capacity(body.len() + 384);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}" font-family="{FONT_FAMILY}">"#,
    );
    if let Some(t) = title {
        let _ = writeln!(svg, "<title>{}</title>", escape_xml(t));
    }
    let _ = writeln!(
        svg,
        r#"<rect x="0" y="0" width="{width}" height="{height}" rx="8" fill="{}"/>"#,
        theme.bg
    );
    if let Some(t) = title {
        let max_cols =
            ((width as f64 - PAD_X * 2.0) / (15.5 * CHAR_WIDTH_FACTOR)).max(8.0) as usize;
        let _ = writeln!(
            svg,
            r#"<text x="{PAD_X:.1}" y="31.0" font-size="15.5" font-weight="600" fill="{}">{}</text>"#,
            theme.fg,
            escape_xml(&truncate_to_width(t, max_cols))
        );
    }
    svg.push_str(&body);
    svg.push_str("</svg>\n");
    svg
}

fn series_rgb(index: usize, theme: &Theme) -> (u8, u8, u8) {
    match PALETTE[index % PALETTE.len()] {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Blue | Color::LightBlue => theme.series[0],
        Color::Green | Color::LightGreen => theme.series[1],
        Color::Yellow | Color::LightYellow => theme.series[2],
        Color::Red | Color::LightRed => theme.series[3],
        Color::Magenta | Color::LightMagenta => theme.series[4],
        Color::Cyan | Color::LightCyan => theme.series[5],
        _ => theme.series[index % theme.series.len()],
    }
}

fn hex(rgb: (u8, u8, u8)) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2)
}

fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f64) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        (f64::from(x) + (f64::from(y) - f64::from(x)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

type Rgb = (u8, u8, u8);
type PieSlice = (String, String, f64, Rgb);

fn heat_stops(dark: bool) -> (Rgb, Rgb, Rgb) {
    if dark {
        ((0x1E, 0x2E, 0x4A), (0x0D, 0x94, 0x88), (0xFB, 0xBF, 0x24))
    } else {
        ((0xDC, 0xEB, 0xF7), (0x2A, 0x8C, 0xA8), (0x1E, 0x3A, 0x8A))
    }
}

fn heat_rgb(t: f64, dark: bool) -> (u8, u8, u8) {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let (low, mid, high) = heat_stops(dark);
    if t <= 0.5 {
        lerp_rgb(low, mid, t * 2.0)
    } else {
        lerp_rgb(mid, high, (t - 0.5) * 2.0)
    }
}

fn ink_on_rgb(rgb: (u8, u8, u8)) -> &'static str {
    let lum = 0.299 * f64::from(rgb.0) + 0.587 * f64::from(rgb.1) + 0.114 * f64::from(rgb.2);
    if lum > 150.0 { "#161B22" } else { "#F8FAFC" }
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn text_px(text: &str, font_size: f64) -> f64 {
    text.width() as f64 * font_size * CHAR_WIDTH_FACTOR
}

fn truncate_to_width(text: &str, max_cols: usize) -> String {
    if text.width() <= max_cols {
        return text.to_owned();
    }
    if max_cols <= 1 {
        return "…".to_owned();
    }
    let budget = max_cols - 1;
    let mut used = 0usize;
    let mut out = String::new();
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

fn wrap_label(text: &str, max_cols: usize, max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let max_cols = max_cols.max(2);
    let mut rest = text.trim();
    if rest.width() <= max_cols || max_lines == 1 {
        return vec![truncate_to_width(rest, max_cols)];
    }
    let mut lines = Vec::with_capacity(max_lines);
    while lines.len() + 1 < max_lines && !rest.is_empty() {
        if rest.width() <= max_cols {
            lines.push(rest.to_owned());
            return lines;
        }
        let mut used = 0usize;
        let mut split = 0usize;
        let mut last_space = None;
        for (idx, ch) in rest.char_indices() {
            let w = ch.width().unwrap_or(0);
            if used + w > max_cols && split > 0 {
                break;
            }
            if ch.is_whitespace() {
                last_space = Some((idx, ch.len_utf8()));
            }
            used += w;
            split = idx + ch.len_utf8();
        }
        if let Some((sp_idx, sp_len)) = last_space
            && sp_idx > 0
        {
            lines.push(rest[..sp_idx].trim_end().to_owned());
            rest = rest[sp_idx + sp_len..].trim_start();
        } else {
            lines.push(rest[..split].to_owned());
            rest = &rest[split..];
        }
    }
    if !rest.is_empty() {
        lines.push(truncate_to_width(rest, max_cols));
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return String::new();
    }
    let v = if v.abs() < 1e-12 { 0.0 } else { v };
    let abs = v.abs();
    if abs >= 1e6 || (abs > 0.0 && abs < 1e-3) {
        return format!("{v:.2e}");
    }
    if (v - v.round()).abs() < 1e-9 {
        return format!("{:.0}", v.round());
    }
    let raw = if abs >= 100.0 {
        format!("{v:.1}")
    } else if abs >= 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.3}")
    };
    raw.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn nice_step(range: f64, ticks: usize) -> f64 {
    if !range.is_finite() || range <= 0.0 {
        return 1.0;
    }
    let rough = range / ticks.max(1) as f64;
    let exp = rough.abs().log10().floor();
    let mag = 10f64.powf(exp);
    let frac = rough / mag;
    let nice = if frac <= 1.0 {
        1.0
    } else if frac <= 2.0 {
        2.0
    } else if frac <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * mag
}

fn nice_bounds(min: f64, max: f64, ticks: usize, include_zero: bool) -> (f64, f64, f64) {
    if !min.is_finite() || !max.is_finite() {
        return (0.0, 1.0, 0.25);
    }
    let (mut lo, mut hi) = if min <= max { (min, max) } else { (max, min) };
    if include_zero {
        lo = lo.min(0.0);
        hi = hi.max(0.0);
    }
    let span = hi - lo;
    if !span.is_finite() || span <= f64::EPSILON * hi.abs().max(lo.abs()).max(1.0) {
        if include_zero && lo == 0.0 && hi == 0.0 {
            return (0.0, 1.0, 0.25);
        }
        let pad = (lo.abs() * 0.2).max(1.0);
        lo -= pad;
        hi += pad;
    }
    let step = nice_step(hi - lo, ticks);
    let nice_lo = (lo / step).floor() * step;
    let mut nice_hi = (hi / step).ceil() * step;
    if nice_hi <= nice_lo {
        nice_hi = nice_lo + step;
    }
    (nice_lo, nice_hi, step)
}

fn make_ticks(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    if !lo.is_finite() || !hi.is_finite() || !step.is_finite() || step <= 0.0 || hi <= lo {
        return vec![lo];
    }
    let count = ((hi - lo) / step).round().clamp(1.0, 20.0) as usize;
    (0..=count)
        .map(|i| lo + i as f64 * (hi - lo) / count as f64)
        .collect()
}

fn empty_notice(out: &mut String, msg: &str, top_y: f64, theme: &Theme) -> (f64, f64) {
    let w = 440.0;
    let h = top_y + 92.0;
    let _ = writeln!(
        out,
        r#"<text x="{:.1}" y="{:.1}" text-anchor="middle" font-size="13" fill="{}">{}</text>"#,
        w / 2.0,
        top_y + 48.0,
        theme.muted,
        escape_xml(msg)
    );
    (w, h)
}

fn layout_legend(
    out: &mut String,
    items: &[(String, String)],
    start_x: f64,
    start_y: f64,
    max_w: f64,
    theme: &Theme,
) -> f64 {
    let font = 11.5;
    let row_h = 18.0;
    let mut x = start_x;
    let mut y = start_y;
    for (name, color) in items {
        let label = truncate_to_width(name, 24);
        let item_w = 15.0 + text_px(&label, font) + 18.0;
        if x > start_x && x + item_w > start_x + max_w {
            x = start_x;
            y += row_h;
        }
        let _ = writeln!(
            out,
            r#"<rect x="{x:.1}" y="{:.1}" width="10" height="10" rx="2" fill="{color}"/>"#,
            y + 2.0
        );
        let _ = writeln!(
            out,
            r#"<text x="{:.1}" y="{:.1}" font-size="{font:.1}" fill="{}">{}</text>"#,
            x + 15.0,
            y + 11.0,
            theme.fg,
            escape_xml(&label),
        );
        x += item_w;
    }
    y + row_h + 8.0
}

fn render_pie(out: &mut String, slices: &[(String, f64)], top_y: f64, theme: &Theme) -> (f64, f64) {
    let positive: Vec<(&str, f64)> = slices
        .iter()
        .filter(|(_, v)| v.is_finite() && *v > 0.0)
        .map(|(label, v)| (label.as_str(), *v))
        .collect();
    if positive.is_empty() {
        return empty_notice(out, "No positive data", top_y, theme);
    }
    let sum: f64 = positive.iter().map(|(_, v)| *v).sum();
    let r = 92.0;
    let gap = 36.0;
    let row_h = 22.0;
    let legend_font = 12.0;
    let mut max_label_px = 0.0f64;
    let mut max_val_px = 0.0f64;
    let prepared: Vec<PieSlice> = positive
        .iter()
        .enumerate()
        .map(|(i, (label, v))| {
            let short = truncate_to_width(label, 24);
            let frac = *v / sum;
            let val_str = format!("{} ({:.1}%)", fmt_num(*v), frac * 100.0);
            max_label_px = max_label_px.max(text_px(&short, legend_font));
            max_val_px = max_val_px.max(text_px(&val_str, 11.0));
            (short, val_str, frac, series_rgb(i, theme))
        })
        .collect();
    let legend_w = (16.0 + max_label_px + 18.0 + max_val_px).clamp(180.0, 380.0);
    let width = (PAD_X + r * 2.0 + gap + legend_w + PAD_X).max(500.0);
    let legend_h = prepared.len() as f64 * row_h;
    let content_h = (r * 2.0).max(legend_h);
    let cx = PAD_X + r;
    let cy = top_y + 12.0 + content_h / 2.0;

    let mut angle = -FRAC_PI_2;
    for (_, _, frac, rgb) in &prepared {
        let color = hex(*rgb);
        let sweep = frac * TAU;
        let mid = angle + sweep / 2.0;
        if prepared.len() == 1 || sweep >= TAU - 1e-6 {
            let _ = writeln!(
                out,
                r#"<circle cx="{cx:.2}" cy="{cy:.2}" r="{r:.2}" fill="{color}" stroke="{}" stroke-width="1.5"/>"#,
                theme.bg
            );
            let _ = writeln!(
                out,
                r#"<text x="{cx:.2}" y="{:.2}" text-anchor="middle" font-size="13" font-weight="600" fill="{}">100%</text>"#,
                cy + 4.5,
                ink_on_rgb(*rgb)
            );
        } else {
            let next = angle + sweep;
            let x0 = cx + r * angle.cos();
            let y0 = cy + r * angle.sin();
            let x1 = cx + r * next.cos();
            let y1 = cy + r * next.sin();
            let large_arc = if sweep > PI { 1 } else { 0 };
            let _ = writeln!(
                out,
                r#"<path d="M {cx:.2} {cy:.2} L {x0:.2} {y0:.2} A {r:.2} {r:.2} 0 {large_arc} 1 {x1:.2} {y1:.2} Z" fill="{color}" stroke="{}" stroke-width="1.5"/>"#,
                theme.bg
            );
            if *frac >= 0.08 {
                let lx = cx + r * 0.62 * mid.cos();
                let ly = cy + r * 0.62 * mid.sin() + 4.0;
                let _ = writeln!(
                    out,
                    r#"<text x="{lx:.2}" y="{ly:.2}" text-anchor="middle" font-size="11" font-weight="600" fill="{}">{:.0}%</text>"#,
                    ink_on_rgb(*rgb),
                    frac * 100.0
                );
            }
        }
        angle += sweep;
    }

    let legend_x = PAD_X + r * 2.0 + gap;
    let legend_y0 = top_y + 12.0 + (content_h - legend_h) / 2.0;
    let val_x = width - PAD_X;
    for (i, (label, val_str, _, rgb)) in prepared.iter().enumerate() {
        let ry = legend_y0 + i as f64 * row_h;
        let _ = writeln!(
            out,
            r#"<rect x="{legend_x:.1}" y="{:.1}" width="10" height="10" rx="2" fill="{}"/>"#,
            ry + 5.0,
            hex(*rgb)
        );
        let _ = writeln!(
            out,
            r#"<text x="{:.1}" y="{:.1}" font-size="{legend_font:.1}" fill="{}">{}</text>"#,
            legend_x + 16.0,
            ry + 14.0,
            theme.fg,
            escape_xml(label)
        );
        let _ = writeln!(
            out,
            r#"<text x="{val_x:.1}" y="{:.1}" text-anchor="end" font-size="11" fill="{}">{}</text>"#,
            ry + 14.0,
            theme.muted,
            escape_xml(val_str)
        );
    }

    (width, top_y + 12.0 + content_h + 22.0)
}

fn render_lines(
    out: &mut String,
    mode: LineKind,
    series: &[LineSeries],
    labels: Option<&[String]>,
    y_bounds: Option<(f64, f64)>,
    top_y: f64,
    theme: &Theme,
) -> (f64, f64) {
    let mut cleaned: Vec<(&str, Vec<(f64, f64)>)> = Vec::with_capacity(series.len());
    for s in series {
        let mut pts: Vec<(f64, f64)> = s
            .data
            .iter()
            .copied()
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .collect();
        if matches!(mode, LineKind::Line | LineKind::Area) {
            pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        cleaned.push((s.name.as_str(), pts));
    }
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (_, pts) in &cleaned {
        for &(x, y) in pts {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
    }
    if !min_x.is_finite() || !min_y.is_finite() {
        return empty_notice(out, "No data", top_y, theme);
    }

    let cats = labels.filter(|l| !l.is_empty());
    let single_cat = cats.is_some_and(|c| c.len() == 1);
    let (x_lo, x_hi, x_ticks) = match cats {
        Some(labs) => (0.0, labs.len().saturating_sub(1).max(1) as f64, Vec::new()),
        None => {
            let (lo, hi, step) = nice_bounds(min_x, max_x, 5, false);
            (lo, hi, make_ticks(lo, hi, step))
        }
    };
    let (y_lo, y_hi, y_step) = match y_bounds {
        Some((lo, hi)) if lo.is_finite() && hi.is_finite() && hi > lo => {
            (lo, hi, nice_step(hi - lo, 5))
        }
        _ => nice_bounds(min_y, max_y, 5, matches!(mode, LineKind::Area)),
    };
    let y_ticks = make_ticks(y_lo, y_hi, y_step);
    let max_y_label_px = y_ticks
        .iter()
        .map(|v| text_px(&fmt_num(*v), 11.0))
        .fold(0.0f64, f64::max);
    let left_pad = (max_y_label_px + 20.0).max(52.0);
    let right_pad = 28.0;
    let plot_w = match cats {
        Some(labs) => (labs.len() as f64 * 62.0).clamp(540.0, 820.0),
        None => 580.0,
    };
    let width = left_pad + plot_w + right_pad;

    let mut plot_y = top_y + 8.0;
    if series.len() > 1 {
        let items: Vec<(String, String)> = series
            .iter()
            .enumerate()
            .map(|(i, s)| (s.name.clone(), hex(series_rgb(i, theme))))
            .collect();
        plot_y = layout_legend(out, &items, left_pad, plot_y, plot_w, theme);
    }
    let plot_h = 250.0;
    let plot_x = left_pad;
    let map_x = |x: f64| -> f64 {
        if single_cat {
            plot_x + plot_w / 2.0
        } else {
            plot_x + (x - x_lo) / (x_hi - x_lo) * plot_w
        }
    };
    let map_y = |y: f64| -> f64 { plot_y + plot_h - (y - y_lo) / (y_hi - y_lo) * plot_h };

    // Y gridlines and tick labels.
    for &yv in &y_ticks {
        let py = map_y(yv);
        let _ = writeln!(
            out,
            r#"<line x1="{plot_x:.2}" y1="{py:.2}" x2="{:.2}" y2="{py:.2}" stroke="{}" stroke-width="1"/>"#,
            plot_x + plot_w,
            theme.grid
        );
        let _ = writeln!(
            out,
            r#"<text x="{:.2}" y="{:.2}" text-anchor="end" font-size="11" fill="{}">{}</text>"#,
            plot_x - 8.0,
            py + 3.8,
            theme.muted,
            escape_xml(&fmt_num(yv))
        );
    }
    // Axes.
    let _ = writeln!(
        out,
        r#"<line x1="{plot_x:.2}" y1="{plot_y:.2}" x2="{plot_x:.2}" y2="{:.2}" stroke="{}" stroke-width="1.2"/>"#,
        plot_y + plot_h,
        theme.grid
    );
    let _ = writeln!(
        out,
        r#"<line x1="{plot_x:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{}" stroke-width="1.2"/>"#,
        plot_y + plot_h,
        plot_x + plot_w,
        plot_y + plot_h,
        theme.muted
    );

    // X tick labels.
    let x_label_y = plot_y + plot_h + 19.0;
    if let Some(labs) = cats {
        let max_labels = ((plot_w / 64.0).floor() as usize).max(2);
        let step = labs.len().div_ceil(max_labels).max(1);
        let slot_cols = ((plot_w / (labs.len().min(max_labels) as f64) - 6.0)
            / (11.0 * CHAR_WIDTH_FACTOR))
            .floor()
            .max(4.0) as usize;
        for (i, lab) in labs.iter().enumerate() {
            if i % step != 0 {
                continue;
            }
            let px = map_x(i as f64);
            let _ = writeln!(
                out,
                r#"<text x="{px:.2}" y="{x_label_y:.2}" text-anchor="middle" font-size="11" fill="{}">{}</text>"#,
                theme.muted,
                escape_xml(&truncate_to_width(lab, slot_cols))
            );
        }
    } else {
        for &xv in &x_ticks {
            let px = map_x(xv);
            let _ = writeln!(
                out,
                r#"<line x1="{px:.2}" y1="{:.2}" x2="{px:.2}" y2="{:.2}" stroke="{}" stroke-width="1"/>"#,
                plot_y + plot_h,
                plot_y + plot_h + 4.0,
                theme.muted
            );
            let _ = writeln!(
                out,
                r#"<text x="{px:.2}" y="{x_label_y:.2}" text-anchor="middle" font-size="11" fill="{}">{}</text>"#,
                theme.muted,
                escape_xml(&fmt_num(xv))
            );
        }
    }

    // Series geometry.
    let base_y = map_y(0.0f64.clamp(y_lo, y_hi));
    for (i, (_, pts)) in cleaned.iter().enumerate() {
        if pts.is_empty() {
            continue;
        }
        let color = hex(series_rgb(i, theme));
        match mode {
            LineKind::Scatter => {
                for &(x, y) in pts {
                    let _ = writeln!(
                        out,
                        r#"<circle cx="{:.2}" cy="{:.2}" r="4.2" fill="{color}" fill-opacity="0.88" stroke="{}" stroke-width="0.8"/>"#,
                        map_x(x),
                        map_y(y),
                        theme.bg
                    );
                }
            }
            LineKind::Line => {
                if pts.len() >= 2 {
                    let coords: Vec<String> = pts
                        .iter()
                        .map(|&(x, y)| format!("{:.2},{:.2}", map_x(x), map_y(y)))
                        .collect();
                    let _ = writeln!(
                        out,
                        r#"<polyline fill="none" stroke="{color}" stroke-width="2.2" stroke-linejoin="round" stroke-linecap="round" points="{}"/>"#,
                        coords.join(" ")
                    );
                }
                if pts.len() <= 24 {
                    let dot_r = if pts.len() == 1 { 4.2 } else { 2.8 };
                    for &(x, y) in pts {
                        let _ = writeln!(
                            out,
                            r#"<circle cx="{:.2}" cy="{:.2}" r="{dot_r:.1}" fill="{color}"/>"#,
                            map_x(x),
                            map_y(y)
                        );
                    }
                }
            }
            LineKind::Area => {
                if pts.len() >= 2 {
                    let first_x = map_x(pts[0].0);
                    let last_x = map_x(pts[pts.len() - 1].0);
                    let mut d = format!("M {first_x:.2} {base_y:.2}");
                    let mut coords = Vec::with_capacity(pts.len());
                    for &(x, y) in pts {
                        let px = map_x(x);
                        let py = map_y(y);
                        let _ = write!(d, " L {px:.2} {py:.2}");
                        coords.push(format!("{px:.2},{py:.2}"));
                    }
                    let _ = write!(d, " L {last_x:.2} {base_y:.2} Z");
                    let _ = writeln!(
                        out,
                        r#"<path d="{d}" fill="{color}" fill-opacity="0.22" stroke="none"/>"#
                    );
                    let _ = writeln!(
                        out,
                        r#"<polyline fill="none" stroke="{color}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" points="{}"/>"#,
                        coords.join(" ")
                    );
                } else {
                    let (x, y) = pts[0];
                    let _ = writeln!(
                        out,
                        r#"<circle cx="{:.2}" cy="{:.2}" r="4.2" fill="{color}"/>"#,
                        map_x(x),
                        map_y(y)
                    );
                }
            }
        }
    }

    (width, plot_y + plot_h + 36.0)
}

fn render_bars(
    out: &mut String,
    orientation: Orientation,
    names: &[String],
    groups: &[BarData],
    top_y: f64,
    theme: &Theme,
) -> (f64, f64) {
    if groups.is_empty() || names.is_empty() {
        return empty_notice(out, "No data", top_y, theme);
    }
    let s_count = names.len();
    let mut min_v = 0.0f64;
    let mut max_v = 0.0f64;
    for g in groups {
        for &v in g.values.iter().take(s_count) {
            if v.is_finite() {
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
        }
    }
    let (v_lo, v_hi, v_step) = nice_bounds(min_v, max_v, 5, true);
    let ticks = make_ticks(v_lo, v_hi, v_step);
    let legend_items = || -> Vec<(String, String)> {
        names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.clone(), hex(series_rgb(i, theme))))
            .collect()
    };

    match orientation {
        Orientation::Vertical => {
            let max_y_px = ticks
                .iter()
                .map(|v| text_px(&fmt_num(*v), 11.0))
                .fold(0.0f64, f64::max);
            let left_pad = (max_y_px + 20.0).max(52.0);
            let right_pad = 28.0;
            let min_group_w = (s_count as f64 * 18.0 + 18.0).max(56.0);
            let plot_w = (groups.len() as f64 * min_group_w).clamp(480.0, 820.0);
            let width = left_pad + plot_w + right_pad;

            let mut plot_y = top_y + 8.0;
            if s_count > 1 {
                plot_y = layout_legend(out, &legend_items(), left_pad, plot_y, plot_w, theme);
            }
            let plot_h = 240.0;
            let plot_x = left_pad;
            let map_y = |v: f64| -> f64 { plot_y + plot_h - (v - v_lo) / (v_hi - v_lo) * plot_h };
            let y0 = map_y(0.0);

            for &tv in &ticks {
                let py = map_y(tv);
                let stroke = if tv.abs() < 1e-9 && v_lo < 0.0 && v_hi > 0.0 {
                    theme.muted
                } else {
                    theme.grid
                };
                let _ = writeln!(
                    out,
                    r#"<line x1="{plot_x:.2}" y1="{py:.2}" x2="{:.2}" y2="{py:.2}" stroke="{stroke}" stroke-width="1"/>"#,
                    plot_x + plot_w
                );
                let _ = writeln!(
                    out,
                    r#"<text x="{:.2}" y="{:.2}" text-anchor="end" font-size="11" fill="{}">{}</text>"#,
                    plot_x - 8.0,
                    py + 3.8,
                    theme.muted,
                    escape_xml(&fmt_num(tv))
                );
            }

            let group_step = plot_w / groups.len() as f64;
            let slot_cols = ((group_step - 8.0) / (11.0 * CHAR_WIDTH_FACTOR))
                .floor()
                .max(4.0) as usize;
            let wrapped: Vec<Vec<String>> = groups
                .iter()
                .map(|g| wrap_label(&g.label, slot_cols, 2))
                .collect();
            let max_lines = wrapped.iter().map(Vec::len).max().unwrap_or(1);

            let usable = group_step * 0.78;
            let gap = if s_count > 1 { 2.0 } else { 0.0 };
            let bar_w = ((usable - gap * (s_count - 1) as f64) / s_count as f64).max(2.0);
            let cluster_w = bar_w * s_count as f64 + gap * (s_count - 1) as f64;

            for (gi, g) in groups.iter().enumerate() {
                let gx = plot_x + gi as f64 * group_step + (group_step - cluster_w) / 2.0;
                for (si, &v) in g.values.iter().take(s_count).enumerate() {
                    if !v.is_finite() {
                        continue;
                    }
                    let yv = map_y(v);
                    let ry = y0.min(yv);
                    let rh = (y0 - yv).abs();
                    if rh > 0.0 {
                        let bx = gx + si as f64 * (bar_w + gap);
                        let _ = writeln!(
                            out,
                            r#"<rect x="{bx:.2}" y="{ry:.2}" width="{bar_w:.2}" height="{rh:.2}" rx="2" fill="{}"/>"#,
                            hex(series_rgb(si, theme))
                        );
                    }
                }
                let cx = plot_x + (gi as f64 + 0.5) * group_step;
                for (li, line) in wrapped[gi].iter().enumerate() {
                    let ly = plot_y + plot_h + 17.0 + li as f64 * 13.5;
                    let _ = writeln!(
                        out,
                        r#"<text x="{cx:.2}" y="{ly:.2}" text-anchor="middle" font-size="11" fill="{}">{}</text>"#,
                        theme.muted,
                        escape_xml(line)
                    );
                }
            }
            let _ = writeln!(
                out,
                r#"<line x1="{plot_x:.2}" y1="{y0:.2}" x2="{:.2}" y2="{y0:.2}" stroke="{}" stroke-width="1.2"/>"#,
                plot_x + plot_w,
                theme.muted
            );
            let bottom_pad = if max_lines > 1 { 46.0 } else { 32.0 };
            (width, plot_y + plot_h + bottom_pad)
        }
        Orientation::Horizontal => {
            let short_labels: Vec<String> = groups
                .iter()
                .map(|g| truncate_to_width(&g.label, 22))
                .collect();
            let max_label_px = short_labels
                .iter()
                .map(|l| text_px(l, 11.5))
                .fold(0.0f64, f64::max);
            let left_pad = (max_label_px + 20.0).clamp(68.0, 180.0);
            let plot_w = 500.0;
            let right_pad = 56.0;
            let width = left_pad + plot_w + right_pad;

            let mut plot_y = top_y + 8.0;
            if s_count > 1 {
                plot_y = layout_legend(out, &legend_items(), left_pad, plot_y, plot_w, theme);
            }
            let bar_h = 16.0;
            let gap = if s_count > 1 { 3.0 } else { 0.0 };
            let group_h = (s_count as f64 * bar_h + (s_count - 1) as f64 * gap + 14.0).max(32.0);
            let plot_h = groups.len() as f64 * group_h;
            let plot_x = left_pad;
            let map_x = |v: f64| -> f64 { plot_x + (v - v_lo) / (v_hi - v_lo) * plot_w };
            let x0 = map_x(0.0);

            for &tv in &ticks {
                let px = map_x(tv);
                let stroke = if tv.abs() < 1e-9 && v_lo < 0.0 && v_hi > 0.0 {
                    theme.muted
                } else {
                    theme.grid
                };
                let _ = writeln!(
                    out,
                    r#"<line x1="{px:.2}" y1="{plot_y:.2}" x2="{px:.2}" y2="{:.2}" stroke="{stroke}" stroke-width="1"/>"#,
                    plot_y + plot_h
                );
                let _ = writeln!(
                    out,
                    r#"<text x="{px:.2}" y="{:.2}" text-anchor="middle" font-size="11" fill="{}">{}</text>"#,
                    plot_y + plot_h + 18.0,
                    theme.muted,
                    escape_xml(&fmt_num(tv))
                );
            }

            let cluster_h = s_count as f64 * bar_h + (s_count - 1) as f64 * gap;
            for (gi, g) in groups.iter().enumerate() {
                let gy = plot_y + gi as f64 * group_h + (group_h - cluster_h) / 2.0;
                let cy = plot_y + (gi as f64 + 0.5) * group_h + 4.0;
                let _ = writeln!(
                    out,
                    r#"<text x="{:.2}" y="{cy:.2}" text-anchor="end" font-size="11.5" fill="{}">{}</text>"#,
                    plot_x - 10.0,
                    theme.fg,
                    escape_xml(&short_labels[gi])
                );
                for (si, &v) in g.values.iter().take(s_count).enumerate() {
                    if !v.is_finite() {
                        continue;
                    }
                    let xv = map_x(v);
                    let rx = x0.min(xv);
                    let rw = (xv - x0).abs();
                    let by = gy + si as f64 * (bar_h + gap);
                    let rgb = series_rgb(si, theme);
                    if rw > 0.0 {
                        let _ = writeln!(
                            out,
                            r#"<rect x="{rx:.2}" y="{by:.2}" width="{rw:.2}" height="{bar_h:.2}" rx="2" fill="{}"/>"#,
                            hex(rgb)
                        );
                    }
                    let vlabel = fmt_num(v);
                    let vpx = text_px(&vlabel, 10.5);
                    if v < 0.0 && rx - plot_x < vpx + 8.0 && rw > vpx + 10.0 {
                        let _ = writeln!(
                            out,
                            r#"<text x="{:.2}" y="{:.2}" font-size="10.5" fill="{}">{}</text>"#,
                            rx + 5.0,
                            by + bar_h * 0.72,
                            ink_on_rgb(rgb),
                            escape_xml(&vlabel)
                        );
                    } else if v < 0.0 {
                        let _ = writeln!(
                            out,
                            r#"<text x="{:.2}" y="{:.2}" text-anchor="end" font-size="10.5" fill="{}">{}</text>"#,
                            rx - 5.0,
                            by + bar_h * 0.72,
                            theme.muted,
                            escape_xml(&vlabel)
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            r#"<text x="{:.2}" y="{:.2}" font-size="10.5" fill="{}">{}</text>"#,
                            rx + rw + 5.0,
                            by + bar_h * 0.72,
                            theme.muted,
                            escape_xml(&vlabel)
                        );
                    }
                }
            }
            let _ = writeln!(
                out,
                r#"<line x1="{x0:.2}" y1="{plot_y:.2}" x2="{x0:.2}" y2="{:.2}" stroke="{}" stroke-width="1.2"/>"#,
                plot_y + plot_h,
                theme.muted
            );
            (width, plot_y + plot_h + 34.0)
        }
    }
}

fn render_heat(
    out: &mut String,
    rows: &[String],
    cols: &[String],
    cells: &[Vec<f64>],
    top_y: f64,
    theme: &Theme,
) -> (f64, f64) {
    if rows.is_empty() || cols.is_empty() {
        return empty_notice(out, "No data", top_y, theme);
    }
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for r in 0..rows.len() {
        for c in 0..cols.len() {
            if let Some(v) = cells.get(r).and_then(|row| row.get(c)).copied()
                && v.is_finite()
            {
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
        }
    }
    if !min_v.is_finite() || !max_v.is_finite() {
        min_v = 0.0;
        max_v = 1.0;
    }

    let short_rows: Vec<String> = rows.iter().map(|r| truncate_to_width(r, 18)).collect();
    let max_row_px = short_rows
        .iter()
        .map(|l| text_px(l, 11.5))
        .fold(0.0f64, f64::max);
    let left_pad = (max_row_px + 20.0).clamp(56.0, 150.0);
    let max_col_px = cols
        .iter()
        .map(|c| text_px(&truncate_to_width(c, 12), 11.0))
        .fold(0.0f64, f64::max);
    let cell_w = (520.0 / cols.len() as f64)
        .max(max_col_px + 12.0)
        .clamp(38.0, 92.0);
    let cell_h = if rows.len() <= 6 { 42.0 } else { 32.0 };
    let plot_w = cols.len() as f64 * cell_w;
    let plot_h = rows.len() as f64 * cell_h;
    let right_pad = 86.0;
    let width = left_pad + plot_w + right_pad;
    let plot_x = left_pad;
    let plot_y = top_y + 10.0;

    let (low, mid, high) = heat_stops(theme.dark);
    let _ = writeln!(
        out,
        r#"<defs><linearGradient id="praxis-heat-grad" x1="0" y1="1" x2="0" y2="0"><stop offset="0%" stop-color="{}"/><stop offset="50%" stop-color="{}"/><stop offset="100%" stop-color="{}"/></linearGradient></defs>"#,
        hex(low),
        hex(mid),
        hex(high)
    );

    let span = max_v - min_v;
    for (r, row_label) in short_rows.iter().enumerate() {
        let ry = plot_y + r as f64 * cell_h;
        let _ = writeln!(
            out,
            r#"<text x="{:.2}" y="{:.2}" text-anchor="end" font-size="11.5" fill="{}">{}</text>"#,
            plot_x - 10.0,
            ry + cell_h / 2.0 + 4.0,
            theme.fg,
            escape_xml(row_label)
        );
        for c in 0..cols.len() {
            let cx = plot_x + c as f64 * cell_w;
            let val = cells.get(r).and_then(|row| row.get(c)).copied();
            let (fill_rgb, label) = match val {
                Some(v) if v.is_finite() => {
                    let t = if span.abs() < f64::EPSILON {
                        0.5
                    } else {
                        (v - min_v) / span
                    };
                    (heat_rgb(t, theme.dark), Some(fmt_num(v)))
                }
                _ => (heat_rgb(0.0, theme.dark), None),
            };
            let _ = writeln!(
                out,
                r#"<rect x="{:.2}" y="{:.2}" width="{:.2}" height="{:.2}" rx="3" fill="{}"/>"#,
                cx + 1.0,
                ry + 1.0,
                cell_w - 2.0,
                cell_h - 2.0,
                hex(fill_rgb)
            );
            if let Some(txt) = label
                && cell_w >= 38.0
                && cell_h >= 24.0
            {
                let _ = writeln!(
                    out,
                    r#"<text x="{:.2}" y="{:.2}" text-anchor="middle" font-size="11" font-weight="500" fill="{}">{}</text>"#,
                    cx + cell_w / 2.0,
                    ry + cell_h / 2.0 + 3.8,
                    ink_on_rgb(fill_rgb),
                    escape_xml(&txt)
                );
            }
        }
    }

    let col_cols = ((cell_w - 4.0) / (11.0 * CHAR_WIDTH_FACTOR))
        .floor()
        .max(3.0) as usize;
    for (c, col_label) in cols.iter().enumerate() {
        let cx = plot_x + (c as f64 + 0.5) * cell_w;
        let _ = writeln!(
            out,
            r#"<text x="{cx:.2}" y="{:.2}" text-anchor="middle" font-size="11" fill="{}">{}</text>"#,
            plot_y + plot_h + 18.0,
            theme.muted,
            escape_xml(&truncate_to_width(col_label, col_cols))
        );
    }

    // Color scale legend bar.
    let bar_x = plot_x + plot_w + 22.0;
    let bar_h = plot_h.max(64.0);
    let _ = writeln!(
        out,
        r#"<rect x="{bar_x:.2}" y="{plot_y:.2}" width="12" height="{bar_h:.2}" rx="2" fill="url(#praxis-heat-grad)"/>"#
    );
    let _ = writeln!(
        out,
        r#"<text x="{:.2}" y="{:.2}" font-size="10.5" fill="{}">{}</text>"#,
        bar_x + 18.0,
        plot_y + 9.0,
        theme.muted,
        escape_xml(&fmt_num(max_v))
    );
    let _ = writeln!(
        out,
        r#"<text x="{:.2}" y="{:.2}" font-size="10.5" fill="{}">{}</text>"#,
        bar_x + 18.0,
        plot_y + bar_h - 1.0,
        theme.muted,
        escape_xml(&fmt_num(min_v))
    );

    (width, plot_y + bar_h + 36.0)
}

fn render_hist(out: &mut String, values: &[f64], top_y: f64, theme: &Theme) -> (f64, f64) {
    let vals: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if vals.is_empty() {
        return empty_notice(out, "No data", top_y, theme);
    }
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for &v in &vals {
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    let span = max_v - min_v;
    let (edges, counts): (Vec<f64>, Vec<usize>) =
        if !span.is_finite() || span <= f64::EPSILON * max_v.abs().max(1.0) {
            (vec![min_v - 0.5, min_v + 0.5], vec![vals.len()])
        } else {
            let bins = (1.0 + (vals.len() as f64).log2()).ceil().clamp(5.0, 20.0) as usize;
            let bin_w = span / bins as f64;
            let mut counts = vec![0usize; bins];
            for &v in &vals {
                let raw = ((v - min_v) / bin_w).floor();
                let idx = if raw <= 0.0 {
                    0
                } else {
                    (raw as usize).min(bins - 1)
                };
                counts[idx] += 1;
            }
            let edges = (0..=bins).map(|i| min_v + i as f64 * bin_w).collect();
            (edges, counts)
        };

    let max_count = counts.iter().copied().max().unwrap_or(1) as f64;
    let (y_lo, y_hi, y_step) = nice_bounds(0.0, max_count, 5, true);
    let y_ticks = make_ticks(y_lo, y_hi, y_step);
    let max_y_px = y_ticks
        .iter()
        .map(|v| text_px(&fmt_num(*v), 11.0))
        .fold(0.0f64, f64::max);
    let left_pad = (max_y_px + 20.0).max(52.0);
    let plot_w = 560.0;
    let right_pad = 28.0;
    let width = left_pad + plot_w + right_pad;
    let plot_x = left_pad;
    let plot_y = top_y + 10.0;
    let plot_h = 240.0;
    let map_y = |v: f64| -> f64 { plot_y + plot_h - (v - y_lo) / (y_hi - y_lo) * plot_h };

    for &yv in &y_ticks {
        let py = map_y(yv);
        let _ = writeln!(
            out,
            r#"<line x1="{plot_x:.2}" y1="{py:.2}" x2="{:.2}" y2="{py:.2}" stroke="{}" stroke-width="1"/>"#,
            plot_x + plot_w,
            theme.grid
        );
        let _ = writeln!(
            out,
            r#"<text x="{:.2}" y="{:.2}" text-anchor="end" font-size="11" fill="{}">{}</text>"#,
            plot_x - 8.0,
            py + 3.8,
            theme.muted,
            escape_xml(&fmt_num(yv))
        );
    }

    let bins = counts.len();
    let bin_px = plot_w / bins as f64;
    let bar_gap = if bin_px > 6.0 { 1.5 } else { 0.5 };
    let color = hex(series_rgb(0, theme));
    let y0 = map_y(0.0);
    for (i, &count) in counts.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let bx = plot_x + i as f64 * bin_px + bar_gap / 2.0;
        let bw = (bin_px - bar_gap).max(1.0);
        let yv = map_y(count as f64);
        let rh = (y0 - yv).abs();
        if rh > 0.0 {
            let _ = writeln!(
                out,
                r#"<rect x="{bx:.2}" y="{yv:.2}" width="{bw:.2}" height="{rh:.2}" rx="1.5" fill="{color}"/>"#
            );
        }
    }

    let _ = writeln!(
        out,
        r#"<line x1="{plot_x:.2}" y1="{y0:.2}" x2="{:.2}" y2="{y0:.2}" stroke="{}" stroke-width="1.2"/>"#,
        plot_x + plot_w,
        theme.muted
    );

    let edge_step = edges.len().div_ceil(8).max(1);
    for (i, &edge) in edges.iter().enumerate() {
        if i % edge_step != 0 {
            continue;
        }
        let px = plot_x + i as f64 * bin_px;
        let _ = writeln!(
            out,
            r#"<line x1="{px:.2}" y1="{y0:.2}" x2="{px:.2}" y2="{:.2}" stroke="{}" stroke-width="1"/>"#,
            y0 + 4.0,
            theme.muted
        );
        let _ = writeln!(
            out,
            r#"<text x="{px:.2}" y="{:.2}" text-anchor="middle" font-size="11" fill="{}">{}</text>"#,
            y0 + 18.0,
            theme.muted,
            escape_xml(&fmt_num(edge))
        );
    }

    (width, plot_y + plot_h + 36.0)
}

#[cfg(test)]
mod tests {
    use super::super::chart::{BarData, Chart, LineKind, LineSeries, Orientation};
    use super::{chart_to_svg, render_svg};

    fn assert_self_contained(svg: &str) {
        let stripped = svg.replace(r#"xmlns="http://www.w3.org/2000/svg""#, "");
        assert!(!stripped.contains("http://"), "unexpected http:// in {svg}");
        assert!(
            !stripped.contains("https://"),
            "unexpected https:// in {svg}"
        );
        assert!(!stripped.contains("file://"), "unexpected file:// in {svg}");
        assert!(!stripped.contains("<image"), "unexpected <image in {svg}");
        assert!(!stripped.contains("<link"), "unexpected <link in {svg}");
        assert!(!stripped.contains("@import"), "unexpected @import in {svg}");
        assert!(!stripped.contains("NaN"), "unexpected NaN in {svg}");
    }

    #[test]
    fn pie_and_single_slice_and_empty() {
        let svg = render_svg(
            "mermaid",
            "pie title Pets\n  \"Dogs\" : 386\n  \"Cats\" : 85\n  \"Rats\" : 15\n",
            true,
        )
        .unwrap();
        assert_self_contained(&svg);
        assert!(svg.contains("<path "));
        assert!(svg.contains("Pets"));
        assert!(svg.contains("Dogs"));

        let single = chart_to_svg(
            Some("Only"),
            &Chart::Pie(vec![("All".to_owned(), 10.0), ("Zero".to_owned(), 0.0)]),
            false,
        );
        assert_self_contained(&single);
        assert!(single.contains("<circle "));
        assert!(single.contains("100%"));

        let empty = chart_to_svg(
            None,
            &Chart::Pie(vec![("A".to_owned(), 0.0), ("B".to_owned(), -3.0)]),
            true,
        );
        assert_self_contained(&empty);
        assert!(empty.contains("No positive data"));
    }

    #[test]
    fn lines_area_scatter_and_constant() {
        let line = render_svg(
            "mermaid",
            "xychart-beta\n  title \"Trend\"\n  x-axis [jan, feb, mar]\n  y-axis 0 --> 100\n  line [10, 40, 25]\n",
            true,
        )
        .unwrap();
        assert_self_contained(&line);
        assert!(line.contains("<polyline "));

        let area = render_svg(
            "vega-lite",
            r#"{"data":{"values":[{"x":0,"y":2},{"x":1,"y":5},{"x":2,"y":3}]},"mark":"area","encoding":{"x":{"field":"x","type":"quantitative"},"y":{"field":"y","type":"quantitative"}}}"#,
            false,
        )
        .unwrap();
        assert_self_contained(&area);
        assert!(area.contains("fill-opacity=\"0.22\""));
        assert!(area.contains("<polyline "));

        let scatter = render_svg(
            "vega-lite",
            r#"{"data":{"values":[{"a":1,"b":2,"g":"x"},{"a":2,"b":4,"g":"y"}]},"mark":"point","encoding":{"x":{"field":"a","type":"quantitative"},"y":{"field":"b","type":"quantitative"},"color":{"field":"g","type":"nominal"}}}"#,
            true,
        )
        .unwrap();
        assert_self_contained(&scatter);
        assert!(scatter.contains("<circle "));

        let constant = chart_to_svg(
            None,
            &Chart::Lines {
                mode: LineKind::Line,
                series: vec![LineSeries {
                    name: "flat".to_owned(),
                    data: vec![(3.0, 5.0)],
                }],
                labels: None,
                y_bounds: None,
            },
            true,
        );
        assert_self_contained(&constant);
        assert!(constant.contains("<circle "));
    }

    #[test]
    fn bars_vertical_and_horizontal_grouped() {
        let vert = render_svg(
            "vegalite",
            r#"{"data":{"values":[
            {"q":"Q1","s":"a","v":3},{"q":"Q1","s":"b","v":5},{"q":"Q2","s":"a","v":4},{"q":"Q2","s":"b","v":2}]},
            "mark":{"type":"bar"},"encoding":{"x":{"field":"q","type":"nominal"},"y":{"field":"v","type":"quantitative"},"color":{"field":"s","type":"nominal"}}}"#,
            true,
        )
        .unwrap();
        assert_self_contained(&vert);
        assert!(vert.contains("<rect "));
        assert!(vert.contains("Q1"));

        let horiz = chart_to_svg(
            Some("Horizontal"),
            &Chart::Bars {
                orientation: Orientation::Horizontal,
                names: vec!["s1".to_owned(), "s2".to_owned()],
                groups: vec![
                    BarData {
                        label: "Alpha".to_owned(),
                        values: vec![10.0, 20.0],
                    },
                    BarData {
                        label: "Beta".to_owned(),
                        values: vec![-5.0, 15.0],
                    },
                ],
            },
            false,
        );
        assert_self_contained(&horiz);
        assert!(horiz.contains("Alpha"));
        assert!(horiz.contains("Beta"));
        assert!(horiz.contains("<rect "));
    }

    #[test]
    fn heat_and_hist() {
        let heat = render_svg(
            "vega-lite",
            r#"{"data":{"values":[
            {"d":"Mon","h":"am","n":3},{"d":"Mon","h":"pm","n":8},{"d":"Tue","h":"am","n":5},{"d":"Tue","h":"pm","n":1}]},
            "mark":"rect","encoding":{"x":{"field":"d","type":"ordinal"},"y":{"field":"h","type":"ordinal"},"color":{"field":"n","type":"quantitative"}}}"#,
            true,
        )
        .unwrap();
        assert_self_contained(&heat);
        assert!(heat.contains("linearGradient"));
        assert!(heat.contains("Mon"));

        let hist = render_svg(
            "vega-lite",
            r#"{"data":{"values":[{"a":1},{"a":2},{"a":2},{"a":3},{"a":9}]},
            "mark":"bar","encoding":{"x":{"field":"a","bin":true,"type":"quantitative"},"y":{"aggregate":"count"}}}"#,
            false,
        )
        .unwrap();
        assert_self_contained(&hist);
        assert!(hist.contains("<rect "));

        let const_hist = chart_to_svg(None, &Chart::Hist(vec![7.0, 7.0, 7.0]), true);
        assert_self_contained(&const_hist);
        assert!(const_hist.contains("6.5"));
        assert!(const_hist.contains("7.5"));
    }

    #[test]
    fn dark_and_light_palettes_differ() {
        let src = "pie\n  \"A\" : 60\n  \"B\" : 40\n";
        let dark = render_svg("mermaid", src, true).unwrap();
        let light = render_svg("mermaid", src, false).unwrap();
        assert!(dark.contains("#202630"));
        assert!(light.contains("#EEF2F6"));
        assert_ne!(dark, light);
    }

    #[test]
    fn xml_escaping_and_cjk_labels() {
        let svg = chart_to_svg(
            Some("销售额 <Q1> & \"Q2\" '测试'"),
            &Chart::Pie(vec![
                ("苹果 & 梨".to_owned(), 60.0),
                ("香蕉<优>".to_owned(), 40.0),
            ]),
            true,
        );
        assert_self_contained(&svg);
        assert!(svg.contains("&lt;Q1&gt;"));
        assert!(svg.contains("&amp;"));
        assert!(svg.contains("&quot;Q2&quot;"));
        assert!(svg.contains("&apos;测试&apos;"));
        assert!(svg.contains("苹果 &amp; 梨"));
        assert!(svg.contains("香蕉&lt;优&gt;"));
        assert!(svg.contains("PingFang SC"));
    }

    #[test]
    fn unsupported_returns_none() {
        assert!(render_svg("mermaid", "graph LR\n  A-->B", true).is_none());
        assert!(
            render_svg(
                "vega-lite",
                r#"{"data":{"url":"x.csv"},"mark":"bar"}"#,
                false
            )
            .is_none()
        );
    }
}
