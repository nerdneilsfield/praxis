//! Drawing. The bottom area is planned from the state, then painted; the
//! full-screen views and the full-screen layout are painted by `fullscreen`.

use super::{
    app::{App, JobStatus},
    cell::{self, Cell, Detail},
    commands,
    driver::StatusOverview,
    editor, list, markdown, pictures,
    popup::{self, Ask, ConfirmKind, Entry, Pager, PagerSource, Picker, PickerKind, Popup},
    state::{CatchUp, End, Link, Tab},
    term::Term,
    theme,
};
use crate::config::Density;
use crate::rpc::{format::compact, types::JobInfo};
use crate::{
    images::ImageRef,
    refine::visible,
    rpc::format as rpc_format,
    schedule::format_local,
    todo::{self, TodoItem},
};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Rect, Size},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Paragraph, Widget},
};
use std::{collections::HashMap, sync::Arc, time::Duration};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const MAX_LIVE: u16 = 12;
const SIDEBAR_MIN: u16 = 132;
/// Minimum terminal width for side-by-side chat + file (2 margin + 60 + 1 divider + 60 + 2 margin).
pub(super) const SPLIT_MIN_WIDTH: u16 = 125;
fn sidebar_width(app: &App, width: u16) -> u16 {
    match app.sidebar_mode.as_str() {
        "off" => 0,
        "compact" if width >= 64 => 26,
        "full" if width >= 76 => 38,
        "auto" if width >= 180 => 38,
        "auto" if width >= SIDEBAR_MIN => 26,
        _ => 0,
    }
}
const SIDEBAR_GAP: u16 = 3;
/// Columns the todo strip may take in the info bar.
const TODO_STRIP_INLINE: usize = 32;
const MAX_POPUP: u16 = 14;
const SIDEBAR_JOBS: usize = 4;
const SIDEBAR_FILES: usize = 6;

/// What the help button says. It starts the hint line.
const HELP: &str = "F1 / ? 帮助";

/// Columns kept empty on each side of the conversation and the input.
const MARGIN: u16 = 2;

fn margin(total: u16) -> u16 {
    if total > 2 * MARGIN { MARGIN } else { 0 }
}

/// Where the conversation is in a terminal `total` columns wide: the first
/// column and the width, at the left like the rows around it.
fn column(app: &App, total: u16) -> (u16, u16) {
    let m = margin(total);
    let room = total.saturating_sub(2 * m).max(1);
    let width = match app.cfg.max_width {
        0 => room,
        max => max.min(room),
    };
    (m, width)
}

/// The first column and the width of the rows that span the screen: the
/// tab bar and everything below the conversation.
fn row(total: u16) -> (u16, u16) {
    let m = margin(total);
    (m, total.saturating_sub(2 * m).max(1))
}

pub struct Plan {
    pub height: u16,
    /// First column and width of the conversation.
    x: u16,
    inner: u16,
    /// First column and width of the tab bar and the rows below the
    /// conversation.
    bx: u16,
    bw: u16,
    show_tabs: bool,
    tabs: Line<'static>,
    /// Where each tab's name is on the tab bar: its column and width.
    tab_spots: Vec<(u16, u16)>,
    live: Vec<Line<'static>>,
    live_height: u16,
    popup: Vec<Line<'static>>,
    /// The option each popup row shows, when it shows one.
    options: Vec<Option<usize>>,
    /// Rows of the ask text box drawn after `popup`. Zero when there is none.
    ask_box: u16,
    dynamic: Option<Line<'static>>,
    bar: Line<'static>,
    input_height: u16,
    hint: Line<'static>,
    /// Whether the hint line is drawn: it is the first to go on a short screen.
    hints: u16,
}

/// Below this many rows the hint line is dropped so the status bar, the
/// editor and the conversation keep their place.
const MIN_HINT_ROWS: u16 = 7;
/// `density = "auto"` lays out compactly up to this many rows.
const AUTO_COMPACT_ROWS: u16 = 24;

pub fn plan(app: &App, size: Size) -> Plan {
    let full = size.width.max(1);
    let (x, width) = column(app, full);
    let (bx, bw) = row(full);
    let compact = app.compact_inline();
    let asking = matches!(app.popups.last(), Some(Popup::Ask(_)));
    let mut show_tabs = !compact || app.entries().len() > 1;
    let mut tab_rows = u16::from(show_tabs);
    // The tab bar, optional dynamic line, status bar and hint line. Inline
    // mode leaves the terminal's last row alone (`Term::draw`); the hint
    // line goes first when what is left is too short.
    // Quick-chat keeps the idle bottom area to status + input and shows
    // `Ask` hints on demand (other inline popups render their own hints).
    let mut hints = u16::from(size.height >= MIN_HINT_ROWS && (!compact || asking));
    let limit = size
        .height
        .saturating_sub(u16::from(!app.cfg.fullscreen))
        .max(if compact { 2 } else { 3 });
    // The editor keeps at least one row; the tab bar (when shown) and the
    // status bar keep theirs.
    let mut dynamic = dynamic_line(app, bw);
    let mut dyn_rows = u16::from(dynamic.is_some());
    // When Ask captures input on a short terminal, shed non-essential chrome
    // (hints -> dynamic line -> tab bar) so the question or active choice stays visible.
    let mut available = limit.saturating_sub(tab_rows + dyn_rows + 1 + hints);
    let mut input_height = app
        .editor
        .height(bw, size.height)
        .max(1)
        .min(available.max(1));
    if asking && available.saturating_sub(input_height) < 3 {
        input_height = 1;
        if limit.saturating_sub(tab_rows + dyn_rows + 2 + hints) < 3 {
            hints = 0;
        }
        if limit.saturating_sub(tab_rows + dyn_rows + 2 + hints) < 3 {
            dynamic = None;
            dyn_rows = 0;
        }
        // Fullscreen always reserves row 0 for the tab bar (`screen`).
        if !app.cfg.fullscreen && limit.saturating_sub(tab_rows + dyn_rows + 2 + hints) < 3 {
            show_tabs = false;
            tab_rows = 0;
        }
        available = limit.saturating_sub(tab_rows + dyn_rows + 1 + hints);
    }
    let mut room = available.saturating_sub(input_height);

    let menu = app.popups.is_empty().then(|| app.menu_items());
    let (popup, options, ask_box) = match app.popups.last() {
        Some(Popup::Ask(ask)) => ask_lines(ask, bw, room, size.height),
        Some(Popup::Inbox(_)) => (
            inline_popup(app, bw, room, menu.as_ref()),
            vec![Some(bx as usize)],
            0,
        ),
        _ => (inline_popup(app, bw, room, menu.as_ref()), Vec::new(), 0),
    };
    room = room.saturating_sub(popup.len() as u16 + ask_box);

    // The full-screen layout shows the live records in the timeline.
    let mut live = Vec::new();
    if !app.cfg.fullscreen {
        if !app.thinking().is_empty() {
            live.extend(cell::reasoning(app.thinking(), app.detail));
        }
        if app.streaming() {
            live.extend(tail(app, width, Some(room)));
        }
        if app.detail == Detail::Summary {
            live.extend(cell::activity(
                &app.cells[app.printed..],
                app.running.last(),
                width,
            ));
        } else if let Some(running) = app.running.last() {
            live.extend(running.lines(width, app.detail, app.frame));
        }
    }
    let live_height = live
        .iter()
        .map(|line| cell::height(line, width))
        .sum::<u16>()
        .min(MAX_LIVE.min(room));
    let height =
        tab_rows + live_height + popup.len() as u16 + ask_box + dyn_rows + 1 + input_height + hints;
    let (tabs, tab_spots) = if show_tabs {
        tab_bar(app, bw)
    } else {
        (Line::default(), Vec::new())
    };
    Plan {
        height,
        x,
        inner: width,
        bx,
        bw,
        show_tabs,
        tabs,
        tab_spots,
        live,
        live_height,
        popup,
        options,
        ask_box,
        dynamic,
        bar: status_bar(app, bw, app.cfg.fullscreen && sidebar_width(app, full) > 0),
        input_height,
        hint: hint_line(app, bw, menu.as_ref()),
        hints,
    }
}

/// The answer that is still being written, as the rest of its card.
fn tail(tab: &Tab, width: u16, height: Option<u16>) -> Vec<Line<'static>> {
    let head = !matches!(tab.cells.last(), Some(Cell::Assistant { .. }));
    cell::answer(tab.tail(), width, height, head, "")
}

/// Write the records that are not in the scrollback yet and paint the bottom
/// area. `reflow` has been dealt with by the caller.
pub fn paint<W: std::io::Write>(app: &mut App, term: &mut Term<W>) -> std::io::Result<()> {
    let full = term.size().width;
    app.layout.screen_width = full;
    app.layout.screen_height = term.size().height;
    let (x, width) = column(app, full);
    let mut inline_height = None;
    let updates = std::mem::take(&mut app.panel_updates);
    for index in updates.into_iter().filter(|&i| i < app.printed) {
        let lines = app.cells[index].lines(width, Some(term.size().height), app.detail, false);
        for chunk in lines.chunks(256) {
            term.insert(&inset(&cell::rows(chunk, width), x, full))?;
        }
    }
    while app.printed < app.cells.len() {
        let pending = &app.cells[app.printed..];
        let group = if app.detail == Detail::Summary {
            cell::activity_len(pending)
        } else {
            0
        };
        // Keep an open group in the live area until it can no longer grow.
        let lines = if group > 0 {
            if group == pending.len() && app.busy && !app.streaming() {
                break;
            }
            cell::activity(&pending[..group], None, width)
                .into_iter()
                .collect()
        } else {
            let height = match &pending[0] {
                Cell::Assistant { text, .. } if markdown::may_have_diagram(text) => *inline_height
                    .get_or_insert_with(|| {
                        term.size()
                            .height
                            .saturating_sub(plan(app, term.size()).height)
                    }),
                _ => term.size().height,
            };
            pending[0].lines(width, Some(height), app.detail, false)
        };
        for chunk in lines.chunks(256) {
            term.insert(&inset(&cell::rows(chunk, width), x, full))?;
        }
        app.printed += group.max(1);
    }
    let plan = {
        let density = if app.compact_inline() {
            editor::Density::Compact
        } else {
            match app.density {
                Density::Compact => editor::Density::Compact,
                Density::Normal => editor::Density::Normal,
                Density::Auto if term.size().height <= AUTO_COMPACT_ROWS => {
                    editor::Density::Compact
                }
                Density::Auto => editor::Density::Normal,
            }
        };
        app.editor.set_density(density);
        plan(app, term.size())
    };
    term.draw(plan.height, |buffer| {
        render(app, &plan, buffer.area, buffer)
    })
}

/// `rows` moved `x` columns right in a buffer `width` columns wide.
fn inset(rows: &Buffer, x: u16, width: u16) -> Buffer {
    let mut buffer = Buffer::empty(Rect::new(0, 0, width, rows.area.height));
    blit(
        rows,
        0,
        Rect::new(x, 0, rows.area.width, rows.area.height),
        &mut buffer,
    );
    buffer
}

pub fn render(app: &mut App, plan: &Plan, area: Rect, buffer: &mut Buffer) {
    let mut y = area.y;
    if plan.show_tabs {
        (&plan.tabs).render(Rect::new(area.x + plan.bx, y, plan.bw, 1), buffer);
        y += 1;
    }
    if plan.live_height > 0 {
        let rect = Rect::new(area.x + plan.x, y, plan.inner, plan.live_height);
        let rows = cell::rows(&plan.live, plan.inner);
        blit(
            &rows,
            rows.area.height.saturating_sub(plan.live_height),
            rect,
            buffer,
        );
        y += plan.live_height;
    }
    bottom(app, plan, area, y, buffer);
}

fn ask_placeholder(ask: &Ask) -> String {
    if ask.item().is_form() {
        ask.item()
            .fields
            .get(ask.pick().focus)
            .map(|field| field.label.clone())
            .unwrap_or_else(|| "输入值".to_owned())
    } else if ask.item().text_only() {
        "输入答案".to_owned()
    } else {
        "其他".to_owned()
    }
}

/// Draw a non-fullscreen popup over the bottom of a file view or peek.
fn draw_inline_overlay(app: &mut App, area: Rect, buffer: &mut Buffer) {
    let (bx, bw) = row(area.width.max(1));
    let room = area.height.saturating_sub(2);
    let (lines, options, ask_box) = match app.popups.last() {
        Some(Popup::Ask(ask)) => ask_lines(ask, bw, room, area.height),
        _ => (inline_popup(app, bw, room, None), Vec::new(), 0),
    };
    let total = (lines.len() as u16 + ask_box).min(area.height);
    if total == 0 {
        return;
    }
    let y0 = area.bottom().saturating_sub(total);
    app.layout.options = options
        .iter()
        .enumerate()
        .filter_map(|(row, option)| option.map(|option| (y0 + row as u16, option)))
        .collect();
    Clear.render(Rect::new(area.x + bx, y0, bw, total), buffer);
    let mut y = y0;
    for line in lines
        .iter()
        .take(usize::from(total.saturating_sub(ask_box)))
    {
        line.render(Rect::new(area.x + bx, y, bw, 1), buffer);
        y += 1;
    }
    if ask_box > 0
        && let Some(Popup::Ask(ask)) = app.popups.last_mut()
    {
        let placeholder = ask_placeholder(ask);
        ask.editor.render(
            Rect::new(
                area.x + bx,
                y,
                bw,
                ask_box.min(area.bottom().saturating_sub(y)),
            ),
            buffer,
            &placeholder,
        );
    }
}

/// Everything below the conversation, from row `y` on: the inline popup,
/// optional dynamic bar, status/info bar, the input and the hints.
fn bottom(app: &mut App, plan: &Plan, area: Rect, mut y: u16, buffer: &mut Buffer) {
    app.layout.options = plan
        .options
        .iter()
        .enumerate()
        .filter_map(|(row, option)| option.map(|option| (y + row as u16, option)))
        .collect();
    for line in &plan.popup {
        line.render(Rect::new(area.x + plan.bx, y, plan.bw, 1), buffer);
        y += 1;
    }
    if plan.ask_box > 0
        && let Some(Popup::Ask(ask)) = app.popups.last_mut()
    {
        let placeholder = ask_placeholder(ask);
        ask.editor.render(
            Rect::new(area.x + plan.bx, y, plan.bw, plan.ask_box),
            buffer,
            &placeholder,
        );
        y += plan.ask_box;
    }
    if let Some(line) = &plan.dynamic {
        line.render(Rect::new(area.x + plan.bx, y, plan.bw, 1), buffer);
        y += 1;
    }
    (&plan.bar).render(Rect::new(area.x + plan.bx, y, plan.bw, 1), buffer);
    y += 1;
    let placeholder = if area.width >= 42 {
        "输入消息，/ 查看命令"
    } else {
        "输入消息"
    };
    app.editor.render(
        Rect::new(area.x + plan.bx, y, plan.bw, plan.input_height),
        buffer,
        placeholder,
    );
    y += plan.input_height;
    app.layout.help = Rect::default();
    if plan.hints > 0 {
        (&plan.hint).render(Rect::new(area.x + plan.bx, y, plan.bw, 1), buffer);
        app.layout.help = Rect::new(area.x + plan.bx, y, Span::raw(HELP).width() as u16, 1);
    }
}

/// Copy the rows of `rows` from row `skip` on into `area`.
fn blit(rows: &Buffer, skip: u16, area: Rect, buffer: &mut Buffer) {
    let height = area.height.min(rows.area.height.saturating_sub(skip));
    for y in 0..height {
        for x in 0..area.width.min(rows.area.width) {
            buffer[(area.x + x, area.y + y)] = rows[(x, skip + y)].clone();
        }
    }
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// One row of tab names, each with its mark, and where each tab is on it. A
/// narrow screen shortens the names.
fn tab_bar(app: &App, width: u16) -> (Line<'static>, Vec<(u16, u16)>) {
    let entries = app.entries();
    let active_entry = app.active_entry();
    let mut names: Vec<String> = Vec::with_capacity(entries.len());
    let mut marks: Vec<Option<&str>> = Vec::with_capacity(entries.len());
    for entry in entries {
        match *entry {
            super::app::TabEntry::Session(id) => {
                if let Some(tab) = app.tabs().iter().find(|t| t.id == id) {
                    let mut label = tab
                        .name
                        .clone()
                        .filter(|name| !name.is_empty())
                        .or_else(|| tab.title.clone())
                        .unwrap_or_else(|| "新会话".to_owned());
                    if tab.backend.as_deref() == Some("acp") {
                        let badge = tab
                            .backend_profile
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .map(|p| format!(" [acp:{p}]"))
                            .unwrap_or_else(|| " [acp]".to_owned());
                        label.push_str(&badge);
                    }
                    names.push(label);
                    marks.push(App::mark(tab));
                } else {
                    names.push("新会话".to_owned());
                    marks.push(None);
                }
            }
            super::app::TabEntry::File(id) => {
                let (title, mark) = app
                    .file(id)
                    .map(|doc| {
                        let mark = if doc.conflict.is_some() {
                            Some("!")
                        } else if doc.is_dirty() {
                            Some("*")
                        } else {
                            None
                        };
                        (doc.title.clone(), mark)
                    })
                    .unwrap_or_else(|| ("文件".to_owned(), None));
                names.push(title);
                marks.push(mark);
            }
            super::app::TabEntry::Terminal(id) => {
                let (title, mark) = app
                    .terminal(id)
                    .map(|term| {
                        let mark = if term.error.is_some() {
                            Some("!")
                        } else if !term.alive {
                            Some("■")
                        } else {
                            None
                        };
                        (format!(">_ {}", term.title), mark)
                    })
                    .unwrap_or_else(|| (">_ 终端".to_owned(), None));
                names.push(title);
                marks.push(mark);
            }
        }
    }
    let count = entries.len().max(1);
    let fixed: usize = (0..entries.len())
        .map(|index| (index + 1).to_string().len() + 1 + marks[index].map_or(0, |_| 2))
        .sum::<usize>()
        + 2 * count.saturating_sub(1);
    let wanted: usize = names
        .iter()
        .map(|name| Span::raw(name.as_str()).width())
        .sum();
    let room = if fixed + wanted <= usize::from(width) {
        usize::MAX
    } else {
        (usize::from(width).saturating_sub(fixed) / count).max(2)
    };
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut spots = Vec::new();
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("  "));
        }
        let x = spans_width(&spans);
        let name = if Span::raw(name.as_str()).width() > room {
            format!("{}…", take_columns(name, room - 1))
        } else {
            name.clone()
        };
        let style = if index == active_entry {
            theme::selected()
        } else {
            theme::muted()
        };
        spans.push(Span::styled(format!("{} {name}", index + 1), style));
        if let Some(mark) = marks[index] {
            let color = match mark {
                "✓" => theme::palette().ok,
                "!" => theme::palette().error,
                _ => theme::palette().warn,
            };
            spans.push(Span::styled(format!(" {mark}"), theme::fg(color)));
        }
        let end = spans_width(&spans);
        spots.push((
            u16::try_from(x).unwrap_or(u16::MAX),
            u16::try_from(end - x).unwrap_or(u16::MAX),
        ));
    }
    let used = spans_width(&spans);
    let attention = app.attention_count();
    let attention_badge = (attention > 0).then(|| {
        let style = theme::fg(if app.attention_urgent() {
            theme::palette().error
        } else {
            theme::palette().warn
        })
        .add_modifier(Modifier::BOLD);
        (
            Span::styled(format!("⚠ {attention} 待处理"), style),
            Span::styled(format!("!{attention}"), style),
        )
    });
    let todo_strip_spans = if app.cfg.fullscreen
        && app.active_file.is_none()
        && app.active_terminal.is_none()
        && !app.todo.is_empty()
    {
        let reserve = attention_badge
            .as_ref()
            .map_or(0, |(full, _)| full.width() + 2);
        usize::from(width)
            .checked_sub(used + 2 + reserve)
            .map(|room| todo_strip(&app.todo, room))
            .filter(|strip| {
                spans_width(strip) + reserve <= usize::from(width).saturating_sub(used + 2)
            })
    } else {
        None
    };
    let mut right: Vec<Span<'static>> = Vec::new();
    if let Some(strip) = todo_strip_spans {
        right.extend(strip);
    }
    if let Some((full_badge, compact_badge)) = attention_badge {
        let gap = usize::from(!right.is_empty()) * 2;
        let avail = usize::from(width).saturating_sub(used + 2 + spans_width(&right) + gap);
        let chosen = if full_badge.width() <= avail {
            Some(full_badge)
        } else if compact_badge.width() <= avail {
            Some(compact_badge)
        } else {
            None
        };
        if let Some(badge) = chosen {
            if !right.is_empty() {
                right.push(Span::raw("  "));
            }
            right.push(badge);
        }
    }
    let right_width = spans_width(&right);
    if right_width > 0 && used + 2 + right_width <= usize::from(width) {
        spans.push(Span::raw(
            " ".repeat(usize::from(width) - used - right_width),
        ));
        spans.extend(right);
    }
    (cut(Line::from(spans), width), spots)
}

/// The name of a phase as shown; items without a phase are "其他".
fn phase_label<'a>(phase: &todo::Phase<'a>) -> &'a str {
    if phase.name.is_empty() {
        "其他"
    } else {
        phase.name
    }
}

/// The progress of the todo list as dots, one per item: `调研 ●●● 实现 ●◐○`
/// with phases, `●●◐○○ 2/5` without. It gives up the names of the finished
/// and later phases, then all but the current phase, then the dots, as
/// `width` columns get too few.
fn todo_strip(items: &[TodoItem], width: usize) -> Vec<Span<'static>> {
    let done = items.iter().filter(|item| item.status == "done").count();
    let count = Span::styled(format!("{done}/{}", items.len()), theme::muted());
    let fits = |spans: &[Span<'static>]| spans_width(spans) <= width;
    let pips = |items: &[&TodoItem]| -> Vec<Span<'static>> {
        items
            .iter()
            .map(|item| match item.status.as_str() {
                "done" => Span::styled("●", theme::fg(theme::palette().ok)),
                "in_progress" => Span::styled("◐", theme::fg(theme::palette().warn)),
                _ => Span::styled("○", theme::muted()),
            })
            .collect()
    };
    if items.iter().all(|item| item.phase.is_none()) {
        let mut spans = pips(&items.iter().collect::<Vec<_>>());
        spans.push(Span::styled(" ", theme::muted()));
        spans.push(count.clone());
        return if fits(&spans) { spans } else { vec![count] };
    }
    let phases = todo::phases(items);
    let current = todo::current_phase(&phases);
    let name = phase_label;
    let strip = |names_of_all: bool| {
        let mut spans: Vec<Span<'static>> = Vec::new();
        for (at, phase) in phases.iter().enumerate() {
            if at > 0 {
                spans.push(Span::raw(" "));
            }
            if names_of_all || current == Some(at) {
                let style = match current {
                    Some(now) if at == now => theme::bold(),
                    Some(now) if at > now => theme::muted(),
                    _ => Style::default(),
                };
                spans.push(Span::styled(name(phase).to_owned(), style));
                spans.push(Span::raw(" "));
            }
            spans.extend(pips(&phase.items));
        }
        spans
    };
    for names_of_all in [true, false] {
        let spans = strip(names_of_all);
        if fits(&spans) {
            return spans;
        }
    }
    let phase = &phases[current.unwrap_or(phases.len() - 1)];
    let mut spans = vec![
        Span::styled(name(phase).to_owned(), theme::bold()),
        Span::raw(" "),
    ];
    spans.extend(pips(&phase.items));
    spans.push(Span::raw(" "));
    spans.push(count.clone());
    if fits(&spans) { spans } else { vec![count] }
}

