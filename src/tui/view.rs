//! Drawing. The bottom area is planned from the state, then painted; the
//! full-screen views and the full-screen layout are painted by `fullscreen`.

use super::{
    app::{App, JobStatus},
    cell::{self, Cell, Detail},
    commands, list, markdown, pictures,
    popup::{self, Ask, ConfirmKind, Entry, Pager, PagerSource, Picker, PickerKind, Popup},
    state::{CatchUp, End, Link, Tab},
    term::Term,
    theme,
};
use crate::{
    images::ImageRef,
    refine::visible,
    todo::{self, TodoItem},
};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Rect, Size},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Widget},
};
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

const MAX_LIVE: u16 = 12;
const TODO_PANEL_MIN: u16 = 96;
const TODO_PANEL_WIDTH: u16 = 30;
/// Columns the todo strip may take in the info bar.
const TODO_STRIP_INLINE: usize = 32;
const MAX_POPUP: u16 = 14;
const OVERVIEW_WIDTH: u16 = 32;
const OVERVIEW_JOBS: usize = 4;
const MAX_PENDING: usize = 5;

/// What the help button says. It starts the hint line.
const HELP: &str = "F1 / ? 帮助";

/// Columns kept empty on each side of the conversation and the input.
const MARGIN: u16 = 2;

/// Where the conversation and the input are in a terminal `total` columns
/// wide: the first column and the width. The full-screen layout centers them;
/// inline mode keeps them at the left.
fn column(app: &App, total: u16) -> (u16, u16) {
    let width = app
        .cfg
        .max_width
        .min(total.saturating_sub(2 * MARGIN))
        .max(1);
    let x = if app.cfg.fullscreen {
        total.saturating_sub(width) / 2
    } else {
        MARGIN
    };
    (x, width)
}

/// The first column and the width of the rows that span the screen: the
/// tab bar and everything below the conversation.
fn row(total: u16) -> (u16, u16) {
    (MARGIN, total.saturating_sub(2 * MARGIN).max(1))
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
    tabs: Line<'static>,
    /// Where each tab's name is on the tab bar: its column and width.
    tab_spots: Vec<(u16, u16)>,
    live: Vec<Line<'static>>,
    live_height: u16,
    pending: Vec<Line<'static>>,
    popup: Vec<Line<'static>>,
    /// The option each popup row shows, when it shows one.
    options: Vec<Option<usize>>,
    /// Rows of the ask text box drawn after `popup`. Zero when there is none.
    ask_box: u16,
    status: Line<'static>,
    info: Line<'static>,
    input_height: u16,
    hint: Line<'static>,
}

pub fn plan(app: &App, size: Size) -> Plan {
    let full = size.width.max(1);
    let (x, width) = column(app, full);
    let (bx, bw) = row(full);
    let limit = size.height.saturating_sub(1).max(3);
    let input_height = app.editor.height(bw, size.height);
    // The tab bar, the status line, the info bar and the hint line.
    let mut room = limit.saturating_sub(input_height + 4);

    let (popup, options, ask_box) = match app.popups.last() {
        Some(Popup::Ask(ask)) => ask_lines(ask, bw, room, size.height),
        _ => (inline_popup(app, bw, room), Vec::new(), 0),
    };
    room = room.saturating_sub(popup.len() as u16 + ask_box);
    let pending = pending_lines(app, bw, usize::from(room));
    room = room.saturating_sub(pending.len() as u16);

    // The full-screen layout shows the live records in the timeline.
    let mut live = Vec::new();
    if !app.cfg.fullscreen {
        if !app.thinking().is_empty() {
            live.extend(cell::reasoning(app.thinking(), app.detail));
        }
        if app.streaming() {
            live.extend(tail(app, width));
        }
        if let Some(running) = &app.running {
            live.extend(running.lines(width, app.detail, app.frame));
        }
    }
    let live_height = live
        .iter()
        .map(|line| cell::height(line, width))
        .sum::<u16>()
        .min(MAX_LIVE.min(room));
    let height =
        1 + live_height + pending.len() as u16 + popup.len() as u16 + ask_box + 3 + input_height;
    let (tabs, tab_spots) = tab_bar(app, bw);
    Plan {
        height,
        x,
        inner: width,
        bx,
        bw,
        tabs,
        tab_spots,
        live,
        live_height,
        pending,
        popup,
        options,
        ask_box,
        status: status_line(app, bw),
        info: info_bar(app, bw),
        input_height,
        hint: hint_line(app, bw),
    }
}

/// The answer that is still being written, as the rest of its card.
fn tail(tab: &Tab, width: u16) -> Vec<Line<'static>> {
    let head = !matches!(tab.cells.last(), Some(Cell::Assistant { .. }));
    cell::answer(tab.tail(), width, head, "")
}

