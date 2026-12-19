//! Data charts in answers: mermaid `pie` / `xychart-beta` and Vega-Lite blocks
//! are drawn by tui-chart into an off-screen buffer and read back as lines.

use mermaid_text::{
    detect::{DiagramKind, detect},
    parser,
    xy_chart::{XAxis, XyOrientation},
};
use ratatui::{
    buffer::{Buffer, Cell},
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Widget,
};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use tui_chart::{
    Axis, BarChart, BarGroup, BarOrientation, Heatmap, Histogram, LegendPosition, LineChart,
    LineMode, PALETTE, PieChart, PieSlice, Series,
};
use unicode_width::UnicodeWidthStr;

/// Narrowest plot worth drawing. Smaller viewports scroll horizontally.
pub(super) const MIN_WIDTH: u16 = 30;
const HEIGHT: u16 = 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LineKind {
    Line,
    Area,
    Scatter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Orientation {
    Vertical,
    Horizontal,
}

#[derive(Clone)]
pub(super) struct LineSeries {
    pub(super) name: String,
    pub(super) data: Vec<(f64, f64)>,
}

#[derive(Clone)]
pub(super) struct BarData {
    pub(super) label: String,
    pub(super) values: Vec<f64>,
}

#[derive(Clone)]
pub(super) enum Chart {
    Pie(Vec<(String, f64)>),
    Lines {
        mode: LineKind,
        series: Vec<LineSeries>,
        labels: Option<Vec<String>>,
        y_bounds: Option<(f64, f64)>,
    },
    Bars {
        orientation: Orientation,
        names: Vec<String>,
        groups: Vec<BarData>,
    },
    Heat {
        rows: Vec<String>,
        cols: Vec<String>,
        cells: Vec<Vec<f64>>,
    },
    Hist(Vec<f64>),
}

/// Parses a mermaid `pie`/`xychart-beta` or supported Vega-Lite block into a
/// chart model shared by terminal and SVG renderers.
pub(super) fn parse(info: &str, source: &str) -> Option<(Option<String>, Chart)> {
    match info {
        "mermaid" => mermaid(source),
        "vega-lite" | "vegalite" => vega_lite(source),
        _ => None,
    }
}

/// The lines of the chart a code block describes, `width` columns wide at
/// most. `None` when the block is not a chart this module draws.
pub fn render(info: &str, source: &str, width: usize) -> Option<Vec<Line<'static>>> {
    let width = u16::try_from(width).ok().filter(|w| *w >= MIN_WIDTH)?;
    let (title, chart) = parse(info, source)?;
    let height = match &chart {
        Chart::Heat { rows, .. } => (rows.len() as u16 + 4).clamp(8, 24),
        Chart::Bars {
            groups,
            orientation: Orientation::Horizontal,
            ..
        } => (groups.len() as u16 * 2 + 3).clamp(HEIGHT, 30),
        _ => HEIGHT,
    };
    let area = Rect::new(0, 0, width, height);
    let mut buffer = Buffer::empty(area);
    draw(chart.clone(), area, &mut buffer);
    let mut lines = Vec::new();
    if let Some(title) = title {
        lines.push(Line::styled(
            title,
            Style::new().add_modifier(Modifier::BOLD),
        ));
    }
    lines.extend(summary_lines(&chart, usize::from(width)));
    lines.extend(read_back(&buffer));
    Some(lines)
}