/// Compact single-line status, model, context, tokens, permissions and workspace bar.
fn status_bar(app: &App, width: u16, sidebar: bool) -> Line<'static> {
    let seconds = app.turn_started.map_or(0, |at| at.elapsed().as_secs());
    let (mark, state, color) = if app.busy && matches!(app.link, Link::Ready) {
        let spinner = ["⠋", "⠙", "⠸", "⠴"][app.frame % 4];
        let action = if !app.questions.is_empty() {
            "等待回答".to_owned()
        } else if app
            .turn_id
            .as_deref()
            .is_some_and(|id| id.starts_with("compact-"))
        {
            "整理上下文中 · 可输入排队".to_owned()
        } else if let Some(line) = app.activity.line(crate::schedule::now_millis()) {
            line
        } else {
            match app.running.last() {
                Some(running) => format!(
                    "执行 {} · {seconds}s",
                    cell::language_name(running.language)
                ),
                None if app.turn_id.is_none() => format!("提交中 · {seconds}s"),
                None if app.streaming() => format!("生成 · {seconds}s"),
                None if app.tool_calling() => format!("生成工具调用 · {seconds}s"),
                None if !app.thinking().is_empty() => format!("思考 · {seconds}s"),
                None => format!("等待模型 · {seconds}s"),
            }
        };
        (spinner, action, theme::palette().warn)
    } else {
        match (&app.link, app.end) {
            (Link::Connecting, _) => ("●", "连接中".to_owned(), theme::palette().warn),
            (Link::Offline(error), _) => ("●", format!("离线 · {error}"), theme::palette().error),
            _ if app.blocked.is_some() => (
                "●",
                format!("阻塞 · {}", app.blocked.as_ref().unwrap().reason),
                theme::palette().error,
            ),
            (_, Some(End::Cancelled)) => ("●", "已取消".to_owned(), theme::palette().warn),
            (_, Some(End::Failed)) => ("●", "失败".to_owned(), theme::palette().error),
            _ => ("●", "空闲".to_owned(), theme::palette().ok),
        }
    };
    let mut head = vec![
        Span::styled(format!("{mark} "), theme::fg(color)),
        Span::styled(state, theme::fg(color)),
    ];
    let retained = app
        .inbox
        .iter()
        .filter(|item| !item.delivered && item.paused)
        .count();
    if retained > 0 {
        head.push(Span::styled(
            format!(" · {retained} 已保留"),
            theme::fg(theme::palette().violet),
        ));
    }
    let pending = app.pending_count();
    if pending > 0 {
        head.push(Span::styled(
            format!(" · {pending} 待交付"),
            theme::fg(theme::palette().violet),
        ));
    }

    if sidebar {
        head.push(Span::styled(
            format!(
                " {}",
                popup::permissions_label(&app.effective_permissions())
            ),
            theme::muted(),
        ));
        if let Some((used, max)) = app.auto {
            let max = max.map_or_else(|| "∞".to_owned(), |n| n.to_string());
            head.push(Span::styled(
                format!(" · auto {used}/{max}"),
                theme::fg(theme::palette().violet),
            ));
        }
        if app.mode == praxis_protocol::values::Mode::Plan {
            head.push(Span::styled(" · plan", theme::fg(theme::palette().warn)));
        }
        // The right end: the Ctrl+O level. The sidebar carries the model
        // name, usage and cost, so the bar does not repeat them.
        let level = Span::styled(app.detail.name(), theme::muted());
        let left = spans_width(&head);
        if left + level.width() + 4 <= usize::from(width) {
            head.push(Span::raw(
                " ".repeat(usize::from(width) - left - level.width()),
            ));
            head.push(level);
        }
        return cut(Line::from(head), width);
    }
    let model = if app.backend.as_deref() == Some("acp") {
        let profile = app
            .backend_profile
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|p| format!("acp:{p}"))
            .unwrap_or_else(|| "acp".to_owned());
        match &app.model {
            Some(model) => format!("{profile}·{model}"),
            None => profile,
        }
    } else {
        match (&app.model, &app.effort) {
            (Some(model), Some(effort)) => format!("{model}·{effort}"),
            (Some(model), None) => model.clone(),
            _ => "未选择模型".to_owned(),
        }
    };
    let permissions = app.effective_permissions();
    let (perm_sym, perm_style) = match permissions.preset() {
        Some("read-only") => ("RO", theme::fg(theme::palette().warn)),
        Some("low") => ("LOW", theme::muted()),
        Some("auto") => ("AUTO", theme::fg(theme::palette().violet)),
        Some("full-access") => (
            "FULL",
            theme::fg(theme::palette().error).add_modifier(Modifier::BOLD),
        ),
        _ => ("SBX", theme::muted()),
    };
    let mut perm_badge = perm_sym.to_owned();
    if permissions.sandbox != crate::config::SandboxMode::Off {
        if permissions.network == Some(true) {
            perm_badge.push_str("·网");
        }
        if permissions.gpu == Some(true) {
            perm_badge.push_str("·GPU");
        }
        if let Some(roots) = &permissions.writable_roots
            && !roots.is_empty()
        {
            perm_badge.push_str(&format!("·+{}", roots.len()));
        }
    }
    let plan = (app.mode == praxis_protocol::values::Mode::Plan).then(|| "plan".to_owned());
    let auto = app.auto.map(|(used, max)| match max {
        Some(max) => format!("↻{used}/{max}"),
        None => format!("↻{used}/∞"),
    });

    let window = app.context_window.unwrap_or(app.cfg.context_window) as u64;
    let context = (window > 0).then(|| {
        let used = app.context_tokens.min(window);
        let numbers = format!("{}/{}", compact(app.context_tokens), compact(window));
        if width >= 90 {
            let filled = (used * 8 / window) as usize;
            format!("{}{} {numbers}", "█".repeat(filled), "░".repeat(8 - filled))
        } else {
            format!("◧{numbers}")
        }
    });
    let ratio = app.context_tokens * 100 / window.max(1);
    let context_color = match ratio {
        0..60 => theme::palette().ok,
        60..85 => theme::palette().warn,
        _ => theme::palette().error,
    };

    let tokens = (app.usage.input + app.usage.output > 0).then(|| {
        let base = format!(
            "↑{} ↓{}",
            compact(app.usage.input),
            compact(app.usage.output)
        );
        match app.usage.cached {
            Some(cached) if app.usage.cached_input > 0 => format!(
                "{base} ⚡{} {}",
                compact(cached),
                rpc_format::hit_rate(cached, app.usage.cached_input)
            ),
            _ => base,
        }
    });
    let strip = if app.cfg.fullscreen || app.todo.is_empty() {
        Vec::new()
    } else {
        todo_strip(&app.todo, TODO_STRIP_INLINE)
    };

    let directory = popup::workspace_label(&app.active_workspace().to_string_lossy());
    let host = app.cfg.remote.clone();
    let git = app.active_git();
    let ws = match &git.branch {
        Some(branch) => format!("{directory} ⎇ {branch}"),
        None => directory,
    };

    let room = usize::from(width).saturating_sub(spans_width(&head) + perm_badge.width() + 6);
    let model = elide_middle(&model, room);
    let mut parts = vec![
        part(Some(model), Style::default(), 0),
        part(Some(perm_badge), perm_style, 0),
        part(plan, theme::fg(theme::palette().warn), 0),
        part(auto, theme::fg(theme::palette().violet), 1),
        part(context, theme::fg(context_color), 1),
        part(tokens, theme::muted(), 1),
        part(
            app.spent.map(|cost| format!("${cost:.3}")),
            theme::muted(),
            2,
        ),
        ((!strip.is_empty()).then_some(strip), 2),
        part(host, theme::accent(), 0),
        part(Some(ws), theme::muted(), 3),
    ];
    fit(&mut parts, spans_width(&head), width);
    for (spans, _) in parts {
        if let Some(spans) = spans {
            head.push(Span::styled(" · ", theme::muted()));
            head.extend(spans);
        }
    }
    cut(Line::from(head), width)
}

/// Optional single dynamic line above `status_bar` for transient / active
/// items: leader hints, wakeups, hints, waiting decisions, active jobs, or
/// queued inbox entries. Returns `None` when quiet so the bar stays 1 line.
fn dynamic_line(app: &App, width: u16) -> Option<Line<'static>> {
    let mut segments: Vec<Vec<Span<'static>>> = Vec::new();
    if app.leader {
        segments.push(vec![Span::styled(
            "^X: k命令 p会话 q队列 o大纲 n新建 w关闭 1-9 h/l切换 e编辑 v展开 b旁路 s定时 !/u待处理",
            theme::fg(theme::palette().warn),
        )]);
    }
    if app.body.is_some() {
        segments.push(vec![Span::styled(
            "正文选择：↑↓ 选择 · Enter 展开/收起 · Esc 返回输入",
            theme::fg(theme::palette().warn),
        )]);
    }
    if app.unread > 0 {
        segments.push(vec![Span::styled(
            format!("{} 条新内容 · ^X G 回到底部", app.unread),
            theme::fg(theme::palette().warn),
        )]);
    }
    if app.busy
        && let Some(who) = &app.woke
    {
        segments.push(vec![Span::styled(format!("由 {who} 唤醒"), theme::muted())]);
    }
    if let Some(hint) = &app.hint {
        segments.push(vec![Span::styled(
            hint.clone(),
            theme::fg(theme::palette().warn),
        )]);
    }
    if let Some(until) = app.parked_until {
        let rem_ms = until - crate::schedule::now_millis();
        if rem_ms > 0 {
            segments.push(vec![Span::styled(
                format!("限流冷却 · {} 后自动继续", format_countdown_ms(rem_ms)),
                theme::fg(theme::palette().warn),
            )]);
        }
    }
    if let Some((_, title)) = app.waiting() {
        segments.push(vec![Span::styled(
            format!("{title} 等待决定 · Ctrl+P"),
            theme::fg(theme::palette().warn),
        )]);
    }
    let jobs = app.active_jobs_count();
    if jobs > 0 {
        segments.push(vec![Span::styled(
            format!("后台 {jobs}"),
            theme::fg(theme::palette().accent),
        )]);
    }
    if !matches!(app.popups.last(), Some(Popup::Btw(_))) {
        if app.btw.pending.is_some() {
            let label = if !app.btw.streaming.is_empty() {
                "btw 输出中 · ^X b"
            } else {
                "btw 思考中 · ^X b"
            };
            segments.push(vec![Span::styled(label, theme::accent())]);
        } else if app.btw.error.is_some() {
            segments.push(vec![Span::styled(
                "btw 出错 · ^X b 重试",
                theme::fg(theme::palette().error),
            )]);
        } else if app.btw.unread {
            segments.push(vec![Span::styled(
                "btw 新回复 · ^X b 查看",
                theme::fg(theme::palette().ok),
            )]);
        }
    }
    if let Some(edit) = &app.queue_edit {
        let pos = app
            .queue_edit_position()
            .map(|(i, n)| format!(" {i}/{n}"))
            .unwrap_or_default();
        segments.push(vec![Span::styled(
            format!("编辑队列{pos} · #{} · Enter 保存 · Esc 返回", edit.seq),
            theme::fg(theme::palette().accent),
        )]);
    } else if !app.inbox.is_empty() {
        let pending = app.pending_inbox();
        let shown = if pending.is_empty() {
            &app.inbox[0]
        } else {
            pending[0]
        };
        let total = app.inbox.len();
        let mut inbox_spans = vec![Span::styled(
            format!("待交付 · {total} "),
            theme::fg(theme::palette().violet),
        )];
        let preview_cap = if total == 1 { 40 } else { 24 };
        let preview = truncate_job_label(
            &visible(shown.text.lines().next().unwrap_or_default()),
            preview_cap,
        );
        inbox_spans.push(Span::raw(format!(
            "#{} {} ",
            shown.seq,
            app.inbox_state(shown)
        )));
        if let Some(origin) = &shown.origin {
            inbox_spans.push(Span::styled(format!("· {origin} "), theme::muted()));
        }
        inbox_spans.push(Span::raw(preview));
        if total == 1 {
            #[cfg(not(unix))]
            inbox_spans.push(Span::styled(" · ^Z编辑", theme::muted()));
        } else {
            inbox_spans.push(Span::styled(
                format!(" · 另 {} 条 · Alt+↑编辑 /queue管理", total - 1),
                theme::muted(),
            ));
        }
        segments.push(inbox_spans);
    }
    if segments.is_empty() {
        return None;
    }
    let mut spans = Vec::new();
    for (idx, seg) in segments.into_iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" · ", theme::muted()));
        }
        spans.extend(seg);
    }
    Some(cut(Line::from(spans), width))
}

fn format_countdown_ms(ms: i64) -> String {
    let secs = (ms.max(0) as u64).div_ceil(1000);
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}h{m:02}m")
    } else if m > 0 {
        format!("{m}m{s:02}s")
    } else {
        format!("{s}s")
    }
}

/// One part of a line: its spans, or none when it is absent, and its rank.
type Part = (Option<Vec<Span<'static>>>, u8);

fn part(text: Option<String>, style: Style, rank: u8) -> Part {
    (text.map(|text| vec![Span::styled(text, style)]), rank)
}

/// Drop the parts of a line with the highest rank first until the rest fits
/// next to `used` columns.
fn fit(parts: &mut [Part], used: usize, width: u16) {
    let fits = |parts: &[Part]| {
        used + parts
            .iter()
            .filter_map(|(spans, _)| spans.as_ref())
            .map(|spans| spans_width(spans) + 3)
            .sum::<usize>()
            <= usize::from(width)
    };
    for drop in [3, 2, 1] {
        if fits(parts) {
            return;
        }
        for (spans, rank) in parts.iter_mut() {
            if *rank == drop {
                *spans = None;
            }
        }
    }
}

/// The keys that matter now. It starts with the help button.
fn hint_line(
    app: &App,
    width: u16,
    menu: Option<&(Vec<(String, String)>, usize)>,
) -> Line<'static> {
    let items = menu.map_or(&[][..], |(items, _)| items.as_slice());
    let keys = match app.popups.last() {
        Some(Popup::Confirm(c)) if c.question.kind == ConfirmKind::Escalate => {
            "y 允许一次 · s 本会话记住 · n/Esc 拒绝"
        }
        Some(Popup::Confirm(_)) => "y 接受 · n/Esc 拒绝 · PgUp/PgDn 滚动",
        Some(Popup::Ask(ask)) if ask.item().is_form() => {
            "↑↓/Tab 字段 · ←→ 选项 · Ctrl+S 提交 · Esc 拒绝"
        }
        Some(Popup::Ask(ask)) if ask.typing && ask.item().text_only() => {
            "输入答案 · Enter 确定 · Shift+Enter 换行 · Alt+E 切换高度 · Esc 拒绝回答"
        }
        Some(Popup::Ask(ask)) if ask.typing => {
            "输入其他答案 · Enter 确定 · Shift+Enter 换行 · Alt+E 切换高度 · Esc 放弃输入"
        }
        Some(Popup::Ask(ask)) if ask.item().multi => {
            "↑↓ 移动 · Space 勾选 · Enter 确认本题 · ←→ 换题 · PgUp/PgDn 滚动 · Esc 拒绝回答"
        }
        Some(Popup::Ask(_)) => "↑↓ 移动 · Enter 选择 · ←→ 换题 · PgUp/PgDn 滚动 · Esc 拒绝回答",
        Some(Popup::Todo(todo)) if todo.editing.is_some() => "输入文本 · Enter 保存 · Esc 取消",
        Some(Popup::Todo(_)) => {
            "a 新增 · e/Enter 编辑 · p 阶段 · n 备注 · d 删除 · Space 切换状态 · Shift+↑↓ 移动 · Esc 关闭"
        }
        Some(Popup::Inbox(_)) => "↑↓ 选择 · p 暂停/恢复 · Esc/q 关闭",
        Some(Popup::Jobs(jobs)) => jobs_help(jobs),
        Some(Popup::Permissions(edit)) if edit.focus == 2 => {
            "输入绝对路径(逗号分隔) · ↑↓/Tab 切换 · Enter 应用 · Esc 取消"
        }
        Some(Popup::Permissions(_)) => "Space 开关 · ↑↓/Tab 切换 · Enter 应用 · Esc 取消",
        Some(Popup::Picker(p)) if p.kind == PickerKind::Sources => {
            "Enter 工作台查看 · Ctrl+Y 复制 URL · Ctrl+E 引用 · Esc 关闭"
        }
        Some(_) => "↑↓ 选择 · Enter 确认 · Esc 关闭",
        None if !items.is_empty() && app.menu_completing() => {
            "↑↓ 选择 · Tab 补全 · Enter 执行 · Esc 关闭菜单"
        }
        None if !items.is_empty() => "Esc 关闭提示",
        None if app.editor.is_expanded() => "Enter 发送 · Alt+E 切换高度 · Esc 收起",
        None if app.busy => "Enter 排队 · Esc 取消回合 · Ctrl+O 详情 · Ctrl+T 记录",
        None => {
            "Enter 发送 · Shift+Enter 换行 · Ctrl+T 记录 · Ctrl+P 会话 · Ctrl+G 看板 · Ctrl+X 标签页"
        }
    };
    let mut units: Vec<Span<'static>> = vec![Span::styled(HELP, theme::muted())];
    for unit in keys.split(" · ") {
        units.push(Span::styled(format!(" · {unit}"), theme::muted()));
    }
    if app.cfg.fullscreen && app.popups.is_empty() {
        units.push(Span::styled(" · 滚轮 滚动 · 拖动 复制", theme::muted()));
    }
    // Keep whole "key · action" units; the first ones matter most.
    let mut line_width = spans_width(&units);
    let max_width = usize::from(width);
    while line_width > max_width && units.len() > 1 {
        if let Some(removed) = units.pop() {
            line_width -= removed.width();
        }
    }
    cut(Line::from(units), width)
}

fn truncate_job_label(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let mut short: String = head.chars().take(max_chars.saturating_sub(1)).collect();
        short.push('…');
        short
    } else {
        head
    }
}