/// Write the records that are not in the scrollback yet and paint the bottom
/// area. `reflow` has been dealt with by the caller.
pub fn paint<W: std::io::Write>(app: &mut App, term: &mut Term<W>) -> std::io::Result<()> {
    let full = term.size().width;
    let (x, width) = column(app, full);
    while app.printed < app.cells.len() {
        let lines = app.cells[app.printed].lines(width, app.detail);
        for chunk in lines.chunks(256) {
            term.insert(&inset(&cell::rows(chunk, width), x, full))?;
        }
        app.printed += 1;
    }
    let plan = plan(app, term.size());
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
    (&plan.tabs).render(Rect::new(area.x + plan.bx, y, plan.bw, 1), buffer);
    y += 1;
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

/// Everything below the conversation, from row `y` on: pending messages,
/// the inline popup, the status line, the info bar, the input and the hints.
fn bottom(app: &mut App, plan: &Plan, area: Rect, mut y: u16, buffer: &mut Buffer) {
    let popup = y + plan.pending.len() as u16;
    app.layout.options = plan
        .options
        .iter()
        .enumerate()
        .filter_map(|(row, option)| option.map(|option| (popup + row as u16, option)))
        .collect();
    for lines in [&plan.pending, &plan.popup] {
        for line in lines {
            line.render(Rect::new(area.x + plan.bx, y, plan.bw, 1), buffer);
            y += 1;
        }
    }
    if plan.ask_box > 0
        && let Some(Popup::Ask(ask)) = app.popups.last_mut()
    {
        let placeholder = if ask.item().text_only() {
            "输入答案"
        } else {
            "其他"
        };
        ask.editor.render(
            Rect::new(area.x + plan.bx, y, plan.bw, plan.ask_box),
            buffer,
            placeholder,
        );
        y += plan.ask_box;
    }
    for line in [&plan.status, &plan.info] {
        line.render(Rect::new(area.x + plan.bx, y, plan.bw, 1), buffer);
        y += 1;
    }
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
    (&plan.hint).render(Rect::new(area.x + plan.bx, y, plan.bw, 1), buffer);
    app.layout.help = Rect::new(area.x + plan.bx, y, Span::raw(HELP).width() as u16, 1);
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

/// One row of tab names, each with its mark, and where each tab is on it. A
/// narrow screen shortens the names.
fn tab_bar(app: &App, width: u16) -> (Line<'static>, Vec<(u16, u16)>) {
    let tabs = app.tabs();
    let names: Vec<String> = tabs
        .iter()
        .map(|tab| {
            tab.name
                .clone()
                .filter(|name| !name.is_empty())
                .or_else(|| tab.title.clone())
                .unwrap_or_else(|| "新会话".to_owned())
        })
        .collect();
    let marks: Vec<Option<&str>> = tabs.iter().map(App::mark).collect();
    let fixed: usize = (0..tabs.len())
        .map(|index| (index + 1).to_string().len() + 1 + marks[index].map_or(0, |_| 2))
        .sum::<usize>()
        + 2 * (tabs.len() - 1);
    let wanted: usize = names
        .iter()
        .map(|name| Span::raw(name.as_str()).width())
        .sum();
    let room = if fixed + wanted <= usize::from(width) {
        usize::MAX
    } else {
        (usize::from(width).saturating_sub(fixed) / tabs.len()).max(2)
    };
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut spots = Vec::new();
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("  "));
        }
        let x = Line::from(spans.clone()).width();
        let name = if Span::raw(name.as_str()).width() > room {
            format!("{}…", take_columns(name, room - 1))
        } else {
            name.clone()
        };
        let style = if index == app.active() {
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
        let end = Line::from(spans.clone()).width();
        spots.push((
            u16::try_from(x).unwrap_or(u16::MAX),
            u16::try_from(end - x).unwrap_or(u16::MAX),
        ));
    }
    let used = Line::from(spans.clone()).width();
    if app.cfg.fullscreen
        && !app.todo.is_empty()
        && let Some(room) = usize::from(width).checked_sub(used + 2)
    {
        let strip = todo_strip(&app.todo, room);
        let strip_width = Line::from(strip.clone()).width();
        if strip_width <= room {
            spans.push(Span::raw(
                " ".repeat(usize::from(width) - used - strip_width),
            ));
            spans.extend(strip);
        }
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
    let fits = |spans: &[Span<'static>]| Line::from(spans.to_vec()).width() <= width;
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

fn status_line(app: &App, width: u16) -> Line<'static> {
    let seconds = app.turn_started.map_or(0, |at| at.elapsed().as_secs());
    let (mark, state, color) = if app.busy {
        let spinner = ["⠋", "⠙", "⠸", "⠴"][app.frame % 4];
        let action = match &app.running {
            Some(running) => format!(
                "执行 {} · {seconds}s",
                cell::language_name(running.language)
            ),
            None if app.turn_id.is_none() => format!("提交中 · {seconds}s"),
            None if app.streaming() => format!("生成 · {seconds}s"),
            None => format!("等待模型 · {seconds}s"),
        };
        (spinner, action, theme::palette().warn)
    } else {
        match (&app.link, app.end) {
            (Link::Connecting, _) => ("●", "连接中".to_owned(), theme::palette().warn),
            (Link::Offline(error), _) => ("●", format!("离线 · {error}"), theme::palette().error),
            (_, Some(End::Cancelled)) => ("●", "已取消".to_owned(), theme::palette().warn),
            (_, Some(End::Failed)) => ("●", "失败".to_owned(), theme::palette().error),
            _ => ("●", "空闲".to_owned(), theme::palette().ok),
        }
    };
    let mut head = vec![
        Span::styled(format!("{mark} "), theme::fg(color)),
        Span::styled(state, theme::fg(color)),
    ];
    if app.busy
        && let Some(who) = &app.woke
    {
        head.push(Span::styled(format!(" · 由 {who} 唤醒"), theme::muted()));
    }
    if let Some(hint) = &app.hint {
        head.push(Span::styled(
            format!(" · {hint}"),
            theme::fg(theme::palette().warn),
        ));
    }
    if app.leader {
        head.push(Span::styled(
            " · ^X: n新建 w关闭 1-9 h/l切换 e编辑 p会话",
            theme::fg(theme::palette().warn),
        ));
    }
    let jobs = app.active_jobs_count();
    if jobs > 0 {
        head.push(Span::styled(
            format!(" · 后台 {jobs}"),
            theme::fg(theme::palette().accent),
        ));
    }
    let pending = app.pending_count();
    if pending > 0 {
        head.push(Span::styled(
            format!(" · {pending} 待交付"),
            theme::fg(theme::palette().violet),
        ));
    }
    if let Some((_, title)) = app.waiting() {
        head.push(Span::styled(
            format!(" · {title} 等待决定 · Ctrl+P"),
            theme::fg(theme::palette().warn),
        ));
    }
    let mut tail = vec![
        part(app.title.clone(), theme::muted(), 1),
        part(
            (app.usage.input + app.usage.output > 0).then(|| {
                let tokens = format!(
                    "↑{} ↓{}",
                    compact(app.usage.input),
                    compact(app.usage.output)
                );
                match app.usage.cached {
                    Some(cached) if app.usage.input > 0 => format!(
                        "{tokens} ⚡{} {}",
                        compact(cached),
                        crate::rpc::format::hit_rate(cached, app.usage.input)
                    ),
                    _ => tokens,
                }
            }),
            theme::muted(),
            2,
        ),
    ];
    // A narrow screen drops the tokens, then the title.
    fit(&mut tail, Line::from(head.clone()).width(), width);
    for (spans, _) in tail {
        if let Some(spans) = spans {
            head.push(Span::styled(" · ", theme::muted()));
            head.extend(spans);
        }
    }
    Line::from(head)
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
            .map(|spans| Line::from(spans.clone()).width() + 3)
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

/// The line above the input: the workspace and its branch, the model and
/// effort, how full the context is and what the session has cost.
fn info_bar(app: &App, width: u16) -> Line<'static> {
    let workspace = &app.cfg.workspace;
    let directory = workspace.file_name().map_or_else(
        || workspace.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let model = match (&app.model, &app.effort) {
        (Some(model), Some(effort)) => format!("{model} · {effort}"),
        (Some(model), None) => model.clone(),
        _ => "未选择模型".to_owned(),
    };
    let window = app.context_window.unwrap_or(app.cfg.context_window) as u64;
    let context = (window > 0).then(|| {
        let used = app.context_tokens.min(window);
        let numbers = format!("{}/{}", compact(app.context_tokens), compact(window));
        if width >= 80 {
            let filled = (used * 8 / window) as usize;
            format!(
                "上下文 {}{} {numbers}",
                "█".repeat(filled),
                "░".repeat(8 - filled)
            )
        } else {
            format!("上下文 {numbers}")
        }
    });
    let ratio = app.context_tokens * 100 / window.max(1);
    let context_color = match ratio {
        0..60 => theme::palette().ok,
        60..85 => theme::palette().warn,
        _ => theme::palette().error,
    };
    let permissions = app.effective_permissions();
    let sandbox = Some(popup::permissions_label(permissions));
    let sandbox_style = match permissions.preset() {
        Some("read-only") => theme::fg(theme::palette().warn),
        Some("auto") => theme::fg(theme::palette().violet),
        Some("full-access") => theme::fg(theme::palette().error).add_modifier(Modifier::BOLD),
        _ => theme::muted(),
    };
    let plan = (app.mode == crate::mode::Mode::Plan).then(|| "plan".to_owned());
    // The full-screen layout shows the strip on the tab bar.
    let strip = if app.cfg.fullscreen || app.todo.is_empty() {
        Vec::new()
    } else {
        todo_strip(&app.todo, TODO_STRIP_INLINE)
    };
    let auto = app.auto.map(|(used, max)| format!("auto {used}/{max}"));
    let mut parts = vec![
        part(
            app.branch.as_ref().map(|branch| format!("⎇ {branch}")),
            theme::fg(theme::palette().violet),
            2,
        ),
        part(Some(model), Style::default(), 0),
        part(sandbox, sandbox_style, 0),
        part(plan, theme::fg(theme::palette().warn), 1),
        part(context, theme::fg(context_color), 1),
        ((!strip.is_empty()).then_some(strip), 1),
        part(auto, theme::fg(theme::palette().violet), 1),
        part(
            app.spent.map(|cost| format!("${cost:.3}")),
            theme::muted(),
            1,
        ),
    ];
    let head = Span::styled(directory, theme::bold());
    fit(&mut parts, head.width(), width);
    let mut spans = vec![head];
    for (index, (part, _)) in parts.into_iter().enumerate() {
        if let Some(part) = part {
            // The branch follows the directory without a dot.
            let gap = if index == 0 { " " } else { " · " };
            spans.push(Span::styled(gap, theme::muted()));
            spans.extend(part);
        }
    }
    cut(Line::from(spans), width)
}

/// The keys that matter now. It starts with the help button.
fn hint_line(app: &App, width: u16) -> Line<'static> {
    let (items, _) = app.menu_items();
    let keys = match app.popups.last() {
        Some(Popup::Confirm(_)) => "y 接受 · n/Esc 拒绝 · PgUp/PgDn 滚动",
        Some(Popup::Ask(ask)) if ask.typing && ask.item().text_only() => {
            "输入答案 · Enter 确定 · Shift+Enter 换行 · Ctrl+E 切换高度 · Esc 拒绝回答"
        }
        Some(Popup::Ask(ask)) if ask.typing => {
            "输入其他答案 · Enter 确定 · Shift+Enter 换行 · Ctrl+E 切换高度 · Esc 放弃输入"
        }
        Some(Popup::Ask(ask)) if ask.item().multi => {
            "↑↓ 移动 · Space 勾选 · Enter 确认本题 · ←→ 换题 · PgUp/PgDn 滚动 · Esc 拒绝回答"
        }
        Some(Popup::Ask(_)) => "↑↓ 移动 · Enter 选择 · ←→ 换题 · PgUp/PgDn 滚动 · Esc 拒绝回答",
        Some(Popup::Todo(todo)) if todo.editing.is_some() => "输入文本 · Enter 保存 · Esc 取消",
        Some(Popup::Todo(_)) => {
            "a 新增 · e/Enter 编辑 · p 阶段 · d 删除 · Space 切换状态 · Shift+↑↓ 移动 · Esc 关闭"
        }
        Some(Popup::Jobs(_)) => "↑↓ 选择 · Esc/q 关闭",
        Some(_) => "↑↓ 选择 · Enter 确认 · Esc 关闭",
        None if !items.is_empty() && app.menu_completing() => {
            "↑↓ 选择 · Tab 补全 · Enter 执行 · Esc 关闭菜单"
        }
        None if !items.is_empty() => "Esc 关闭提示",
        None if app.editor.is_expanded() => "Enter 发送 · Ctrl+E 切换高度 · Esc 收起",
        None if app.busy => "Enter 排队 · Esc 取消回合 · Ctrl+O 详情 · Ctrl+T 记录",
        None => {
            "Enter 发送 · Shift+Enter 换行 · Ctrl+T 记录 · Ctrl+P 会话 · Ctrl+G 看板 · Ctrl+X 标签页"
        }
    };
    let mut spans = vec![
        Span::styled(HELP, theme::accent().add_modifier(Modifier::REVERSED)),
        Span::styled(format!(" · {keys}"), theme::muted()),
    ];
    if app.cfg.fullscreen && app.popups.is_empty() {
        spans.push(Span::styled(" · 滚轮 滚动 · 拖动 复制", theme::muted()));
    }
    cut(Line::from(spans), width)
}

fn compact(tokens: u64) -> String {
    if tokens >= 1000 {
        format!("{:.1}k", tokens as f64 / 1000.0)
    } else {
        tokens.to_string()
    }
}

fn pending_lines(app: &App, width: u16, room: usize) -> Vec<Line<'static>> {
    if app.inbox.is_empty() || room < 3 {
        return Vec::new();
    }
    let shown = app.inbox.len().min(MAX_PENDING).min(room - 1);
    let mut lines = vec![Line::styled(
        format!(
            "待交付 · {}   Ctrl+Z 取回最近一条排队消息 · /requeue <seq>",
            app.inbox.len()
        ),
        theme::muted(),
    )];
    let skipped = app.inbox.len() - shown;
    for item in &app.inbox[skipped..] {
        let mut spans = vec![Span::raw(format!(
            "#{:<5}{:<12}",
            item.seq,
            app.inbox_state(item)
        ))];
        if let Some(origin) = &item.origin {
            spans.push(Span::styled(format!("· {origin}  "), theme::muted()));
        }
        spans.push(Span::raw(
            item.text.lines().next().unwrap_or_default().to_owned(),
        ));
        lines.push(cut(Line::from(spans), width));
    }
    lines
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
fn inline_popup(app: &App, width: u16, room: u16) -> Vec<Line<'static>> {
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
                Span::styled("y 接受", theme::fg(theme::palette().ok)),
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
            picker_lines(picker, room, width)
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
                        Span::raw(item.text.clone()),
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
                    Some(index) => match todo.items.get(*index) {
                        Some(item) if todo.phase_edit && item.id > 0 => {
                            format!("阶段 #{}: ", item.id)
                        }
                        Some(_) if todo.phase_edit => "阶段: ".to_owned(),
                        Some(item) if item.id > 0 => format!("编辑 #{}: ", item.id),
                        _ => "编辑: ".to_owned(),
                    },
                    None => "新增: ".to_owned(),
                };
                lines.push(Line::styled(format!("{label}{text}▏"), theme::selected()));
            }
            lines.push(Line::styled(
                if todo.editing.is_some() {
                    "Enter 保存 · Esc 取消"
                } else {
                    "a 新增 · e/Enter 编辑 · p 阶段 · d 删除 · Space 状态 · Shift+↑↓ 移动 · Esc 关闭"
                },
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
        Some(Popup::Jobs(jobs)) => {
            let rows = app.job_rows();
            let active = rows
                .iter()
                .filter(|row| row.status == JobStatus::Running)
                .count();
            jobs.count.set(rows.len());
            let mut header = vec![Span::styled(
                format!("后台任务 · {}", rows.len()),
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
            let total = rows.len();
            let selected = jobs.selected.min(total.saturating_sub(1));
            let start = selected.saturating_sub(body.saturating_sub(1));
            for (index, row) in rows.iter().enumerate().skip(start).take(body) {
                let (status_text, status_color) = match row.status {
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
                };
                let label = truncate_job_label(&visible(&row.label.replace(['\n', '\r'], " ")), 32);
                let mut spans = vec![
                    Span::raw(if index == selected { "› " } else { "  " }),
                    Span::styled(format!("[{}] ", row.kind), theme::muted()),
                    Span::raw(label),
                    Span::styled(format!("  {status_text}"), theme::fg(status_color)),
                ];
                if let Some(elapsed) = row.elapsed {
                    spans.push(Span::styled(
                        format!(" · {}", countdown(elapsed)),
                        theme::muted(),
                    ));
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
            lines.push(Line::styled("↑↓ 选择 · Esc/q 关闭", theme::muted()));
            lines
        }
        Some(_) => Vec::new(),
        None => {
            let (items, selected) = app.menu_items();
            if items.is_empty() {
                return Vec::new();
            }
            let shown = items.len().min(8);
            let help: Vec<Line<'static>> = commands::help_text(items[selected].0)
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
            let mut lines: Vec<Line<'static>> = items
                .iter()
                .enumerate()
                .skip(start)
                .take(count)
                .map(|(index, (name, text))| {
                    let line = Line::from(vec![
                        Span::styled(format!("{name:<14}"), theme::accent()),
                        Span::styled((*text).to_owned(), theme::muted()),
                    ]);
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
    let max = body.len().saturating_sub(height);
    let mut start = ask.top.get().min(max);
    if ask.follow {
        let rows: Vec<usize> = (0..body.len())
            .filter(|&row| body[row].1 == Some(pick.cursor))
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
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut row = String::new();
        for character in visible(line).chars() {
            let wide = Span::raw(format!("{row}{character}")).width() > usize::from(width);
            if wide && !row.is_empty() {
                rows.push(std::mem::take(&mut row));
            }
            row.push(character);
        }
        rows.push(row);
    }
    rows
}

/// The search line and the rows of the page that holds the selected one, for
/// `size` rows. Both layouts draw this, so they page alike.
fn picker_body(picker: &Picker, size: usize) -> Vec<Line<'static>> {
    let size = size.max(1);
    picker.page.set(size);
    let (entries, at) = picker.entries();
    let mut lines = Vec::new();
    if picker.kind != PickerKind::Schedules {
        lines.push(if picker.filter.is_empty() {
            Line::styled("搜索: 输入即可搜索", theme::muted())
        } else {
            Line::from(vec![
                Span::styled("搜索: ", theme::muted()),
                Span::raw(format!("{}▏", picker.filter)),
            ])
        });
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
                spans.extend(row.line.spans.clone());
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
    if picker.kind == PickerKind::Schedules {
        "↑↓ 选择 · PgUp/PgDn 翻页 · d 删除 · Esc 关闭"
    } else {
        "↑↓ 选择 · PgUp/PgDn 翻页 · Enter 确认 · Esc 关闭"
    }
}

fn picker_lines(picker: &Picker, room: usize, _width: u16) -> Vec<Line<'static>> {
    let search = usize::from(picker.kind != PickerKind::Schedules);
    let mut lines = picker_body(picker, room.saturating_sub(2 + search));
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
    if app.board.is_some() {
        board(app, area, frame.buffer_mut());
        return;
    }
    if !app.popups.last().is_some_and(Popup::fullscreen) {
        screen(app, area, frame.buffer_mut());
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
    let buffer = frame.buffer_mut();
    let lines = match app.popups.last() {
        Some(Popup::Pager(pager)) => match &pager.source {
            PagerSource::Transcript => Some(transcript(app, width)),
            PagerSource::Lines(lines) => Some(lines.clone()),
        },
        _ => None,
    };
    match app.popups.last_mut() {
        Some(Popup::Pager(pager)) => {
            let lines = lines.unwrap_or_default();
            let total = draw_pager(pager, &lines, page, None, buffer);
            header(buffer, area, &format!("{} · {total} 行", pager.title));
            footer(
                buffer,
                area,
                "q/Esc 关闭 · ↑↓/PgUp/PgDn 滚动 · ←→ 横向 · g/G 首尾",
            );
        }
        Some(Popup::Picker(picker)) => {
            let lines = picker_body(
                picker,
                usize::from(body.height)
                    .saturating_sub(usize::from(picker.kind != PickerKind::Schedules)),
            );
            Paragraph::new(lines).render(body, buffer);
            header(
                buffer,
                area,
                &format!("{} · {}", picker.title, picker_status(picker)),
            );
            footer(buffer, area, picker_hint(picker));
        }
        _ => {}
    }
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

/// The todo list beside the timeline in the full-screen layout. With phases
/// each phase is a heading line that opens or closes its items. Returns the
/// rows of the headings.
fn todo_panel(app: &App, area: Rect, buffer: &mut Buffer) -> Vec<(Rect, String)> {
    let done = app.todo.iter().filter(|item| item.status == "done").count();
    let mut lines = vec![Line::from(vec![
        Span::styled("Todo", theme::bold()),
        Span::styled(format!(" · {done}/{}", app.todo.len()), theme::muted()),
    ])];
    lines.push(Line::styled(
        "─".repeat(usize::from(area.width)),
        theme::muted(),
    ));
    let item_line = |item: &TodoItem, indent: &'static str| {
        cut(
            Line::from(vec![
                Span::raw(indent),
                Span::styled(todo_icon(&item.status), todo_color(&item.status)),
                Span::styled(format!("{} ", item.id), theme::muted()),
                Span::raw(item.text.clone()),
            ]),
            area.width,
        )
    };
    let mut heads = Vec::new();
    if app.todo.iter().all(|item| item.phase.is_none()) {
        lines.extend(app.todo.iter().map(|item| item_line(item, "")));
    } else {
        let phases = todo::phases(&app.todo);
        let current = todo::current_phase(&phases);
        for (at, phase) in phases.iter().enumerate() {
            let open = app.todo_expanded(phase.name);
            let style = if current == Some(at) {
                theme::bold()
            } else {
                Style::default()
            };
            let row = area.y + lines.len() as u16;
            if row < area.bottom() {
                heads.push((Rect::new(area.x, row, area.width, 1), phase.name.to_owned()));
            }
            lines.push(cut(
                Line::styled(
                    format!(
                        "{} {} {}/{}",
                        if open { "▾" } else { "▸" },
                        if phase.name.is_empty() {
                            "其他"
                        } else {
                            phase.name
                        },
                        phase.done(),
                        phase.items.len()
                    ),
                    style,
                ),
                area.width,
            ));
            if open {
                lines.extend(phase.items.iter().map(|item| item_line(item, "  ")));
            }
        }
    }
    Paragraph::new(lines).render(area, buffer);
    heads
}

/// The full-screen layout: the tab bar, the conversation as a timeline that
/// scrolls, and below it what the inline mode has at the bottom.
fn screen(app: &mut App, area: Rect, buffer: &mut Buffer) {
    let plan = plan(app, area.as_size());
    let below = plan.height - 1;
    (&plan.tabs).render(Rect::new(area.x + plan.bx, area.y, plan.bw, 1), buffer);
    app.layout.tabs = plan
        .tab_spots
        .iter()
        .enumerate()
        .map(|(index, &(x, width))| (Rect::new(area.x + plan.bx + x, area.y, width, 1), index))
        .collect();
    let height = area.height.saturating_sub(1 + below);
    let show_todo = !app.todo.is_empty() && area.width >= TODO_PANEL_MIN;
    let todo_area = show_todo.then(|| {
        let width = TODO_PANEL_WIDTH;
        (
            Rect::new(
                area.x + area.width.saturating_sub(width + MARGIN),
                area.y + 1,
                width,
                height,
            ),
            Rect::new(
                area.x,
                area.y + 1,
                area.width.saturating_sub(width + MARGIN + 1),
                height,
            ),
        )
    });
    let left = todo_area.map_or(
        Rect::new(area.x, area.y + 1, area.width, height),
        |(_, left)| left,
    );
    let first = (area.x + plan.x).max(left.x);
    let last = (area.x + plan.x + plan.inner).min(left.right().saturating_sub(MARGIN));
    let body = Rect::new(first, left.y, last.saturating_sub(first), height);
    let mut slots = Vec::new();
    let mut reply = None;
    let lines = records(
        app,
        body.width,
        app.detail,
        app.frame,
        Some((&mut slots, &mut reply)),
    );
    let jump = std::mem::take(&mut app.jump_reply)
        .then_some(reply)
        .flatten();
    draw_pager(&mut app.timeline, &lines, body, jump, buffer);
    app.layout.timeline = body;
    app.layout.cells = symbols(buffer, body);
    if let Some((from, to)) = app.selection() {
        for y in from.y..=to.y {
            let start = if y == from.y { from.x } else { body.left() };
            let end = if y == to.y { to.x + 1 } else { body.right() };
            for x in start..end {
                buffer[(x, y)].set_style(Style::new().add_modifier(Modifier::REVERSED));
            }
        }
    }
    draw_images(app, &lines, &slots, body, buffer);
    if let Some((panel, _)) = todo_area {
        let divider = panel.x.saturating_sub(1);
        for y in panel.y..panel.bottom() {
            Line::styled("│", theme::muted()).render(Rect::new(divider, y, 1, 1), buffer);
        }
        let heads = todo_panel(app, panel, buffer);
        app.layout.todo_heads = heads;
    } else {
        app.layout.todo_heads.clear();
    }
    overview(app, body, left.right().saturating_sub(MARGIN), buffer);
    bottom(app, &plan, area, body.bottom(), buffer);
}

/// The floating Overview: running background work, the tokens used and the
/// changed lines. It sits in the free space right of the conversation when
/// there is room (up to `limit`), else over the top right of the conversation.
fn overview(app: &App, body: Rect, limit: u16, buffer: &mut Buffer) {
    let jobs: Vec<_> = app
        .job_rows()
        .into_iter()
        .filter(|job| job.status == JobStatus::Running)
        .collect();
    let (added, removed) = app.changes.unwrap_or_default();
    if jobs.is_empty() && added + removed == 0 {
        return;
    }
    let beside = limit > body.right() + OVERVIEW_WIDTH;
    if !beside && body.width < 2 * OVERVIEW_WIDTH {
        return;
    }
    let width = OVERVIEW_WIDTH.min(body.width);
    let inner = width.saturating_sub(2);
    let mut lines = Vec::new();
    for job in jobs.iter().take(OVERVIEW_JOBS) {
        lines.push(cut(
            Line::from(vec![
                Span::styled("● ", theme::fg(theme::palette().accent)),
                Span::raw(format!(
                    "{} {}",
                    job.kind,
                    visible(&job.label.replace(['\n', '\r'], " "))
                )),
            ]),
            inner,
        ));
    }
    if jobs.len() > OVERVIEW_JOBS {
        lines.push(Line::styled(
            format!("… 另有 {} 个", jobs.len() - OVERVIEW_JOBS),
            theme::muted(),
        ));
    }
    lines.push(Line::styled(
        format!(
            "↑{} ↓{}",
            compact(app.usage.input),
            compact(app.usage.output)
        ),
        theme::muted(),
    ));
    if added + removed > 0 {
        lines.push(Line::from(vec![
            Span::styled(format!("+{added}"), theme::fg(theme::palette().ok)),
            Span::raw(" "),
            Span::styled(format!("-{removed}"), theme::fg(theme::palette().error)),
        ]));
    }
    let height = (lines.len() as u16 + 2).min(body.height);
    let x = if beside {
        limit - width
    } else {
        body.right() - width
    };
    let rect = Rect::new(x, body.y, width, height);
    Clear.render(rect, buffer);
    Paragraph::new(lines)
        .block(
            Block::bordered()
                .border_style(theme::muted())
                .title(Span::styled("Overview", theme::bold())),
        )
        .render(rect, buffer);
}

/// The symbols of `area`, row by row, for copying. The cell behind a wide
/// character and the bar of a card are left empty.
fn symbols(buffer: &Buffer, area: Rect) -> Vec<Vec<String>> {
    (area.top()..area.bottom())
        .map(|y| {
            let mut row = Vec::new();
            let mut x = area.left();
            while x < area.right() {
                let symbol = buffer[(x, y)].symbol().to_owned();
                let wide = Span::raw(symbol.as_str()).width() > 1;
                row.push(symbol);
                if wide && x + 1 < area.right() {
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
        })
        .collect()
}

fn header(buffer: &mut Buffer, area: Rect, text: &str) {
    Line::styled(text.to_owned(), theme::bold())
        .render(Rect::new(area.x, area.y, area.width, 1), buffer);
}

fn footer(buffer: &mut Buffer, area: Rect, text: &str) {
    Line::styled(text.to_owned(), theme::muted())
        .render(Rect::new(area.x, area.bottom() - 1, area.width, 1), buffer);
}

/// Everything of the conversation, in full.
fn transcript(app: &App, width: u16) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = app
        .cells
        .iter()
        .flat_map(|cell: &Cell| cell.lines(width, Detail::Full))
        .collect();
    if !app.thinking().is_empty() {
        lines.extend(cell::reasoning(app.thinking(), Detail::Full));
    }
    if app.streaming() {
        lines.extend(tail(app, width));
    }
    if let Some(running) = &app.running {
        lines.extend(running.lines(width, Detail::Full, app.frame));
    }
    lines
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
    buffer: &mut Buffer,
) -> usize {
    let heights = line_heights(lines, body.width);
    let total: usize = heights.iter().map(|h| usize::from(*h)).sum();
    let max = total.saturating_sub(usize::from(body.height));
    if let Some(line) = jump {
        pager.scroll = heights[..line].iter().map(|h| usize::from(*h)).sum();
    }
    let top = pager.scroll.min(max);
    pager.max = max;
    pager.scroll = if top == max { usize::MAX } else { top };
    let mut row = 0usize;
    let mut y = 0u16;
    for (line, rows) in lines.iter().zip(&heights) {
        let rows = *rows;
        if row + usize::from(rows) <= top {
            row += usize::from(rows);
            continue;
        }
        let tmp_area = Rect::new(0, 0, body.width, rows);
        let mut tmp = Buffer::empty(tmp_area);
        cell::draw_line(line, tmp_area, &mut tmp, Some(pager.left));
        for source in top.saturating_sub(row)..usize::from(rows) {
            if y >= body.height {
                return total;
            }
            for x in 0..body.width {
                buffer[(body.x + x, body.y + y)] = tmp[(x, source as u16)].clone();
            }
            y += 1;
        }
        row += usize::from(rows);
    }
    total
}

fn line_heights(lines: &[Line<'static>], width: u16) -> Vec<u16> {
    lines
        .iter()
        .map(|line| {
            if markdown::is_code(line) {
                1
            } else {
                cell::height(line, width)
            }
        })
        .collect()
}

/// Draw the images whose rows are all on screen. `slots` has the index of the
/// first of the rows kept for each image in `lines`.
fn draw_images(
    app: &mut App,
    lines: &[Line<'static>],
    slots: &[(usize, ImageRef)],
    body: Rect,
    buffer: &mut Buffer,
) {
    if slots.is_empty() {
        app.pictures.frame_done();
        return;
    }
    let heights = line_heights(lines, body.width);
    let top = app.timeline.scroll.min(app.timeline.max);
    for (index, image) in slots {
        let start = heights[..*index]
            .iter()
            .map(|h| usize::from(*h))
            .sum::<usize>();
        let end = start + usize::from(pictures::ROWS);
        if start < top || end > top + usize::from(body.height) {
            continue;
        }
        let area = Rect::new(
            body.x + 5,
            body.y + u16::try_from(start - top).unwrap_or_default(),
            body.width.saturating_sub(5),
            pictures::ROWS,
        );
        app.pictures.draw(image, area, buffer);
    }
    app.pictures.frame_done();
}

// ---- the board --------------------------------------------------------------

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
            "看板 · {} 个会话{}",
            board
                .rows
                .iter()
                .filter(|row| row.session.is_some())
                .count(),
            if board.grid {
                format!(" · 分格 {}/{}", board.marked.len(), super::board::GRID)
            } else {
                String::new()
            }
        ),
    );

    // The sessions.
    let start = board
        .selected
        .saturating_sub(usize::from(left.height).saturating_sub(1));
    let lines: Vec<Line> = board
        .rows
        .iter()
        .enumerate()
        .skip(start)
        .take(usize::from(left.height))
        .map(|(index, row)| {
            let line = cut(board_row(app, board, row), left.width);
            if index == board.selected {
                line.style(theme::selected())
            } else {
                line
            }
        })
        .collect();
    Paragraph::new(lines).render(left, buffer);
    for y in body.y..body.bottom() {
        Line::styled("│", theme::muted()).render(Rect::new(left.right(), y, 1, 1), buffer);
    }

    // Their progress.
    if board.answering {
        let question = board
            .current()
            .and_then(|session| app.showing(session))
            .and_then(|tab| tab.questions.last());
        let mut lines = Vec::new();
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
    let line = match (&board.input, board.answering) {
        (Some((tell, editor)), _) => Line::from(vec![
            Span::styled(
                match tell {
                    super::board::Tell::Message => "消息 (queue) › ",
                    super::board::Tell::Steer => "补充 (steer) › ",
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
                "↑↓ 选择 · Enter 打开 · m 消息 · s 补充 · x 取消 · a 回答 · Tab 分格 · 空格 勾选 · Esc 返回",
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
    let children = board
        .rows
        .iter()
        .filter(|other| {
            other
                .session
                .as_ref()
                .is_some_and(|other| other.parent.as_deref() == Some(session.id.as_str()))
        })
        .count();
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
fn row_state(app: &App, session: &crate::history::BoardSession) -> (String, ratatui::style::Color) {
    let id = session.id.as_str();
    if app.is_waiting(id) {
        return ("等待决定".into(), theme::palette().warn);
    }
    if let Some(live) = app.live(id) {
        let seconds = live.since.elapsed().as_secs();
        let action = match app.showing(id) {
            Some(tab) if tab.running.is_some() => format!(
                "执行 {}",
                cell::language_name(tab.running.as_ref().map_or("", |running| running.language))
            ),
            Some(tab) if tab.streaming() => "生成".to_owned(),
            Some(_) => "等待模型".to_owned(),
            None => "运行中".to_owned(),
        };
        return (format!("{action} · {seconds}s"), theme::palette().warn);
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
    let title = board
        .rows
        .iter()
        .find_map(|row| {
            row.session
                .as_ref()
                .filter(|item| item.id == session)
                .map(|item| session_label(item.name.as_deref(), &item.title))
        })
        .unwrap_or_default();
    let head = Line::from(vec![
        Span::styled(title.chars().take(40).collect::<String>(), theme::bold()),
        Span::styled(
            format!("  {}", &session[..session.len().min(8)]),
            theme::muted(),
        ),
    ]);
    cut(head, pane.width).render(Rect::new(pane.x, pane.y, pane.width, 1), buffer);
    let mut top = pane.y + 1;
    if let Some(catch_up) = app.catch_up(session) {
        for line in catch_up_lines(&catch_up) {
            cut(line, pane.width).render(Rect::new(pane.x, top, pane.width, 1), buffer);
            top += 1;
        }
    }
    let rest = Rect::new(pane.x, top, pane.width, pane.bottom().saturating_sub(top));
    let mut lines = match app.showing(session) {
        Some(tab) => records(tab, rest.width, app.detail, app.frame, None),
        None => vec![Line::styled("读取中…", theme::muted())],
    };
    // Only the last rows are kept, so the scroll fits in a u16.
    let mut total = 0;
    let first = lines
        .iter()
        .rposition(|l| {
            total += usize::from(cell::height(l, rest.width));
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

/// Where the full-screen layout gets the rows kept for images and the line of
/// the latest reply.
type Full<'a> = (&'a mut Vec<(usize, ImageRef)>, &'a mut Option<usize>);

/// The records of a tab as the scrollback has them, and what is live. The
/// full-screen layout also gets the rows kept for images and the index of the
/// line where the latest reply starts, or else the last message of the user.
fn records(
    tab: &Tab,
    width: u16,
    detail: Detail,
    frame: usize,
    mut full: Option<Full>,
) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let (mut head, mut user) = (None, None);
    for cell in &tab.cells {
        match cell {
            Cell::Assistant { head: true, .. } => head = Some(lines.len()),
            Cell::User { .. } => user = Some(lines.len()),
            _ => {}
        }
        lines.extend(cell.lines(width, detail));
        // The full-screen layout keeps free rows below a message for its images.
        if let (Some((slots, _)), Cell::User { images, .. }) = (full.as_mut(), cell) {
            for image in images {
                slots.push((lines.len(), image.clone()));
                lines.extend((0..pictures::ROWS).map(|_| Line::raw("")));
            }
        }
    }
    if let Some((_, reply)) = full {
        *reply = head.or(user);
    }
    if !tab.thinking().is_empty() {
        lines.extend(cell::reasoning(tab.thinking(), detail));
    }
    if tab.streaming() {
        lines.extend(tail(tab, width));
    }
    if let Some(running) = &tab.running {
        lines.extend(running.lines(width, detail, frame));
    }
    lines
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