fn summary_lines(chart: &Chart, width: usize) -> Vec<Line<'static>> {
    let text = match chart {
        Chart::Pie(slices) => {
            let legend = slices
                .iter()
                .take(4)
                .map(|(name, value)| format!("{name} {}", compact_number(*value)))
                .collect::<Vec<_>>()
                .join(" · ");
            if slices.len() > 4 {
                format!("图例 {legend} · +{} 项", slices.len() - 4)
            } else {
                format!("图例 {legend}")
            }
        }
        Chart::Lines {
            series, y_bounds, ..
        } => {
            let names = series
                .iter()
                .map(|series| series.name.as_str())
                .collect::<Vec<_>>()
                .join(" · ");
            let labels = series
                .iter()
                .flat_map(|series| {
                    series.data.iter().take(3).map(move |(x, y)| {
                        format!("{}[{x:.0}]={}", series.name, compact_number(*y))
                    })
                })
                .take(6)
                .collect::<Vec<_>>()
                .join(" · ");
            let range = y_bounds
                .map(|(min, max)| {
                    format!(" · 值域 {}–{}", compact_number(min), compact_number(max))
                })
                .unwrap_or_default();
            format!("图例 {names} · 标注 {labels}{range}")
        }
        Chart::Bars { names, groups, .. } => {
            let peak = groups
                .iter()
                .flat_map(|group| group.values.iter().map(move |value| (&group.label, *value)))
                .max_by(|(_, a), (_, b)| a.total_cmp(b));
            let peak = peak
                .map(|(label, value)| format!("{label} {}", compact_number(value)))
                .unwrap_or_default();
            let labels = groups
                .iter()
                .take(4)
                .filter_map(|group| {
                    group
                        .values
                        .iter()
                        .enumerate()
                        .max_by(|(_, a), (_, b)| a.total_cmp(b))
                        .map(|(index, value)| {
                            format!(
                                "{}[{}]={}",
                                group.label,
                                names[index],
                                compact_number(*value)
                            )
                        })
                })
                .collect::<Vec<_>>()
                .join(" · ");
            format!("峰值 {peak} · 标注 {labels} · 图例 {}", names.join(" · "))
        }
        Chart::Heat { rows, cols, .. } => format!("{}×{} 数据", rows.len(), cols.len()),
        Chart::Hist(values) => {
            let (min, max) = match values.iter().fold(None, |range, value| match range {
                None => Some((*value, *value)),
                Some((min, max)) => Some((min.min(*value), max.max(*value))),
            }) {
                Some(range) => range,
                None => return vec![Line::styled("空数据", Style::default().fg(Color::DarkGray))],
            };
            format!(
                "{} 个值 · 值域 {}–{}",
                values.len(),
                compact_number(min),
                compact_number(max)
            )
        }
    };
    vec![Line::styled(
        truncate_summary(&text, width),
        Style::default().fg(Color::DarkGray),
    )]
}

fn compact_number(value: f64) -> String {
    if value.abs() >= 1_000_000_000.0 {
        format!("{:.1}B", value / 1_000_000_000.0)
    } else if value.abs() >= 1_000_000.0 {
        format!("{:.1}M", value / 1_000_000.0)
    } else if value.abs() >= 1_000.0 {
        format!("{:.1}K", value / 1_000.0)
    } else if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

fn truncate_summary(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    let max = width.saturating_sub(1);
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1);
        if used + cw > max {
            break;
        }
        used += cw;
        out.push(ch);
    }
    out.push('…');
    out
}

fn draw(chart: Chart, area: Rect, buffer: &mut Buffer) {
    match chart {
        Chart::Pie(slices) => {
            let slices = slices
                .iter()
                .enumerate()
                .map(|(i, (label, value))| PieSlice::new(label, *value, PALETTE[i % PALETTE.len()]))
                .collect();
            PieChart::new(slices).render(area, buffer);
        }
        Chart::Lines {
            mode,
            series,
            labels,
            y_bounds,
        } => {
            let mode = match mode {
                LineKind::Line => LineMode::Line,
                LineKind::Area => LineMode::Area,
                LineKind::Scatter => LineMode::Scatter,
            };
            let single = series.len() == 1;
            let series = series
                .into_iter()
                .map(|s| Series::new(s.name).data(s.data).mode(mode))
                .collect();
            let mut x = Axis::new();
            if let Some(labels) = labels {
                x = x
                    .bounds(0.0, labels.len().saturating_sub(1).max(1) as f64)
                    .labels(labels);
            }
            let mut y = Axis::new().grid(true);
            if let Some((min, max)) = y_bounds {
                y = y.bounds(min, max);
            }
            let legend = if single {
                LegendPosition::None
            } else {
                LegendPosition::TopRight
            };
            LineChart::new(series)
                .mode(mode)
                .x_axis(x)
                .y_axis(y)
                .legend(legend)
                .render(area, buffer);
        }
        Chart::Bars {
            orientation,
            names,
            groups,
        } => {
            let orientation = match orientation {
                Orientation::Vertical => BarOrientation::Vertical,
                Orientation::Horizontal => BarOrientation::Horizontal,
            };
            let groups = groups
                .into_iter()
                .map(|g| BarGroup::new(g.label, g.values))
                .collect();
            let mut bars = BarChart::new(groups).orientation(orientation);
            if names.len() > 1 {
                bars = bars.series_names(names);
            }
            bars.render(area, buffer);
        }
        Chart::Heat { rows, cols, cells } => {
            Heatmap::new(cells)
                .row_labels(rows)
                .col_labels(cols)
                .stretch(true)
                .render(area, buffer);
        }
        Chart::Hist(values) => Histogram::new(values).render(area, buffer),
    }
}

