use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Clear, List, ListItem},
};

use super::theme;
use crate::{ControlOp, Result, TurnOp};

/// What a line typed in the input box asks for. A line is a message unless
/// its first word is a known command; a known command with bad arguments is
/// a usage error, never a message.
pub(super) enum Input {
    Turn(TurnOp),
    Control(ControlOp),
    /// A command that only reads: `/models`, `/model`, `/effort`, `/usage`
    /// and `/context`.
    Query,
}

impl Input {
    pub(super) fn is_message(&self) -> bool {
        matches!(self, Self::Turn(TurnOp::Message(_)))
    }
}

pub(super) fn parse(input: &str) -> Result<Input> {
    let text = input.trim();
    if text.is_empty() {
        return Err("empty message".into());
    }
    let (name, arg) = text
        .split_once(char::is_whitespace)
        .map_or((text, ""), |(name, arg)| (name, arg.trim()));
    let bare = |input| {
        if arg.is_empty() {
            Ok(input)
        } else {
            Err(format!("usage: {name}").into())
        }
    };
    let seq = |usage: &str| {
        arg.parse::<i64>()
            .ok()
            .filter(|seq| *seq >= 0)
            .ok_or_else(|| format!("usage: {usage}"))
    };
    let optional = || (!arg.is_empty()).then(|| arg.to_owned());
    match name {
        "/models" | "/usage" | "/context" => bare(Input::Query),
        "/model" | "/effort" if arg.is_empty() => Ok(Input::Query),
        "/model" => Ok(Input::Control(ControlOp::SetModel(arg.to_owned()))),
        "/effort" => Ok(Input::Control(ControlOp::SetEffort(arg.to_owned()))),
        "/reload" => bare(Input::Control(ControlOp::Reload {})),
        "/unfold" => bare(Input::Control(ControlOp::Unfold {})),
        "/compact" => bare(Input::Turn(TurnOp::Compact {})),
        "/fold" if arg.is_empty() => Ok(Input::Control(ControlOp::Fold { through: None })),
        "/fold" => Ok(Input::Control(ControlOp::Fold {
            through: Some(seq("/fold [seq]")?),
        })),
        "/pin" => Ok(Input::Control(ControlOp::Pin(seq("/pin <seq>")?))),
        "/unpin" => Ok(Input::Control(ControlOp::Unpin(seq("/unpin <seq>")?))),
        "/distill" => Ok(Input::Turn(TurnOp::Distill {
            goal: optional().ok_or("usage: /distill <goal>")?,
        })),
        "/refine" => match arg {
            "" => Ok(Input::Turn(TurnOp::Refine { global: false })),
            "global" => Ok(Input::Turn(TurnOp::Refine { global: true })),
            _ => Err("usage: /refine [global]".into()),
        },
        _ => Ok(Input::Turn(TurnOp::Message(input.to_owned()))),
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_commands_parse_as_documented() {
        let parse = |input| parse(input).unwrap();
        assert!(matches!(
            parse("/fold"),
            Input::Control(ControlOp::Fold { through: None })
        ));
        assert!(matches!(
            parse("/fold 20"),
            Input::Control(ControlOp::Fold { through: Some(20) })
        ));
        assert!(matches!(
            parse("/unfold"),
            Input::Control(ControlOp::Unfold {})
        ));
        assert!(matches!(
            parse("/pin 12"),
            Input::Control(ControlOp::Pin(12))
        ));
        assert!(matches!(
            parse("/unpin 12"),
            Input::Control(ControlOp::Unpin(12))
        ));
        assert!(matches!(parse("/compact"), Input::Turn(TurnOp::Compact {})));
        assert!(matches!(
            parse("/reload"),
            Input::Control(ControlOp::Reload {})
        ));
        assert!(matches!(
            parse("/refine"),
            Input::Turn(TurnOp::Refine { global: false })
        ));
        assert!(matches!(
            parse("/refine global"),
            Input::Turn(TurnOp::Refine { global: true })
        ));
        assert!(matches!(parse("/model"), Input::Query));
        assert!(matches!(
            parse("/model fast"),
            Input::Control(ControlOp::SetModel(name)) if name == "fast"
        ));
        assert!(matches!(
            parse("/effort high"),
            Input::Control(ControlOp::SetEffort(level)) if level == "high"
        ));
        assert!(matches!(
            parse(" /distill speed up \n"),
            Input::Turn(TurnOp::Distill { goal }) if goal == "speed up"
        ));
    }

    #[test]
    fn messages_keep_their_text_and_bad_arguments_are_usage_errors() {
        for text in [
            "  indented\nsecond line\n",
            "/unknown word",
            "fold the laundry ",
        ] {
            assert!(
                matches!(parse(text).unwrap(), Input::Turn(TurnOp::Message(sent)) if sent == text)
            );
        }
        for text in ["", " \n\t"] {
            assert!(parse(text).is_err(), "{text:?}");
        }
        for text in [
            "/fold abc",
            "/fold -1",
            "/distill",
            "/distill  ",
            "/pin x",
            "/pin",
            "/unpin 1 2",
            "/models now",
            "/refine local",
        ] {
            let error = parse(text).err().unwrap_or_else(|| panic!("{text}"));
            assert!(error.to_string().starts_with("usage: /"), "{text}: {error}");
        }
    }
}