/// The line with its characters past `width` columns dropped.
fn cut(mut line: Line<'static>, width: u16) -> Line<'static> {
    let mut room = usize::from(width);
    for span in &mut line.spans {
        span.content = take_columns(&span.content, room).into();
        room = room.saturating_sub(span.width());
    }
    line
}

/// The longest start of `text` that is at most `room` columns wide.
fn take_columns(text: &str, room: usize) -> String {
    let mut used = 0;
    Span::raw(text)
        .styled_graphemes(Style::default())
        .take_while(|grapheme| {
            used += UnicodeWidthStr::width(grapheme.symbol);
            used <= room
        })
        .map(|grapheme| grapheme.symbol)
        .collect()
}

pub(super) fn elide_middle(text: &str, room: usize) -> String {
    let width = text.width();
    if width <= room {
        return text.to_owned();
    }
    if room == 0 {
        return String::new();
    }
    let available = room - 1;
    let tail = text
        .rsplit_once(['/', '\\'])
        .map_or(0, |(_, file)| file.width());
    let budget = if tail <= available {
        tail.max(available / 2)
    } else {
        available / 2
    };
    let mut suffix = text;
    let mut remaining = width;
    for g in Span::raw(text).styled_graphemes(Style::default()) {
        if remaining <= budget {
            break;
        }
        remaining -= g.symbol.width();
        suffix = &suffix[g.symbol.len()..];
    }
    format!("{}…{}", take_columns(text, available - remaining), suffix)
}

/// A duration as it fits on the line of a confirmation.
fn countdown(left: Duration) -> String {
    let seconds = left.as_secs();
    if seconds >= 3600 {
        format!("{}h{:02}m", seconds / 3600, seconds % 3600 / 60)
    } else if seconds >= 60 {
        format!("{}m{:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

/// The rows of the popup that is drawn inside the bottom area, or the command
/// menu.
fn inline_popup(
    app: &App,
    width: u16,
    room: u16,
    menu: Option<&(Vec<(String, String)>, usize)>,
) -> Vec<Line<'static>> {
    let room = usize::from(room.min(MAX_POPUP));
    match app.popups.last() {
        Some(Popup::Confirm(confirm)) => {
            let body = room.saturating_sub(2).max(1);
            let lines: Vec<&str> = confirm.question.diff.lines().collect();
            let start = confirm.scroll.min(lines.len().saturating_sub(body));
            let mut out = vec![Line::styled(
                visible(&confirm.question.title()),
                theme::fg(theme::palette().warn).add_modifier(Modifier::BOLD),
            )];
            out.extend(
                lines
                    .iter()
                    .skip(start)
                    .take(body)
                    .map(|line| Line::styled(visible(line), theme::diff_color(line))),
            );
            let revert = confirm.question.kind == ConfirmKind::Revert;
            let mut line = vec![
                Span::styled(
                    if confirm.question.kind == ConfirmKind::Escalate {
                        "y 允许一次 · s 本会话记住"
                    } else {
                        "y 接受"
                    },
                    theme::fg(theme::palette().ok),
                ),
                Span::styled(
                    format!(
                        " · n/Esc 拒绝{}",
                        if revert {
                            ""
                        } else {
                            " · Ctrl+C 拒绝并取消"
                        }
                    ),
                    theme::muted(),
                ),
            ];
            // The daemon answers the question itself when the time is up.
            if let Some(left) = confirm.question.remaining() {
                line.push(Span::styled(
                    format!(
                        " · 剩余 {} · 到期后{}",
                        countdown(left),
                        if confirm.question.accept_at_deadline {
                            "接受"
                        } else {
                            "拒绝"
                        }
                    ),
                    theme::fg(theme::palette().warn),
                ));
            }
            line.push(Span::styled(" · PgUp/PgDn 滚动", theme::muted()));
            out.push(Line::from(line));
            out
        }
        Some(Popup::Picker(picker)) if picker.kind != PickerKind::Sessions => {
            picker_lines(picker, room, width, None)
        }
        Some(Popup::Todo(todo)) => {
            let done = todo
                .items
                .iter()
                .filter(|item| item.status == "done")
                .count();
            let mut lines = vec![Line::styled(
                format!("Todo · {done}/{}", todo.items.len()),
                theme::fg(theme::palette().violet).add_modifier(Modifier::BOLD),
            )];
            let reserved = if todo.editing.is_some() { 3 } else { 2 };
            let body = room.saturating_sub(reserved).max(1);
            let total = todo.items.len();
            let selected = todo.selected.min(total.saturating_sub(1));
            let grouped = todo.items.iter().any(|item| item.phase.is_some());
            let mut rows = Vec::new();
            let mut selected_row = 0;
            let mut last = None;
            for (index, item) in todo.items.iter().enumerate() {
                if grouped && last != Some(&item.phase) {
                    last = Some(&item.phase);
                    rows.push(Line::styled(
                        format!("▾ {}", item.phase.as_deref().unwrap_or("其他")),
                        theme::muted(),
                    ));
                }
                if index == selected {
                    selected_row = rows.len();
                }
                let line = cut(
                    Line::from(vec![
                        Span::raw(if index == selected { "› " } else { "  " }),
                        Span::styled(todo_icon(&item.status), todo_color(&item.status)),
                        Span::styled(
                            if item.id > 0 {
                                format!("{} ", item.id)
                            } else {
                                String::new()
                            },
                            theme::muted(),
                        ),
                        Span::raw(item.text_with_notes()),
                    ]),
                    width,
                );
                rows.push(if index == selected {
                    line.style(theme::selected())
                } else {
                    line
                });
            }
            let start = selected_row.saturating_sub(body.saturating_sub(1));
            lines.extend(rows.into_iter().skip(start).take(body));
            if total == 0 && todo.editing.is_none() {
                lines.push(Line::styled("  （空）按 a 新增", theme::muted()));
            }
            if let Some((index, text)) = &todo.editing {
                let label = match index {
                    Some(index) => {
                        let field = match todo.field {
                            popup::TodoField::Text => "编辑",
                            popup::TodoField::Phase => "阶段",
                            popup::TodoField::Notes => "验收备注",
                        };
                        let id = todo.items[*index].id;
                        if id > 0 {
                            format!("{field} #{id}: ")
                        } else {
                            format!("{field}: ")
                        }
                    }
                    None => "新增: ".to_owned(),
                };
                lines.push(Line::styled(format!("{label}{text}▏"), theme::selected()));
            }
            lines.push(Line::styled(
                if todo.editing.is_some() {
                    "Enter 保存 · Esc 取消"
                } else {
                    "a 新增 · e/Enter 编辑 · p 阶段 · n 备注 · d 删除 · Space 状态 · Shift+↑↓ 移动 · Esc 关闭"
                },
                theme::muted(),
            ));
            lines
        }
        Some(Popup::Permissions(edit)) => {
            let mut lines = vec![Line::styled(
                "自动模式 · 额外开放权限",
                theme::fg(theme::palette().violet).add_modifier(Modifier::BOLD),
            )];
            let checks = [
                (0, edit.network, "允许网络 (network)"),
                (1, edit.gpu, "允许 GPU / 显卡 (gpu)"),
            ];
            for (idx, on, label) in checks {
                let focused = edit.focus == idx;
                let line = Line::from(vec![
                    Span::raw(if focused { "› " } else { "  " }),
                    Span::styled(
                        if on { "[x] " } else { "[ ] " },
                        if on {
                            theme::fg(theme::palette().ok)
                        } else {
                            theme::muted()
                        },
                    ),
                    Span::raw(label),
                ]);
                lines.push(if focused {
                    line.style(theme::selected())
                } else {
                    line
                });
            }
            let focused = edit.focus == 2;
            let writable_line = Line::from(vec![
                Span::raw(if focused { "› " } else { "  " }),
                Span::styled("额外可写目录 (逗号分隔): ", theme::muted()),
                Span::raw(edit.writable.clone()),
                Span::raw(if focused { "▏" } else { "" }),
            ]);
            lines.push(if focused {
                writable_line.style(theme::selected())
            } else {
                writable_line
            });
            lines.push(Line::styled(
                "Space 开关 · ↑↓/Tab 切换 · Enter 应用 · Esc 取消",
                theme::muted(),
            ));
            lines
        }
        Some(Popup::Form(form)) => {
            let mut lines = vec![Line::styled(
                form.title.clone(),
                theme::fg(theme::palette().violet),
            )];
            for (index, field) in form.fields.iter().enumerate() {
                let value = if field.secret {
                    "•".repeat(field.value.chars().count())
                } else {
                    field.value.clone()
                };
                let focused = index == form.focus;
                let line = Line::from(vec![
                    Span::raw(if focused { "› " } else { "  " }),
                    Span::styled(format!("{}: ", field.label), theme::muted()),
                    Span::raw(value),
                    Span::raw(if focused { "▏" } else { "" }),
                ]);
                lines.push(if focused {
                    line.style(theme::selected())
                } else {
                    line
                });
            }
            lines.push(Line::styled(
                "Tab/↑↓ 切换 · Enter 下一项/提交 · Esc 取消",
                theme::muted(),
            ));
            lines
        }
        Some(Popup::Inbox(view)) => {
            let items = app.pending_inbox();
            let mut lines = vec![Line::styled(
                format!(
                        "[{}]{} 待交付队列 · 人工 {} · Agent {} · 通知 {}",
                        if app.queue_paused { "恢复" } else { "暂停" },
                        if items.get(view.selected).is_some_and(
                            |m| m.is_editable() && m.kind == super::state::InboxKind::Queue
                        ) {
                            " [上移] [下移]"
                        } else {
                            ""
                        },
                        items.iter().filter(|m| m.from.is_none()).count(),
                        items.iter().filter(|m|m.sender_managed).count(),
                        items.iter().filter(|m| m.from.is_some() && !m.sender_managed).count()
                    ),
                theme::fg(theme::palette().violet).add_modifier(Modifier::BOLD),
            )];
            let body = room.saturating_sub(2).max(1);
            let total = items.len();
            let selected = view.selected.min(total.saturating_sub(1));
            let mut rows = Vec::new();
            let mut selected_row = 0;
            let mut last_group: Option<&'static str> = None;
            for (index, item) in items.iter().enumerate() {
                let group = if item.paused {
                    "已保留"
                } else if item.kind == super::state::InboxKind::Steer {
                    "当前回合"
                } else {
                    "后续回合"
                };
                if last_group != Some(group) {
                    last_group = Some(group);
                    rows.push(Line::styled(format!("▾ {group}"), theme::muted()));
                }
                if index == selected {
                    selected_row = rows.len();
                }
                let preview =
                    truncate_job_label(&visible(item.text.lines().next().unwrap_or_default()), 48);
                let mut spans = vec![
                    Span::raw(if index == selected { "› " } else { "  " }),
                    Span::styled(format!("{} #{} ", index + 1, item.seq), theme::accent()),
                    Span::styled(format!("{} ", app.inbox_state(item)), theme::muted()),
                ];
                if let Some(origin) = &item.origin {
                    spans.push(Span::styled(format!("· {origin} "), theme::muted()));
                }
                if !item.images.is_empty() {
                    spans.push(Span::styled(
                        format!("[{}图] ", item.images.len()),
                        theme::muted(),
                    ));
                }
                spans.push(Span::raw(preview));
                if !item.is_editable() {
                    spans.push(Span::styled(
                        format!(
                            "  {} · 跨会话/定时只读",
                            item.from.as_deref().unwrap_or_default()
                        ),
                        theme::muted(),
                    ));
                }
                let line = cut(Line::from(spans), width);
                rows.push(if index == selected {
                    line.style(theme::selected())
                } else {
                    line
                });
            }
            let start = selected_row.saturating_sub(body.saturating_sub(1));
            lines.extend(rows.into_iter().skip(start).take(body));
            lines.push(Line::styled(
                if items.get(selected).is_some_and(|m| m.is_editable()) {
                    "p 暂停/恢复 · K/J 移动 · e 编辑 · d 删除 · w 取回 · R 重投"
                } else {
                    "p 暂停/恢复 · Esc 关闭"
                },
                theme::muted(),
            ));
            lines
        }
        Some(Popup::Jobs(jobs)) => {
            let rows = app.job_rows();
            let total = jobs.jobs.len() + rows.len();
            jobs.count.set(total);
            let active = jobs.jobs.iter().filter(|job| job.running).count()
                + rows
                    .iter()
                    .filter(|row| row.status == JobStatus::Running)
                    .count();
            let mut header = vec![Span::styled(
                format!("后台任务 · {total}"),
                theme::fg(theme::palette().violet).add_modifier(Modifier::BOLD),
            )];
            if active > 0 {
                header.push(Span::styled(
                    format!(" · {active} 运行中"),
                    theme::fg(theme::palette().warn),
                ));
            }
            let mut lines = vec![Line::from(header)];
            let body = room.saturating_sub(2).max(1);
            let selected = jobs.selected.min(total.saturating_sub(1));
            let start = selected.saturating_sub(body.saturating_sub(1));
            for index in start..total.min(start + body) {
                let mut spans = vec![Span::raw(if index == selected { "› " } else { "  " })];
                if let Some(job) = jobs.jobs.get(index) {
                    let (status, color) = persistent_status(job);
                    let name = job.name.as_deref().unwrap_or(&job.command);
                    spans.extend([
                        Span::styled("[任务] ", theme::muted()),
                        Span::styled(status, theme::fg(color)),
                        Span::raw(format!(" {}", truncate_job_label(&visible(name), 20))),
                        Span::styled(
                            format!(" · {} · {}", visible(&job.session_id), job_elapsed(job)),
                            theme::muted(),
                        ),
                    ]);
                } else {
                    let row = &rows[index - jobs.jobs.len()];
                    let (status, color) = job_status_label(row.status);
                    let label =
                        truncate_job_label(&visible(&row.label.replace(['\n', '\r'], " ")), 32);
                    spans.extend([
                        Span::styled(format!("[{}] ", row.kind), theme::muted()),
                        Span::raw(label),
                        Span::styled(format!("  {status}"), theme::fg(color)),
                    ]);
                    if let Some(elapsed) = row.elapsed {
                        spans.push(Span::styled(
                            format!(" · {}", countdown(elapsed)),
                            theme::muted(),
                        ));
                    }
                }
                let line = cut(Line::from(spans), width);
                lines.push(if index == selected {
                    line.style(theme::selected())
                } else {
                    line
                });
            }
            if total == 0 {
                lines.push(Line::styled("  （无后台任务）", theme::muted()));
            }
            if let Some(error) = &jobs.error {
                lines.push(Line::styled(
                    visible(error),
                    theme::fg(theme::palette().error),
                ));
            } else {
                lines.push(Line::styled(jobs_help(jobs), theme::muted()));
            }
            lines
        }
        Some(_) => Vec::new(),
        None => {
            let Some((items, selected)) = menu else {
                return Vec::new();
            };
            let selected = *selected;
            if items.is_empty() {
                return Vec::new();
            }
            let shown = items.len().min(8);
            let help: Vec<Line<'static>> = commands::help_text(&items[selected].0)
                .map(|text| wrap(text, width.saturating_sub(2).max(1)))
                .unwrap_or_default()
                .into_iter()
                .map(|row| Line::styled(format!("  {row}"), theme::muted()))
                .collect();
            // The help is dropped before the menu is shrunk.
            let help = if room >= shown + help.len() {
                help
            } else {
                Vec::new()
            };
            let count = shown.min(room);
            let start = (selected + 1).saturating_sub(count);
            let name_col = items
                .iter()
                .skip(start)
                .take(count)
                .map(|(name, _)| UnicodeWidthStr::width(name.as_str()) + 2)
                .max()
                .unwrap_or(14)
                .clamp(14, 28);
            let mut lines: Vec<Line<'static>> = items
                .iter()
                .enumerate()
                .skip(start)
                .take(count)
                .map(|(index, (name, text))| {
                    let name = elide_middle(name, usize::from(width));
                    let pad = name_col.saturating_sub(UnicodeWidthStr::width(name.as_str()));
                    let line = cut(
                        Line::from(vec![
                            Span::styled(format!("{name}{}", " ".repeat(pad)), theme::accent()),
                            Span::styled(text.clone(), theme::muted()),
                        ]),
                        width,
                    );
                    if index == selected {
                        line.style(theme::selected())
                    } else {
                        line
                    }
                })
                .collect();
            lines.extend(help);
            lines
        }
    }
}

/// The rows of the question on screen, each with the option it shows. The
/// question may take the whole bottom area; what does not fit scrolls.
fn ask_lines(
    ask: &Ask,
    width: u16,
    room: u16,
    screen: u16,
) -> (Vec<Line<'static>>, Vec<Option<usize>>, u16) {
    // Auto grows with the text up to ten rows. Half and full match the main
    // input. The header and one question row stay on screen.
    if room == 0 {
        return (Vec::new(), Vec::new(), 0);
    }
    let box_height = if ask.typing {
        let cap = room.saturating_sub(2);
        if cap < 3 {
            0
        } else {
            ask.editor.box_height(width, screen, cap)
        }
    } else {
        0
    };
    let room = room.saturating_sub(box_height);
    let height = usize::from(room).max(1).saturating_sub(1);
    let (item, pick) = (ask.item(), ask.pick());
    let mut body: Vec<(Line<'static>, Option<usize>)> = wrap(&item.question, width)
        .into_iter()
        .map(|row| (Line::styled(row, theme::bold()), None))
        .collect();
    // Option text is indented past the cursor and the mark.
    let inner = width.saturating_sub(6).max(1);
    if item.is_form() {
        for (index, field) in item.fields.iter().enumerate() {
            let focused = pick.focus == index;
            let raw = pick
                .form_values
                .get(index)
                .map(String::as_str)
                .unwrap_or_default();
            let display = match &field.kind {
                super::popup::FormFieldKind::Select(options) => {
                    let lbl = options
                        .iter()
                        .find(|(val, lbl)| val == raw || lbl == raw)
                        .map(|(_, lbl)| lbl.as_str())
                        .unwrap_or(raw);
                    format!("‹ {lbl} ›")
                }
                _ if raw.is_empty() => "(空)".to_owned(),
                _ => raw.to_owned(),
            };
            let req = if field.required { "*" } else { "" };
            let head = format!("{} {}{req}: ", if focused { "›" } else { " " }, field.label);
            let line = Line::from(vec![
                Span::styled(
                    head,
                    if focused {
                        theme::accent().add_modifier(Modifier::BOLD)
                    } else {
                        theme::muted()
                    },
                ),
                Span::raw(visible(&display)),
            ]);
            body.push((cut(line, width), Some(index)));
        }
        let submit_idx = item.fields.len();
        let submit_focused = pick.focus == submit_idx;
        let submit_line = Line::styled(
            format!("{} [ 提交 ]", if submit_focused { "›" } else { " " }),
            if submit_focused {
                theme::fg(theme::palette().ok).add_modifier(Modifier::BOLD)
            } else {
                theme::bold()
            },
        );
        body.push((submit_line, Some(submit_idx)));
        if let Some(error) = &pick.form_error {
            body.push((
                cut(
                    Line::styled(
                        format!("  ✗ {}", visible(error)),
                        theme::fg(theme::palette().error),
                    ),
                    width,
                ),
                None,
            ));
        }
    } else {
        for index in 0..=item.options.len() {
            // The text box is drawn under these rows, not as one of them.
            if box_height > 0 && index == item.options.len() {
                continue;
            }
            let checked = pick.picked.get(index).copied().unwrap_or(pick.other);
            let mark = match (item.multi, checked) {
                _ if item.text_only() => "",
                (true, true) => "[x] ",
                (true, false) => "[ ] ",
                (false, true) => "(•) ",
                (false, false) => "( ) ",
            };
            let selected = index == pick.cursor;
            let mut rows = Vec::new();
            let (text, note, muted) = match item.options.get(index) {
                Some((label, description)) => (label.clone(), description.as_str(), false),
                None if item.text_only() => {
                    let caret = if ask.typing { "▏" } else { "" };
                    (format!("{}{caret}", pick.text), "", false)
                }
                None if ask.typing => (format!("其他：{}▏", pick.text), "", false),
                None if pick.text.is_empty() => ("其他（自由输入）".to_owned(), "", true),
                None => (format!("其他：{}", pick.text), "", false),
            };
            for (number, row) in wrap(&text, inner).into_iter().enumerate() {
                let lead = match (number, selected) {
                    (0, true) => format!("› {mark}"),
                    (0, false) => format!("  {mark}"),
                    _ => " ".repeat(6),
                };
                let style = if muted {
                    theme::muted()
                } else {
                    Style::default()
                };
                rows.push(Line::from(vec![Span::raw(lead), Span::styled(row, style)]));
            }
            for row in wrap(note, inner) {
                rows.push(Line::from(vec![
                    Span::raw(" ".repeat(6)),
                    Span::styled(row, theme::muted()),
                ]));
            }
            body.extend(rows.into_iter().map(|line| {
                let line = if selected {
                    line.style(theme::selected())
                } else {
                    line
                };
                (line, Some(index))
            }));
        }
    }
    let max = body.len().saturating_sub(height);
    let mut start = ask.top.get().min(max);
    if ask.follow {
        let target = if item.is_form() {
            pick.focus
        } else {
            pick.cursor
        };
        let rows: Vec<usize> = (0..body.len())
            .filter(|&row| body[row].1 == Some(target))
            .collect();
        if let (Some(&first), Some(&last)) = (rows.first(), rows.last()) {
            if last >= start + height {
                start = last + 1 - height;
            }
            start = start.min(first);
        }
    }
    ask.top.set(start);

    let pages = ask.picks.len();
    let mut title = vec![Span::styled(
        format!("提问 {}/{pages}", ask.page + 1),
        theme::fg(theme::palette().warn).add_modifier(Modifier::BOLD),
    )];
    if let Some(header) = &item.header {
        title.push(Span::styled(
            format!(" · {}", visible(header)),
            theme::accent(),
        ));
    }
    if pages > 1 {
        let done = ask.picks.iter().filter(|pick| pick.done).count();
        title.push(Span::styled(format!(" · 已答 {done}"), theme::muted()));
    }
    if max > 0 && height > 0 {
        title.push(Span::styled(
            format!(
                " · 第 {}–{} 行，共 {} 行",
                start + 1,
                (start + height).min(body.len()),
                body.len()
            ),
            theme::muted(),
        ));
    }
    if let Some(left) = ask.question.remaining() {
        title.push(Span::styled(
            format!(" · 剩余 {}", countdown(left)),
            theme::fg(theme::palette().warn),
        ));
    }
    let mut out = vec![(cut(Line::from(title), width), None)];
    out.extend(body.into_iter().skip(start).take(height));
    let (lines, options) = out.into_iter().unzip();
    (lines, options, box_height)
}

/// `text` broken into rows of at most `width` columns.
fn wrap(text: &str, width: u16) -> Vec<String> {
    let max_width = usize::from(width);
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut row = String::new();
        let mut used = 0usize;
        for character in visible(line).chars() {
            let char_width = UnicodeWidthChar::width(character).unwrap_or(0);
            if used + char_width > max_width && !row.is_empty() {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            used += char_width;
            row.push(character);
        }
        rows.push(row);
    }
    rows
}

/// The search line and the rows of the page that holds the selected one, for
/// `size` rows. Both layouts draw this, so they page alike.
fn picker_body(
    picker: &Picker,
    size: usize,
    width: u16,
    palette: Option<&App>,
) -> Vec<Line<'static>> {
    let size = size.max(1);
    picker.page.set(size);
    let (entries, at) = picker.entries();
    let mut lines = Vec::new();
    if !matches!(
        picker.kind,
        PickerKind::Schedules | PickerKind::ScheduleSend
    ) {
        lines.push(if picker.filter.is_empty() {
            Line::styled("搜索: 输入即可搜索", theme::muted())
        } else {
            Line::from(vec![
                Span::styled("搜索: ", theme::muted()),
                Span::raw(format!("{}▏", picker.filter)),
            ])
        });
    }
    if entries.is_empty() && picker.kind == PickerKind::Palette {
        lines.push(Line::styled("没有匹配的命令", theme::muted()));
    }
    if entries.is_empty() && picker.kind == PickerKind::Remote {
        let raw = picker.filter.trim();
        let line = if raw.starts_with('/') || raw.starts_with('~') {
            Line::styled(format!("  按 Enter 打开远端路径: {raw}"), theme::accent())
        } else {
            Line::styled(
                "  无匹配项 · 输入远端路径（以 / 或 ~ 开头）按 Enter 打开",
                theme::muted(),
            )
        };
        lines.push(line);
        return lines;
    }
    let shown = list::page(at, entries.len(), size);
    for (index, entry) in entries.iter().enumerate().take(shown.end).skip(shown.start) {
        match entry {
            Entry::Heading(group, count) => lines.push(Line::styled(
                format!("{} · {count}", popup::workspace_label(group)),
                theme::bold(),
            )),
            Entry::Row(_, row) => {
                let mut spans = vec![Span::raw(if index == at { "› " } else { "  " })];
                if let Some(app) = palette {
                    spans.push(match app.palette_action(&row.id) {
                        Ok(commands::PaletteAction::Draft) => {
                            Span::styled("填入  ", theme::muted())
                        }
                        Ok(_) => Span::styled("可用  ", theme::accent()),
                        Err(reason) => {
                            Span::styled(format!("{reason}  "), theme::fg(theme::palette().warn))
                        }
                    });
                }
                spans.extend(row.line.spans.clone());
                let target = match picker.kind {
                    PickerKind::Models => Some(row.id.as_str()),
                    PickerKind::Remote => row.id.strip_prefix("workspace:"),
                    _ => None,
                };
                if let Some(target) = target {
                    let used = row.line.width() + 2 - target.width();
                    if let Some(span) = spans.iter_mut().find(|s| s.content == target) {
                        span.content =
                            elide_middle(target, usize::from(width).saturating_sub(used)).into();
                    }
                }
                let line = Line::from(spans);
                lines.push(if index == at {
                    line.style(theme::selected())
                } else {
                    line
                });
            }
        }
    }
    lines
}

/// `第 n/m 页 · k 项` for the header.
fn picker_status(picker: &Picker) -> String {
    let (entries, at) = picker.entries();
    let count = entries
        .iter()
        .filter(|entry| matches!(entry, Entry::Row(..)))
        .count();
    let (page, pages) = list::page_of(at, entries.len(), picker.page.get().max(1));
    format!("第 {page}/{pages} 页 · {count} 项")
}

fn picker_hint(picker: &Picker) -> &'static str {
    match picker.kind {
        PickerKind::Schedules => "Enter 证据 · b 诊断草稿 · r 重跑一次 · d 删除计划 · Esc 关闭",
        PickerKind::Search(_) => {
            "Enter 跳转 · ^O 新标签 · ^P 预览 · Tab 范围 · S-Tab 类型 · ^S 排序 · ^R 重搜 · Esc 关闭"
        }
        PickerKind::ForumSearch(_) => "↑↓ 选择 · Enter 查看全帖 · ^R 重搜 · Esc 关闭",
        _ => "↑↓ 选择 · PgUp/PgDn 翻页 · Enter 确认 · Esc 关闭",
    }
}

fn picker_lines(
    picker: &Picker,
    room: usize,
    width: u16,
    palette: Option<&App>,
) -> Vec<Line<'static>> {
    let search = usize::from(!matches!(
        picker.kind,
        PickerKind::Schedules | PickerKind::ScheduleSend
    ));
    let mut lines = picker_body(picker, room.saturating_sub(2 + search), width, palette);
    lines.insert(
        0,
        Line::from(vec![
            Span::styled(picker.title.clone(), theme::fg(theme::palette().violet)),
            Span::styled(format!("  {}", picker_status(picker)), theme::muted()),
        ]),
    );
    lines.push(Line::styled(picker_hint(picker), theme::muted()));
    lines
}

// ---- full screen ------------------------------------------------------------

pub fn fullscreen(app: &mut App, frame: &mut Frame) {
    let area = frame.area();
    let fullscreen_popup = app.popups.last().is_some_and(Popup::fullscreen);
    if app.file_peek.is_some() && !fullscreen_popup {
        let buffer = frame.buffer_mut();
        app.pictures.begin_frame();
        match &mut app.file_peek {
            Some(super::files::PeekTarget::Existing(id)) => {
                if let Some(doc) = app.files.iter_mut().find(|d| d.id == *id) {
                    super::files::draw_peek(doc, Some(&mut app.pictures), area, buffer);
                }
            }
            Some(super::files::PeekTarget::Owned(doc)) => {
                super::files::draw_peek(doc, Some(&mut app.pictures), area, buffer);
            }
            None => {}
        }
        if !app.popups.is_empty() {
            draw_inline_overlay(app, area, buffer);
        }
        app.pictures.frame_done();
        return;
    }
    if let Some(image) = app.pictures.preview.clone() {
        preview(&mut app.pictures, image, area, frame.buffer_mut());
        return;
    }
    if app.board.is_some() {
        board(app, area, frame.buffer_mut());
        return;
    }
    if app.active_file.is_some() && !fullscreen_popup {
        screen(app, area, frame.buffer_mut());
        return;
    }
    if !fullscreen_popup {
        screen(app, area, frame.buffer_mut());
        return;
    }
    let buffer = frame.buffer_mut();
    if let Some(Popup::Picker(p)) = app.popups.last()
        && p.kind == PickerKind::Sessions
    {
        draw_sessions(app, p, area, buffer);
        return;
    }
    if let Some(Popup::Picker(p)) = app.popups.last()
        && p.kind == PickerKind::Palette
    {
        let lines = picker_lines(p, usize::from(area.height), area.width, Some(app));
        Paragraph::new(lines).render(area, buffer);
        return;
    }
    if matches!(app.popups.last(), Some(Popup::Btw(_))) {
        if app.cfg.fullscreen {
            screen(app, area, buffer);
        }
        draw_btw(app, area, buffer);
        return;
    }
    let body = Rect::new(
        area.x,
        area.y + 1,
        area.width,
        area.height.saturating_sub(2),
    );
    let (x, width) = column(app, area.width);
    let page = Rect::new(area.x + x, body.y, width, body.height);
    let frame_idx = app.frame;
    if matches!(
        app.popups.last(),
        Some(Popup::Pager(p)) if matches!(p.source, PagerSource::Transcript)
    ) {
        let tab: &mut Tab = app;
        let tail_lines = transcript_tail(tab, width, frame_idx);
        let tail_heights = line_heights(&tail_lines, width);
        let jump_idx = tab.jump_cell.take();
        let tab_id = tab.id;
        let cells_rev = tab.cells_rev;
        let (cells, popups) = (&tab.cells, &mut tab.popups);
        let Some(Popup::Pager(pager)) = popups.last_mut() else {
            return;
        };
        let mut cache = std::mem::take(&mut pager.transcript_cache);
        cache.prepare(tab_id, cells, cells_rev, width);
        let jump = jump_idx.and_then(|idx| cache.cell_starts.get(idx).copied());
        let total = draw_pager_parts(
            pager,
            &[(&cache.lines, &cache.heights), (&tail_lines, &tail_heights)],
            page,
            jump,
            buffer,
        );
        pager.transcript_cache = cache;
        header(buffer, area, &format!("{} · {total} 行", pager.title));
        footer(
            buffer,
            area,
            "q/Esc 关闭 · ↑↓/PgUp/PgDn 滚动 · ←→ 横向 · g/G 首尾",
        );
        return;
    }
    let jump = app.jump_cell.take().map(|idx| {
        app.cells
            .iter()
            .take(idx)
            .map(|c| c.lines(width, None, Detail::Full, false).len())
            .sum()
    });
    let lines = match app.popups.last() {
        Some(Popup::Pager(pager)) => match &pager.source {
            PagerSource::Message(text) => {
                Some(wrap(text, width).into_iter().map(Line::from).collect())
            }
            PagerSource::Transcript => None,
            PagerSource::Lines(lines) => Some(lines.clone()),
            PagerSource::External(page) => Some(page.lines.clone()),
            PagerSource::Diff(browser) => {
                header(buffer, area, &browser.title(&app.cfg.workspace));
                browser.draw(body, buffer);
                footer(
                    buffer,
                    area,
                    "v 选区 · ↑↓ 移动 · Enter 查看/批注 · Tab 切组 · o/p 快看 · Backspace 返回 · y 复制新增行 · Esc 取消/关闭",
                );
                return;
            }
            PagerSource::Diagrams { .. } => None,
        },
        _ => None,
    };
    let tab: &mut Tab = app;
    match tab.popups.last_mut() {
        Some(Popup::Pager(pager)) => {
            let Some(lines) = lines else {
                return draw_diagram(pager, area, body, tab.hint.as_deref(), buffer);
            };
            let total = draw_pager(pager, &lines, page, jump, None, buffer);
            if let PagerSource::External(page) = &pager.source {
                header(
                    buffer,
                    area,
                    &format!("{} · {} 条消息", pager.title, page.total),
                );
                let status = if page.pending.is_some() {
                    "正在读取更早消息…"
                } else if let Some(error) = &page.error {
                    return footer(buffer, area, &format!("{error} · p 重试 · q/Esc 关闭"));
                } else if page.before > 0 {
                    "p 更早消息"
                } else {
                    "已到最早消息"
                };
                footer(
                    buffer,
                    area,
                    &format!("{status} · q/Esc 关闭 · ↑↓/PgUp/PgDn 滚动 · ←→ 横向"),
                );
                return;
            }
            header(buffer, area, &format!("{} · {total} 行", pager.title));
            let hint = if matches!(pager.source, PagerSource::Message(_)) {
                "y 复制 · q/Esc 关闭 · ↑↓/PgUp/PgDn 滚动 · ←→ 横向 · g/G 首尾"
            } else {
                "q/Esc 关闭 · ↑↓/PgUp/PgDn 滚动 · ←→ 横向 · g/G 首尾"
            };
            footer(buffer, area, hint);
        }
        Some(Popup::Jobs(jobs)) => draw_job(jobs, area, page, buffer),
        Some(Popup::Picker(picker)) => {
            draw_picker(picker, area, buffer, None);
        }
        _ => {}
    }
}

fn draw_diagram(
    pager: &mut Pager,
    area: Rect,
    body: Rect,
    feedback: Option<&str>,
    buffer: &mut Buffer,
) {
    let PagerSource::Diagrams {
        items,
        index,
        source,
    } = &pager.source
    else {
        return;
    };
    let diagram = &items[*index];
    let (mode, lines): (String, Arc<[Line<'static>]>) = if *source {
        ("源码".to_owned(), Arc::from(diagram.source_lines()))
    } else {
        match diagram.lines(usize::from(body.width).max(96)) {
            Ok(rows) => ("文本".into(), rows),
            Err(error) => (
                format!("源码 · 解析失败：{error}"),
                Arc::from(diagram.source_lines()),
            ),
        }
    };
    let widest = lines.iter().map(Line::width).max().unwrap_or_default();
    pager.left = pager
        .left
        .min((widest.min(u16::MAX as usize) as u16).saturating_sub(body.width));
    pager.page = usize::from(body.height).max(1);
    pager.max = lines.len().saturating_sub(usize::from(body.height));
    pager.scroll = pager.scroll.min(pager.max);
    for (line, row) in lines.iter().skip(pager.scroll).zip(body.rows()) {
        Paragraph::new(line.clone())
            .scroll((0, pager.left))
            .render(row, buffer);
    }
    header(
        buffer,
        area,
        &format!(
            "{} / {} · {} · {mode}",
            index + 1,
            items.len(),
            diagram.title()
        ),
    );
    footer(
        buffer,
        area,
        feedback.unwrap_or(
            "Tab 文本/源码 · i/Enter 高清预览 · c 复制 · s 源码 · p PNG · v SVG · [] 切图 · Esc 返回",
        ),
    );
}

#[derive(Default)]
pub(super) struct BtwCache {
    width: u16,
    is_light: bool,
    turns_len: usize,
    lines: Vec<Line<'static>>,
    heights: Vec<u16>,
    total: usize,
}

impl BtwCache {
    fn push_question(lines: &mut Vec<Line<'static>>, q: &str) {
        let mut q_lines = q.lines();
        let first = q_lines.next().unwrap_or_default();
        lines.push(Line::from(vec![
            Span::styled("❯ ", theme::accent().add_modifier(Modifier::BOLD)),
            Span::styled(visible(first), theme::bold()),
        ]));
        for rest in q_lines {
            lines.push(Line::styled(format!("  {}", visible(rest)), theme::bold()));
        }
    }

    fn prepare(&mut self, turns: &[crate::rpc::types::BtwTurn], width: u16) {
        if turns.is_empty() {
            self.turns_len = 0;
            self.lines.clear();
            self.heights.clear();
            self.total = 0;
            return;
        }
        let is_light = theme::is_light();
        if self.width != width || self.is_light != is_light || self.turns_len > turns.len() {
            self.width = width;
            self.is_light = is_light;
            self.turns_len = 0;
            self.lines.clear();
            self.heights.clear();
            self.total = 0;
        }
        if self.turns_len == 0 {
            self.lines.push(Line::styled(
                "继承当前上下文（含运行中回合，仅供参考）· 不调用工具 · 不写入主历史",
                theme::muted(),
            ));
            self.lines.push(Line::raw(""));
            let h = line_heights(&self.lines, width);
            self.total += h.iter().map(|&n| usize::from(n)).sum::<usize>();
            self.heights.extend(h);
        }
        for (idx, turn) in turns.iter().enumerate().skip(self.turns_len) {
            let first = self.lines.len();
            if idx > 0 {
                self.lines.push(Line::raw(""));
            }
            Self::push_question(&mut self.lines, &turn.question);
            self.lines.push(Line::raw(""));
            self.lines
                .extend(cell::answer(&turn.answer, width, None, true, ""));
            let h = line_heights(&self.lines[first..], width);
            self.total += h.iter().map(|&n| usize::from(n)).sum::<usize>();
            self.heights.extend(h);
        }
        self.turns_len = turns.len();
    }
}

fn draw_btw(app: &mut App, area: Rect, buffer: &mut Buffer) {
    let width = area
        .width
        .saturating_sub(4)
        .min(104)
        .max(area.width.min(36));
    let height = area.height.saturating_sub(2).max(area.height.min(10));
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    let box_area = Rect::new(x, y, width, height);
    Clear.render(box_area, buffer);

    let frame_idx = app.frame;
    let tab: &Tab = app;
    let spinner = ["⠋", "⠙", "⠸", "⠴"][frame_idx % 4];
    let topic_raw = tab
        .btw
        .pending
        .as_deref()
        .or_else(|| tab.btw.turns.last().map(|t| t.question.as_str()));
    let title = match topic_raw {
        Some(q) => {
            let first = visible(q.lines().next().unwrap_or_default().trim());
            let topic = truncate_job_label(&first, usize::from(width).saturating_sub(22).max(16));
            if tab.btw.turns.len() > 1 {
                format!(" /btw {topic} · {} 轮 ", tab.btw.turns.len())
            } else {
                format!(" /btw {topic} ")
            }
        }
        None => " /btw 旁路对话 ".to_owned(),
    };
    let badge = if tab.btw.pending.is_some() {
        Some(if tab.btw.streaming.is_empty() {
            format!(" {spinner} 思考中… ")
        } else {
            format!(" {spinner} 输出中… ")
        })
    } else if tab.busy {
        Some(" 主回合运行中 ".to_owned())
    } else {
        None
    };
    let footer_text = if tab.btw.pending.is_some() {
        " Ctrl+C 取消 · PgUp/PgDn 滚动 · Ctrl+X b 收起 · Esc 关闭 "
    } else {
        " Enter 发送 · Ctrl+R 重试 · Ctrl+T 派生 · Ctrl+Y 复制 · Ctrl+N 新话题 · Ctrl+X b 收起 · Esc 关闭 "
    };
    let footer_clipped =
        truncate_job_label(footer_text, usize::from(width).saturating_sub(4).max(12));

    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::accent())
        .title(Line::from(Span::styled(
            title,
            theme::accent().add_modifier(Modifier::BOLD),
        )))
        .title_bottom(Line::from(Span::styled(footer_clipped, theme::muted())));
    if let Some(badge) = badge {
        block = block.title_top(Line::from(Span::styled(badge, theme::muted())).right_aligned());
    }
    let inner = block.inner(box_area);
    block.render(box_area, buffer);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let max_input = (inner.height / 2)
        .max(3)
        .min(inner.height.saturating_sub(1).max(1));
    let editor_height = tab
        .popups
        .last()
        .and_then(|popup| match popup {
            Popup::Btw(view) => Some(view.editor.height(inner.width, inner.height)),
            _ => None,
        })
        .unwrap_or(3)
        .min(max_input);
    let has_sep = inner.height > editor_height + 1;
    let chat_height = inner
        .height
        .saturating_sub(editor_height + u16::from(has_sep));

    let tab_mut: &mut Tab = app;
    let (btw, popups) = (&tab_mut.btw, &mut tab_mut.popups);
    let Some(Popup::Btw(view)) = popups.last_mut() else {
        return;
    };
    if chat_height > 0 {
        let mut tail_lines: Vec<Line<'static>> = Vec::new();
        if btw.turns.is_empty() {
            tail_lines.push(Line::styled(
                "继承当前上下文（含运行中回合，仅供参考）· 不调用工具 · 不写入主历史",
                theme::muted(),
            ));
        }
        if btw.turns.is_empty()
            && btw.pending.is_none()
            && btw.error.is_none()
            && btw.failed.is_none()
        {
            tail_lines.push(Line::styled(
                "Esc 或 Ctrl+X b 收起后保留草稿与阅读位置；主回合仍在后台运行。Ctrl+R 或 /retry 可重试。",
                theme::muted(),
            ));
        } else {
            if btw.turns.is_empty() {
                tail_lines.push(Line::raw(""));
            }
            if let Some(pending) = &btw.pending {
                if !btw.turns.is_empty() {
                    tail_lines.push(Line::raw(""));
                }
                BtwCache::push_question(&mut tail_lines, pending);
                if btw.streaming.is_empty() {
                    tail_lines.push(Line::styled(format!("  {spinner} 思考中…"), theme::muted()));
                } else {
                    tail_lines.push(Line::raw(""));
                    let mut streamed = cell::answer(&btw.streaming, inner.width, None, true, "");
                    if let Some(last) = streamed.last_mut() {
                        last.spans
                            .push(Span::styled(format!(" {spinner}"), theme::accent()));
                    } else {
                        streamed.push(Line::styled(format!("  {spinner}"), theme::accent()));
                    }
                    tail_lines.extend(streamed);
                }
            } else if let Some(error) = &btw.error {
                if !btw.turns.is_empty() {
                    tail_lines.push(Line::raw(""));
                }
                let line = if let Some(failed) = &btw.failed {
                    let first = visible(failed.lines().next().unwrap_or_default().trim());
                    let summary = truncate_job_label(
                        &first,
                        usize::from(inner.width).saturating_sub(24).max(12),
                    );
                    format!(
                        "  错误：{}（失败问题：{summary} · Ctrl+R 重试）",
                        visible(error)
                    )
                } else {
                    format!("  错误：{}", visible(error))
                };
                tail_lines.push(Line::styled(line, theme::fg(theme::palette().error)));
            } else if let Some(failed) = &btw.failed {
                if !btw.turns.is_empty() {
                    tail_lines.push(Line::raw(""));
                }
                let first = visible(failed.lines().next().unwrap_or_default().trim());
                let summary =
                    truncate_job_label(&first, usize::from(inner.width).saturating_sub(20).max(12));
                tail_lines.push(Line::styled(
                    format!("  已取消：{summary} · Ctrl+R 重试"),
                    theme::fg(theme::palette().warn),
                ));
            }
        }
        view.render_cache.prepare(&btw.turns, inner.width);
        let tail_heights = line_heights(&tail_lines, inner.width);
        let tail_total: usize = tail_heights.iter().map(|&h| usize::from(h)).sum();
        let total = view.render_cache.total + tail_total;
        let page = usize::from(chat_height);
        view.total.set(total);
        view.page.set(page);
        let max_scroll = total.saturating_sub(page);
        let top = if view.stick_bottom {
            view.scroll = max_scroll;
            max_scroll
        } else {
            view.scroll.min(max_scroll)
        };
        let chat_area = Rect::new(inner.x, inner.y, inner.width, chat_height);
        draw_line_parts(
            &[
                (&view.render_cache.lines, &view.render_cache.heights),
                (&tail_lines, &tail_heights),
            ],
            top,
            chat_area,
            None,
            buffer,
        );
    } else {
        view.total.set(0);
        view.page.set(0);
    }
    if has_sep {
        let sep_y = inner.y + chat_height;
        let sep = "─".repeat(usize::from(inner.width));
        Line::styled(sep, theme::muted()).render(Rect::new(inner.x, sep_y, inner.width, 1), buffer);
    }
    let editor_y = inner.y + chat_height + u16::from(has_sep);
    let editor_area = Rect::new(inner.x, editor_y, inner.width, editor_height);
    view.editor
        .render(editor_area, buffer, "输入旁路问题或继续追问…");
}

fn draw_sessions(app: &App, p: &Picker, area: Rect, buffer: &mut Buffer) {
    let wide = app.cfg.fullscreen && area.width >= 110 && area.height >= 18;
    let width = area.width.saturating_sub(4);
    let left = if wide {
        ((width - 3) * 2 / 5).clamp(36, 52)
    } else {
        width
    };
    let body = Rect::new(area.x + 2, area.y + 2, width, area.height.saturating_sub(3));
    let mut lines = picker_body(p, usize::from(body.height), left, None);
    lines
        .remove(0)
        .render(Rect::new(body.x, area.y + 1, width, 1), buffer);
    let row = p.current();
    header(
        buffer,
        area,
        &format!(
            "{} · {} · 输入目标 {}",
            p.title,
            picker_status(p),
            app.name
                .as_deref()
                .or(app.session.as_deref())
                .unwrap_or("新会话")
        ),
    );
    footer(
        buffer,
        area,
        if p.preview.focused {
            "↑↓ 滚动 · Tab/Esc 返回列表 · Enter 进入"
        } else {
            "↑↓ 选择 · PgUp/PgDn 翻页 · Tab 预览 · Ctrl+A 切换归档 · Esc 返回 · Enter 进入"
        },
    );
    let Some(row) = row else {
        Line::styled("无匹配会话", theme::muted()).render(body, buffer);
        return;
    };
    if wide || !p.preview.focused {
        Paragraph::new(lines).render(
            Rect {
                width: left,
                ..body
            },
            buffer,
        );
    }
    if !wide && !p.preview.focused {
        return;
    }
    let offset = if wide { left + 3 } else { 0 };
    let pane = Rect::new(body.x + offset, body.y, width - offset, body.height);
    let mut detail = vec![
        Line::styled(
            format!(
                "只读预览 · {}",
                elide_middle(&row.id, usize::from(pane.width).saturating_sub(11))
            ),
            theme::accent(),
        ),
        row.line.clone(),
    ];
    if let Some(group) = &row.group {
        detail.push(Line::styled(popup::workspace_label(group), theme::muted()));
    }
    let history = p
        .preview
        .history
        .as_ref()
        .filter(|_| p.preview.target.as_ref() == Some(&row.id));
    let tab = app
        .showing(&row.id)
        .filter(|t| t.state_loaded || !t.cells.is_empty())
        .or_else(|| history.and_then(|r| r.as_ref().ok()).map(Box::as_ref));
    if let Some(tab) = tab {
        let question = tab.cells.iter().rev().find_map(|c| match c {
            Cell::User { text, .. } => Some(text.as_str()),
            _ => None,
        });
        let answer = tab.cells.iter().rev().find_map(|c| match c {
            Cell::Assistant { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        });
        if question.is_none() && answer.is_none() && tab.running.is_empty() {
            detail.push(Line::raw("暂无记录"));
        }
        for (label, text) in [
            ("最近提问", question),
            ("最近回复", answer),
            ("当前活动", tab.running.last().map(|r| r.code.as_str())),
        ] {
            if let Some(text) = text {
                detail.push(Line::raw(""));
                detail.push(Line::styled(label, theme::bold()));
                detail.extend(wrap(text, pane.width).into_iter().map(Line::raw));
            }
        }
    } else {
        detail.push(Line::styled(
            if matches!(history, Some(Err(_))) {
                "读取失败"
            } else {
                "尚未加载…"
            },
            theme::muted(),
        ));
    }
    let max = detail.len().saturating_sub(usize::from(pane.height));
    p.preview.max.set(max);
    let top = p.preview.scroll.get().min(max);
    Paragraph::new(detail.into_iter().skip(top).collect::<Vec<_>>()).render(pane, buffer);
}

pub(super) fn draw_picker(
    picker: &Picker,
    area: Rect,
    buffer: &mut Buffer,
    custom_hint: Option<&str>,
) {
    let m = margin(area.width);
    let body = Rect::new(
        area.x + m,
        area.y + 1,
        area.width.saturating_sub(2 * m).max(1),
        area.height.saturating_sub(2),
    );
    let lines = picker_body(
        picker,
        usize::from(body.height).saturating_sub(usize::from(!matches!(
            picker.kind,
            PickerKind::Schedules | PickerKind::ScheduleSend
        ))),
        body.width,
        None,
    );
    Paragraph::new(lines).render(body, buffer);
    header(
        buffer,
        area,
        &format!("{} · {}", picker.title, picker_status(picker)),
    );
    footer(
        buffer,
        area,
        custom_hint.unwrap_or_else(|| picker_hint(picker)),
    );
}

fn todo_icon(status: &str) -> &'static str {
    match status {
        "done" => "☑ ",
        "in_progress" => "◐ ",
        _ => "☐ ",
    }
}

fn todo_color(status: &str) -> ratatui::style::Style {
    match status {
        "done" => theme::fg(theme::palette().ok),
        "in_progress" => theme::fg(theme::palette().warn),
        _ => theme::muted(),
    }
}

pub(super) const TODO_POPUP_HEAD: &str = "\0todo";

fn append_todo_items(
    tab: &Tab,
    width: u16,
    collapsible: bool,
    lines: &mut Vec<Line<'static>>,
) -> Vec<(usize, String)> {
    let item_line = |item: &TodoItem, indent: &'static str| {
        cut(
            Line::from(vec![
                Span::raw(indent),
                Span::styled(todo_icon(&item.status), todo_color(&item.status)),
                Span::styled(format!("{} ", item.id), theme::muted()),
                Span::raw(item.text_with_notes()),
            ]),
            width,
        )
    };
    let mut heads = Vec::new();
    if tab.todo.iter().all(|item| item.phase.is_none()) {
        lines.extend(tab.todo.iter().map(|item| item_line(item, "")));
        return heads;
    }
    let phases = todo::phases(&tab.todo);
    let current = todo::current_phase(&phases);
    for (at, phase) in phases.iter().enumerate() {
        let open = !collapsible || tab.todo_expanded(phase.name);
        let style = if current == Some(at) {
            theme::bold()
        } else {
            Style::default()
        };
        heads.push((lines.len(), phase.name.to_owned()));
        lines.push(cut(
            Line::styled(
                format!(
                    "{} {} {}/{}",
                    if open { "▾" } else { "▸" },
                    phase_label(phase),
                    phase.done(),
                    phase.items.len()
                ),
                style,
            ),
            width,
        ));
        if open {
            lines.extend(phase.items.iter().map(|item| item_line(item, "  ")));
        }
    }
    heads
}