/// The style of a cell, with the terminal's default colors left unset so the
/// code background of the line shows through.
fn style_of(cell: &Cell) -> Style {
    let style = cell.style();
    let mut out = Style::default().add_modifier(style.add_modifier);
    if let Some(fg) = style.fg.filter(|c| *c != Color::Reset) {
        out = out.fg(fg);
    }
    if let Some(bg) = style.bg.filter(|c| *c != Color::Reset) {
        out = out.bg(bg);
    }
    out
}

/// One line per buffer row, one span per run of cells with the same style,
/// without the unstyled blanks at the end of the row.
fn read_back(buffer: &Buffer) -> Vec<Line<'static>> {
    let area = buffer.area;
    (area.top()..area.bottom())
        .map(|y| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut x = area.left();
            while x < area.right() {
                let cell = &buffer[(x, y)];
                x += cell.symbol().width().max(1) as u16;
                let style = style_of(cell);
                match spans.last_mut() {
                    Some(last) if last.style == style => {
                        last.content.to_mut().push_str(cell.symbol());
                    }
                    _ => spans.push(Span::styled(cell.symbol().to_owned(), style)),
                }
            }
            if let Some(last) = spans.last_mut()
                && last.style == Style::default()
            {
                let kept = last.content.trim_end().len();
                last.content.to_mut().truncate(kept);
            }
            Line::from(spans)
        })
        .collect()
}

fn mermaid(source: &str) -> Option<(Option<String>, Chart)> {
    match detect(source).ok()? {
        DiagramKind::Pie => {
            let pie = parser::pie::parse(source).ok()?;
            let slices = pie.slices.into_iter().map(|s| (s.label, s.value)).collect();
            Some((pie.title, Chart::Pie(slices)))
        }
        DiagramKind::XyChart => {
            let xy = parser::xy_chart::parse(source).ok()?;
            let n = xy.data_count();
            let labels = match &xy.x_axis {
                XAxis::Categorical { labels } => labels.clone(),
                XAxis::Numeric { min, max, .. } => (0..n)
                    .map(|i| {
                        format!(
                            "{}",
                            min + (max - min) * i as f64 / n.saturating_sub(1).max(1) as f64
                        )
                    })
                    .collect(),
            };
            let chart = if xy.line_series.is_empty() || !xy.bar_series.is_empty() {
                let orientation = match xy.orientation {
                    XyOrientation::Horizontal => Orientation::Horizontal,
                    XyOrientation::Vertical => Orientation::Vertical,
                };
                let mut names = vec!["bar".to_owned()];
                let mut columns = vec![xy.bar_series];
                if !xy.line_series.is_empty() {
                    names.push("line".to_owned());
                    columns.push(xy.line_series);
                }
                let groups = (0..n)
                    .map(|i| BarData {
                        label: labels.get(i).cloned().unwrap_or_default(),
                        values: columns
                            .iter()
                            .map(|c| c.get(i).copied().unwrap_or(0.0))
                            .collect(),
                    })
                    .collect();
                Chart::Bars {
                    orientation,
                    names,
                    groups,
                }
            } else {
                let data = xy
                    .line_series
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| (i as f64, v))
                    .collect();
                Chart::Lines {
                    mode: LineKind::Line,
                    series: vec![LineSeries {
                        name: "line".to_owned(),
                        data,
                    }],
                    labels: Some(labels),
                    y_bounds: (xy.y_axis.max > xy.y_axis.min)
                        .then_some((xy.y_axis.min, xy.y_axis.max)),
                }
            };
            Some((xy.title, chart))
        }
        _ => None,
    }
}

