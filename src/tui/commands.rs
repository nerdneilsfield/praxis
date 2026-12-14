use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Clear, List, ListItem},
};

use super::theme;

const COMMANDS: &[(&str, &str)] = &[
    ("/help", "show commands"),
    ("/status", "show session and daemon"),
    ("/doctor", "diagnose local setup"),
    ("/version", "show Praxis version"),
    ("/quit", "exit Praxis"),
    ("/exit", "exit Praxis"),
    ("/copy", "copy latest reply"),
    ("/revert", "revert last change"),
    ("/fork", "fork this session"),
    ("/new", "start new session"),
    ("/sessions", "browse sessions"),
    ("/resume", "resume a session"),
    ("/cancel", "cancel the active turn"),
    ("/diff", "show git changes"),
    ("/mcp", "show MCP servers"),
    ("/skills", "list skills"),
    ("/config", "show configuration"),
    ("/trust", "show workspace trust"),
    ("/login", "sign in"),
    ("/logout", "sign out · provider"),
    ("/auth status", "show auth status"),
    ("/model", "choose model"),
    ("/models", "list models"),
    ("/effort", "set effort"),
    ("/usage", "show usage"),
    ("/context", "show context"),
    ("/steer", "add to the running turn · <text>"),
    ("/redirect", "cancel and start over · <text>"),
    ("/requeue", "queue a pending message again · <seq>"),
    ("/pin", "pin a message · <seq>"),
    ("/unpin", "unpin a message · <seq>"),
    ("/fold", "fold tool results · optional sequence"),
    ("/unfold", "restore tool results"),
    ("/compact", "compact context"),
    ("/reload", "reload configuration"),
    ("/distill", "extract a script or skill"),
    ("/refine", "refine session"),
];

/// Commands that cannot run without an argument: completion leaves the cursor
/// after a space instead of submitting.
pub(super) fn takes_argument(name: &str) -> bool {
    matches!(
        name,
        "/steer" | "/redirect" | "/requeue" | "/pin" | "/unpin" | "/distill"
    )
}

pub(super) fn matches(input: &str) -> Vec<(&'static str, &'static str)> {
    COMMANDS
        .iter()
        .copied()
        .filter(|(command, _)| command.starts_with(input))
        .collect()
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    items: &[(&str, &str)],
    selected: usize,
) -> (Rect, usize) {
    let height = (items.len() as u16).min(8).min(area.height);
    let rows = items.iter().map(|(command, description)| {
        ListItem::new(Line::from(vec![
            Span::styled(format!("{command:<14}"), theme::ACCENT),
            Span::styled(*description, theme::MUTED),
        ]))
    });
    let rect = Rect::new(area.x, area.bottom() - height, area.width, height);
    frame.render_widget(Clear, rect);
    let list = List::new(rows)
        .style(Style::default().bg(theme::PANEL))
        .highlight_symbol(" › ")
        .highlight_style(Style::default().bg(theme::SELECT));
    let mut state = ratatui::widgets::ListState::default().with_selected(Some(selected));
    frame.render_stateful_widget(list, rect, &mut state);
    (rect, state.offset())
}