fn jobs_help(view: &popup::JobsView) -> &'static str {
    if view.selected < view.jobs.len() {
        "↑↓ 选择 · Enter 详情 · Esc/q 关闭"
    } else {
        "↑↓ 选择 · Esc/q 关闭"
    }
}

fn persistent_status(job: &JobInfo) -> (&'static str, ratatui::style::Color) {
    let colors = theme::palette();
    match job.state.as_str() {
        "starting" => ("◌ 启动中", colors.warn),
        "running" => ("● 运行中", colors.warn),
        "succeeded" => ("✓ 完成", colors.ok),
        "stopped" => ("■ 已停止", colors.warn),
        "interrupted" => ("! 已中断", colors.error),
        _ => ("× 失败", colors.error),
    }
}

fn job_elapsed(job: &JobInfo) -> String {
    let start = job.started_at.unwrap_or(job.created_at);
    let end = job.ended_at.unwrap_or_else(crate::schedule::now_millis);
    countdown(Duration::from_millis(
        end.saturating_sub(start).max(0) as u64
    ))
}

fn draw_job(view: &mut popup::JobsView, area: Rect, mut page: Rect, buffer: &mut Buffer) {
    let job = &view.jobs[view.selected];
    let log = view.log.as_mut().unwrap();
    let (status, _) = persistent_status(job);
    let mut title = format!("{status} · {}", job_elapsed(job));
    if let Some(code) = job.exit_code {
        title.push_str(&format!(" · exit {code}"));
    }
    if let Some(pid) = job.pid {
        title.push_str(&format!(" · PID {pid}"));
    }
    if let Some(name) = &job.name {
        title.push_str(&format!(" · {}", visible(name)));
    }
    header(buffer, area, &title);
    let meta = [
        format!("任务 {}", visible(&job.id)),
        format!("会话 {}", visible(&job.session_id)),
        format!("命令 {}", visible(&job.command)),
        format!("目录 {}", visible(&job.cwd)),
    ];
    for text in meta {
        if page.height <= 1 {
            break;
        }
        cut(Line::styled(text, theme::muted()), page.width)
            .render(Rect::new(page.x, page.y, page.width, 1), buffer);
        page.y += 1;
        page.height -= 1;
    }
    log.page = usize::from(page.height).max(1);
    let lines: Vec<_> = log
        .text
        .lines()
        .map(|line| Line::raw(visible(line)))
        .collect();
    // Even a short log can be paused before the next burst of output.
    let at_top = log.pager.scroll == 0;
    draw_pager(&mut log.pager, &lines, page, None, None, buffer);
    if at_top {
        log.pager.scroll = 0;
    }
    let hint = if let Some(error) = &view.error {
        visible(error)
    } else {
        let follow = if log.pager.scroll != usize::MAX {
            "暂停 · End 跟随"
        } else if job.running {
            "跟随中"
        } else {
            "日志末尾"
        };
        let stop = if job.running { " · s 停止" } else { "" };
        format!("{follow}{stop} · Esc 返回 · ↑↓/PgUp/PgDn 滚动")
    };
    footer(buffer, area, &hint);
}