/// The Vega-Lite subset that is drawn. Unknown keys fail the parse, so a spec
/// with `transform`, `layer`, `data.url` and the like stays as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    #[serde(rename = "$schema")]
    _schema: Option<String>,
    #[serde(rename = "description")]
    _description: Option<String>,
    #[serde(rename = "width")]
    _width: Option<Value>,
    #[serde(rename = "height")]
    _height: Option<Value>,
    data: Data,
    mark: Mark,
    #[serde(default)]
    encoding: Encoding,
    title: Option<Title>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    values: Vec<Map<String, Value>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Mark {
    Name(String),
    Object { r#type: String },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Title {
    Text(String),
    Object { text: String },
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Encoding {
    x: Option<Channel>,
    y: Option<Channel>,
    color: Option<Channel>,
    theta: Option<Channel>,
    #[serde(rename = "tooltip")]
    _tooltip: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Channel {
    #[serde(default)]
    field: String,
    r#type: Option<String>,
    bin: Option<Value>,
    aggregate: Option<String>,
    #[serde(rename = "title")]
    _title: Option<String>,
}

fn vega_lite(source: &str) -> Option<(Option<String>, Chart)> {
    let spec: Spec = serde_json::from_str(source).ok()?;
    let rows = &spec.data.values;
    if rows.is_empty() {
        return None;
    }
    let mark = match &spec.mark {
        Mark::Name(name) | Mark::Object { r#type: name } => name.as_str(),
    };
    let Encoding {
        x, y, color, theta, ..
    } = &spec.encoding;
    let title = spec.title.map(|t| match t {
        Title::Text(text) | Title::Object { text } => text,
    });
    // The only aggregate drawn is the count that a histogram's y axis asks for.
    let binned = |c: &Option<Channel>| {
        c.as_ref()
            .is_some_and(|c| !matches!(c.bin, None | Some(Value::Bool(false))))
    };
    let counted = |c: &Option<Channel>| {
        c.as_ref()
            .is_some_and(|c| c.aggregate.as_deref() == Some("count"))
    };
    let histogram = mark == "bar" && binned(x) && counted(y) && color.is_none();
    if !histogram && [x, y, color, theta].into_iter().any(binned) {
        return None;
    }
    let others = [x, color, theta]
        .into_iter()
        .any(|c| c.as_ref().is_some_and(|c| c.aggregate.is_some()));
    if others || (y.as_ref().is_some_and(|y| y.aggregate.is_some()) && !(histogram && counted(y))) {
        return None;
    }
    let chart = match mark {
        "arc" => {
            let (theta, color) = (theta.as_ref()?, color.as_ref()?);
            Chart::Pie(
                rows.iter()
                    .map(|r| {
                        Some((
                            text_cow(r, &color.field)?.into_owned(),
                            number(r, &theta.field)?,
                        ))
                    })
                    .collect::<Option<_>>()?,
            )
        }
        "rect" => heat(rows, x.as_ref()?, y.as_ref()?, color.as_ref()?)?,
        "bar" if histogram => Chart::Hist(
            rows.iter()
                .map(|r| number(r, &x.as_ref()?.field))
                .collect::<Option<_>>()?,
        ),
        "bar" => bars(rows, x.as_ref()?, y.as_ref()?, color.as_ref())?,
        "line" | "area" | "point" | "circle" => {
            let mode = match mark {
                "line" => LineKind::Line,
                "area" => LineKind::Area,
                _ => LineKind::Scatter,
            };
            lines(rows, mode, x.as_ref()?, y.as_ref()?, color.as_ref())?
        }
        _ => return None,
    };
    Some((title, chart))
}

fn text_cow<'a>(row: &'a Map<String, Value>, field: &str) -> Option<Cow<'a, str>> {
    match row.get(field)? {
        Value::String(s) => Some(Cow::Borrowed(s.as_str())),
        Value::Number(n) => Some(Cow::Owned(n.to_string())),
        Value::Bool(b) => Some(Cow::Owned(b.to_string())),
        _ => None,
    }
}

fn number(row: &Map<String, Value>, field: &str) -> Option<f64> {
    match row.get(field)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn quantitative(rows: &[Map<String, Value>], channel: &Channel) -> bool {
    match channel.r#type.as_deref() {
        Some(kind) => kind == "quantitative",
        None => rows
            .first()
            .is_some_and(|r| r.get(&channel.field).is_some_and(Value::is_number)),
    }
}

/// Distinct values in order of first appearance with an O(1) lookup index.
fn distinct_index(
    rows: &[Map<String, Value>],
    field: &str,
) -> Option<(Vec<String>, HashMap<String, usize>)> {
    let mut seen = Vec::with_capacity(rows.len().min(1024));
    let mut index = HashMap::with_capacity(rows.len().min(1024));
    for row in rows {
        let value = text_cow(row, field)?;
        use std::collections::hash_map::Entry;
        if let Entry::Vacant(entry) = index.entry(value.as_ref().to_owned()) {
            let pos = seen.len();
            seen.push(entry.key().clone());
            entry.insert(pos);
        }
    }
    Some((seen, index))
}

fn lines(
    rows: &[Map<String, Value>],
    mode: LineKind,
    x: &Channel,
    y: &Channel,
    color: Option<&Channel>,
) -> Option<Chart> {
    let categories = if quantitative(rows, x) {
        None
    } else {
        Some(distinct_index(rows, &x.field)?)
    };
    let (groups, group_index) = match color {
        Some(c) => distinct_index(rows, &c.field)?,
        None => {
            let mut m = HashMap::with_capacity(1);
            m.insert(y.field.clone(), 0);
            (vec![y.field.clone()], m)
        }
    };
    let mut series_data: Vec<Vec<(f64, f64)>> = vec![Vec::new(); groups.len()];
    for row in rows {
        let g = match color {
            Some(c) => *group_index.get(text_cow(row, &c.field)?.as_ref())?,
            None => 0,
        };
        let at = match &categories {
            Some((_, idx)) => *idx.get(text_cow(row, &x.field)?.as_ref())? as f64,
            None => number(row, &x.field)?,
        };
        series_data[g].push((at, number(row, &y.field)?));
    }
    let series = groups
        .into_iter()
        .zip(series_data)
        .map(|(name, data)| LineSeries { name, data })
        .collect();
    Some(Chart::Lines {
        mode,
        series,
        labels: categories.map(|(labels, _)| labels),
        y_bounds: None,
    })
}

fn bars(
    rows: &[Map<String, Value>],
    x: &Channel,
    y: &Channel,
    color: Option<&Channel>,
) -> Option<Chart> {
    let (category, value, orientation) = if quantitative(rows, y) {
        (x, y, Orientation::Vertical)
    } else {
        (y, x, Orientation::Horizontal)
    };
    let (categories, cat_index) = distinct_index(rows, &category.field)?;
    let (names, name_index) = match color {
        Some(c) => distinct_index(rows, &c.field)?,
        None => {
            let mut m = HashMap::with_capacity(1);
            m.insert(value.field.clone(), 0);
            (vec![value.field.clone()], m)
        }
    };
    let mut groups: Vec<BarData> = categories
        .iter()
        .map(|c| BarData {
            label: c.clone(),
            values: vec![0.0; names.len()],
        })
        .collect();
    for row in rows {
        let at = *cat_index.get(text_cow(row, &category.field)?.as_ref())?;
        let series = match color {
            Some(c) => *name_index.get(text_cow(row, &c.field)?.as_ref())?,
            None => 0,
        };
        groups[at].values[series] += number(row, &value.field)?;
    }
    Some(Chart::Bars {
        orientation,
        names,
        groups,
    })
}

fn heat(rows: &[Map<String, Value>], x: &Channel, y: &Channel, color: &Channel) -> Option<Chart> {
    let (cols, col_index) = distinct_index(rows, &x.field)?;
    let (names, name_index) = distinct_index(rows, &y.field)?;
    let mut cells = vec![vec![0.0; cols.len()]; names.len()];
    for row in rows {
        let r = *name_index.get(text_cow(row, &y.field)?.as_ref())?;
        let c = *col_index.get(text_cow(row, &x.field)?.as_ref())?;
        cells[r][c] = number(row, &color.field)?;
    }
    Some(Chart::Heat {
        rows: names,
        cols,
        cells,
    })
}

#[cfg(test)]
mod tests {
    use super::render;

    fn check(info: &str, source: &str) {
        let lines = render(info, source, 78).unwrap_or_else(|| panic!("{info} did not render"));
        let rows: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(rows.iter().any(|r| !r.trim().is_empty()), "{rows:#?}");
        for (row, line) in rows.iter().zip(&lines) {
            assert!(line.width() <= 78, "{row:?}");
        }
        eprintln!("{}", rows.join("\n"));
    }

    #[test]
    fn scatter() {
        check(
            "vega-lite",
            r#"{"data":{"values":[{"a":1,"b":2},{"a":2,"b":4},{"a":3,"b":3},{"a":4,"b":7}]},
            "mark":"point","title":"S","encoding":{"x":{"field":"a","type":"quantitative"},"y":{"field":"b","type":"quantitative"}}}"#,
        );
    }

    #[test]
    fn grouped_bars() {
        check(
            "vegalite",
            r#"{"data":{"values":[
            {"q":"Q1","s":"a","v":3},{"q":"Q1","s":"b","v":5},{"q":"Q2","s":"a","v":4},{"q":"Q2","s":"b","v":2}]},
            "mark":{"type":"bar"},"encoding":{"x":{"field":"q","type":"nominal"},"y":{"field":"v","type":"quantitative"},"color":{"field":"s","type":"nominal"}}}"#,
        );
    }

    #[test]
    fn pie() {
        check(
            "vega-lite",
            r#"{"data":{"values":[{"k":"x","v":3},{"k":"y","v":5},{"k":"z","v":2}]},
            "mark":"arc","encoding":{"theta":{"field":"v","type":"quantitative"},"color":{"field":"k","type":"nominal"}}}"#,
        );
    }

    #[test]
    fn heatmap() {
        check(
            "vega-lite",
            r#"{"data":{"values":[
            {"d":"Mon","h":"am","n":3},{"d":"Mon","h":"pm","n":8},{"d":"Tue","h":"am","n":5},{"d":"Tue","h":"pm","n":1}]},
            "mark":"rect","encoding":{"x":{"field":"d","type":"ordinal"},"y":{"field":"h","type":"ordinal"},"color":{"field":"n","type":"quantitative"}}}"#,
        );
    }

    #[test]
    fn mermaid_pie_and_xychart() {
        check(
            "mermaid",
            "pie title Pets\n  \"Dogs\" : 386\n  \"Cats\" : 85\n  \"Rats\" : 15\n",
        );
        check(
            "mermaid",
            "xychart-beta\n  title \"Sales\"\n  x-axis [jan, feb, mar, apr]\n  y-axis \"Revenue\" 0 --> 100\n  bar [10, 40, 25, 80]\n",
        );
        check(
            "mermaid",
            "xychart-beta\n  x-axis [jan, feb, mar]\n  line [10, 40, 25]\n",
        );
    }

    #[test]
    fn histogram_and_line() {
        check(
            "vega-lite",
            r#"{"data":{"values":[{"a":1},{"a":2},{"a":2},{"a":3},{"a":9}]},
            "mark":"bar","encoding":{"x":{"field":"a","bin":true,"type":"quantitative"},"y":{"aggregate":"count"}}}"#,
        );
    }

    #[test]
    fn unsupported_stays_as_written() {
        assert!(render("vega-lite", r#"{"data":{"url":"x.csv"},"mark":"bar"}"#, 78).is_none());
        assert!(
            render(
                "vega-lite",
                r#"{"data":{"values":[{"a":1}]},"layer":[],"mark":"bar"}"#,
                78
            )
            .is_none()
        );
        assert!(render("mermaid", "graph LR\n A-->B", 78).is_none());
    }

    #[test]
    fn wide_labels_keep_their_columns() {
        let lines = render("mermaid", "pie\n  \"苹果\" : 60\n  \"香蕉\" : 40", 78).unwrap();
        let rows: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(rows.iter().any(|r| r.contains("苹果")), "{rows:#?}");
    }

    #[test]
    fn chart_has_compact_legend_and_numeric_summary() {
        let lines = render(
            "vega-lite",
            r#"{"data":{"values":[{"kind":"训练","value":1200},{"kind":"验证","value":2400000}]},
            "mark":"bar","title":"损失","encoding":{"x":{"field":"kind","type":"nominal"},"y":{"field":"value","type":"quantitative"}}}"#,
            78,
        )
        .unwrap();
        let text = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("图例"));
        assert!(text.contains("标注"));
        assert!(text.contains("峰值"));
        assert!(text.contains("2.4M"));
        assert!(lines.iter().all(|line| line.width() <= 78));
        let narrow = render(
            "vega-lite",
            r#"{"data":{"values":[{"kind":"训练","value":1200},{"kind":"验证","value":2400000}]},
            "mark":"bar","encoding":{"x":{"field":"kind","type":"nominal"},"y":{"field":"value","type":"quantitative"}}}"#,
            42,
        )
        .unwrap();
        assert!(narrow.iter().all(|line| line.width() <= 42));
    }

    #[test]
    fn bin_is_drawn_only_as_a_histogram() {
        let chart = |bin: &str| {
            let source = format!(
                r#"{{"data":{{"values":[{{"x":1,"y":10}},{{"x":2,"y":20}}]}},"mark":"bar","encoding":{{"x":{{"field":"x",{bin}}},"y":{{"field":"y","type":"quantitative"}}}}}}"#
            );
            render("vega-lite", &source, 78)
        };
        assert!(chart(r#""bin":false"#).is_some());
        assert!(chart(r#""bin":true"#).is_none());
    }
}