fn job_status_label(status: JobStatus) -> (String, ratatui::style::Color) {
    match status {
        JobStatus::Running => ("运行中".to_owned(), theme::palette().warn),
        JobStatus::Exited(Some(code)) => (
            format!("已退出 ({code})"),
            if code == 0 {
                theme::palette().ok
            } else {
                theme::palette().error
            },
        ),
        JobStatus::Exited(None) => ("已退出 (未知)".to_owned(), theme::palette().error),
        JobStatus::Failed => ("已退出 (失败)".to_owned(), theme::palette().error),
        JobStatus::Cancelled => ("已取消".to_owned(), theme::palette().warn),
        JobStatus::Done => ("已退出".to_owned(), theme::palette().ok),
    }
}

fn session_state_label(app: &App) -> (String, ratatui::style::Color) {
    if app.busy && matches!(app.link, Link::Ready) {
        if app
            .turn_id
            .as_deref()
            .is_some_and(|id| id.starts_with("compact-"))
        {
            return ("整理上下文".to_owned(), theme::palette().warn);
        }
        let action = match app.running.last() {
            Some(running) => format!("执行 {}", cell::language_name(running.language)),
            None if app.turn_id.is_none() => "提交中".to_owned(),
            None if app.streaming() => "生成".to_owned(),
            None if app.tool_calling() => "生成工具调用".to_owned(),
            None if !app.thinking().is_empty() => "思考".to_owned(),
            None => "等待模型".to_owned(),
        };
        return (action, theme::palette().warn);
    }
    if app.waiting().is_some() {
        return ("等待决定".to_owned(), theme::palette().warn);
    }
    match (&app.link, app.end) {
        (Link::Connecting, _) => ("连接中".to_owned(), theme::palette().warn),
        (Link::Offline(_), _) => ("离线".to_owned(), theme::palette().error),
        _ if app.blocked.is_some() => (
            format!("阻塞 · {}", app.blocked.as_ref().unwrap().reason),
            theme::palette().error,
        ),
        (_, Some(End::Cancelled)) => ("已取消".to_owned(), theme::palette().warn),
        (_, Some(End::Failed)) => ("失败".to_owned(), theme::palette().error),
        _ => ("空闲".to_owned(), theme::palette().ok),
    }
}

/// The OpenCode-style right sidebar: Overview, session & context, workspace &
/// changed files, Todo, and background jobs. Shown when the terminal is wide
/// enough (`>= SIDEBAR_MIN`) and hidden automatically when narrow.
fn sidebar_panel(app: &App, area: Rect, buffer: &mut Buffer) -> Vec<(Rect, String)> {
    let wide = area.width >= 38;
    let details = wide && area.height >= 30;
    let mut head = vec![Span::styled("Overview", theme::bold())];
    if let Some(host) = &app.cfg.remote {
        head.push(Span::styled(format!(" · {host}"), theme::accent()));
    } else {
        head.push(Span::styled(
            format!(
                " · {}",
                popup::workspace_label(&app.active_workspace().to_string_lossy())
            ),
            theme::muted(),
        ));
    }
    let mut lines = vec![
        cut(Line::from(head), area.width),
        Line::styled("─".repeat(usize::from(area.width)), theme::muted()),
    ];

    // Session & Context
    let (state_text, state_color) = session_state_label(app);
    let session_title = app
        .name
        .as_deref()
        .filter(|n| !n.is_empty())
        .or(app.title.as_deref())
        .unwrap_or("新会话");
    let mut session_line = vec![
        Span::styled("● ", theme::fg(state_color)),
        Span::styled(state_text, theme::fg(state_color)),
    ];
    if let Some(id) = &app.session {
        session_line.push(Span::styled(
            format!(" · {}", &id[..id.len().min(8)]),
            theme::muted(),
        ));
    }
    lines.push(cut(Line::from(session_line), area.width));
    lines.push(cut(
        Line::styled(visible(session_title), theme::bold()),
        area.width,
    ));

    let model = match (&app.model, &app.effort) {
        (Some(m), Some(e)) => format!("{m} · {e}"),
        (Some(m), None) => m.clone(),
        _ => "未选择模型".to_owned(),
    };
    let (provider, model) = model
        .rsplit_once('/')
        .map_or((None, model.as_str()), |(provider, model)| {
            (Some(provider), model)
        });
    lines.push(Line::raw(elide_middle(model, usize::from(area.width))));
    if wide
        && area.height >= 24
        && let Some(provider) = provider
    {
        lines.push(cut(
            Line::styled(provider.to_owned(), theme::muted()),
            area.width,
        ));
    }

    let mut meta = vec![Span::styled(
        popup::permissions_label(&app.effective_permissions()),
        theme::muted(),
    )];
    if app.mode == praxis_protocol::values::Mode::Plan {
        meta.push(Span::styled(" · plan", theme::fg(theme::palette().warn)));
    }
    if let Some((used, max)) = app.auto {
        let max_label = max.map_or_else(|| "∞".to_owned(), |n| n.to_string());
        meta.push(Span::styled(
            format!(" · auto {used}/{max_label}"),
            theme::fg(theme::palette().violet),
        ));
    }
    lines.push(cut(Line::from(meta), area.width));

    let window = app.context_window.unwrap_or(app.cfg.context_window) as u64;
    if window > 0 {
        let used = app.context_tokens.min(window);
        let pct = used.saturating_mul(100) / window.max(1);
        let color = match pct {
            0..60 => theme::palette().ok,
            60..85 => theme::palette().warn,
            _ => theme::palette().error,
        };
        lines.push(Line::styled(format!("上下文 {pct}%"), theme::fg(color)));
        if area.height >= 24 {
            let eighths = used.saturating_mul(u64::from(area.width) * 8) / window;
            let full = (eighths / 8) as usize;
            let remainder = (eighths % 8) as usize;
            let mut bar = "█".repeat(full);
            if remainder > 0 {
                bar.push([' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'][remainder]);
            }
            bar.push_str(&"░".repeat(usize::from(area.width) - full - usize::from(remainder > 0)));
            lines.push(Line::styled(bar, theme::fg(color)));
        }
        let label = match app.context_threshold {
            Some(at) => format!(
                "{} / {} · 阈值 {}",
                compact(app.context_tokens),
                compact(window),
                compact(at)
            ),
            None => format!("{} / {}", compact(app.context_tokens), compact(window)),
        };
        lines.push(Line::styled(label, theme::muted()));
    }

    let mut usage_spans = vec![Span::styled(
        format!(
            "↑{} ↓{}",
            compact(app.usage.input),
            compact(app.usage.output)
        ),
        theme::muted(),
    )];
    if let Some(cached) = app.usage.cached
        && app.usage.cached_input > 0
    {
        usage_spans.push(Span::styled(
            format!(
                " ⚡{} {}",
                compact(cached),
                rpc_format::hit_rate(cached, app.usage.cached_input)
            ),
            theme::muted(),
        ));
    }
    if let Some(spent) = app.spent {
        usage_spans.push(Span::styled(
            format!(" · {}", rpc_format::format_cost(spent)),
            theme::muted(),
        ));
    }
    lines.push(cut(Line::from(usage_spans), area.width));

    // Workspace & Changed Files
    let files = &app.changed_files;
    let git = app.active_git();
    let (added, removed) = git.changes.unwrap_or_default();
    if git.branch.is_some() || git.commit.is_some() || added + removed > 0 || !files.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::styled("工作区", theme::bold()));
        let hash = git.commit.as_deref().unwrap_or_default();
        let branch = git
            .branch
            .as_ref()
            .map(|b| format!("⎇ {b}"))
            .unwrap_or_default();
        let space = usize::from(area.width).saturating_sub(hash.len());
        let branch = take_columns(&branch, space.saturating_sub(1));
        if !branch.is_empty() || !hash.is_empty() {
            let gap = space.saturating_sub(branch.width());
            lines.push(Line::from(vec![
                Span::styled(branch, theme::fg(theme::palette().violet)),
                Span::styled(format!("{}{hash}", " ".repeat(gap)), theme::muted()),
            ]));
        }
        if wide
            && area.height >= 24
            && let Some(subject) = &git.subject
        {
            lines.push(cut(
                Line::styled(visible(subject), theme::muted()),
                area.width,
            ));
        }
        if added + removed > 0 || !files.is_empty() {
            let mut stats = Vec::new();
            if !files.is_empty() {
                stats.push(Span::styled(
                    format!("会话 {} 文件 · ", files.len()),
                    theme::muted(),
                ));
            }
            stats.push(Span::styled(
                format!("+{added} "),
                theme::fg(theme::palette().ok),
            ));
            stats.push(Span::styled(
                format!("-{removed}"),
                theme::fg(theme::palette().error),
            ));
            lines.push(cut(Line::from(stats), area.width));
        }
        for file in files.iter().take(if details { SIDEBAR_FILES } else { 0 }) {
            let mut spans = if file.binary {
                vec![Span::styled("bin ", theme::muted())]
            } else {
                vec![
                    Span::styled(format!("+{} ", file.added), theme::fg(theme::palette().ok)),
                    Span::styled(
                        format!("-{} ", file.removed),
                        theme::fg(theme::palette().error),
                    ),
                ]
            };
            spans.push(Span::raw(visible(&file.path)));
            lines.push(cut(Line::from(spans), area.width));
        }
        if details && files.len() > SIDEBAR_FILES {
            lines.push(Line::styled(
                format!("… 另有 {} 个文件", files.len() - SIDEBAR_FILES),
                theme::muted(),
            ));
        }
    }

    // Todo
    let mut head_rows = Vec::new();
    if !app.todo.is_empty() {
        let done = app.todo.iter().filter(|item| item.status == "done").count();
        lines.push(Line::raw(""));
        let todo_head_row = lines.len();
        lines.push(Line::from(vec![
            Span::styled("Todo", theme::bold()),
            Span::styled(format!(" · {done}/{}", app.todo.len()), theme::muted()),
        ]));
        if details {
            head_rows = append_todo_items(app, area.width, true, &mut lines);
        } else if let Some(item) = app
            .todo
            .iter()
            .find(|item| item.status == "in_progress")
            .or_else(|| app.todo.iter().find(|item| item.status != "done"))
        {
            lines.push(cut(
                Line::raw(format!(
                    "{} {}",
                    todo_icon(&item.status),
                    item.text_with_notes()
                )),
                area.width,
            ));
        }
        head_rows.push((todo_head_row, TODO_POPUP_HEAD.to_owned()));
    }

    lines.push(Line::raw(""));
    lines.push(Line::styled("Resources", theme::bold()));
    let resources = match app.active_mcp_count() {
        Some((enabled, total)) => {
            format!(
                "MCP {enabled}/{total} · Skills {}",
                app.active_skills().len()
            )
        }
        None => format!("Skills {}", app.active_skills().len()),
    };
    lines.push(cut(Line::styled(resources, theme::muted()), area.width));
    // Child sessions share the board summary and are controlled from Ctrl+G.
    let agents: Vec<_> = app
        .agents
        .iter()
        .filter(|s| s.parent.is_some() && s.parent == app.session)
        .collect();
    if !agents.is_empty() {
        lines.push(Line::styled(
            format!("Agents · {} · Ctrl+G 看板", agents.len()),
            theme::bold(),
        ));
        for agent in agents.iter().take(SIDEBAR_JOBS) {
            let (state, color) = row_state(app, agent);
            lines.push(cut(
                Line::styled(
                    format!(
                        "{} · {}未读 · {}",
                        session_label(agent.name.as_deref(), &agent.title),
                        agent.unread,
                        state
                    ),
                    theme::fg(color),
                ),
                area.width,
            ));
        }
    }
    let job_head = |lines: &mut Vec<Line<'static>>, total: usize, active: usize| {
        lines.push(Line::raw(""));
        let mut head = vec![
            Span::styled("后台任务", theme::bold()),
            Span::styled(format!(" · {total}"), theme::muted()),
        ];
        if active > 0 {
            head.push(Span::styled(
                format!(" · {active} 运行中"),
                theme::fg(theme::palette().warn),
            ));
        }
        lines.push(cut(Line::from(head), area.width));
    };
    let job_line = |status: JobStatus, kind: &str, label: &str, elapsed: Option<Duration>| {
        let (icon, color) = match status {
            JobStatus::Running => ("● ", theme::palette().warn),
            JobStatus::Done | JobStatus::Exited(Some(0)) => ("✓ ", theme::palette().ok),
            JobStatus::Cancelled => ("○ ", theme::palette().warn),
            _ => ("✗ ", theme::palette().error),
        };
        let mut spans = vec![
            Span::styled(icon, theme::fg(color)),
            Span::styled(format!("[{kind}] "), theme::muted()),
            Span::raw(truncate_job_label(
                &visible(&label.replace(['\n', '\r'], " ")),
                18,
            )),
        ];
        if let Some(elapsed) = elapsed {
            spans.push(Span::styled(
                format!(" · {}", countdown(elapsed)),
                theme::muted(),
            ));
        }
        cut(Line::from(spans), area.width)
    };
    if !agents.is_empty() || !app.has_child_sessions() {
        if !app.jobs.is_empty() {
            let mut order: Vec<usize> = (0..app.jobs.len()).collect();
            order.sort_by_key(|&i| app.jobs[i].exited);
            let active = app.jobs.iter().filter(|j| !j.exited).count();
            let now = crate::schedule::now_millis();
            job_head(&mut lines, app.jobs.len(), active);
            for &i in order.iter().take(SIDEBAR_JOBS) {
                let job = &app.jobs[i];
                let status = if !job.exited {
                    JobStatus::Running
                } else {
                    JobStatus::Exited((!job.unknown).then_some(job.exit_code).flatten())
                };
                let elapsed = Some(Duration::from_millis(
                    job.ended_at
                        .unwrap_or(now)
                        .saturating_sub(job.started_at)
                        .max(0) as u64,
                ));
                lines.push(job_line(status, "进程", &job.command, elapsed));
            }
            if app.jobs.len() > SIDEBAR_JOBS {
                lines.push(Line::styled(
                    format!("… 另有 {} 个", app.jobs.len() - SIDEBAR_JOBS),
                    theme::muted(),
                ));
            }
        }
    } else {
        let mut jobs = app.job_rows();
        if !jobs.is_empty() {
            jobs.sort_by_key(|row| row.status != JobStatus::Running);
            let active = jobs
                .iter()
                .filter(|row| row.status == JobStatus::Running)
                .count();
            job_head(&mut lines, jobs.len(), active);
            for job in jobs.iter().take(SIDEBAR_JOBS) {
                lines.push(job_line(job.status, job.kind, &job.label, job.elapsed));
            }
            if jobs.len() > SIDEBAR_JOBS {
                lines.push(Line::styled(
                    format!("… 另有 {} 个", jobs.len() - SIDEBAR_JOBS),
                    theme::muted(),
                ));
            }
        }
    }

    if lines.len() + 2 <= usize::from(area.height) {
        lines.push(Line::raw(""));
        lines.push(Line::styled("/status 全屏概览", theme::muted()));
    }

    let visible_rows: Vec<Line<'static>> =
        lines.into_iter().take(usize::from(area.height)).collect();
    Paragraph::new(visible_rows).render(area, buffer);

    head_rows
        .into_iter()
        .filter_map(|(row, name)| {
            let y = area.y.checked_add(u16::try_from(row).ok()?)?;
            (y < area.bottom()).then_some((Rect::new(area.x, y, area.width, 1), name))
        })
        .collect()
}

pub(super) fn capability_lines(items: &serde_json::Value) -> Vec<Line<'static>> {
    items
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            let state = if item["available"] == true {
                "可用"
            } else {
                item["reason"].as_str().unwrap_or("不可用")
            };
            let backend = item["backend"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|b| format!(" [{b}]"))
                .unwrap_or_default();
            Line::raw(format!(
                "  {} · {state}{backend} · {}",
                item["name"].as_str().unwrap_or_default(),
                item["help"].as_str().unwrap_or_default()
            ))
        })
        .collect()
}

/// Full-screen Overview opened by `/status`: current session, context & usage,
/// changed files, todo, jobs, MCP servers, daemon resources and usage windows.
pub(super) fn status_overview_lines(
    app: &App,
    tab: &Tab,
    data: &StatusOverview,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let section = |lines: &mut Vec<Line<'static>>, title: &str| {
        if !lines.is_empty() {
            lines.push(Line::raw(""));
        }
        lines.push(Line::styled(
            title.to_owned(),
            theme::accent().add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::styled("─".repeat(48), theme::muted()));
    };
    let kv = |label: &str, value: String| {
        Line::from(vec![
            Span::styled(
                format!(
                    "  {label}{}",
                    " ".repeat(12usize.saturating_sub(label.width()))
                ),
                theme::muted(),
            ),
            Span::raw(value),
        ])
    };

    // 1. Current session
    section(&mut lines, "当前会话 · current session");
    let conn = match &app.cfg.remote {
        Some(host) => format!("远端 · {host}"),
        None => "本地".to_owned(),
    };
    lines.push(kv("连接", conn));
    lines.push(kv("工作区", app.active_workspace().display().to_string()));
    let git = app.active_git();
    if git.branch.is_some() || git.changes.is_some() {
        let mut spans = vec![Span::styled(format!("  {:<12}", "Git"), theme::muted())];
        if let Some(branch) = &git.branch {
            spans.push(Span::styled(
                format!("⎇ {branch}"),
                theme::fg(theme::palette().violet),
            ));
        }
        if let Some((added, removed)) = git.changes {
            if git.branch.is_some() {
                spans.push(Span::styled(" · ", theme::muted()));
            }
            spans.push(Span::styled(
                format!("+{added}"),
                theme::fg(theme::palette().ok),
            ));
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                format!("-{removed}"),
                theme::fg(theme::palette().error),
            ));
        }
        lines.push(Line::from(spans));
        if let Some(hash) = &git.commit {
            let subject = git.subject.as_deref().unwrap_or_default();
            lines.push(kv("HEAD", format!("{hash} {}", visible(subject))));
        }
    }
    if let Some(show) = &data.show {
        let id = show["session_id"].as_str().unwrap_or_default();
        let name = show["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(tab.title.as_deref());
        let id_str = match name {
            Some(n) => format!("{id} ({n})"),
            None => id.to_owned(),
        };
        lines.push(kv("会话", id_str));
        let effective = tab.effective_permissions();
        lines.push(kv(
            "模型",
            format!(
                "{} · effort {} · mode {} · {}",
                show["model"].as_str().unwrap_or("not configured"),
                show["effort"].as_str().unwrap_or("default"),
                show["mode"].as_str().unwrap_or("build"),
                popup::permissions_label(&effective),
            ),
        ));
        if effective.sandbox != crate::config::SandboxMode::Off
            && let Some(roots) = &effective.writable_roots
            && !roots.is_empty()
        {
            lines.push(kv(
                "可写目录",
                roots
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }
        let last_turn = match show["last_turn"].as_object() {
            Some(turn) => format!(
                "{} ({})",
                turn["turn_id"].as_str().unwrap_or_default(),
                turn["state"].as_str().unwrap_or_default()
            ),
            None => "none".to_owned(),
        };
        lines.push(kv(
            "进度",
            format!(
                "seq {} · pending {} · last turn {last_turn}",
                show["last_seq"], show["pending"]
            ),
        ));
        let goal = match show["goal"].as_object() {
            Some(goal) => format!(
                "{}{}",
                goal["text"].as_str().unwrap_or_default(),
                if goal["done"].as_bool().unwrap_or(false) {
                    " (done)"
                } else {
                    ""
                }
            ),
            None => "none".to_owned(),
        };
        let auto = &show["auto"];
        if !auto.is_null() {
            let budget = &auto["budget"];
            let mut usage = format!(
                "{} 回合 · ${:.4}",
                auto["turns_used"],
                auto["spent_usd"].as_f64().unwrap_or_default()
            );
            if let Some(start) = auto["started_at"].as_i64() {
                usage.push_str(&format!(
                    " · {}s",
                    (crate::schedule::now_millis() - start) / 1000
                ));
            }
            let mut limits = Vec::new();
            if let Some(n) = budget["turns"].as_u64() {
                limits.push(format!("{n} 回合"));
            }
            if let Some(ms) = budget["time_ms"].as_u64() {
                limits.push(format!("{}s", ms / 1000));
            }
            if let Some(cost) = budget["cost_usd"].as_f64() {
                limits.push(format!("${cost}"));
            }
            lines.push(kv("已用", usage));
            lines.push(kv(
                "预算",
                if limits.is_empty() {
                    "无限制".to_owned()
                } else {
                    limits.join(" · ")
                },
            ));
        }
        lines.push(kv(
            "自主模式",
            format!(
                "goal {goal} · auto {}",
                if show["auto"].is_null() { "off" } else { "on" }
            ),
        ));
    } else {
        lines.push(kv("会话", "（尚未创建会话）".to_owned()));
        let effective = tab.effective_permissions();
        lines.push(kv(
            "模型",
            format!(
                "{} · {}",
                tab.model.as_deref().unwrap_or("未选择模型"),
                popup::permissions_label(&effective)
            ),
        ));
        if effective.sandbox != crate::config::SandboxMode::Off
            && let Some(roots) = &effective.writable_roots
            && !roots.is_empty()
        {
            lines.push(kv(
                "可写目录",
                roots
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }
    }

    // 2. Context & Usage
    if data.context.is_some() || data.usage.is_some() {
        section(&mut lines, "上下文与用量");
        if let Some(ctx) = &data.context {
            let est = compact(ctx["estimated_tokens"].as_u64().unwrap_or_default());
            let window = compact(ctx["context_window"].as_u64().unwrap_or_default());
            let max_out = compact(
                ctx["max_output_tokens"]
                    .as_u64()
                    .or_else(|| ctx["reserve_output_tokens"].as_u64())
                    .unwrap_or_default(),
            );
            let compacted = ctx["compacted_through_seq"]
                .as_i64()
                .map_or_else(|| "none".to_owned(), |s| s.to_string());
            let folded = ctx["folded_through_seq"].as_i64().unwrap_or_default();
            let mut summary = format!("~{est} / {window} window tokens");
            if let Some(measured) = ctx["measured_input_tokens"].as_u64() {
                summary.push_str(&format!(" (measured {})", compact(measured)));
            }
            if let Some(at) = ctx["auto_compact_at"].as_u64() {
                summary.push_str(&format!(" · compact at {}", compact(at)));
            }
            if let Some(cur_out) = ctx["current_output_budget"].as_u64() {
                summary.push_str(&format!(" · output {}/{max_out}", compact(cur_out)));
            } else {
                summary.push_str(&format!(" · reserve {max_out}"));
            }
            summary.push_str(&format!(" · compacted {compacted} · folded {folded}"));
            if let Some(reason) = ctx["last_compaction_reason"].as_str() {
                summary.push_str(&format!(" · last {reason}"));
            }
            lines.push(kv("上下文", summary));
            for doc in ctx["documents"].as_array().into_iter().flatten() {
                lines.push(Line::styled(
                    format!(
                        "  doc [{} {}] {} · {} lines · ~{} tokens",
                        doc["scope"].as_str().unwrap_or_default(),
                        doc["kind"].as_str().unwrap_or_default(),
                        doc["path"].as_str().unwrap_or_default(),
                        doc["lines"],
                        compact(doc["tokens"].as_u64().unwrap_or_default()),
                    ),
                    theme::muted(),
                ));
            }
            for entry in ctx["pinned"].as_array().into_iter().flatten() {
                let seq = entry["seq"].as_i64().unwrap_or_default();
                let first = entry["text"]
                    .as_str()
                    .unwrap_or_default()
                    .lines()
                    .next()
                    .unwrap_or_default();
                lines.push(Line::styled(
                    format!("  pinned seq {seq}: {first}"),
                    theme::muted(),
                ));
            }
        }
        if let Some(usage) = &data.usage {
            let reqs = usage["requests"].as_array().map_or(0, Vec::len);
            let compactions = usage["compactions"].as_u64().unwrap_or_default();
            let input = usage["input_tokens"].as_u64();
            let cached = usage["cached_input_tokens"].as_u64();
            let output = usage["output_tokens"].as_u64();
            let cache_str = match (input, cached) {
                (Some(i), Some(c)) => format!(
                    "cached {} ({}) · uncached {}",
                    compact(c),
                    rpc_format::hit_rate(c, i),
                    compact(i.saturating_sub(c))
                ),
                _ => "cached unknown".to_owned(),
            };
            let unpriced = usage["unpriced_requests"].as_u64().unwrap_or_default();
            let cost = match usage["cost_usd"].as_f64() {
                None => "unknown".to_owned(),
                Some(c) if unpriced == 0 => rpc_format::format_cost(c),
                Some(c) => format!("{} + {unpriced} unpriced", rpc_format::format_cost(c)),
            };
            lines.push(kv(
                "累计用量（含子代理）",
                format!(
                    "{reqs} requests · {compactions} local compactions · input {} · {cache_str} · output {} · cost {cost}",
                    input.map_or_else(|| "unknown".to_owned(), compact),
                    output.map_or_else(|| "unknown".to_owned(), compact),
                ),
            ));
            lines.push(kv(
                "延迟与工具",
                format!(
                    "first token {} · tools {} calls / {}",
                    usage["first_token_ms"]
                        .as_u64()
                        .map_or_else(|| "unknown".to_owned(), rpc_format::format_latency),
                    usage["tool_calls"].as_u64().unwrap_or_default(),
                    rpc_format::format_latency(usage["tool_ms"].as_u64().unwrap_or_default()),
                ),
            ));
        }
    }

    // 3. Changed Files
    let files = &tab.changed_files;
    if !files.is_empty() {
        section(&mut lines, &format!("文件变更 · {} 个文件", files.len()));
        for file in files {
            let mut spans = vec![Span::raw("  ")];
            if file.binary {
                spans.push(Span::styled("binary  ", theme::muted()));
            } else {
                spans.push(Span::styled(
                    format!("+{:<4} ", file.added),
                    theme::fg(theme::palette().ok),
                ));
                spans.push(Span::styled(
                    format!("-{:<4} ", file.removed),
                    theme::fg(theme::palette().error),
                ));
            }
            if !file.status.is_empty() && file.status != "modified" {
                spans.push(Span::styled(format!("[{}] ", file.status), theme::muted()));
            }
            spans.push(Span::raw(visible(&file.path)));
            lines.push(Line::from(spans));
        }
    }

    // 4. Todo
    if !tab.todo.is_empty() {
        let done = tab.todo.iter().filter(|item| item.status == "done").count();
        section(&mut lines, &format!("Todo · {done}/{}", tab.todo.len()));
        append_todo_items(tab, 200, false, &mut lines);
    }

    // 5. Jobs
    let jobs = app.job_rows_for(tab);
    if !jobs.is_empty() {
        section(&mut lines, &format!("后台任务 · {}", jobs.len()));
        for row in jobs {
            let (status_text, status_color) = job_status_label(row.status);
            let mut spans = vec![
                Span::styled(format!("  [{}] ", row.kind), theme::muted()),
                Span::raw(visible(&row.label.replace(['\n', '\r'], " "))),
                Span::styled(format!("  {status_text}"), theme::fg(status_color)),
            ];
            if let Some(elapsed) = row.elapsed {
                spans.push(Span::styled(
                    format!(" · {}", countdown(elapsed)),
                    theme::muted(),
                ));
            }
            lines.push(Line::from(spans));
        }
    }

    section(&mut lines, "当前能力 · await praxis.capabilities()");
    if let Some(show) = &data.show {
        lines.extend(capability_lines(&show["capabilities"]));
    } else {
        lines.push(Line::styled(
            "  打开会话后查看生效权限和能力",
            theme::muted(),
        ));
    }

    // 6. MCP
    section(&mut lines, "MCP 服务");
    let servers = data
        .mcp
        .as_ref()
        .and_then(|v| v["servers"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    if data.mcp.is_none() {
        lines.push(Line::styled("  MCP 列表暂时不可用", theme::muted()));
    } else if servers.is_empty() {
        lines.push(Line::styled("  （无已配置的 MCP 服务）", theme::muted()));
    } else {
        for server in servers {
            let enabled = server["enabled"].as_bool().unwrap_or(false);
            lines.push(Line::from(vec![
                Span::styled(
                    if enabled { "  ● " } else { "  ○ " },
                    if enabled {
                        theme::fg(theme::palette().ok)
                    } else {
                        theme::muted()
                    },
                ),
                Span::raw(server["name"].as_str().unwrap_or_default().to_owned()),
                Span::styled(
                    format!(
                        " [{}, {}]",
                        server["transport"].as_str().unwrap_or_default(),
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    theme::muted(),
                ),
            ]));
        }
    }

    // 6.5. Bridges
    section(&mut lines, "Bridge 服务");
    if data.daemon.bridges.is_empty() {
        lines.push(Line::styled("  （无已配置的 Bridge）", theme::muted()));
    } else {
        for b in &data.daemon.bridges {
            let (bullet, color, state_text) = match b.state {
                crate::rpc::types::BridgeState::Running => (
                    "  ● ",
                    theme::fg(theme::palette().ok),
                    b.pid
                        .map_or_else(|| "running".into(), |pid| format!("running · pid {pid}")),
                ),
                crate::rpc::types::BridgeState::Exited => (
                    "  ○ ",
                    theme::fg(theme::palette().warn),
                    b.detail
                        .as_deref()
                        .map_or_else(|| "exited".into(), |d| format!("exited ({d})")),
                ),
                crate::rpc::types::BridgeState::Failed => (
                    "  ○ ",
                    theme::fg(theme::palette().error),
                    b.detail
                        .as_deref()
                        .map_or_else(|| "failed".into(), |d| format!("failed ({d})")),
                ),
            };
            lines.push(Line::from(vec![
                Span::styled(bullet, color),
                Span::raw(b.name.clone()),
                Span::styled(
                    format!(
                        " · {state_text} · log {} · {}",
                        rpc_format::format_bytes(b.log_bytes),
                        b.command
                    ),
                    theme::muted(),
                ),
            ]));
        }
    }

    // 7. Daemon
    let status = &data.daemon;
    let process = &status.process;
    let counts = &status.counts;
    section(&mut lines, "Daemon 状态");
    lines.push(Line::raw(format!(
        "  daemon running · pid {} · version {} · build_match {}",
        status.pid, status.version, status.build_match
    )));
    lines.push(Line::styled(
        format!(
            "  started {} · uptime {} · busy {} · last activity {}",
            format_local(status.started_at),
            rpc_format::format_ms(status.uptime_ms),
            rpc_format::format_ms(status.busy_ms),
            status
                .last_activity_at
                .map_or_else(|| "none".into(), format_local),
        ),
        theme::muted(),
    ));
    for (idx, line) in rpc_format::daemon_system_lines(&status.system)
        .into_iter()
        .enumerate()
    {
        if idx == 0 {
            lines.push(Line::raw(format!("  system: {line}")));
        } else {
            lines.push(Line::styled(format!("  {line}"), theme::muted()));
        }
    }
    for (idx, line) in rpc_format::daemon_runtime_lines(&status.runtime)
        .into_iter()
        .enumerate()
    {
        if idx == 0 {
            lines.push(Line::raw(format!("  runtime: {line}")));
        } else {
            lines.push(Line::styled(format!("  {line}"), theme::muted()));
        }
    }
    lines.push(Line::raw(format!(
        "  process: memory {} resident · {} virtual · cpu {:.1}% avg ({})",
        rpc_format::format_bytes(process.resident_bytes),
        rpc_format::format_bytes(process.virtual_bytes),
        process.cpu_percent,
        rpc_format::format_ms(process.cpu_time_ms),
    )));
    lines.push(Line::styled(
        format!(
            "  children {} · {} resident · {} virtual · cpu {}",
            process.children.count,
            rpc_format::format_bytes(process.children.resident_bytes),
            rpc_format::format_bytes(process.children.virtual_bytes),
            rpc_format::format_ms(process.children.cpu_time_ms),
        ),
        theme::muted(),
    ));
    lines.push(Line::raw(format!(
        "  workspaces {} · trusted {} · loaded {} · running {} · auto {} · waiting {} · schedules {} · subscribers {}",
        counts.workspaces,
        counts.trusted_projects,
        counts.sessions_loaded,
        counts.sessions_running,
        counts.sessions_auto,
        counts.sessions_waiting,
        counts.schedules_pending,
        counts.subscribers,
    )));
    for s in &status.sessions {
        lines.push(Line::styled(
            format!(
                "  {}{} · {} · {} subscribers",
                s.session_id,
                s.name
                    .as_ref()
                    .map_or_else(String::new, |name| format!(" ({name})")),
                if s.busy { "running" } else { "idle" },
                s.subscribers,
            ),
            if s.busy {
                theme::fg(theme::palette().warn)
            } else {
                theme::muted()
            },
        ));
    }

    // 7.5. Logs
    let logs = &status.logs;
    section(&mut lines, "日志统计");
    lines.push(Line::raw(format!(
        "  {} · rotation {} (keep {})",
        logs.file, logs.rotation, logs.max_files,
    )));
    lines.push(Line::styled(
        format!(
            "  levels file={} · stderr={} · stdout={}",
            logs.file_level, logs.stderr_level, logs.stdout_level,
        ),
        theme::muted(),
    ));
    let latest_part = logs.latest_file.as_deref().map_or_else(
        || "none".into(),
        |path| format!("{path} ({})", rpc_format::format_bytes(logs.latest_bytes)),
    );
    lines.push(Line::raw(format!(
        "  files {} ({}) · latest {latest_part} · daemon.stderr {}",
        logs.files,
        rpc_format::format_bytes(logs.total_bytes),
        rpc_format::format_bytes(logs.daemon_stderr_bytes),
    )));
    lines.push(Line::styled(
        format!(
            "  events error={} · warn={} · info={} · debug={} · trace={}",
            logs.counts.error,
            logs.counts.warn,
            logs.counts.info,
            logs.counts.debug,
            logs.counts.trace,
        ),
        theme::muted(),
    ));

    // 8. Usage windows
    section(&mut lines, "全局用量统计");
    lines.extend(
        rpc_format::usage_table(&status.usage)
            .lines()
            .map(|line| Line::raw(line.to_owned())),
    );

    // 9. Provider quotas
    if !data.quotas.is_empty() {
        let now_ms = crate::schedule::now_millis();
        section(&mut lines, "配额快照");
        for q in &data.quotas {
            let target = match q.account.as_deref().filter(|s| !s.is_empty()) {
                Some(account) => format!("{} ({account})", q.provider),
                None => q.provider.clone(),
            };
            let summary = quota_summary(q, now_ms);
            let cooled = q.cooled_until.is_some_and(|until| until > now_ms);
            let mut spans = vec![
                Span::raw(format!("  {target}")),
                Span::styled(
                    format!(
                        " · {}",
                        if summary.is_empty() {
                            "无窗口数据".to_owned()
                        } else {
                            summary
                        }
                    ),
                    if cooled {
                        theme::fg(theme::palette().warn)
                    } else {
                        theme::muted()
                    },
                ),
            ];
            if let Some(reason) = q.reason.as_deref().filter(|s| !s.is_empty()) {
                spans.push(Span::styled(format!(" · {reason}"), theme::muted()));
            }
            lines.push(Line::from(spans));
        }
    }

    lines
}

pub(super) fn quota_summary(snapshot: &crate::rpc::types::QuotaSnapshot, now_ms: i64) -> String {
    let mut parts = Vec::new();
    if let Some(until) = snapshot.cooled_until.filter(|&until| until > now_ms) {
        let left = Duration::from_millis((until - now_ms) as u64);
        parts.push(format!("冷却 {}", countdown(left)));
    }
    for w in &snapshot.windows {
        if let Some(pct) = w.used_percent {
            parts.push(format!("{} {:.0}%", w.label, pct));
        } else if let (Some(rem), Some(lim)) = (w.remaining, w.limit) {
            parts.push(format!("{} {rem}/{lim}", w.label));
        } else if let Some(rem) = w.remaining {
            parts.push(format!("{} 剩{rem}", w.label));
        }
    }
    parts.join(" · ")
}

/// The full-screen layout: the tab bar, the conversation as a timeline that
/// scrolls (plus the right Overview sidebar on wide terminals), and below it
/// what the inline mode has at the bottom.
fn screen(app: &mut App, area: Rect, buffer: &mut Buffer) {
    // Back at the end: the count of what arrived while away is settled,
    // before the dynamic line is drawn.
    if app.timeline.scroll == usize::MAX {
        app.unread = 0;
    }
    let plan = {
        let density = match app.density {
            Density::Compact => editor::Density::Compact,
            Density::Normal => editor::Density::Normal,
            Density::Auto if area.height <= AUTO_COMPACT_ROWS => editor::Density::Compact,
            Density::Auto => editor::Density::Normal,
        };
        app.editor.set_density(density);
        plan(app, area.as_size())
    };
    let below = plan.height - 1;
    (&plan.tabs).render(Rect::new(area.x + plan.bx, area.y, plan.bw, 1), buffer);
    app.layout.tabs = plan
        .tab_spots
        .iter()
        .enumerate()
        .map(|(index, &(x, width))| (Rect::new(area.x + plan.bx + x, area.y, width, 1), index))
        .collect();
    let m = margin(area.width);
    app.layout.screen_width = area.width;
    app.layout.screen_height = area.height;
    if let Some(tid) = app.active_terminal {
        app.layout.file_pane = Rect::default();
        app.layout.todo_heads.clear();
        app.layout.timeline = Rect::default();
        app.layout.help = Rect::default();
        app.layout.options.clear();
        let has_footer = area.height >= 3;
        let body_h = if has_footer {
            area.height - 2
        } else {
            area.height.saturating_sub(1)
        };
        let body = Rect::new(area.x, area.y + 1, area.width, body_h);
        app.layout.terminal_area = body;
        if let Some(term) = app.terminals.iter().find(|t| t.id == tid) {
            term.render(body, buffer);
            if has_footer {
                let status_area = Rect::new(area.x, body.bottom(), area.width, 1);
                draw_terminal_status(term, app.hint.as_deref(), status_area, buffer);
            }
        }
        if app.popups.last().is_some_and(|p| !p.fullscreen()) {
            draw_inline_overlay(app, body, buffer);
        }
        return;
    }
    let split_id = app.split_doc.filter(|id| {
        !app.standalone && area.width >= SPLIT_MIN_WIDTH && app.files.iter().any(|d| d.id == *id)
    });
    if let Some(fid) = app.active_file
        && split_id != Some(fid)
    {
        app.layout.file_pane = Rect::default();
        app.layout.todo_heads.clear();
        let body = Rect::new(
            area.x,
            area.y + 1,
            area.width,
            area.height.saturating_sub(1),
        );
        app.pictures.begin_frame();
        if let Some(doc) = app.files.iter_mut().find(|d| d.id == fid) {
            super::files::draw(doc, Some(&mut app.pictures), body, buffer);
        }
        if let Some(text) = file_footer_override(app, fid) {
            footer(buffer, body, &text);
        }
        if app.popups.last().is_some_and(|p| !p.fullscreen()) {
            draw_inline_overlay(app, body, buffer);
        }
        app.pictures.frame_done();
        return;
    }
    let height = area.height.saturating_sub(1 + below);
    let sidebar_width = if split_id.is_some() {
        0
    } else {
        sidebar_width(app, area.width)
    };
    let show_sidebar = sidebar_width > 0;
    let (body, sidebar, file_pane) = if let Some(sid) = split_id {
        let inner = area.width.saturating_sub(2 * m);
        let chat_w = (inner - 1) / 2;
        let file_w = inner - 1 - chat_w;
        let chat = Rect::new(area.x + m, area.y + 1, chat_w, height);
        let pane = Rect::new(chat.right() + 1, area.y + 1, file_w, height);
        (chat, None, Some((sid, pane)))
    } else if show_sidebar {
        let sidebar = Rect::new(
            area.x + area.width - m - sidebar_width,
            area.y + 1,
            sidebar_width,
            height,
        );
        let left_room = area
            .width
            .saturating_sub(2 * m + sidebar_width + SIDEBAR_GAP)
            .max(1);
        let conv_width = match app.cfg.max_width {
            0 => left_room,
            max => max.min(left_room),
        };
        (
            Rect::new(area.x + m, area.y + 1, conv_width, height),
            Some(sidebar),
            None,
        )
    } else {
        (
            Rect::new(area.x + plan.x, area.y + 1, plan.inner, height),
            None,
            None,
        )
    };
    app.layout.file_pane = file_pane.map_or(Rect::default(), |(_, rect)| rect);
    app.pictures.viewport_rows = body.height;
    let mut rendered = std::mem::take(&mut app.rendered);
    let scroll = app.timeline.scroll;
    let anchor = rendered
        .needs_anchor(
            body.width,
            body.height,
            app.detail,
            app.pictures.revision,
            app.exec_open_rev,
            theme::is_light(),
        )
        .then(|| rendered.anchor(scroll))
        .flatten();
    rendered.prepare(
        app,
        body.width,
        body.height,
        app.detail,
        app.frame,
        Some(&app.pictures),
    );
    let target = app.jump_cell.take().or_else(|| {
        if !std::mem::take(&mut app.jump_reply) {
            return None;
        }
        app.cells
            .iter()
            .rposition(|cell| matches!(cell, Cell::Assistant { head: true, .. }))
            .or_else(|| {
                app.cells
                    .iter()
                    .rposition(|cell| matches!(cell, Cell::User { .. }))
            })
    });
    if let Some(index) = target
        && let Some(&(row, _)) = rendered.spans.get(index)
    {
        app.timeline.scroll = row;
    } else if let Some((index, offset)) = anchor
        && let Some(&row) = rendered.starts.get(index)
    {
        let end = rendered.starts[index + 1..]
            .iter()
            .find(|&&next| next > row)
            .copied()
            .unwrap_or(usize::MAX);
        app.timeline.scroll = (row + offset).min(end.saturating_sub(1));
    }
    draw_pager(
        &mut app.timeline,
        &rendered.lines,
        body,
        None,
        Some(&rendered.heights),
        buffer,
    );
    let top = app.timeline.scroll.min(app.timeline.max);
    let bottom_row = top + usize::from(body.height);
    for &(start, span, ref req) in &rendered.rich_wanted {
        if start < bottom_row && start + span > top {
            app.pictures.queue_rich(req.clone());
        }
    }
    app.layout.timeline = body;
    copy_body_rect(buffer, body, &mut app.layout.body_buf);
    #[cfg(test)]
    {
        app.layout.cells = (0..usize::from(body.height))
            .map(|y| row_symbols(&app.layout.body_buf, y))
            .collect();
    }
    if let Some((from, to)) = app.selection() {
        for y in from.y..=to.y {
            let start = if y == from.y { from.x } else { body.left() };
            let end = if y == to.y { to.x } else { body.right() };
            for x in start..end {
                buffer[(x, y)].set_style(Style::new().add_modifier(Modifier::REVERSED));
            }
        }
    }
    app.pictures.begin_frame();
    draw_images(app, &rendered.slots, body, buffer, false);
    if let Some((sid, pane)) = file_pane {
        let divider = body.right();
        for y in pane.y..pane.bottom() {
            Line::styled("│", theme::divider()).render(Rect::new(divider, y, 1, 1), buffer);
        }
        if let Some(doc) = app.files.iter_mut().find(|d| d.id == sid) {
            super::files::draw(doc, Some(&mut app.pictures), pane, buffer);
        }
        if let Some(text) = file_footer_override(app, sid) {
            footer(buffer, pane, &text);
        }
    }
    app.pictures.frame_done();
    // The record the keyboard selects: its bar becomes a `›` on every row
    // it has on screen, so the selection shows without colour too.
    if let Some(index) = app.body
        && let Some(&(start, len)) = rendered.spans.get(index)
    {
        let end = start + len.max(1);
        for row in start.max(top)..end.min(top + usize::from(body.height)) {
            let marker = &mut buffer[(body.x, body.y + (row - top) as u16)];
            if marker.symbol() == "┃" || marker.symbol() == "▸" {
                marker.set_symbol("›").set_style(theme::accent());
            }
        }
    }
    app.rendered = rendered;
    if let Some(panel) = sidebar {
        let divider = panel.x.saturating_sub(2);
        for y in panel.y..panel.bottom() {
            Line::styled("│", theme::divider()).render(Rect::new(divider, y, 1, 1), buffer);
        }
        app.layout.todo_heads = sidebar_panel(app, panel, buffer);
    } else {
        app.layout.todo_heads.clear();
    }
    bottom(app, &plan, area, body.bottom(), buffer);
}

fn copy_body_rect(src: &Buffer, area: Rect, dst: &mut Buffer) {
    let target = Rect::new(0, 0, area.width, area.height);
    if dst.area != target {
        dst.resize(target);
    }
    let width = usize::from(area.width);
    if width == 0 {
        return;
    }
    for dy in 0..area.height {
        let src_start = src.index_of(area.x, area.y + dy);
        let dst_start = usize::from(dy) * width;
        for dx in 0..width {
            dst.content[dst_start + dx].clone_from(&src.content[src_start + dx]);
        }
    }
}

/// The symbols of one row of a saved body buffer, for hit-testing and copying.
/// The cell behind a wide character and the bar of a card are left empty.
pub(super) fn row_symbols(buffer: &Buffer, local_y: usize) -> Vec<String> {
    let y = buffer.area.top() + local_y as u16;
    let mut row = Vec::with_capacity(usize::from(buffer.area.width));
    let mut x = buffer.area.left();
    while x < buffer.area.right() {
        let symbol = buffer[(x, y)].symbol().to_owned();
        let wide = UnicodeWidthStr::width(symbol.as_str()) > 1;
        row.push(symbol);
        if wide && x + 1 < buffer.area.right() {
            row.push(String::new());
            x += 1;
        }
        x += 1;
    }
    if row.first().is_some_and(|first| first == "┃") {
        row[0].clear();
        if let Some(space) = row.get_mut(1) {
            space.clear();
        }
    }
    row
}

pub(super) fn header(buffer: &mut Buffer, area: Rect, text: &str) {
    let m = margin(area.width);
    let width = area.width.saturating_sub(2 * m).max(1);
    cut(Line::styled(text.to_owned(), theme::bold()), width)
        .render(Rect::new(area.x + m, area.y, width, 1), buffer);
}

fn file_footer_override(app: &App, fid: u64) -> Option<String> {
    if let Some(prompt) = &app.file_prompt {
        match prompt {
            super::app::FilePrompt::SaveAs { doc_id, buf } if *doc_id == fid => {
                return Some(format!(
                    "另存为（工作区相对路径）：{buf}▏ · Enter 确认 · Esc 取消"
                ));
            }
            super::app::FilePrompt::Search { doc_id, buf } if *doc_id == fid => {
                return Some(format!("搜索：{buf}▏ · Enter 定位 · Esc 取消"));
            }
            super::app::FilePrompt::ReplaceFind { doc_id, find } if *doc_id == fid => {
                return Some(format!("替换查找：{find}▏ · Enter 下一步 · Esc 取消"));
            }
            super::app::FilePrompt::ReplaceWith { doc_id, find, with } if *doc_id == fid => {
                return Some(format!(
                    "将「{find}」全部替换为：{with}▏ · Enter 执行 · Esc 取消"
                ));
            }
            super::app::FilePrompt::TableFilter { doc_id, buf } if *doc_id == fid => {
                return Some(format!(
                    "筛选（关键词 或 列=值，空清除）：{buf}▏ · Enter 应用 · Esc 取消"
                ));
            }
            super::app::FilePrompt::TableExport { doc_id, buf } if *doc_id == fid => {
                return Some(format!(
                    "导出筛选/选区（新文件相对路径，不影响原文件）：{buf}▏ · Enter 导出 · Esc 取消"
                ));
            }
            super::app::FilePrompt::LogFilter { doc_id, buf } if *doc_id == fid => {
                return Some(format!(
                    "日志过滤（关键词，空清除）：{buf}▏ · Enter 应用 · Esc 取消"
                ));
            }
            _ => {}
        }
    }
    if let Some(action) = app.pending_file_action {
        let (target_id, verb) = match action {
            super::app::PendingFileAction::Close(id) => (id, "关闭前"),
            super::app::PendingFileAction::Quit(id) => (id, "退出前"),
        };
        if target_id == fid {
            let dirty_count = app.files.iter().filter(|d| d.is_dirty()).count();
            if matches!(action, super::app::PendingFileAction::Quit(_)) && dirty_count > 1 {
                return Some(format!(
                    "{verb}有 {dirty_count} 个未保存文件 · s 保存当前 · d 放弃当前 · Esc 取消"
                ));
            }
            return Some(format!("{verb}有未保存更改 · s 保存 · d 放弃 · Esc 取消"));
        }
    }
    app.hint.clone().filter(|_| app.active_file == Some(fid))
}

pub(super) fn footer(buffer: &mut Buffer, area: Rect, text: &str) {
    let m = margin(area.width);
    let width = area.width.saturating_sub(2 * m).max(1);
    let row = Rect::new(area.x + m, area.bottom() - 1, width, 1);
    Line::raw(" ".repeat(usize::from(width))).render(row, buffer);
    cut(Line::styled(text.to_owned(), theme::muted()), width).render(row, buffer);
}

fn draw_terminal_status(
    term: &super::terminal_tab::TerminalTab,
    hint: Option<&str>,
    area: Rect,
    buffer: &mut Buffer,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    Line::styled(" ".repeat(usize::from(area.width)), theme::surface()).render(area, buffer);
    let mut spans = Vec::new();
    if let Some(err) = &term.error {
        spans.push(Span::styled(
            format!("✕ 终端错误: {err} · Ctrl+X w 关闭"),
            theme::fg(theme::palette().error).bg(theme::code_bg()),
        ));
    } else if !term.alive {
        let code_part = term
            .exit_code
            .map(|c| format!(" (code {c})"))
            .unwrap_or_default();
        spans.push(Span::styled(
            format!("■ 终端已退出{code_part} · Ctrl+X w 关闭"),
            theme::fg(theme::palette().warn).bg(theme::code_bg()),
        ));
    } else {
        let ws = popup::workspace_label(&term.workspace.to_string_lossy());
        spans.push(Span::styled(
            ">_ 终端",
            theme::accent()
                .bg(theme::code_bg())
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(format!(" · {ws}"), theme::surface()));
        if !term.shell.is_empty() {
            spans.push(Span::styled(format!(" · {}", term.shell), theme::surface()));
        }
        if term.scroll_offset > 0 {
            spans.push(Span::styled(
                format!(" · [回滚 +{} 行]", term.scroll_offset),
                theme::fg(theme::palette().warn).bg(theme::code_bg()),
            ));
        }
        spans.push(Span::styled(
            " · Ctrl+X h/l 切标签 · Ctrl+X w 关闭 · Ctrl+X x 发送 ^X",
            theme::muted().bg(theme::code_bg()),
        ));
    }
    if let Some(hint) = hint.filter(|h| !h.is_empty()) {
        spans.push(Span::styled(
            format!(" · {hint}"),
            theme::fg(theme::palette().warn).bg(theme::code_bg()),
        ));
    }
    cut(Line::from(spans), area.width).render(area, buffer);
}

#[derive(Default)]
pub(super) struct TranscriptCache {
    tab_id: u64,
    width: u16,
    is_light: bool,
    cells_rev: u64,
    cells_len: usize,
    lines: Vec<Line<'static>>,
    heights: Vec<u16>,
    cell_starts: Vec<usize>,
}

impl TranscriptCache {
    fn prepare(&mut self, tab_id: u64, cells: &[Cell], cells_rev: u64, width: u16) {
        let is_light = theme::is_light();
        if (self.tab_id, self.width, self.is_light, self.cells_rev)
            != (tab_id, width, is_light, cells_rev)
            || self.cells_len > cells.len()
        {
            self.tab_id = tab_id;
            self.width = width;
            self.is_light = is_light;
            self.cells_rev = cells_rev;
            self.cells_len = 0;
            self.lines.clear();
            self.heights.clear();
            self.cell_starts.clear();
        }
        for cell in &cells[self.cells_len..] {
            self.cell_starts.push(self.lines.len());
            let first = self.lines.len();
            self.lines
                .extend(cell.lines(width, None, Detail::Full, false));
            self.heights
                .extend(line_heights(&self.lines[first..], width));
        }
        self.cells_len = cells.len();
    }
}

fn transcript_tail(tab: &Tab, width: u16, frame: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if !tab.thinking().is_empty() {
        lines.extend(cell::reasoning(tab.thinking(), Detail::Full));
    }
    if tab.streaming() {
        lines.extend(tail(tab, width, None));
    }
    if let Some(running) = tab.running.last() {
        lines.extend(running.lines(width, Detail::Full, frame));
    }
    lines
}

fn draw_line_parts(
    parts: &[(&[Line<'static>], &[u16])],
    top: usize,
    body: Rect,
    left: Option<u16>,
    buffer: &mut Buffer,
) {
    let mut row = 0usize;
    let mut y = 0u16;
    for &(lines, heights) in parts {
        for (line, &rows) in lines.iter().zip(heights) {
            let rows_usize = usize::from(rows);
            if row + rows_usize <= top {
                row += rows_usize;
                continue;
            }
            if y >= body.height {
                return;
            }
            let skip = top.saturating_sub(row);
            let avail = body.height - y;
            let drawn = cell::draw_line(
                line,
                Rect::new(body.x, body.y + y, body.width, avail),
                skip,
                buffer,
                left,
            );
            y += drawn;
            row += rows_usize;
        }
    }
}

fn draw_pager_parts(
    pager: &mut Pager,
    parts: &[(&[Line<'static>], &[u16])],
    body: Rect,
    jump: Option<usize>,
    buffer: &mut Buffer,
) -> usize {
    let total: usize = parts
        .iter()
        .flat_map(|(_, h)| h.iter())
        .map(|&h| usize::from(h))
        .sum();
    let max = total.saturating_sub(usize::from(body.height));
    if let Some(line) = jump {
        let mut target = line;
        let mut scroll = 0usize;
        for &(_, heights) in parts {
            let take = target.min(heights.len());
            scroll += heights[..take]
                .iter()
                .map(|&h| usize::from(h))
                .sum::<usize>();
            target -= take;
            if target == 0 {
                break;
            }
        }
        pager.scroll = scroll;
    }
    let top = pager.scroll.min(max);
    pager.page = usize::from(body.height).max(1);
    pager.max = max;
    pager.scroll = if top == max { usize::MAX } else { top };
    draw_line_parts(parts, top, body, Some(pager.left), buffer);
    total
}

/// Draw the lines that start at `pager.scroll`. Prose wraps; code lines do
/// not, and `pager.left` moves them sideways. A pager that shows the end
/// keeps following it. `jump` is the index of a line to put at the top.
/// Returns the number of rows.
fn draw_pager(
    pager: &mut Pager,
    lines: &[Line<'static>],
    body: Rect,
    jump: Option<usize>,
    cached: Option<&[u16]>,
    buffer: &mut Buffer,
) -> usize {
    let computed;
    let heights = if let Some(h) = cached {
        h
    } else {
        computed = line_heights(lines, body.width);
        &computed
    };
    draw_pager_parts(pager, &[(lines, heights)], body, jump, buffer)
}

fn line_heights(lines: &[Line<'static>], width: u16) -> Vec<u16> {
    lines
        .iter()
        .map(|line| {
            if markdown::is_code(line) {
                1
            } else {
                cell::wrapped_height(line, width)
            }
        })
        .collect()
}

fn draw_images(
    app: &mut App,
    slots: &[(usize, u16, ImageRef, bool)],
    body: Rect,
    buffer: &mut Buffer,
    own_frame: bool,
) {
    let top = app.timeline.scroll.min(app.timeline.max);
    let pics = &mut app.pictures;
    if own_frame {
        pics.begin_frame();
    }
    for &(start, _, ref image, is_rich) in slots {
        let cols = body.width.saturating_sub(5);
        let size = if is_rich {
            pics.inline_rich(image, cols)
        } else {
            pics.inline(image, cols)
        };
        let first = start.max(top);
        let last = (start + usize::from(size.1)).min(top + usize::from(body.height));
        if first >= last {
            continue;
        }
        let area = Rect::new(
            body.x + 5,
            body.y + (first - top) as u16,
            size.0,
            (last - first) as u16,
        );
        pics.regions.push((area, image.clone()));
        pics.draw(image, area, size, (0, (first - start) as u16), buffer);
    }
    if own_frame {
        pics.frame_done();
    }
}

fn preview(pics: &mut pictures::Pictures, image: ImageRef, area: Rect, buffer: &mut Buffer) {
    let height = area.height.saturating_sub(1);
    let (w, h) = pics.size(&image, area.width, height);
    if w == 0 || h == 0 {
        return;
    }
    let size = (w.saturating_mul(pics.zoom), h.saturating_mul(pics.zoom));
    let cw = size.0.min(area.width);
    let ch = size.1.min(height);
    let rect = Rect::new(
        area.x + (area.width - cw) / 2,
        area.y + (height - ch) / 2,
        cw,
        ch,
    );
    pics.offset.0 = pics.offset.0.min(size.0 - cw);
    pics.offset.1 = pics.offset.1.min(size.1 - ch);
    pics.draw(&image, rect, size, pics.offset, buffer);
    if let Some(note) = &pics.feedback {
        footer(buffer, area, note);
        return;
    }
    footer(
        buffer,
        area,
        &format!(
            "{}×{} · {}× · +/- 缩放 · 方向键移动 · c 复制 · s 保存 · Esc 返回",
            image.width, image.height, pics.zoom
        ),
    );
}

// ---- the board --------------------------------------------------------------

fn board_cost(cost: Option<f64>) -> String {
    cost.map_or_else(|| "未知".into(), |c| format!("${c:.3}"))
}

fn board(app: &App, area: Rect, buffer: &mut Buffer) {
    let Some(board) = &app.board else {
        return;
    };
    let body = Rect::new(
        area.x,
        area.y + 1,
        area.width,
        area.height.saturating_sub(2),
    );
    let left_width = (area.width * 2 / 5).clamp(20.min(area.width / 2), 48);
    let left = Rect::new(body.x, body.y, left_width, body.height);
    let right = Rect::new(
        body.x + left_width + 1,
        body.y,
        body.width.saturating_sub(left_width + 1),
        body.height,
    );
    header(
        buffer,
        area,
        &format!(
            "看板 · 输入 {} · 动作 {} · 合计 {}{}{}{}",
            elide_middle(app.session.as_deref().unwrap_or("新会话"), 12),
            elide_middle(board.current().unwrap_or("未选择"), 12),
            board_cost(board.total),
            if board.search.is_empty() {
                String::new()
            } else {
                format!(" /{}", board.search)
            },
            if board.tag.is_empty() {
                String::new()
            } else {
                format!(" #{}", board.tag)
            },
            if board.grid {
                format!(" · 分格 {}/{}", board.marked.len(), super::board::GRID)
            } else {
                String::new()
            }
        ),
    );

    // The sessions.
    let mut child_counts: HashMap<&str, usize> = HashMap::new();
    for row in &board.rows {
        if let Some(parent) = row.session.as_ref().and_then(|s| s.parent.as_deref()) {
            *child_counts.entry(parent).or_insert(0) += 1;
        }
    }
    let start = board
        .selected
        .saturating_sub(usize::from(left.height).saturating_sub(1));
    let mut lines: Vec<Line> = board
        .rows
        .iter()
        .enumerate()
        .skip(start)
        .take(usize::from(left.height))
        .map(|(index, row)| {
            let children = row
                .session
                .as_ref()
                .and_then(|s| child_counts.get(s.id.as_str()).copied())
                .unwrap_or(0);
            let line = cut(board_row(app, board, row, children), left.width);
            if index == board.selected {
                line.style(theme::selected())
            } else {
                line
            }
        })
        .collect();
    if board.rows.is_empty() && (!board.search.is_empty() || !board.tag.is_empty()) {
        lines.push(Line::styled("无匹配 · Esc 清除", theme::muted()));
    }
    Paragraph::new(lines).render(left, buffer);
    for y in body.y..body.bottom() {
        Line::styled("│", theme::muted()).render(Rect::new(left.right(), y, 1, 1), buffer);
    }

    // Their progress.
    if let Some((_, decision)) = &board.answering {
        let question = board
            .current()
            .and_then(|session| app.showing(session))
            .and_then(|tab| tab.questions.last())
            .filter(|q| &q.id == decision);
        let mut lines = Vec::new();
        if question.is_none() {
            lines.push(Line::raw("该决定已失效 · Esc 返回"));
        }
        if let Some(question) = question {
            lines.push(Line::styled(
                question.title(),
                theme::fg(theme::palette().warn).add_modifier(Modifier::BOLD),
            ));
            lines.extend(
                question
                    .diff
                    .lines()
                    .map(|line| Line::styled(line.to_owned(), theme::diff_color(line))),
            );
        }
        Paragraph::new(lines).render(right, buffer);
    } else {
        let shown = board.shown();
        let panes: Vec<Rect> = match shown.len() {
            0 | 1 => vec![right],
            2 => split(right, 2, 1),
            _ => split(right, 2, 2),
        };
        for (session, pane) in shown.iter().zip(panes) {
            progress(app, board, session, pane, buffer);
        }
    }

    // The line at the bottom.
    let foot = Rect::new(area.x, area.bottom() - 1, area.width, 1);
    let line = if let Some((kind, text)) = &board.edit {
        Line::styled(
            format!("{} › {text}▏ · Enter 确认 · Esc 取消", kind.label()),
            theme::accent(),
        )
    } else {
        match (&board.input, board.answering.is_some()) {
            (Some((_, tell, editor)), _) => Line::from(vec![
                Span::styled(
                    match tell {
                        super::board::Tell::Message => "消息 (queue) › ",
                        super::board::Tell::Steer(_) => "补充 (steer) › ",
                    },
                    theme::accent(),
                ),
                Span::raw(editor.text().replace('\n', " ")),
                Span::styled("▏", theme::muted()),
                Span::styled("  Enter 发送 · Esc 取消", theme::muted()),
            ]),
            (None, true) => {
                let question = board
                    .current()
                    .and_then(|session| app.showing(session))
                    .and_then(|tab| tab.questions.last())
                    .is_some_and(|question| question.kind == ConfirmKind::Question);
                // A question is answered in its tab; the board can only decline it.
                Line::styled(
                    if question {
                        "n 拒绝 · Esc 返回"
                    } else {
                        "y 接受 · n 拒绝 · Esc 返回"
                    },
                    theme::muted(),
                )
            }
            (None, false) => {
                let mut spans = vec![Span::styled(
                    "/搜索 p置顶 t标签 #筛选 ←→折叠 m派发 s改向 x停止 a决定 Tab分格 空格勾选 Enter打开 Esc返回",
                    theme::muted(),
                )];
                if let Some(hint) = &board.hint {
                    spans.insert(
                        0,
                        Span::styled(format!("{hint} · "), theme::fg(theme::palette().warn)),
                    );
                }
                Line::from(spans)
            }
        }
    };
    cut(line, area.width).render(foot, buffer);
}

/// `columns` by `rows` equal cells of `area`, with a column of space between.
fn split(area: Rect, columns: u16, rows: u16) -> Vec<Rect> {
    let width = area.width.saturating_sub(columns - 1) / columns;
    let height = area.height / rows;
    let mut cells = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            cells.push(Rect::new(
                area.x + column * (width + 1),
                area.y + row * height,
                width,
                height,
            ));
        }
    }
    cells
}

/// One line of the list: the name, the state, what it is doing, the counts.
fn board_row(
    app: &App,
    board: &super::board::Board,
    row: &super::board::BoardRow,
    children: usize,
) -> Line<'static> {
    let Some(session) = &row.session else {
        return Line::styled(row.heading.clone().unwrap_or_default(), theme::bold());
    };
    let mut spans = Vec::new();
    if board.grid {
        spans.push(Span::raw(if board.marked.contains(&session.id) {
            "☑ "
        } else {
            "☐ "
        }));
    }
    spans.push(Span::raw("  ".repeat(row.depth)));
    if board.prefs.pins.contains(&session.id) {
        spans.push(Span::styled("★ ", theme::accent()));
    }
    if board.prefs.folded.contains(&session.id) {
        let tree = board.subtree(&session.id);
        let waiting = tree
            .iter()
            .skip(1)
            .filter(|s| s.waiting || app.is_waiting(&s.id))
            .count();
        if waiting > 0 {
            spans.push(Span::styled(
                format!("!{waiting}待决定 "),
                theme::fg(theme::palette().warn),
            ));
        }
        spans.push(Span::raw("▸ "));
    }
    if session.unread > 0 {
        spans.push(Span::styled(
            format!("{}未读 ", session.unread),
            theme::accent(),
        ));
    }
    if let Some(tag) = board.prefs.tags.get(&session.id) {
        spans.push(Span::styled(format!("#{tag} "), theme::muted()));
    }
    spans.push(Span::raw(
        session_label(session.name.as_deref(), &session.title)
            .chars()
            .take(18)
            .collect::<String>(),
    ));
    let (state, color) = row_state(app, session);
    spans.push(Span::styled(format!("  {state}"), theme::fg(color)));
    if app.news(&session.id) {
        spans.push(Span::styled("  ● 新", theme::fg(theme::palette().warn)));
    }
    spans.push(Span::styled(
        format!("  唤醒{}", session.depth),
        theme::muted(),
    ));
    spans.push(Span::styled(
        format!("  无人{}", session.unattended),
        theme::muted(),
    ));
    if session.pending > 0 {
        spans.push(Span::styled(
            format!("  {} 待交付", session.pending),
            theme::fg(theme::palette().violet),
        ));
    }
    if children > 0 {
        spans.push(Span::styled(format!("  ▸{children}"), theme::muted()));
    }
    Line::from(spans)
}

fn session_label(name: Option<&str>, title: &str) -> String {
    if let Some(name) = name.filter(|name| !name.is_empty()) {
        return name.to_owned();
    }
    if title.is_empty() {
        "（空会话）".to_owned()
    } else {
        title.to_owned()
    }
}

/// The state of a session and, while it works, what it is doing.
fn row_state(app: &App, session: &praxis_store::BoardSession) -> (String, ratatui::style::Color) {
    let id = session.id.as_str();
    if session.waiting || app.is_waiting(id) {
        return ("等待决定".into(), theme::palette().warn);
    }
    if let Some(live) = app.live(id) {
        let seconds = live.since.elapsed().as_secs();
        let action = if live
            .turn
            .as_deref()
            .is_some_and(|t| t.starts_with("compact-"))
        {
            "整理上下文".to_owned()
        } else {
            match app.showing(id) {
                Some(tab) if !tab.running.is_empty() => format!(
                    "执行 {}",
                    cell::language_name(tab.running.last().map_or("", |running| running.language))
                ),
                Some(tab) if tab.streaming() => "生成".to_owned(),
                Some(_) => "等待模型".to_owned(),
                None => "运行中".to_owned(),
            }
        };
        return (format!("{action} · {seconds}s"), theme::palette().warn);
    }
    if let Some(blocked) = app.blocked_info(id) {
        return (format!("阻塞 · {}", blocked.reason), theme::palette().error);
    }
    if session.limited {
        return ("已达无人值守上限".into(), theme::palette().warn);
    }
    if session.failed {
        return ("失败".into(), theme::palette().error);
    }
    ("空闲".into(), theme::palette().ok)
}

/// The latest records of a session, as wide as the pane.
fn progress(
    app: &App,
    board: &super::board::Board,
    session: &str,
    pane: Rect,
    buffer: &mut Buffer,
) {
    let tree = board.subtree(session);
    let Some(item) = tree.first() else { return };
    let title = session_label(item.name.as_deref(), &item.title);
    let head = Line::from(vec![
        Span::styled(format!("预览 · {title}"), theme::bold()),
        Span::styled(
            format!("  {}", &session[..session.len().min(8)]),
            theme::muted(),
        ),
    ]);
    cut(head, pane.width).render(Rect::new(pane.x, pane.y, pane.width, 1), buffer);
    let mut top = pane.y + 1;
    let total = tree.iter().map(|s| s.own_cost_usd).sum();
    let mut info = vec![
        format!(
            "自身 {} · 子树 {}",
            board_cost(item.own_cost_usd),
            board_cost(total)
        ),
        format!(
            "{} · {} 未读 · {} 待交付",
            row_state(app, item).0,
            item.unread,
            item.pending
        ),
        popup::workspace_label(&item.workspace),
    ];
    if let Some(blocked) = app.blocked_info(session) {
        let detail = match &blocked.category {
            Some(cat) => format!("阻塞 [{cat}] · {}", blocked.reason),
            None => format!("阻塞 · {}", blocked.reason),
        };
        info.push(detail);
    }
    if let Some(tab) = app.showing(session) {
        if let Some(todo) = tab.todo.iter().find(|i| i.status != "done") {
            info.push(format!("计划 · {}", todo.text));
        }
        if let Some(q) = tab.questions.last() {
            info.push(q.title());
        }
        if let Some(r) = tab.running.last() {
            info.push(format!("执行 · {}", r.code));
        }
    }
    for line in info
        .into_iter()
        .filter(|s| !s.is_empty())
        .take(usize::from(pane.height.saturating_sub(2)))
    {
        cut(Line::styled(line, theme::muted()), pane.width)
            .render(Rect::new(pane.x, top, pane.width, 1), buffer);
        top += 1;
    }
    if let Some(catch_up) = app.catch_up(session) {
        for line in catch_up_lines(&catch_up)
            .into_iter()
            .take(usize::from(pane.bottom().saturating_sub(top + 1)))
        {
            cut(line, pane.width).render(Rect::new(pane.x, top, pane.width, 1), buffer);
            top += 1;
        }
    }
    let rest = Rect::new(pane.x, top, pane.width, pane.bottom().saturating_sub(top));
    let mut lines = match app.showing(session) {
        Some(tab) => {
            let wanted = usize::from(rest.height);
            let mut take = 16usize.min(tab.cells.len());
            let mut rendered;
            loop {
                let start = tab.cells.len() - take;
                rendered =
                    preview_tail_lines(&tab.cells[start..], tab, rest.width, app.detail, app.frame);
                if start == 0 || take >= 64 {
                    break;
                }
                let mut total = 0usize;
                for l in rendered.iter().rev() {
                    total += usize::from(cell::wrapped_height(l, rest.width));
                    if total >= wanted {
                        break;
                    }
                }
                if total >= wanted {
                    break;
                }
                take = (take + 16).min(64).min(tab.cells.len());
            }
            rendered
        }
        None => vec![Line::styled("读取中…", theme::muted())],
    };
    // Only the last rows are kept, so the scroll fits in a u16.
    let mut total = 0;
    let first = lines
        .iter()
        .rposition(|l| {
            total += usize::from(cell::wrapped_height(l, rest.width));
            total >= usize::from(rest.height)
        })
        .unwrap_or(0);
    let rows = cell::rows(&lines.split_off(first), rest.width);
    blit(
        &rows,
        rows.area.height.saturating_sub(rest.height),
        rest,
        buffer,
    );
}

fn preview_tail_lines(
    cells: &[Cell],
    tab: &Tab,
    width: u16,
    detail: Detail,
    frame: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut at = 0usize;
    let mut drew_running_group = false;
    while at < cells.len() {
        let group = if detail == Detail::Summary {
            cell::activity_len(&cells[at..])
        } else {
            0
        };
        if group > 0 {
            let running = (at + group == cells.len() && tab.busy)
                .then_some(tab.running.last())
                .flatten();
            if running.is_some() {
                drew_running_group = true;
            }
            lines.extend(cell::activity(&cells[at..at + group], running, width));
            for cell in &cells[at..at + group] {
                if let Cell::Exec(exec) = cell
                    && tab.exec_is_open(exec)
                {
                    lines.extend(cell.lines(width, None, Detail::Light, true));
                }
            }
            at += group;
            continue;
        }
        let cell = &cells[at];
        let open = matches!(cell, Cell::Exec(exec) if tab.exec_is_open(exec));
        lines.extend(cell.lines(width, None, detail_of(detail, open), open));
        at += 1;
    }
    if detail == Detail::Summary && !drew_running_group && !tab.running.is_empty() {
        lines.extend(cell::activity(&[], tab.running.last(), width));
    }
    if !tab.thinking().is_empty() {
        lines.extend(cell::reasoning(tab.thinking(), detail));
    }
    if tab.streaming() {
        lines.extend(tail(tab, width, None));
    }
    if detail != Detail::Summary
        && let Some(running) = tab.running.last()
    {
        lines.extend(running.lines(width, detail, frame));
    }
    lines
}

/// The lines that say what happened since the user last looked.
fn catch_up_lines(catch_up: &CatchUp) -> Vec<Line<'static>> {
    let mut parts = Vec::new();
    if catch_up.done > 0 {
        parts.push(format!("完成 {} 回合", catch_up.done));
    }
    if catch_up.failed > 0 {
        parts.push(format!("失败 {} 回合", catch_up.failed));
    }
    if catch_up.programs > 0 {
        parts.push(format!(
            "执行 {} 次（失败 {}）",
            catch_up.programs, catch_up.program_failures
        ));
    }
    if catch_up.asking > 0 {
        parts.push(format!("待回答 {}", catch_up.asking));
    }
    let mut lines = vec![Line::styled(
        format!("自上次查看：{}", parts.join(" · ")),
        theme::fg(theme::palette().warn),
    )];
    if let Some(last) = &catch_up.last {
        lines.push(Line::styled(format!("› {last}"), theme::muted()));
    }
    lines
}

struct CachedCell {
    lines: Vec<Line<'static>>,
    heights: Vec<u16>,
    /// `(row_offset, row_count, image, is_rich)` relative to the cell's start row.
    slots: Vec<(usize, u16, ImageRef, bool)>,
    /// `(row_offset, row_span, req)` relative to the cell's start row.
    rich_wanted: Vec<(usize, usize, pictures::RichRequest)>,
    span_len: usize,
    total_rows: usize,
    detail: Detail,
    open: bool,
    height_half: Option<u16>,
    pic_rev: usize,
    depends_on_height: bool,
    depends_on_pics: bool,
}

fn render_cached_cell(
    cell: &Cell,
    width: u16,
    height: Option<u16>,
    render_detail: Detail,
    open: bool,
    pics: Option<&pictures::Pictures>,
    pic_rev: usize,
) -> CachedCell {
    let depends_on_height = height.is_some()
        && match cell {
            Cell::Assistant { text, .. } => markdown::may_have_diagram(text),
            Cell::Panel { body, .. } => markdown::may_have_diagram(body),
            _ => false,
        };
    let depends_on_pics = pics.is_some()
        && match cell {
            Cell::Assistant { text, .. } => markdown::may_have_rich(text),
            Cell::User { images, .. } | Cell::Pictures(images) => !images.is_empty(),
            _ => false,
        };
    let (mut lines, rich_slots, rich_wanted_raw) = match cell {
        Cell::Exec(_) | Cell::Reasoning(_) | Cell::Changes(_) => (
            cell.lines(width, height, render_detail, open),
            Vec::new(),
            Vec::new(),
        ),
        Cell::Assistant { text, head, at } if pics.is_some() => {
            cell::answer_rich(text, width, height, *head, at, pics)
        }
        _ => (
            cell.lines(width, height, render_detail, false),
            Vec::new(),
            Vec::new(),
        ),
    };
    let mut heights = line_heights(&lines, width);
    let mut slots = Vec::new();
    let mut rich_wanted = Vec::new();
    if let Some(pics) = pics {
        for slot in rich_slots {
            let offset: usize = heights[..slot.line].iter().map(|&h| usize::from(h)).sum();
            let (_, n) = pics.inline_rich(&slot.image, width.saturating_sub(5));
            slots.push((offset, n, slot.image, true));
        }
        for (line, count, req) in rich_wanted_raw {
            let offset: usize = heights[..line].iter().map(|&h| usize::from(h)).sum();
            let end = (line + count).min(heights.len());
            let span: usize = heights[line..end].iter().map(|&h| usize::from(h)).sum();
            rich_wanted.push((offset, span.max(1), req));
        }
    }
    let span_len: usize = heights.iter().map(|&h| usize::from(h)).sum();
    let mut total_rows = span_len;
    if let (Some(pics), Cell::User { images, .. } | Cell::Pictures(images)) = (pics, cell) {
        for image in images {
            let (_, n) = pics.inline(image, width.saturating_sub(5));
            slots.push((total_rows, n, image.clone(), false));
            lines.extend((0..n).map(|_| Line::raw("")));
            heights.extend(std::iter::repeat_n(1, n.into()));
            total_rows += usize::from(n);
        }
    }
    CachedCell {
        lines,
        heights,
        slots,
        rich_wanted,
        span_len,
        total_rows,
        detail: render_detail,
        open,
        height_half: height.map(|h| h / 2),
        pic_rev,
        depends_on_height,
        depends_on_pics,
    }
}

/// Settled cells are cached individually and assembled incrementally. Expanding
/// one exec, updating one panel/search card, loading an image, or changing
/// height only re-renders the affected cells.
#[derive(Default)]
pub struct Timeline {
    key: (u16, Detail, bool),
    has_pics: bool,
    cache: Vec<Option<CachedCell>>,
    cache_dirty: bool,
    has_diagram_cells: bool,
    has_pic_cells: bool,
    stable_exec_rev: u64,
    stable_pic_rev: usize,
    stable_height_half: Option<u16>,
    lines: Vec<Line<'static>>,
    heights: Vec<u16>,
    pub starts: Vec<usize>,
    /// The first row and the row count of every cell. The members of a
    /// folded group start at the group's line with no rows of their own; a
    /// call drawn open has its rows here, so a row finds the right cell.
    pub spans: Vec<(usize, usize)>,
    slots: Vec<(usize, u16, ImageRef, bool)>,
    rich_wanted: Vec<(usize, usize, pictures::RichRequest)>,
    rows: usize,
    stable: usize,
    stable_cells: usize,
}
impl Timeline {
    pub fn invalidate_cell(&mut self, index: usize) {
        if let Some(slot) = self.cache.get_mut(index) {
            *slot = None;
        }
        self.cache_dirty = true;
    }

    pub fn truncate_cells(&mut self, len: usize) {
        if len < self.cache.len() {
            self.cache.truncate(len);
        }
        self.cache_dirty = true;
    }

    fn needs_anchor(
        &self,
        width: u16,
        height: u16,
        detail: Detail,
        pic_rev: usize,
        exec_open_rev: u64,
        is_light: bool,
    ) -> bool {
        if self.key != (width, detail, is_light) {
            return true;
        }
        if self.stable_exec_rev != exec_open_rev {
            return true;
        }
        if self.stable_pic_rev != pic_rev && self.has_pic_cells {
            return true;
        }
        if self.stable_height_half != Some(height / 2) && self.has_diagram_cells {
            return true;
        }
        false
    }

    pub fn rich_sha_in(&self, from_row: usize, to_row: usize) -> Option<&str> {
        let mut found = None;
        for &(start, height, ref image, is_rich) in &self.slots {
            if !is_rich {
                continue;
            }
            let end = start + usize::from(height);
            if start <= to_row && from_row < end {
                if found.is_some() {
                    return None;
                }
                found = Some(image.sha256.as_str());
            }
        }
        found
    }

    pub fn anchor(&self, scroll: usize) -> Option<(usize, usize)> {
        if scroll == usize::MAX {
            return None;
        }
        let i = self
            .starts
            .partition_point(|&row| row <= scroll)
            .checked_sub(1)?;
        Some((i, scroll - self.starts[i]))
    }

    /// The cell that owns `row`: the one whose rows cover it. The line of a
    /// folded group belongs to its last call, which the heading names.
    pub fn cell_at(&self, row: usize, cells: &[Cell]) -> Option<usize> {
        self.spans
            .iter()
            .rposition(|&(start, len)| row >= start && row < start + len)
            .or_else(|| {
                self.starts
                    .iter()
                    .zip(cells)
                    .rposition(|(&start, cell)| start == row && matches!(cell, Cell::Exec(_)))
            })
            .or_else(|| {
                self.starts.iter().zip(cells).rposition(|(&start, cell)| {
                    start == row && matches!(cell, Cell::Reasoning(_) | Cell::Changes(_))
                })
            })
    }

    fn prepare(
        &mut self,
        tab: &Tab,
        width: u16,
        body_height: u16,
        detail: Detail,
        frame: usize,
        pics: Option<&pictures::Pictures>,
    ) {
        let is_light = theme::is_light();
        let new_key = (width, detail, is_light);
        let has_pics = pics.is_some();
        let height = pics.map(|_| body_height);
        let height_half = height.map(|h| h / 2);
        let pic_rev = pics.map_or(0, |p| p.revision);

        let key_changed = self.key != new_key || self.has_pics != has_pics;
        if key_changed {
            self.key = new_key;
            self.has_pics = has_pics;
            self.cache.clear();
            self.has_diagram_cells = false;
            self.has_pic_cells = false;
            self.cache_dirty = true;
        }
        if tab.cells.len() < self.cache.len() {
            self.cache.truncate(tab.cells.len());
            self.cache_dirty = true;
        }
        let pics_affect = self.stable_pic_rev != pic_rev && self.has_pic_cells;
        let height_affect = self.stable_height_half != height_half && self.has_diagram_cells;
        let exec_changed = self.stable_exec_rev != tab.exec_open_rev;
        let group_may_merge = detail == Detail::Summary
            && self.stable_cells > 0
            && self.stable_cells < tab.cells.len()
            && cell::activity_len(&tab.cells[self.stable_cells - 1..]) > 0;
        let need_rebuild = key_changed
            || self.cache_dirty
            || exec_changed
            || pics_affect
            || height_affect
            || group_may_merge
            || tab.cells.len() < self.stable_cells;

        if self.cache.len() < tab.cells.len() {
            self.cache.resize_with(tab.cells.len(), || None);
        }

        if need_rebuild {
            self.lines.clear();
            self.heights.clear();
            self.starts.clear();
            self.spans.clear();
            self.slots.clear();
            self.rich_wanted.clear();
            self.rows = 0;
            self.stable = 0;
            self.stable_cells = 0;
            self.has_diagram_cells = false;
            self.has_pic_cells = false;
        } else {
            self.lines.truncate(self.stable);
            self.heights.truncate(self.stable);
            self.starts.truncate(self.stable_cells);
            self.spans.truncate(self.stable_cells);
        }

        let mut at = self.stable_cells;
        while at < tab.cells.len() {
            let group = if detail == Detail::Summary {
                cell::activity_len(&tab.cells[at..])
            } else {
                0
            };
            // The last group may still grow while the turn runs; it is
            // drawn after the stable part, with the running call in its
            // heading, and is not recorded until the turn has ended.
            if group > 0 && at + group == tab.cells.len() && tab.busy {
                break;
            }
            if group > 0 {
                let ctx = GroupCtx {
                    tab,
                    width,
                    height,
                    pics,
                    pic_rev,
                };
                self.group(at, group, None, &ctx);
                at += group;
                continue;
            }
            let cell = &tab.cells[at];
            let open = match cell {
                Cell::Exec(exec) => tab.exec_is_open(exec),
                Cell::Reasoning(_) | Cell::Changes(_) => tab.cell_is_open(at),
                _ => false,
            };
            let render_detail = match cell {
                Cell::Exec(_) => detail_of(detail, open),
                Cell::Reasoning(_) | Cell::Changes(_) if open => Detail::Full,
                _ => detail,
            };
            let valid = self.cache[at].as_ref().is_some_and(|c| {
                c.detail == render_detail
                    && c.open == open
                    && (!c.depends_on_height || c.height_half == height_half)
                    && (!c.depends_on_pics || c.pic_rev == pic_rev)
            });
            if !valid {
                self.cache[at] = Some(render_cached_cell(
                    cell,
                    width,
                    height,
                    render_detail,
                    open,
                    pics,
                    pic_rev,
                ));
            }
            let cached = self.cache[at].as_ref().unwrap();
            self.has_diagram_cells |= cached.depends_on_height;
            self.has_pic_cells |= cached.depends_on_pics;
            let start = self.rows;
            self.lines.extend(cached.lines.iter().cloned());
            self.heights.extend_from_slice(&cached.heights);
            for &(offset, n, ref image, is_rich) in &cached.slots {
                self.slots.push((start + offset, n, image.clone(), is_rich));
            }
            for &(offset, span, ref req) in &cached.rich_wanted {
                self.rich_wanted.push((start + offset, span, req.clone()));
            }
            self.starts.push(start);
            self.spans.push((start, cached.span_len));
            self.rows += cached.total_rows;
            at += 1;
        }
        self.stable = self.lines.len();
        self.stable_cells = at;
        self.cache_dirty = false;
        self.stable_exec_rev = tab.exec_open_rev;
        self.stable_pic_rev = pic_rev;
        self.stable_height_half = height_half;
        // The live group needs hit targets every frame, but must not advance
        // the stable row count until the group is closed.
        if detail == Detail::Summary && (at < tab.cells.len() || !tab.running.is_empty()) {
            let stable_rows = self.rows;
            let ctx = GroupCtx {
                tab,
                width,
                height,
                pics,
                pic_rev,
            };
            self.group(at, tab.cells.len() - at, tab.running.last(), &ctx);
            self.rows = stable_rows;
        }
        let live = self.lines.len();
        if !tab.thinking().is_empty() {
            self.lines.extend(cell::reasoning(tab.thinking(), detail));
        }
        if tab.streaming() {
            self.lines.extend(tail(tab, width, height));
        }
        if detail != Detail::Summary
            && let Some(running) = tab.running.last()
        {
            self.lines.extend(running.lines(width, detail, frame));
        }
        self.heights
            .extend(line_heights(&self.lines[live..], width));
    }

    /// A success group: its heading on one line, then the calls the user
    /// opened on their own rows under it. `starts` and `spans` get one entry
    /// per member; a member with rows of its own is the one a click on
    /// those rows finds.
    fn group(
        &mut self,
        from: usize,
        count: usize,
        running: Option<&super::cell::Running>,
        ctx: &GroupCtx<'_>,
    ) {
        let cells = &ctx.tab.cells[from..from + count];
        let start = self.rows;
        let first = self.lines.len();
        let head = cell::activity(cells, running, ctx.width);
        self.lines.extend(head);
        let head_heights = line_heights(&self.lines[first..], ctx.width);
        let head_rows: usize = head_heights.iter().map(|&h| usize::from(h)).sum();
        self.heights.extend(head_heights);
        self.starts.extend(std::iter::repeat_n(start, count));
        let base = self.spans.len();
        self.spans.extend(std::iter::repeat_n((start, 0), count));
        let mut row = start + head_rows;
        for (index, cell) in cells.iter().enumerate() {
            let cache_idx = from + index;
            let (is_open, render_detail) = match cell {
                Cell::Exec(exec) => (ctx.tab.exec_is_open(exec), Detail::Light),
                Cell::Reasoning(_) => (ctx.tab.cell_is_open(cache_idx), Detail::Full),
                _ => continue,
            };
            if !is_open {
                continue;
            }
            let valid = self.cache[cache_idx]
                .as_ref()
                .is_some_and(|c| c.detail == render_detail && c.open);
            if !valid {
                self.cache[cache_idx] = Some(render_cached_cell(
                    cell,
                    ctx.width,
                    ctx.height,
                    render_detail,
                    true,
                    ctx.pics,
                    ctx.pic_rev,
                ));
            }
            let cached = self.cache[cache_idx].as_ref().unwrap();
            self.lines.extend(cached.lines.iter().cloned());
            self.heights.extend_from_slice(&cached.heights);
            self.spans[base + index] = (row, cached.span_len);
            row += cached.total_rows;
        }
        self.rows = row;
    }
}

struct GroupCtx<'a> {
    tab: &'a Tab,
    width: u16,
    height: Option<u16>,
    pics: Option<&'a pictures::Pictures>,
    pic_rev: usize,
}

/// The level an execution is drawn at: a call opened on its own shows the
/// light part whatever the global level; full stays full.
fn detail_of(detail: Detail, open: bool) -> Detail {
    match (detail, open) {
        (Detail::Full, _) | (_, false) => detail,
        (_, true) => Detail::Light,
    }
}

#[cfg(test)]
mod todo_strip_tests {
    use super::*;

    fn item(status: &str, phase: Option<&str>) -> TodoItem {
        TodoItem {
            id: 1,
            text: String::new(),
            status: status.to_owned(),
            phase: phase.map(str::to_owned),
            notes: None,
        }
    }

    fn text(items: &[TodoItem], width: usize) -> String {
        todo_strip(items, width)
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn strip_gives_up_names_then_dots_as_the_width_shrinks() {
        let items = [
            item("done", Some("调研")),
            item("done", Some("调研")),
            item("done", Some("调研")),
            item("done", Some("实现")),
            item("in_progress", Some("实现")),
            item("pending", Some("实现")),
            item("pending", Some("验证")),
            item("pending", Some("验证")),
        ];
        assert_eq!(text(&items, 25), "调研 ●●● 实现 ●◐○ 验证 ○○");
        assert_eq!(text(&items, 15), "●●● 实现 ●◐○ ○○");
        assert_eq!(text(&items, 12), "实现 ●◐○ 4/8");
        assert_eq!(text(&items, 11), "4/8");
    }

    #[test]
    fn strip_without_phases_ends_with_the_count() {
        let items = [
            item("done", None),
            item("in_progress", None),
            item("pending", None),
        ];
        assert_eq!(text(&items, 7), "●◐○ 1/3");
        assert_eq!(text(&items, 6), "1/3");
    }
}
