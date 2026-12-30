//! Slash commands. The terminal parses them; the daemon only receives
//! structured operations.

use super::{list, popup, theme};
use crate::{
    ControlOp, Result, TurnOp, auth::AuthCommand, config::Permissions, schedule::ScheduleKind,
};
use ratatui::text::{Line, Span};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Query {
    Usage,
    Artifacts(String),
    TurnDiff(String),
    Worktree(String),
    Recap(String),
    Compactions,
    Context,
    Goal,
    Config,
    Skills,
    Mcp,
    Doctor,
    Status,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InboxTarget {
    /// `<text>`
    Text(String),
    /// `<seq>` or `#<seq>`: operate on a pending message by seq.
    Seq(i64),
    /// `#<seq> <text>`: replace a pending message with new text.
    Replace { seq: i64, text: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DropTarget {
    Latest,
    Seq(i64),
    All,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BtwCommand {
    Open,
    Clear,
    Fork(Option<String>),
    Ask(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MemoryCommand {
    List,
    Mode(String),
    Search(String),
    Add {
        global: bool,
        title: String,
        content: String,
    },
    Pin {
        id: String,
        pinned: bool,
    },
    Delete(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PortsCommand {
    List,
    Forward { port: u16, label: Option<String> },
    Close(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HandoffCommand {
    Create {
        through_seq: Option<i64>,
        before: Option<i64>,
        after: Option<i64>,
        files: Vec<String>,
        format: Option<crate::rpc::types::HandoffFormat>,
        note: Option<String>,
        output: Option<String>,
    },
    Open {
        through_seq: Option<i64>,
        before: Option<i64>,
        after: Option<i64>,
        files: Vec<String>,
        format: Option<crate::rpc::types::HandoffFormat>,
        note: Option<String>,
        output: Option<String>,
        target: Option<String>,
    },
    Show {
        handoff_id: String,
        output: Option<String>,
    },
}

pub enum ExternalCommand {
    List {
        source: String,
    },
    Open {
        source: String,
        id: String,
    },
    Import {
        source: String,
        id: String,
        workspace: Option<String>,
        resume: bool,
    },
}

pub enum Command {
    Images(Option<crate::config::ImageMode>),
    Sidebar(String),
    /// Text for the model.
    Message(String),
    Turn(TurnOp),
    Control(ControlOp),
    Steer(InboxTarget),
    Redirect(InboxTarget),
    Outline,
    Messages,
    Sources,
    Rewind,
    Timeline,
    Source(i64),
    Jump(usize),
    Find(String),
    Search(crate::rpc::types::SearchScope, String),
    SearchForum(String),
    /// `/queue` with no args opens the queue panel.
    QueueOpen,
    /// `/queue #<seq> <text>`: edit a pending item in-place.
    QueueEdit {
        seq: i64,
        text: String,
    },
    /// `/requeue <seq> [text]`
    Requeue {
        seq: i64,
        text: Option<String>,
    },
    Dequeue(Option<i64>),
    Drop(DropTarget),
    Query(Query),
    Settings,
    Auth(AuthCommand),
    /// `/login` without a provider: choose one.
    Login,
    /// `/model` without a name: choose one.
    Models {
        refresh: bool,
    },
    /// `/effort` without a level: show it.
    Effort,
    Palette,
    Help,
    Version,
    Quit,
    New,
    Close,
    Board,
    Sessions(bool),
    Bots,
    /// `/archive [会话 ID]`
    Archive(Option<String>),
    /// `/unarchive [会话 ID]`
    Unarchive(Option<String>),
    /// `/agent [profile]`
    Agent(Option<String>),
    /// `/fork [prompt]`
    Fork(Option<String>),
    /// `/btw [clear|new|<question>]`
    Btw(BtwCommand),
    Cancel,
    Copy,
    /// `/expand [n]`: the light view of the nth latest execution.
    Expand(usize),
    Diff(Option<String>),
    /// `/turn-review <备注>`: leave a review note on the latest turn.
    Review(String),
    Revert,
    /// `/name <名字>`
    Name(String),
    /// `/watches`
    Watches,
    /// `/todo`: edit this session's todo list.
    Todo,
    /// `/plan`: switch between build and plan mode.
    Plan(Option<String>),
    /// `/permissions`: choose the session permissions.
    Permissions,
    /// `/trust [on|off]`: show the trust picker, or set the trust directly.
    Trust(Option<bool>),
    TrustAll(bool),
    /// `/schedule`
    Schedules,
    /// `/schedule <spec> <prompt>`
    ScheduleAdd {
        kind: ScheduleKind,
        spec: String,
        prompt: String,
    },
    /// `/jobs`: list background processes and child sessions.
    Jobs,
    /// `/open <path[:line]>`: open a workspace file in a tab.
    OpenFile(String),
    /// `/preview <path[:line]>`: peek a workspace file without creating a tab.
    PreviewFile(String),
    /// `/edit <path[:line]>`: open a workspace file tab for editing.
    EditFile(String),
    /// `/files`: fuzzy-search workspace files and open a peek preview.
    Files,
    /// `/terminal` (/term): open a standalone daemon PTY terminal tab.
    Terminal,
    /// `/handoff`: create or inspect a cross-agent handoff prompt / bundle.
    Handoff(HandoffCommand),
    /// `/memory`: inspect and manage persistent memories.
    Memory(MemoryCommand),
    /// `/digest [global]`: distill memories from the active session.
    Digest {
        global: bool,
    },
    /// `/ports`: forward, list, or close local loopback ports.
    Ports(PortsCommand),
    /// `/advisor [target] <question>`: open a read-only second-opinion tab.
    Advisor {
        target: Option<String>,
        question: String,
    },
    /// `/verify`: fact-check the latest assistant reply via `/btw`.
    Verify(Option<String>),
    /// `/trace`: summarize turns, tools, tokens, cache hit rate, and cost.
    Trace,
    /// `/attention`: jump to the highest-priority background tab needing input.
    Attention,
    /// `/workspace [--git] <path>`: create or add a workspace and open it in a new tab.
    Workspace {
        path: String,
        git_init: bool,
    },
    External(ExternalCommand),
    /// `/star [seq]` (`/fav`): favorite an assistant answer to the workspace forum post.
    Star(Option<i64>),
}

const HANDOFF_USAGE: &str = "用法: /handoff [--open [--target <目标>]] [--file <路径>]... [--output <路径>] [--through-seq <N>] [--before <N>] [--after <N>] [--format prompt|bundle] [说明] | /handoff show <ID> [--output <路径>]";

fn handoff_command(arg: &str) -> Result<Command> {
    let mut rest = arg.trim();
    if let Some((first, tail)) = split_word(rest)
        && first == "show"
    {
        let mut r = tail.trim_start();
        let mut handoff_id: Option<String> = None;
        let mut output: Option<String> = None;
        while !r.is_empty() {
            let Some((tok, next)) = split_word(r) else {
                break;
            };
            if tok == "--output" || tok == "-o" {
                let (val, after) = split_word(next.trim_start()).ok_or(HANDOFF_USAGE)?;
                output = Some(val);
                r = after.trim_start();
            } else if tok.starts_with('-') {
                return Err(HANDOFF_USAGE.into());
            } else if handoff_id.is_none() {
                handoff_id = Some(tok);
                r = next.trim_start();
            } else {
                return Err(HANDOFF_USAGE.into());
            }
        }
        let handoff_id = handoff_id.ok_or(HANDOFF_USAGE)?;
        return Ok(Command::Handoff(HandoffCommand::Show {
            handoff_id,
            output,
        }));
    }

    let mut through_seq = None;
    let mut before = None;
    let mut after = None;
    let mut files = Vec::new();
    let mut format = None;
    let mut output = None;
    let mut open = false;
    let mut target = None;
    let mut note_parts = Vec::new();
    let mut end_of_flags = false;

    while !rest.is_empty() {
        let Some((tok, next)) = split_word(rest) else {
            break;
        };
        if !end_of_flags && tok == "--" {
            end_of_flags = true;
            rest = next.trim_start();
            continue;
        }
        if !end_of_flags {
            match tok.as_str() {
                "--open" => {
                    open = true;
                    rest = next.trim_start();
                    continue;
                }
                "--target" => {
                    let (val, tail) = split_word(next.trim_start()).ok_or(HANDOFF_USAGE)?;
                    if val.is_empty() {
                        return Err(HANDOFF_USAGE.into());
                    }
                    target = Some(val);
                    rest = tail.trim_start();
                    continue;
                }
                "--file" | "-f" => {
                    let (val, tail) = split_word(next.trim_start()).ok_or(HANDOFF_USAGE)?;
                    files.push(val);
                    rest = tail.trim_start();
                    continue;
                }
                "--output" | "-o" => {
                    let (val, tail) = split_word(next.trim_start()).ok_or(HANDOFF_USAGE)?;
                    output = Some(val);
                    rest = tail.trim_start();
                    continue;
                }
                "--through-seq" => {
                    let (val, tail) = split_word(next.trim_start()).ok_or(HANDOFF_USAGE)?;
                    let seq_num: i64 = val
                        .trim_start_matches('#')
                        .parse()
                        .map_err(|_| HANDOFF_USAGE)?;
                    if seq_num < 0 {
                        return Err(HANDOFF_USAGE.into());
                    }
                    through_seq = Some(seq_num);
                    rest = tail.trim_start();
                    continue;
                }
                "--before" => {
                    let (val, tail) = split_word(next.trim_start()).ok_or(HANDOFF_USAGE)?;
                    let n: i64 = val.parse().map_err(|_| HANDOFF_USAGE)?;
                    if !(0..=100).contains(&n) {
                        return Err("before 必须在 0..=100 之间".into());
                    }
                    before = Some(n);
                    rest = tail.trim_start();
                    continue;
                }
                "--after" => {
                    let (val, tail) = split_word(next.trim_start()).ok_or(HANDOFF_USAGE)?;
                    let n: i64 = val.parse().map_err(|_| HANDOFF_USAGE)?;
                    if !(0..=100).contains(&n) {
                        return Err("after 必须在 0..=100 之间".into());
                    }
                    after = Some(n);
                    rest = tail.trim_start();
                    continue;
                }
                "--format" => {
                    let (val, tail) = split_word(next.trim_start()).ok_or(HANDOFF_USAGE)?;
                    format = Some(match val.as_str() {
                        "prompt" => crate::rpc::types::HandoffFormat::Prompt,
                        "bundle" => crate::rpc::types::HandoffFormat::Bundle,
                        _ => return Err("format 仅支持 prompt 或 bundle".into()),
                    });
                    rest = tail.trim_start();
                    continue;
                }
                s if s.starts_with("--") => {
                    return Err(HANDOFF_USAGE.into());
                }
                _ => {}
            }
        }
        note_parts.push(tok);
        rest = next.trim_start();
    }

    if format == Some(crate::rpc::types::HandoffFormat::Prompt) && !files.is_empty() {
        return Err("format=prompt 不能附带 --file；请使用 --format bundle 或省略 --format".into());
    }
    if target.is_some() && !open {
        return Err(HANDOFF_USAGE.into());
    }
    let note = (!note_parts.is_empty()).then(|| note_parts.join(" "));
    if open {
        return Ok(Command::Handoff(HandoffCommand::Open {
            through_seq,
            before,
            after,
            files,
            format,
            note,
            output,
            target,
        }));
    }
    Ok(Command::Handoff(HandoffCommand::Create {
        through_seq,
        before,
        after,
        files,
        format,
        note,
        output,
    }))
}

const MEMORY_USAGE: &str = "用法: /memory [list|status|mode <auto|pinned|off>|search <关键词>|add [--global] [<标题> :: ]<内容>|pin <ID>|unpin <ID>|delete <ID>]";

fn memory_command(arg: &str) -> Result<Command> {
    let rest = arg.trim();
    if rest.is_empty() {
        return Ok(Command::Memory(MemoryCommand::List));
    }
    let (sub, tail) = rest
        .split_once(char::is_whitespace)
        .map_or((rest, ""), |(s, t)| (s, t.trim()));
    match sub {
        "list" | "status" if tail.is_empty() => Ok(Command::Memory(MemoryCommand::List)),
        "mode" => {
            if !matches!(tail, "auto" | "pinned" | "off") {
                return Err("用法: /memory mode <auto|pinned|off>".into());
            }
            Ok(Command::Memory(MemoryCommand::Mode(tail.to_owned())))
        }
        "search" => {
            if tail.is_empty() {
                return Err("用法: /memory search <关键词>".into());
            }
            Ok(Command::Memory(MemoryCommand::Search(tail.to_owned())))
        }
        "add" => {
            let mut global = false;
            let mut body = tail;
            loop {
                if let Some(after) = body.strip_prefix("--global")
                    && (after.is_empty() || after.starts_with(char::is_whitespace))
                {
                    global = true;
                    body = after.trim_start();
                    continue;
                }
                if let Some(before) = body.strip_suffix("--global")
                    && (before.is_empty() || before.ends_with(char::is_whitespace))
                {
                    global = true;
                    body = before.trim_end();
                    continue;
                }
                break;
            }
            let body = body.trim();
            if body.is_empty() {
                return Err("用法: /memory add [--global] [<标题> :: ]<内容>".into());
            }
            let (title, content) = match body.split_once("::") {
                Some((t, c)) => {
                    let t = t.trim();
                    let c = c.trim();
                    if t.is_empty() || c.is_empty() {
                        return Err("用法: /memory add [--global] [<标题> :: ]<内容>".into());
                    }
                    (t.to_owned(), c.to_owned())
                }
                None => {
                    let first_line = body
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .unwrap_or(body);
                    let title: String = first_line.chars().take(60).collect();
                    (title, body.to_owned())
                }
            };
            Ok(Command::Memory(MemoryCommand::Add {
                global,
                title,
                content,
            }))
        }
        "pin" => {
            if tail.is_empty() || tail.contains(char::is_whitespace) {
                return Err("用法: /memory pin <ID>".into());
            }
            Ok(Command::Memory(MemoryCommand::Pin {
                id: tail.to_owned(),
                pinned: true,
            }))
        }
        "unpin" => {
            if tail.is_empty() || tail.contains(char::is_whitespace) {
                return Err("用法: /memory unpin <ID>".into());
            }
            Ok(Command::Memory(MemoryCommand::Pin {
                id: tail.to_owned(),
                pinned: false,
            }))
        }
        "delete" => {
            if tail.is_empty() || tail.contains(char::is_whitespace) {
                return Err("用法: /memory delete <ID>".into());
            }
            Ok(Command::Memory(MemoryCommand::Delete(tail.to_owned())))
        }
        _ => Err(MEMORY_USAGE.into()),
    }
}

fn ports_command(arg: &str) -> Result<Command> {
    const USAGE: &str = "用法: /ports [list|forward <端口> [标签]|close <ID>]";
    let rest = arg.trim();
    if rest.is_empty() {
        return Ok(Command::Ports(PortsCommand::List));
    }
    let (sub, tail) = rest
        .split_once(char::is_whitespace)
        .map_or((rest, ""), |(s, t)| (s, t.trim()));
    match sub {
        "list" if tail.is_empty() => Ok(Command::Ports(PortsCommand::List)),
        "forward" => {
            let (port_raw, label_raw) = tail
                .split_once(char::is_whitespace)
                .map_or((tail, ""), |(p, l)| (p, l.trim()));
            let port: u16 = port_raw
                .parse()
                .ok()
                .filter(|&p| p > 0)
                .ok_or("用法: /ports forward <端口> [标签]")?;
            let label = (!label_raw.is_empty()).then(|| label_raw.to_owned());
            Ok(Command::Ports(PortsCommand::Forward { port, label }))
        }
        "close" => {
            if tail.is_empty() || tail.contains(char::is_whitespace) {
                return Err("用法: /ports close <ID>".into());
            }
            Ok(Command::Ports(PortsCommand::Close(tail.to_owned())))
        }
        _ => Err(USAGE.into()),
    }
}

fn advisor_command(arg: &str) -> Result<Command> {
    const USAGE: &str = "用法: /advisor [target] <问题>";
    let mut rest = arg.trim();
    let mut target = None;
    while let Some((tok, next)) = split_word(rest) {
        if matches!(tok.as_str(), "--target" | "-t" | "--model" | "--profile") {
            let (val, tail) = split_word(next.trim_start()).ok_or(USAGE)?;
            if val.is_empty() {
                return Err(USAGE.into());
            }
            target = Some(if tok == "--profile" && !val.starts_with("acp:") {
                format!("acp:{val}")
            } else {
                val
            });
            rest = tail.trim_start();
            continue;
        }
        break;
    }
    if rest.is_empty() {
        return Err(USAGE.into());
    }
    Ok(Command::Advisor {
        target,
        question: rest.to_owned(),
    })
}

const GOAL_USAGE: &str = "用法: /goal [--check <COMMAND>] [<text>|clear]";
const AUTO_USAGE: &str = "用法: /auto [unlimited] [turns=20|0] [time=1h|0] [interval=10m|0] [cost=<美元>] [<目标>] | off";

fn auto_command(arg: &str, overnight: bool) -> Result<Command> {
    if arg == "off" {
        return Ok(Command::Control(ControlOp::StopAuto {}));
    }
    if arg
        .strip_prefix("off")
        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
    {
        return Err(AUTO_USAGE.into());
    }
    let mut turns = None;
    let mut time = None;
    let mut interval_ms = None;
    let mut cost = None;
    let mut unlimited = false;
    let mut rest = arg.trim();
    while !rest.is_empty() {
        let Some((token, tail)) = split_word(rest) else {
            break;
        };
        if token == "unlimited" {
            unlimited = true;
            rest = tail.trim_start();
            continue;
        }
        if let Some((key, value)) = token.split_once('=') {
            match key {
                "turns" => {
                    turns = Some(match value {
                        "none" | "unlimited" | "inf" => 0,
                        _ => value
                            .parse::<u32>()
                            .map_err(|_| format!("{AUTO_USAGE} · 无效 turns {value:?}"))?,
                    });
                    rest = tail.trim_start();
                    continue;
                }
                "time" => {
                    time = Some(value.to_owned());
                    rest = tail.trim_start();
                    continue;
                }
                "interval" => {
                    interval_ms = praxis_daemon::parse_auto_duration(Some(value), "interval")
                        .map_err(|err| format!("{AUTO_USAGE} · {err}"))?;
                    rest = tail.trim_start();
                    continue;
                }
                "cost" => {
                    let raw = value.strip_prefix('$').unwrap_or(value);
                    cost = Some(if matches!(raw, "none" | "unlimited" | "inf") {
                        0.0
                    } else {
                        raw.parse::<f64>()
                            .map_err(|_| format!("{AUTO_USAGE} · 无效 cost {value:?}"))?
                    });
                    rest = tail.trim_start();
                    continue;
                }
                _ => {}
            }
        }
        break;
    }
    let goal = (!rest.is_empty()).then(|| rest.to_owned());
    let (turns, time_ms, cost_usd) = crate::parse_auto_budget(turns, time.as_deref(), cost)
        .map_err(|err| format!("{AUTO_USAGE} · {err}"))?;
    Ok(Command::Control(ControlOp::StartAuto {
        turns,
        time_ms,
        cost_usd,
        goal,
        unlimited,
        overnight,
        interval_ms,
    }))
}

fn goal_command(arg: &str) -> Result<Command> {
    if arg.is_empty() {
        return Ok(Command::Query(Query::Goal));
    }
    if arg == "clear" {
        return Ok(Command::Control(ControlOp::ClearGoal {}));
    }
    if let Some(rest) = arg.strip_prefix("--check")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        let rest = rest.trim_start();
        if rest.is_empty() {
            return Err(GOAL_USAGE.into());
        }
        let (check, rest) = split_word(rest).ok_or(GOAL_USAGE)?;
        let text = rest.trim();
        if check.is_empty() || text.is_empty() {
            return Err(GOAL_USAGE.into());
        }
        return Ok(Command::Control(ControlOp::SetGoal {
            text: text.to_owned(),
            check: Some(check),
        }));
    }
    Ok(Command::Control(ControlOp::SetGoal {
        text: arg.to_owned(),
        check: None,
    }))
}

fn split_word(input: &str) -> Option<(String, &str)> {
    let first = input.chars().next()?;
    if first != '"' && first != '\'' {
        let end = input.find(char::is_whitespace).unwrap_or(input.len());
        return Some((input[..end].to_owned(), &input[end..]));
    }
    let mut word = String::new();
    let mut escaped = false;
    for (index, ch) in input[1..].char_indices() {
        if escaped {
            word.push(ch);
            escaped = false;
        } else if first == '"' && ch == '\\' {
            escaped = true;
        } else if ch == first {
            return Some((word, &input[1 + index + ch.len_utf8()..]));
        } else {
            word.push(ch);
        }
    }
    None
}

fn workspace_command(arg: &str) -> Result<Command> {
    const USAGE: &str = "用法: /workspace [--git] <路径>";
    let mut rest = arg.trim();
    if rest.is_empty() {
        return Err(USAGE.into());
    }
    let mut git_init = false;
    let mut path: Option<String> = None;
    while !rest.is_empty() {
        let (tok, next) = split_word(rest).ok_or(USAGE)?;
        rest = next.trim_start();
        if tok == "--git" {
            git_init = true;
        } else if tok.starts_with('-') || path.is_some() || tok.is_empty() {
            return Err(USAGE.into());
        } else {
            path = Some(tok);
        }
    }
    let Some(path) = path else {
        return Err(USAGE.into());
    };
    Ok(Command::Workspace { path, git_init })
}

fn external_command(arg: &str) -> Result<Command> {
    const USAGE: &str = "用法: /external list <codex|agy> | /external <open|import|resume> <codex|agy> <ID> [--workspace <路径>（仅 import）]";
    let (op, rest) = split_word(arg).ok_or(USAGE)?;
    let (source, rest) = split_word(rest.trim_start()).ok_or(USAGE)?;
    if !matches!(source.as_str(), "codex" | "agy") {
        return Err(USAGE.into());
    }
    let rest = rest.trim_start();
    if op == "list" && rest.is_empty() {
        return Ok(Command::External(ExternalCommand::List { source }));
    }
    let (id, rest) = split_word(rest).ok_or(USAGE)?;
    if id.is_empty() || id.starts_with('-') {
        return Err(USAGE.into());
    }
    let rest = rest.trim_start();
    let command = match op.as_str() {
        "open" if rest.is_empty() => ExternalCommand::Open { source, id },
        "import" | "resume" => {
            let workspace = if rest.is_empty() {
                None
            } else {
                let (flag, rest) = split_word(rest).ok_or(USAGE)?;
                if op != "import" || flag != "--workspace" {
                    return Err(USAGE.into());
                }
                let (path, rest) = split_word(rest.trim_start()).ok_or(USAGE)?;
                if path.is_empty() || !rest.trim().is_empty() {
                    return Err(USAGE.into());
                }
                Some(path)
            };
            ExternalCommand::Import {
                source,
                id,
                workspace,
                resume: op == "resume",
            }
        }
        _ => return Err(USAGE.into()),
    };
    Ok(Command::External(command))
}

fn permissions_command(arg: &str) -> Result<Command> {
    const USAGE: &str = "用法: /permissions [只读|低权限模式|自动|完全访问 | read-only|low|auto|full-access] [--network|--no-network] [--gpu|--no-gpu] [--writable <path>]...";
    if arg.is_empty() {
        return Ok(Command::Permissions);
    }
    let (preset_raw, mut rest) = split_word(arg).ok_or(USAGE)?;
    let mut permissions = popup::PRESETS
        .iter()
        .find(|(name, label, _)| preset_raw == *name || preset_raw == *label)
        .map(|(name, ..)| Permissions::parse(name).expect("a preset name"))
        .ok_or(USAGE)?;
    while !rest.trim_start().is_empty() {
        let (flag, next) = split_word(rest.trim_start()).ok_or(USAGE)?;
        rest = next;
        match flag.as_str() {
            "--network" => permissions.network = Some(true),
            "--no-network" => permissions.network = Some(false),
            "--gpu" => permissions.gpu = Some(true),
            "--no-gpu" => permissions.gpu = Some(false),
            "--writable" => {
                let (path, after) = split_word(rest.trim_start()).ok_or(USAGE)?;
                if path.is_empty() {
                    return Err(USAGE.into());
                }
                rest = after;
                permissions
                    .writable_roots
                    .get_or_insert_with(Vec::new)
                    .push(std::path::PathBuf::from(path));
            }
            _ if flag.starts_with("--writable=") => {
                let path = flag.trim_start_matches("--writable=");
                if path.is_empty() {
                    return Err(USAGE.into());
                }
                permissions
                    .writable_roots
                    .get_or_insert_with(Vec::new)
                    .push(std::path::PathBuf::from(path));
            }
            _ => return Err(USAGE.into()),
        }
    }
    Ok(Command::Control(permissions.into()))
}

pub fn parse(input: &str) -> Result<Command> {
    let text = input.trim();
    if text.is_empty() {
        return Err("空消息".into());
    }
    let (name, arg) = match text.split_once(char::is_whitespace) {
        Some((name, arg)) if is_known_command(name) => (name, arg.trim()),
        Some((name, arg)) => split_non_ascii_command(text)
            .map_or((name, arg.trim()), |(cmd, rest)| (cmd, rest.trim())),
        None => split_non_ascii_command(text).unwrap_or((text, "")),
    };
    if !text.starts_with('/') && name != "!sh" && name != "!py" {
        return Ok(Command::Message(input.to_owned()));
    }
    let bare = |command| {
        if arg.is_empty() {
            Ok(command)
        } else {
            Err(format!("用法: {name}").into())
        }
    };
    let parse_seq = |raw: &str| {
        raw.strip_prefix('#')
            .unwrap_or(raw)
            .parse::<i64>()
            .ok()
            .filter(|seq| *seq >= 0)
    };
    let seq = |usage: &str| parse_seq(arg).ok_or_else(|| format!("用法: {usage}"));
    let text_arg = |usage: &str| {
        if arg.is_empty() {
            Err(format!("用法: {usage}"))
        } else {
            Ok(arg.to_owned())
        }
    };
    let parse_inbox_target = |usage: &str| -> Result<InboxTarget> {
        if arg.is_empty() {
            return Err(format!("用法: {usage}").into());
        }
        let (first, rest) = arg
            .split_once(char::is_whitespace)
            .map_or((arg, ""), |(first, rest)| (first, rest.trim()));
        if rest.is_empty() {
            Ok(match parse_seq(first) {
                Some(seq) => InboxTarget::Seq(seq),
                None => InboxTarget::Text(arg.to_owned()),
            })
        } else if let Some(num) = first.strip_prefix('#')
            && let Some(seq) = parse_seq(num)
        {
            Ok(InboxTarget::Replace {
                seq,
                text: rest.to_owned(),
            })
        } else {
            Ok(InboxTarget::Text(arg.to_owned()))
        }
    };
    match name {
        "/login" | "/logout" | "/auth" => {
            if text == "/login" {
                return Ok(Command::Login);
            }
            AuthCommand::from_slash(text)
                .transpose()
                .map(|command| command.map_or(Command::Login, Command::Auth))
        }
        "/palette" => bare(Command::Palette),
        "/help" => bare(Command::Help),
        "/doctor" => bare(Command::Query(Query::Doctor)),
        "/images" if arg.is_empty() => Ok(Command::Images(None)),
        "/images" => Ok(Command::Images(Some(
            serde_json::from_value(arg.into())
                .map_err(|_| "/images auto|halfblocks|kitty|sixel|iterm2|off")?,
        ))),
        "/sidebar" => {
            let mode = if arg.is_empty() { "auto" } else { arg };
            if !matches!(mode, "auto" | "off" | "compact" | "full") {
                return Err("/sidebar auto|off|compact|full".into());
            }
            Ok(Command::Sidebar(mode.to_owned()))
        }
        "/status" => bare(Command::Query(Query::Status)),
        "/version" => bare(Command::Version),
        "/quit" | "/exit" => bare(Command::Quit),
        "/new" => bare(Command::New),
        "/bots" => bare(Command::Bots),
        "/close" => bare(Command::Close),
        "/board" => bare(Command::Board),
        "/sessions" | "/resume" => match arg {
            "" => Ok(Command::Sessions(false)),
            "archived" | "--archived" => Ok(Command::Sessions(true)),
            _ => Err("用法: /sessions [archived]".into()),
        },
        "/archive" => Ok(Command::Archive((!arg.is_empty()).then(|| arg.to_owned()))),
        "/unarchive" => Ok(Command::Unarchive(
            (!arg.is_empty()).then(|| arg.to_owned()),
        )),
        "/agent" => Ok(Command::Agent((!arg.is_empty()).then(|| arg.to_owned()))),
        "/name" => Ok(Command::Name(text_arg("/name <名字>")?)),
        "/watches" => bare(Command::Watches),
        "/todo" => bare(Command::Todo),
        "/plan" => Ok(Command::Plan((!arg.is_empty()).then(|| arg.to_owned()))),
        "/permissions" | "/permission" => permissions_command(arg),
        "/schedule" if arg.is_empty() => Ok(Command::Schedules),
        "/schedule" => crate::schedule::parse_tui_add(arg)
            .map(|(kind, spec, prompt)| Command::ScheduleAdd { kind, spec, prompt })
            .map_err(|err| {
                format!("用法: /schedule [10m | every:30m | \"cron:0 9 * * 1-5\"] <prompt> · {err}")
                    .into()
            }),
        "/jobs" => bare(Command::Jobs),
        "/open" => Ok(Command::OpenFile(text_arg("/open <路径[:行]>")?)),
        "/preview" => Ok(Command::PreviewFile(text_arg("/preview <路径[:行]>")?)),
        "/edit" => Ok(Command::EditFile(text_arg("/edit <路径[:行]>")?)),
        "/files" => bare(Command::Files),
        "/terminal" | "/term" => bare(Command::Terminal),
        "/fork" => Ok(Command::Fork((!arg.is_empty()).then(|| arg.to_owned()))),
        "/btw" if arg.is_empty() => Ok(Command::Btw(BtwCommand::Open)),
        "/btw" if matches!(arg, "clear" | "new") => Ok(Command::Btw(BtwCommand::Clear)),
        "/btw" if matches!(arg, "tab" | "fork") => Ok(Command::Btw(BtwCommand::Fork(None))),
        "/btw" => {
            if let Some((sub, rest)) = arg.split_once(char::is_whitespace)
                && matches!(sub, "tab" | "fork")
            {
                let prompt = rest.trim();
                return Ok(Command::Btw(BtwCommand::Fork(
                    (!prompt.is_empty()).then(|| prompt.to_owned()),
                )));
            }
            Ok(Command::Btw(BtwCommand::Ask(arg.to_owned())))
        }
        "/cancel" => bare(Command::Cancel),
        "/copy" => bare(Command::Copy),
        "/expand" => Ok(Command::Expand(arg.trim().parse().unwrap_or(1).max(1))),
        "/diff" if arg.starts_with("turn ") => Ok(Command::Query(Query::TurnDiff(arg[5..].into()))),
        "/diff" => Ok(Command::Diff((!arg.is_empty()).then(|| arg.to_owned()))),
        "/turn-review" => Ok(Command::Review(text_arg("/turn-review <备注>")?)),
        "/revert" => bare(Command::Revert),
        "/usage" => bare(Command::Query(Query::Usage)),
        "/recap" if arg == "deep" => Ok(Command::Btw(BtwCommand::Ask(
            "深度回顾当前任务、进展、阻塞与验证，注明来源，区分事实和推断。".into(),
        ))),
        "/artifacts" => Ok(Command::Query(Query::Artifacts(arg.into()))),
        "/worktree" => Ok(Command::Query(Query::Worktree(arg.into()))),
        "/recap" => Ok(Command::Query(Query::Recap(arg.into()))),
        "/timeline" => bare(Command::Timeline),
        "/source" => Ok(Command::Source(arg.parse().map_err(|_| "/source <seq>")?)),
        "/context" if arg == "history" => Ok(Command::Query(Query::Compactions)),
        "/context" => bare(Command::Query(Query::Context)),
        "/goal" => goal_command(arg),
        "/auto" => auto_command(arg, false),
        "/overnight" => auto_command(arg, true),
        "/settings" => bare(Command::Settings),
        "/config" => bare(Command::Query(Query::Config)),
        "/trust" if arg.is_empty() => Ok(Command::Trust(None)),
        "/trust" if arg == "on" => Ok(Command::Trust(Some(true))),
        "/trust" if arg == "off" => Ok(Command::Trust(Some(false))),
        "/trust" if arg == "all on" => Ok(Command::TrustAll(true)),
        "/trust" if arg == "all off" => Ok(Command::TrustAll(false)),
        "/trust" => Err("用法: /trust [on|off|all on|all off]".into()),
        "/skills" => bare(Command::Query(Query::Skills)),
        "/mcp" => bare(Command::Query(Query::Mcp)),
        "/models" if arg.is_empty() => Ok(Command::Models { refresh: false }),
        "/models" if arg == "refresh" => Ok(Command::Models { refresh: true }),
        "/models" => Err("用法: /models [refresh]".into()),
        "/model" if arg.is_empty() => Ok(Command::Models { refresh: false }),
        "/model" => Ok(Command::Control(ControlOp::SetModel(arg.to_owned()))),
        "/fast" => Ok(Command::Control(ControlOp::SetFast(match arg {
            "" | "on" => Some(true),
            "off" => Some(false),
            "default" => None,
            _ => return Err("用法: /fast [on|off|default]".into()),
        }))),
        "/effort" if arg.is_empty() => Ok(Command::Effort),
        "/effort" => Ok(Command::Control(ControlOp::SetEffort(arg.to_owned()))),
        "/reload" => bare(Command::Control(ControlOp::Reload {})),
        "/unfold" => bare(Command::Control(ControlOp::Unfold {})),
        "/continue" => bare(Command::Turn(TurnOp::Continue { failed_seq: None })),
        "/compact" => Ok(Command::Turn(TurnOp::Compact {
            instructions: (!arg.is_empty()).then(|| arg.to_owned()),
        })),
        "/fold" if arg.is_empty() => Ok(Command::Control(ControlOp::Fold { through: None })),
        "/fold" => Ok(Command::Control(ControlOp::Fold {
            through: Some(seq("/fold [seq]")?),
        })),
        "/pin" => Ok(Command::Control(ControlOp::Pin(seq("/pin <seq>")?))),
        "/unpin" => Ok(Command::Control(ControlOp::Unpin(seq("/unpin <seq>")?))),
        "/steer" => Ok(Command::Steer(parse_inbox_target("/steer <text | #seq>")?)),
        "/redirect" => Ok(Command::Redirect(parse_inbox_target(
            "/redirect <text | #seq>",
        )?)),
        "/interrupt" if arg.is_empty() => Ok(Command::Cancel),
        "/interrupt" => Ok(Command::Redirect(parse_inbox_target(
            "/interrupt [text | #seq]",
        )?)),
        "/find" => Ok(Command::Find(text_arg("/find <关键词>")?)),
        "/search" => {
            if arg.is_empty() {
                return Ok(Command::Search(
                    crate::rpc::types::SearchScope::default(),
                    String::new(),
                ));
            }
            if arg == "forum" {
                return Ok(Command::SearchForum(String::new()));
            }
            if let Some(rest) = arg.strip_prefix("forum")
                && rest.starts_with(char::is_whitespace)
            {
                return Ok(Command::SearchForum(rest.trim().to_owned()));
            }
            let usage = "用法: /search [--project <路径>] [--session <ID>] <关键词> | /search forum <关键词>";
            let mut scope = crate::rpc::types::SearchScope::default();
            let mut query = arg;
            while let Some((flag @ ("--project" | "--session"), rest)) =
                query.split_once(char::is_whitespace)
            {
                let (value, rest) = split_word(rest.trim_start()).ok_or(usage)?;
                if flag == "--project" {
                    scope.project = Some(value);
                } else {
                    scope.session_id = Some(value);
                }
                query = rest.trim_start();
            }
            if query.is_empty() {
                return Err(usage.into());
            }
            Ok(Command::Search(scope, query.to_owned()))
        }
        "/jump" => Ok(Command::Jump(seq("/jump <回复编号>")? as usize)),
        "/rewind" if arg.is_empty() => Ok(Command::Rewind),
        "/messages" if arg.is_empty() => Ok(Command::Messages),
        "/outline" if arg.is_empty() => Ok(Command::Outline),
        "/sources" if arg.is_empty() => Ok(Command::Sources),
        "/queue" if arg.is_empty() => Ok(Command::QueueOpen),
        "/queue" => match parse_inbox_target("/queue [#seq <新内容> | <消息>]")? {
            InboxTarget::Replace { seq, text } => Ok(Command::QueueEdit { seq, text }),
            InboxTarget::Seq(_) if arg.starts_with('#') => {
                Err("用法: /queue [#seq <新内容> | <消息>]".into())
            }
            _ => Ok(Command::Message(arg.to_owned())),
        },
        "/requeue" => {
            if arg.is_empty() {
                return Err("用法: /requeue <seq> [新内容]".into());
            }
            let (first, rest) = arg
                .split_once(char::is_whitespace)
                .map_or((arg, ""), |(first, rest)| (first, rest.trim()));
            let target = parse_seq(first).ok_or("用法: /requeue <seq> [新内容]")?;
            Ok(Command::Requeue {
                seq: target,
                text: (!rest.is_empty()).then(|| rest.to_owned()),
            })
        }
        "/dequeue" if arg.is_empty() => Ok(Command::Dequeue(None)),
        "/dequeue" => Ok(Command::Dequeue(Some(seq("/dequeue [seq]")?))),
        "/drop" | "/delete" => {
            if arg.is_empty() {
                Ok(Command::Drop(DropTarget::Latest))
            } else if arg.eq_ignore_ascii_case("all") {
                Ok(Command::Drop(DropTarget::All))
            } else {
                Ok(Command::Drop(DropTarget::Seq(seq("/drop [seq | all]")?)))
            }
        }
        "/grill" => Ok(Command::Message(crate::grill_prompt(&text_arg(
            "/grill <主题>",
        )?))),
        "/distill" => {
            let (global, goal) = match arg.split_once(char::is_whitespace) {
                Some(("global" | "--global", rest)) => (true, rest.trim()),
                None if arg == "global" || arg == "--global" => (true, ""),
                _ => (false, arg),
            };
            if goal.is_empty() {
                return Err("用法: /distill [global] <goal>".into());
            }
            Ok(Command::Turn(TurnOp::Distill {
                goal: goal.to_owned(),
                global,
            }))
        }
        "/refine" => match arg {
            "" => Ok(Command::Turn(TurnOp::Refine { global: false })),
            "global" => Ok(Command::Turn(TurnOp::Refine { global: true })),
            _ => Err("用法: /refine [global]".into()),
        },
        "/handoff" => handoff_command(arg),
        "/memory" => memory_command(arg),
        "/digest" => match arg {
            "" => Ok(Command::Digest { global: false }),
            "global" | "--global" => Ok(Command::Digest { global: true }),
            _ => Err("用法: /digest [global]".into()),
        },
        "/ports" => ports_command(arg),
        "/advisor" => advisor_command(arg),
        "/verify" => Ok(Command::Verify((!arg.is_empty()).then(|| arg.to_owned()))),
        "/trace" => bare(Command::Trace),
        "/attention" => bare(Command::Attention),
        "/workspace" => workspace_command(arg),
        "/external" => external_command(arg),
        "/star" | "/fav" if arg.is_empty() => Ok(Command::Star(None)),
        "/star" | "/fav" => Ok(Command::Star(Some(seq("/star [seq]")?))),
        "!sh" | "!py" => Ok(Command::Turn(TurnOp::Execute {
            python: name == "!py",
            command: text_arg(&format!("{name} <program>"))?,
        })),
        _ => Ok(Command::Message(input.to_owned())),
    }
}

impl Command {
    pub fn needs_daemon(&self) -> bool {
        matches!(
            self,
            Command::Message(_)
                | Command::Turn(_)
                | Command::Control(_)
                | Command::Steer(_)
                | Command::Redirect(_)
                | Command::QueueEdit { .. }
                | Command::Requeue { .. }
                | Command::Dequeue(_)
                | Command::Drop(_)
                | Command::Revert
                | Command::Todo
                | Command::Plan(_)
                | Command::Permissions
                | Command::Trust(_)
                | Command::TrustAll(_)
                | Command::OpenFile(_)
                | Command::PreviewFile(_)
                | Command::EditFile(_)
                | Command::Handoff(_)
                | Command::Memory(_)
                | Command::Digest { .. }
                | Command::Ports(_)
                | Command::Advisor { .. }
                | Command::Verify(_)
                | Command::Schedules
                | Command::ScheduleAdd { .. }
                | Command::Workspace { .. }
                | Command::External(_)
                | Command::Star(_)
                | Command::Review(_)
        )
    }

    /// Whether it may be sent while a turn runs.
    pub fn runs_during_turn(&self) -> bool {
        match self {
            Self::Control(op) => matches!(
                op,
                ControlOp::StartAuto { .. }
                    | ControlOp::StopAuto {}
                    | ControlOp::SetPermissions { .. }
                    | ControlOp::SetTodo(_)
                    | ControlOp::SetMode(_)
                    | ControlOp::SetGoal { .. }
                    | ControlOp::ClearGoal {}
                    | ControlOp::Pin(_)
                    | ControlOp::Unpin(_)
            ),
            Self::Turn(_) | Self::Revert | Self::Review(_) => false,
            _ => true,
        }
    }
}

/// Every slash command: its name, the one-line description the menu and
/// `/help` show, and the help paragraph typed arguments display below the
/// menu. The paragraph is the single source for that text.
pub const COMMANDS: &[(&str, &str, &str)] = &[
    (
        "/help",
        "显示命令",
        "把全部斜杠命令的摘要写进对话记录。\n完整的按键、鼠标与命令帮助用 F1。",
    ),
    (
        "/palette",
        "命令面板 · Ctrl+X k",
        "搜索命令、用途或快捷键。Enter 选择，Esc 返回草稿。",
    ),
    ("/version", "显示版本", "把 praxis 的版本号写进对话记录。"),
    (
        "/doctor",
        "检查本机环境",
        "向当前连接的 Daemon 查询诊断并展示：工作区、配置、项目信任、Daemon 与依赖工具。\n只在 TUI 里显示结果，没有退出码；需要已连上 Daemon。",
    ),
    (
        "/images",
        "图片显示 · auto|halfblocks|kitty|sixel|iterm2|off",
        "查看或切换本地终端图片协议。单击预览，右击切换大小，Esc 返回。/images halfblocks 使用彩色半块。",
    ),
    (
        "/sidebar",
        "切换侧栏 · auto|off|compact|full",
        "自动布局在 132 列显示窄版，180 列显示宽版。/sidebar off 隐藏侧栏。",
    ),
    (
        "/status",
        "查看当前能力、权限、模型窗口与 Daemon 状态",
        "通过 await praxis.capabilities() 查询能力，用 help(praxis.jobs.start) 查看签名。\n在全屏页面查看当前会话、上下文与用量、改动文件、Todo、后台任务、MCP 服务、Daemon 资源及各时间窗口统计。\n按 q 或 Esc 关闭。",
    ),
    (
        "/login",
        "登录账号",
        "`/login` 打开账户选择框，`/login <provider>` 登录指定账号，`/login custom` 交互录入自定义 provider。\n可加 `--account <name>` 保存为命名账户。",
    ),
    (
        "/logout",
        "退出账号 · <provider>",
        "删除该 provider 的凭据 · `/logout <provider> [--account <name>]`。\n省略 `--account` 时删除默认账户。",
    ),
    (
        "/auth",
        "切换或查看账号 · use <provider> [--account NAME] | status",
        "`/auth use <provider> [--account <name>]` 切换该 provider 全局启用的账户，省略 `--account` 时切回默认账户。\n`/auth status` 列出各账户的登录状态。",
    ),
    (
        "/model",
        "模型 · 选择或设置",
        "`/model` 显示候选，空格后输入关键词筛选，↑↓ 选择，Tab 补全，Enter 确认。\n只影响本会话。",
    ),
    (
        "/models",
        "打开模型列表 · refresh 先刷新模型、上下文和价格",
        "列出可用模型、协议与单价。\n带 `refresh` 时先同步远端目录、自定义 provider 的模型列表、上下文窗口与价格。",
    ),
    (
        "/fast",
        "切换 Fast 请求档位",
        "`/fast` 或 `/fast on` 开启，`/fast off` 关闭，`/fast default` 恢复继承。实际档位与费用由上游决定。",
    ),
    (
        "/effort",
        "查看或设置思考强度",
        "`/effort` 显示当前强度，`/effort <level>` 设置本会话的强度，`/effort default` 恢复配置里的强度。\n可用的级别名取决于所选模型。",
    ),
    (
        "/new",
        "在新标签页开始空会话",
        "在新标签页开始一个空会话，不结束当前标签页。",
    ),
    (
        "/terminal",
        "新建独立终端标签页",
        "在独立标签页中打开交互式终端（别名 `/term`），支持完整 VT/xterm 键盘透传、滚轮回滚与窗口自适应。\n按 `Ctrl+X h/l` 切换标签，`Ctrl+X x` 发送字面 `Ctrl+X`，`Ctrl+X w` 关闭终端。",
    ),
    (
        "/close",
        "关闭当前标签页 · Ctrl+X w",
        "关闭当前标签页 · 同 Ctrl+X w。\n会话仍在后台运行，可再从会话选择器打开。",
    ),
    (
        "/board",
        "打开看板 · Ctrl+G",
        "全屏展开同一 project 下的分组、父子缩进与最多四格同屏对比。\n看板内按键见文档：Enter 打开、m 排队、s 补充、x 取消、a 应答。",
    ),
    (
        "/bots",
        "打开全局和当前工作区的 Bots",
        "切换到已有 Bot。在终端运行 `praxis bots` 可新建 Bot。",
    ),
    (
        "/sessions",
        "浏览会话 · /resume [archived]",
        "浏览本工作区的会话（别名 `/resume`），选中后在标签页中打开。\n`/sessions archived` 或弹窗内按 `Ctrl+A` 可切换显示已归档会话。",
    ),
    (
        "/agent",
        "新建 ACP Agent 会话 · Ctrl+X a · [<profile>]",
        "打开已配置的外部 ACP Agent 会话并加入普通标签页。\n`/agent` 打开 profile 选择器（同 `Ctrl+X a`），`/agent <profile>` 直接启动对应配置。",
    ),
    (
        "/name",
        "设置会话名字 · <名字>",
        "设置会话名字 · `/name <名字>`，例如 `/name 重构登录模块`。\n名字显示在标签栏，也是会话选择器与看板上的标签。",
    ),
    (
        "/archive",
        "归档会话 · [会话 ID]",
        "归档当前或指定会话 · `/archive [会话 ID]`。\n归档后的会话默认从会话列表中隐藏，可用 `/unarchive` 恢复或 `/sessions archived` 查看。",
    ),
    (
        "/unarchive",
        "取消归档会话 · [会话 ID]",
        "恢复已归档的会话 · `/unarchive [会话 ID]`，使其重新显示在默认会话列表中。",
    ),
    (
        "/watches",
        "列出本会话的回调",
        "列出本会话设置的持久回调（watches），由模型通过 `praxis.session.watch` 登记。",
    ),
    (
        "/artifacts",
        "查看或下载本会话产物",
        "清单 /artifacts · 预览 /artifacts <ID> · 下载 /artifacts <ID> <本地文件路径>（不覆盖）",
    ),
    (
        "/jobs",
        "查看后台任务、进程与子会话",
        "列出持久任务与本会话的临时进程、子会话。\nEnter 查看持久任务日志，向上滚动暂停，End 继续跟随，s 停止任务，Esc 返回。",
    ),
    (
        "/open",
        "打开工作区文件 · <路径[:行]>",
        "在独立标签页中打开工作区 UTF-8 文本文件，支持中文、空格路径与可选 `:行号`。\n按 Esc 返回来源会话，Ctrl+X w 关闭当前文件标签页。",
    ),
    (
        "/files",
        "搜索工作区文件并快看",
        "使用模糊匹配搜索工作区文件。\nEnter 打开快看浮层，再按 Enter 固定为标签页，@ 插入引用，Esc 关闭。",
    ),
    (
        "/preview",
        "快看工作区文件 · <路径[:行]>",
        "以浮层快看工作区文件而不占用标签页；Enter 固定为标签且不重读，@ 插入引用，Esc 关闭。",
    ),
    (
        "/edit",
        "打开文件编辑标签 · <路径[:行]>",
        "在文件标签页中打开工作区 UTF-8 文本文件并直接进入编辑态（Markdown 宽屏下带实时预览）。\n支持 `Ctrl+S` 保存、`Ctrl+Z` 撤销、`Ctrl+Y` 重做、`Alt+R` 替换，`Esc` 退出编辑态。",
    ),
    (
        "/todo",
        "编辑本会话的 Todo 列表",
        "编辑本会话的 Todo 列表，`a` 新增、`e`/Enter 编辑、`p` 设置阶段、`d` 删除、Space 切换状态。\n回合进行中经 steer 队列由运行中的回合在下次模型请求前写入。",
    ),
    (
        "/plan",
        "切换计划模式，或直接开始规划 · [任务]",
        "无参时在 build 与 plan 模式之间切换；带任务时直接进入 plan 模式并提交规划请求。\nplan 模式下 sandbox 强制只读并禁用越权。",
    ),
    (
        "/permissions",
        "设置本会话的权限 · [只读|低权限模式|自动|完全访问]",
        "`/permissions` 打开选择框（选 `自动` 可继续勾选网络、GPU 与额外可写目录），也支持 `/permissions auto --network --gpu --writable <path>`。\n预设名可用 read-only、low、auto、full-access；别名 `/permission`。",
    ),
    (
        "/schedule",
        "列出或新增本会话定时任务 · [<spec> <prompt>]",
        "`/schedule` 列出本会话的定时任务，`/schedule <spec> <prompt>` 新增。\n`<spec>` 支持 `10m`、`every:30m`、`\"cron:0 9 * * 1-5\"`；到期后按跨会话投递路径排队发送。",
    ),
    (
        "/fork",
        "从当前会话分叉 · [prompt] 作为分叉的第一条消息",
        "从当前会话分叉 · `/fork [<prompt>]`，例如 `/fork 只改测试，不动实现`。\n带 `<prompt>` 时切到分叉后立即把它作为分叉的第一条消息发送。",
    ),
    (
        "/recap",
        "快速回顾 · [会话 ID|deep]",
        "默认只读。deep 使用计费的 /btw 旁路并标注来源。",
    ),
    (
        "/timeline",
        "会话时间轴",
        "选择回合、变更、错误或压缩跳到原文。",
    ),
    (
        "/source",
        "跳回原文 · <seq>",
        "用 /context history 中的起始序号定位原回合。",
    ),
    (
        "/btw",
        "打开旁路多轮对话 · Ctrl+X b · [<question>|tab [prompt]|clear]",
        "旁路多轮对话，继承当前上下文（含运行中回合，仅供参考），不调用工具、不写入主历史，支持流式输出与每标签草稿/阅读位置保留。\n`/btw` 或 `Ctrl+X b` 开合，`/btw <question>` 提问，`/btw tab [prompt]` 派生新标签，`/btw clear` 清空。\n浮层内：`Enter` 发送 · `Shift+Enter` 换行 · `Ctrl+R` / `/retry` 重试 · `Ctrl+T` / `/tab` 派生 · `Ctrl+Y` / `/copy` 复制 · `Ctrl+N` / `/clear` 清空 · `Ctrl+C` 取消 · `Ctrl+X b` / `Esc` 收起。\n用量仍计入总费用与 /auto 预算。",
    ),
    (
        "/cancel",
        "取消当前回合",
        "取消当前回合。\n回合运行中也可按 Esc 或 Ctrl+C 取消。",
    ),
    (
        "/quit",
        "退出",
        "退出 TUI（别名 `/exit`）。\nCtrl+D / Ctrl+Q 同样退出，后台回合继续运行。",
    ),
    (
        "/image",
        "附加图片 · <path> · Ctrl+V 粘贴剪贴板图片",
        "把图片附在输入框 · `/image <path>`，例如 `/image docs/shot.png`，支持 png、jpeg、gif、webp。\n相对路径按工作区解析；图片随消息、排队消息与 `/steer`、`/redirect` 一并发送。",
    ),
    (
        "/steer",
        "补充给当前回合 · 原生或 agy · <text | #seq>",
        "把补充内容或待交付消息并入正在运行的回合 · `/steer <text>`、`/steer #seq` 或 `/steer #seq <text>`。\n原生会话在下次模型请求前交付，agy 实时接收，其他 ACP 会话转为排队。可带图片，只在有活动回合时可用。",
    ),
    (
        "/redirect",
        "取消并按新方向开始 · <text | #seq>",
        "取消当前回合并按新方向重新开始 · `/redirect <text>`、`/redirect #seq` 或 `/redirect #seq <text>`。\n原有排队与未交付的补充会暂停，回合结算后按新方向开始新回合；可带图片。",
    ),
    (
        "/interrupt",
        "打断当前回合 · [text | #seq]",
        "打断正在运行的回合 · `/interrupt` 直接取消（同 `/cancel`），或 `/interrupt <text | #seq | #seq text>` 取消并立即改向（同 `/redirect`）。",
    ),
    (
        "/find",
        "搜索当前会话 · <关键词>",
        "在当前会话的问题、回答、报告和错误中搜索。支持 kind:/since:/until:/sort:/-排除/\"短语\"。Enter 跳转，Ctrl+P 预览。",
    ),
    (
        "/search",
        "搜索可见项目或论坛 · [forum <关键词> | [--project 路径] [--session ID] <关键词>]",
        "无参数打开交互搜索；`/search forum [关键词]` 搜索论坛帖与收藏（Enter 查看全帖与回复）。\n也支持 kind:/since:/until:/sort:/session:/project:/group:/-排除/\"短语\"。\nTab 切范围，Shift+Tab 切类型，Ctrl+S 切排序，Enter 跳转，Ctrl+P 预览。",
    ),
    (
        "/jump",
        "跳到大纲中的回复 · <编号>",
        "用 /outline 中的回复编号跳转，例如 /jump #3。编号与事件序号不同。",
    ),
    (
        "/rewind",
        "从旧问题重新提问",
        "选择回复，确认后在新会话编辑原问题和图片，文件不回退。",
    ),
    (
        "/messages",
        "搜索消息并选择操作",
        "选择用户或助手消息，跳转、回退、复制或分叉。全屏下也可右键点击消息。",
    ),
    (
        "/outline",
        "按提问或回答搜索并跳转到历史回复 · Ctrl+X o",
        "按时间倒序列出助手回复。输入关键词筛选，PgUp/PgDn 翻页，Enter 跳转，Ctrl+F 分叉，Ctrl+R 重新提问，Esc 关闭。",
    ),
    (
        "/sources",
        "查看本会话搜索来源与引用",
        "列出本会话网络搜索的来源标题、URL 与摘录。Enter 在文件工作台打开只读引用视图，Ctrl+Y 复制 URL，Ctrl+E 插入引用到草稿。",
    ),
    (
        "/queue",
        "管理或排队发送消息 · [#seq <新内容> | <text>]",
        "`/queue` 打开待交付队列面板（也可 `Ctrl+X q`），`/queue <text>` 把消息排在当前回合之后，`/queue #<seq> <新内容>` 原位修改指定排队消息。\n运行中直接输入并回车也会自动排队。",
    ),
    (
        "/requeue",
        "把待交付消息放回队列 · <seq> [新内容]",
        "把一条待交付（或已暂停）消息放回队列 · `/requeue <seq> [新内容]` 或 `/requeue #<seq> [新内容]`。\n`<seq>` 是待交付行显示的序号；带上新内容会原位修改文案。",
    ),
    (
        "/dequeue",
        "取回待交付消息到草稿 · [seq]",
        "把待交付消息从队列取回输入框草稿 · `/dequeue [seq]`，例如 `/dequeue 5` 或 `/dequeue #5`。\n省略序号时取回最近一条排队消息，保留文字与图片；若只想无损编辑请用 `Alt+↑`。",
    ),
    (
        "/drop",
        "直接删除待交付消息（不放回草稿） · [seq | all]",
        "直接取消并丢弃待交付消息 · `/drop` 删除最近一条，`/drop #5` 删除指定序号，`/drop all` 清空全部用户排队消息；别名 `/delete`。\n与 `/dequeue` 不同，删除不会把内容塞回输入框草稿。",
    ),
    (
        "/expand",
        "查看最近一次执行的代码与输出",
        "在分页里查看最近一次执行的前 12 行代码和末尾 20 行输出，`/expand 3` 看倒数第三次。\nPgUp/PgDn 滚动，Esc 返回，输入框里的草稿不变。",
    ),
    (
        "/copy",
        "复制最近一条答复",
        "复制最近一条答复。\n本机 Windows 用系统剪贴板，macOS 用 `pbcopy`，其余环境经 OSC 52 写入终端剪贴板。",
    ),
    (
        "/worktree",
        "查看隔离工作区",
        "/worktree [会话 ID] 查看起点、改动、未合入提交和作业。用 /sessions 进入工作区。",
    ),
    (
        "/diff",
        "查看相对 HEAD 的差异",
        "/diff [提交] · Tab 切换 HEAD、暂存、未暂存和未跟踪。\n/diff turn t1 [t2] [-- 路径] 查看回合净变化。",
    ),
    (
        "/turn-review",
        "为最近回合留下审阅备注 · <备注>",
        "为当前会话最近回合留下审阅备注 · `/turn-review <备注>`。\n审阅记录绑定该回合已提交的工作区快照；没有工作区改动时无法记录。",
    ),
    (
        "/revert",
        "撤销最近一次变更",
        "撤销最近一次变更。\n打开确认框对照差异，同意后还原文件；回合运行中不可用。",
    ),
    (
        "/context",
        "查看上下文",
        "查看上下文用量与构成。使用 `/context history` 展开压缩档案。",
    ),
    (
        "/usage",
        "查看用量",
        "查看本会话的用量：请求数、输入/缓存/输出 Token、费用与逐次请求明细。",
    ),
    (
        "/fold",
        "折叠工具结果 · [seq]",
        "折叠工具输出 · `/fold [<seq>]`，省略序号时折叠全部可折叠部分。\n折叠后模型只看到结果引用（folded、seq、outputId），看不到摘要。",
    ),
    (
        "/unfold",
        "展开工具结果",
        "恢复当前窗口中被折叠的工具输出。",
    ),
    (
        "/pin",
        "固定消息 · <seq>",
        "固定本会话的一条用户消息 · `/pin <seq>`，例如 `/pin 12`。\n只能按用户消息的序号固定；固定内容每回合都进入模型输入。",
    ),
    ("/unpin", "解除固定 · <seq>", "解除固定 · `/unpin <seq>`。"),
    (
        "/continue",
        "继续中断的请求",
        "仅继续 daemon 重启打断的最后一条用户请求，先检查已有工作。",
    ),
    (
        "/compact",
        "压缩上下文 · [说明]",
        "用 /compact [说明] 指定本次压缩需要保留的内容。",
    ),
    (
        "/handoff",
        "生成、打开或查看跨 Agent 交接总结 · [--open [目标]] [--file 路径] [说明] | show <ID>",
        "通过 daemon 生成紧凑的跨 Agent 交接 prompt（附带 through_seq、CLI 查询指针与可选文件快照）。\n加 `--open [target]` 时自动新建会话（支持模型或 ACP profile）并发送交接 prompt 后切换过去。\n用法: `/handoff [--open [--target <目标>]] [--file <路径>]... [说明]` 或 `/handoff show <ID>`。",
    ),
    (
        "/memory",
        "管理记忆 · [list|mode|search|add|pin|unpin|delete]",
        "`/memory` 或 `/memory list` 查看当前注入模式（auto/pinned/off）与记忆列表。\n`/memory mode <auto|pinned|off>` · `/memory search <关键词>` · `/memory add [--global] [<标题> :: ]<内容>` · `/memory pin|unpin|delete <ID>`。",
    ),
    (
        "/digest",
        "提炼当前会话记忆 · [global]",
        "从当前会话已提交历史提炼记忆卡片并保存（默认项目级，加 `global` 保存到全局记忆）。",
    ),
    (
        "/ports",
        "管理本地端口转发 · [list|forward <port> [label]|close <id>]",
        "`/ports` 或 `/ports list` 列出已转发端口。\n`/ports forward <端口> [标签]` 转发本地回环端口 · `/ports close <ID>` 关闭转发。",
    ),
    (
        "/advisor",
        "独立顾问第二意见 · [target] <问题>",
        "收集当前会话紧凑交接上下文，在只读新会话（支持模型或 ACP profile）中给出独立第二意见与评审。\n用法: `/advisor [target] <问题>`。",
    ),
    (
        "/verify",
        "只读核查最近一条助手回复",
        "提取当前标签页最近一条助手回复，通过 `/btw` 只读核查其中引用的 `file:line` 路径、符号、命令与 URL。",
    ),
    (
        "/trace",
        "查看当前会话追踪摘要 · 回合/工具/Token/缓存命中率/费用",
        "从当前标签页已载入事件与用量汇总展示总回合数、工具执行次数、Token、Prompt Cache 命中率、费用与逐轮摘要。",
    ),
    (
        "/attention",
        "跳转到最需要处理的后台标签页 · Ctrl+X ! / u",
        "跳转到优先级最高的后台标签页（优先等待决定的会话，其次未读失败/完成回合）；也可按 `Ctrl+X !` 或 `Ctrl+X u`。",
    ),
    (
        "/workspace",
        "新建或切换到工作区 · [--git] <路径>",
        "添加工作区并在新标签页中打开，保留已有的项目信任决定。\n支持 `/workspace <路径>` 或 `/workspace --git <路径>`（自动执行 `git init`）。",
    ),
    (
        "/external",
        "查看、导入或继续 Codex / Antigravity 会话",
        "/external list <codex|agy>\n/external open <codex|agy> <ID>（只读，按 p 查看更早消息）\n/external import <codex|agy> <ID> [--workspace <路径>]\n/external resume <codex|agy> <ID>",
    ),
    (
        "/star",
        "收藏助手回答到工作区论坛帖 · [seq]",
        "将当前对话最近一条（或指定 `seq` 的）助手回答收藏到当前工作区的论坛收藏帖（别名 `/fav`）。\n支持 `/star`、`/star 12` 或 `/star #12`。",
    ),
    (
        "/goal",
        "查看或设置目标 · [--check <CMD>] [<text>|clear]",
        "`/goal` 查看目标，`/goal <text>` 设置，`/goal clear` 清除。\n`/goal --check \"<COMMAND>\" <text>` 同时设置检查命令，供 /auto 判定目标是否完成。",
    ),
    (
        "/overnight",
        "夜间持续迭代 · [time=8h] [interval=10m] [turns=160] [cost=<美元>] [目标] | off",
        "`/overnight time=8h interval=10m 优化并验证性能` 每批 Todo 完成后继续。两次自动唤醒至少相隔 10 分钟，忙时等到空闲，只续一次。`/overnight off` 停止续跑。",
    ),
    (
        "/auto",
        "开启或关闭自主模式，无检查命令时 Todo 全部完成即停 · [turns=20] [time=1h] [interval=10m] [cost=<美元>] | off",
        "`/auto [turns=20] [time=1h] [interval=10m] [cost=<美元>]` 开启，`interval=0` 取消间隔，`/auto off` 关闭。\n要求已有未完成目标；有检查命令时按命令判定完成，没有时 Todo 全部完成即结束，仍受轮数、时间与费用预算限制。",
    ),
    (
        "/reload",
        "重新加载入口",
        "重新加载入口（AGENTS.md 等），让下一次模型请求看到最新内容。",
    ),
    (
        "/refine",
        "整理记忆 · [global]",
        "整理记忆 · `/refine [global]`。\n默认整理当前项目，`global` 整理全局记忆。",
    ),
    (
        "/distill",
        "提炼脚本或技能 · [global] <goal>",
        "从当前会话提炼脚本或技能 · `/distill [global] <goal>`。\n默认写入当前工作区，`global`（或 `--global`）写入全局 skills 目录。例如 `/distill 部署脚本` 或 `/distill global 部署技能`。",
    ),
    (
        "/grill",
        "让模型调研后逐轮提问，问清方案 · <主题>",
        "让模型先调研代码、再逐轮提问，直到问清方案 · `/grill <主题>`。\n每轮 1–4 个会实质改变结果的问题，最后输出共识摘要并单列未定条目。",
    ),
    (
        "/settings",
        "设置默认超时",
        "设置 ACP、Hook、Shell 和目标检查的超时。0 表示不限。",
    ),
    (
        "/config",
        "查看配置",
        "查看合并后的配置与各项来源，不含密钥。",
    ),
    (
        "/trust",
        "查看或设置工作区信任",
        "`/trust` 打开选择框，`/trust on` 信任、`/trust off` 不信任当前项目。\n`/trust all on` 信任当前主机已有和新增工作区，`/trust all off` 关闭默认信任。单项决定优先。",
    ),
    ("/skills", "列出技能", "列出发现的技能及其来源。"),
    (
        "/mcp",
        "查看 MCP 服务",
        "列出已配置的 MCP 服务器与传输方式。",
    ),
    (
        "!sh",
        "在会话的 Bash 中运行 · <command>",
        "在会话的 Bash 中运行 · `!sh <command>`。\n前缀之后（可跨多行）的内容作为一个回合运行，不调用模型；与模型的 shell 调用共用解释器状态，可用 `/cancel` 取消。",
    ),
    (
        "!py",
        "在会话的 Python 中运行 · <code>",
        "在会话的 Python 中运行 · `!py <code>`。\n前缀之后（可跨多行）的内容作为一个回合运行，不调用模型；与模型的 python 调用共用解释器状态，可用 `/cancel` 取消。",
    ),
];

/// The keys of the terminal, as `F1` shows them.
const KEYS: &[(&str, &str)] = &[
    ("F1 / ?（输入框为空时）", "本帮助"),
    ("Enter", "发送；回合运行中发入收件箱排队"),
    ("Shift+Enter / Alt+Enter / Ctrl+J", "换行"),
    ("Ctrl+A/E/B/F · Alt+B/F", "行首/行尾/左右移 · 按词左右移"),
    (
        "Ctrl+D/H/U/K/W · Alt+D · Ctrl+Y",
        "删字/删至首尾/删前后词/粘贴",
    ),
    ("Alt+E / Ctrl+X z", "切换输入框高度：自适应、半屏、全屏"),
    ("Ctrl+_ / Ctrl+7", "撤销编辑"),
    ("↑ / ↓", "补全菜单中移动；空草稿或首末屏幕行翻阅历史输入"),
    ("Tab", "补全斜杠命令或工作区路径"),
    (
        "Alt+↑ / Alt+↓",
        "在主输入框内逐条浏览并原位编辑待交付队列消息",
    ),
    #[cfg(unix)]
    ("Ctrl+Z", "挂起终端界面，后台回合继续运行，输入 fg 恢复"),
    #[cfg(not(unix))]
    ("Ctrl+Z", "无损编辑最近一条待交付消息（Esc 放弃并还原草稿）"),
    ("Esc", "逐层退出：弹窗 → 队列编辑 → 输入框高度 → 取消回合"),
    ("Ctrl+C", "取消回合；清空草稿；空闲时连按两次退出"),
    ("Ctrl+D（空输入）/ Ctrl+Q", "退出，后台回合继续运行"),
    (
        "Ctrl+X 前缀键",
        "n新建 t终端 aAgent w关闭 1-9 h/l切换 e编辑 z高度 p会话 o大纲 q队列 v展开 b旁路 s定时 !/u待处理",
    ),
    (
        "Ctrl+Tab / Ctrl+Shift+Tab",
        "下一个 / 上一个标签页（需终端支持增强键盘协议）",
    ),
    ("Alt+1..9 / Alt+← / Alt+→ / Alt+W", "切换 / 关闭标签页"),
    ("Ctrl+X k", "命令面板 · /palette"),
    ("Ctrl+X s", "定时/周期发送当前输入，或查看定时列表"),
    (
        "Ctrl+X m",
        "展开图表，Tab 切源码，i/Enter 高清预览，[] 切图，c 复制源码，s 源码，p PNG，v SVG",
    ),
    ("Ctrl+P", "会话选择器"),
    ("Ctrl+G", "多会话看板"),
];

#[derive(Clone, Copy)]
pub enum PaletteAction {
    Run,
    Draft,
    Leader(char),
    Ctrl(char),
}

// Navigation without a slash command. F1 and the palette share these bindings.
pub const NAV_KEYS: &[(&str, &str, PaletteAction)] = &[
    (
        "Ctrl+X h",
        "上一个标签页 · Alt+←",
        PaletteAction::Leader('h'),
    ),
    (
        "Ctrl+X l",
        "下一个标签页 · Alt+→",
        PaletteAction::Leader('l'),
    ),
    ("Ctrl+T", "完整记录", PaletteAction::Ctrl('t')),
    (
        "Ctrl+O",
        "详情：精简、折叠、轻度展开、完全展开",
        PaletteAction::Ctrl('o'),
    ),
];

pub fn palette_rows(acp_commands: &[(String, String)]) -> Vec<popup::PickerRow> {
    let row = |name: &str, text: &str, key: &str| popup::PickerRow {
        id: name.into(),
        group: None,
        search: format!("{name} {key} {text}"),
        line: Line::from(vec![
            Span::styled(format!("{name}  "), theme::accent()),
            Span::styled(
                if key.is_empty() {
                    String::new()
                } else {
                    format!("{key}  ")
                },
                theme::muted(),
            ),
            Span::raw(text.to_owned()),
        ]),
    };
    COMMANDS
        .iter()
        .filter(|(name, ..)| *name != "/palette")
        .map(|&(name, text, _)| {
            let key = match name {
                "/sessions" => "Ctrl+P · Ctrl+X p",
                "/agent" => "Ctrl+X a",
                "/queue" => "Ctrl+X q",
                "/schedule" => "Ctrl+X s",
                "/new" => "Ctrl+X n",
                "/terminal" => "Ctrl+X t",
                "/cancel" => "Ctrl+C",
                _ => "",
            };
            row(name, text, key)
        })
        .chain(acp_commands.iter().map(|(name, text)| row(name, text, "")))
        .chain(NAV_KEYS.iter().map(|&(key, text, _)| row(key, text, "")))
        .collect()
}

/// The keys of the full-screen timeline.
const TIMELINE: &[(&str, &str)] = &[
    ("Ctrl+X g / Ctrl+Home", "跳到对话开头"),
    (
        "Ctrl+X r",
        "最近一条回复置顶（没有回复则为最后一条用户消息）",
    ),
    ("Ctrl+X G / Ctrl+End", "跳到底部并继续跟随新输出"),
    (
        "Ctrl+X v",
        "在正文选择执行记录：↑↓ 移动，Enter 单独展开或收起，Esc 回到输入",
    ),
];

/// What the mouse does in the full-screen layout.
const MOUSE: &[(&str, &str)] = &[
    ("滚轮 / PgUp / PgDn", "滚动对话记录"),
    ("点击标签", "切换标签页"),
    (
        "点击执行记录",
        "单独展开或收起这一次调用（拖动选择时不触发）",
    ),
    ("点击 F1 帮助", "打开本帮助"),
    ("点击提问选项", "单选时选中并进入下一题，多选时勾选"),
    ("拖动选择", "松开后复制所选文字"),
    ("Shift+拖动", "终端原生选择（多数终端支持）"),
];

/// The lines of the help: keys, the mouse when it is captured, commands.
pub fn help(fullscreen: bool) -> Vec<Line<'static>> {
    let row = |(key, text): &(&str, &str)| {
        let pad = 34usize.saturating_sub(Span::raw(*key).width());
        Line::from(vec![
            Span::styled(format!("  {key}{}", " ".repeat(pad)), theme::accent()),
            Span::raw((*text).to_owned()),
        ])
    };
    let mut lines = vec![Line::styled("按键", theme::bold())];
    lines.extend(KEYS.iter().map(row));
    lines.extend(NAV_KEYS.iter().map(|&(key, text, _)| row(&(key, text))));
    lines.push(Line::default());
    if fullscreen {
        lines.push(Line::styled("鼠标", theme::bold()));
        lines.extend(MOUSE.iter().map(row));
        lines.push(Line::default());
        lines.push(Line::styled("时间线", theme::bold()));
        lines.extend(TIMELINE.iter().map(row));
    } else {
        lines.push(Line::styled(
            "inline 模式不捕获鼠标：用终端自己的滚轮、选择与复制",
            theme::muted(),
        ));
    }
    lines.push(Line::default());
    lines.push(Line::styled("命令", theme::bold()));
    lines.extend(COMMANDS.iter().map(|(key, text, _)| row(&(*key, *text))));
    lines
}

/// Commands that cannot run without an argument: completion leaves the cursor
/// after a space instead of submitting.
/// The path of `/image <path>`. Joined to a workspace, an absolute path stays.
pub fn image_path(text: &str) -> Option<&str> {
    let path = text.trim().strip_prefix("/image")?;
    path.starts_with(char::is_whitespace)
        .then(|| path.trim())
        .filter(|path| !path.is_empty())
}

pub fn takes_argument(name: &str) -> bool {
    matches!(
        name,
        "/steer"
            | "/image"
            | "/redirect"
            | "/find"
            | "/jump"
            | "/requeue"
            | "/pin"
            | "/unpin"
            | "/distill"
            | "/grill"
            | "/logout"
            | "/name"
            | "/open"
            | "/preview"
            | "/edit"
            | "/advisor"
            | "/source"
            | "/workspace"
            | "/external"
            | "/turn-review"
            | "!sh"
            | "!py"
    )
}

pub(super) fn is_known_command(name: &str) -> bool {
    COMMANDS.iter().any(|(cmd, ..)| *cmd == name)
        || matches!(
            name,
            "/exit" | "/resume" | "/delete" | "/permission" | "/term" | "/fav"
        )
}

/// Split a command name immediately followed by non-ASCII text (e.g. `/plan重构认证`).
fn split_non_ascii_command(text: &str) -> Option<(&'static str, &str)> {
    COMMANDS.iter().find_map(|(cmd, ..)| {
        let rest = text.strip_prefix(cmd)?;
        let first = rest.chars().next()?;
        (!first.is_ascii()).then_some((*cmd, rest))
    })
}

/// The commands the input names so far: those whose name starts with it come
/// first, then the ones whose name and description match it fuzzily. Once a
/// space follows, arguments are being typed and nothing matches.
pub fn matches(input: &str) -> Vec<(&'static str, &'static str)> {
    // Let the parser handle exact aliases before fuzzy descriptions can steal Enter.
    if input.contains(char::is_whitespace)
        || is_known_command(input) && !COMMANDS.iter().any(|(cmd, ..)| *cmd == input)
        || split_non_ascii_command(input).is_some()
    {
        return Vec::new();
    }
    let texts: Vec<String> = COMMANDS
        .iter()
        .map(|(command, text, _)| format!("{command} {text}"))
        .collect();
    let mut order = list::rank(&texts, input.trim_start_matches('/'), |text| text);
    order.sort_by_key(|&index| !COMMANDS[index].0.starts_with(input));
    order
        .into_iter()
        .map(|index| (COMMANDS[index].0, COMMANDS[index].1))
        .collect()
}

/// The command whose arguments follow the input: its first word names one
/// exactly, so the menu keeps its help while the user types those arguments.
pub fn active(input: &str) -> Option<(&'static str, &'static str)> {
    let (name, _) = input.split_once(char::is_whitespace)?;
    COMMANDS
        .iter()
        .find(|(command, ..)| *command == name)
        .map(|(command, text, _)| (*command, *text))
}

/// The help paragraph of a command, shown under the menu.
pub fn help_text(name: &str) -> Option<&'static str> {
    COMMANDS
        .iter()
        .find(|(command, ..)| *command == name)
        .map(|(_, _, help)| *help)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse_as_documented() {
        let kind = |input| match parse(input).unwrap() {
            Command::Control(ControlOp::Fold { through: None }) => "fold",
            Command::Control(ControlOp::Fold { through: Some(20) }) => "fold 20",
            Command::Control(ControlOp::Pin(12)) => "pin",
            Command::Control(ControlOp::SetModel(_)) => "set-model",
            Command::Control(ControlOp::SetFast(_)) => "set-fast",
            Command::Control(ControlOp::SetEffort(_)) => "set-effort",
            Command::Control(ControlOp::SetGoal { .. }) => "set-goal",
            Command::Control(ControlOp::ClearGoal {}) => "clear-goal",
            Command::Control(ControlOp::StartAuto { .. }) => "start-auto",
            Command::Control(ControlOp::StopAuto {}) => "stop-auto",
            Command::Query(Query::Goal) => "goal",
            Command::Plan(_) => "plan",
            Command::Permissions => "permissions",
            Command::TrustAll(true) => "trust all on",
            Command::TrustAll(false) => "trust all off",
            Command::Trust(None) => "trust",
            Command::Trust(Some(true)) => "trust on",
            Command::Trust(Some(false)) => "trust off",
            Command::Control(ControlOp::SetPermissions { .. }) => "set-permissions",
            Command::Turn(TurnOp::Refine { global: true }) => "refine global",
            Command::Turn(TurnOp::Distill { global: false, .. }) => "distill",
            Command::Turn(TurnOp::Distill { global: true, .. }) => "distill global",
            Command::Turn(TurnOp::Execute { python: true, .. }) => "py",
            Command::Turn(TurnOp::Execute { python: false, .. }) => "sh",
            Command::Models { .. } => "models",
            Command::Effort => "effort",
            Command::Cancel => "cancel",
            Command::Redirect(InboxTarget::Text(_)) => "redirect",
            Command::Redirect(InboxTarget::Seq(_)) => "redirect-seq",
            Command::Redirect(InboxTarget::Replace { .. }) => "redirect-replace",
            Command::Message(ref text) if text == "later" => "message",
            Command::Steer(InboxTarget::Text(_)) => "steer",
            Command::Steer(InboxTarget::Seq(_)) => "steer-seq",
            Command::Steer(InboxTarget::Replace { .. }) => "steer-replace",
            Command::Outline => "outline",
            Command::Rewind => "rewind",
            Command::QueueOpen => "queue-open",
            Command::QueueEdit { .. } => "queue-edit",
            Command::Requeue { seq: 5, text: None } => "requeue",
            Command::Requeue {
                seq: 5,
                text: Some(_),
            } => "requeue-text",
            Command::Dequeue(None) => "dequeue",
            Command::Dequeue(Some(5)) => "dequeue-seq",
            Command::Drop(DropTarget::Latest) => "drop",
            Command::Drop(DropTarget::Seq(5)) => "drop-seq",
            Command::Drop(DropTarget::All) => "drop-all",
            _ => "other",
        };
        assert_eq!(kind("/fold"), "fold");
        assert_eq!(kind("/fold 20"), "fold 20");
        assert_eq!(kind("/pin 12"), "pin");
        assert_eq!(kind("/model"), "models");
        assert_eq!(kind("/model fast"), "set-model");
        assert_eq!(kind("/fast"), "set-fast");
        assert_eq!(kind("/fast off"), "set-fast");
        assert_eq!(kind("/effort"), "effort");
        assert_eq!(kind("/effort high"), "set-effort");
        assert_eq!(kind("/refine global"), "refine global");
        assert_eq!(kind(" /distill speed up \n"), "distill");
        assert_eq!(kind("/distill global release skill"), "distill global");
        assert_eq!(kind("/distill --global release skill"), "distill global");
        assert!(matches!(
            parse("/distill --global  release skill ").unwrap(),
            Command::Turn(TurnOp::Distill { goal, global: true }) if goal == "release skill"
        ));
        assert_eq!(kind("/goal"), "goal");
        assert_eq!(kind("/goal ship it"), "set-goal");
        assert_eq!(kind("/goal clear"), "clear-goal");
        assert_eq!(kind("/goal --check 'cargo test' ship it"), "set-goal");
        assert_eq!(kind("/plan"), "plan");
        assert_eq!(kind("/permissions"), "permissions");
        assert_eq!(kind("/permission"), "permissions");
        assert_eq!(kind("/permissions 完全访问"), "set-permissions");
        assert_eq!(kind("/permissions auto"), "set-permissions");
        assert!(matches!(
            parse("/permissions auto --network --gpu --writable /data --writable=/logs").unwrap(),
            Command::Control(ControlOp::SetPermissions {
                sandbox: crate::config::SandboxMode::WorkspaceWrite,
                approval: crate::config::Approval::Auto,
                network: Some(true),
                gpu: Some(true),
                writable_roots: Some(roots),
            }) if roots == [std::path::PathBuf::from("/data"), std::path::PathBuf::from("/logs")]
        ));
        assert!(parse("/permissions bogus").is_err());
        assert!(
            matches!(parse("/goal --check \"cargo test\" ship it").unwrap(),
                Command::Control(ControlOp::SetGoal { text, check })
                    if text == "ship it" && check.as_deref() == Some("cargo test"))
        );
        assert!(parse("/goal --check").is_err());
        assert!(parse("/goal --check \"cargo test\"").is_err());
        assert!(
            matches!(parse("/overnight time=6h interval=10m 优化性能").unwrap(), Command::Control(ControlOp::StartAuto { overnight: true, time_ms: Some(21_600_000), interval_ms: Some(600_000), goal: Some(g), .. }) if g == "优化性能")
        );
        assert_eq!(kind("/overnight off"), "stop-auto");
        assert_eq!(kind("/auto"), "start-auto");
        assert_eq!(kind("/auto off"), "stop-auto");
        assert!(matches!(
            parse("/auto turns=5 time=30m cost=1.5").unwrap(),
            Command::Control(ControlOp::StartAuto {
                turns: Some(5),
                time_ms: Some(1_800_000),
                cost_usd: Some(c),
                goal: None,
                unlimited: false, overnight: false, interval_ms: None,
            }) if (c - 1.5).abs() < 1e-9
        ));
        assert!(matches!(
            parse("/auto unlimited 完成整个项目重构").unwrap(),
            Command::Control(ControlOp::StartAuto {
                turns: None,
                time_ms: None,
                cost_usd: None,
                goal: Some(g),
                unlimited: true, overnight: false, interval_ms: None,
            }) if g == "完成整个项目重构"
        ));
        assert!(matches!(
            parse("/auto 完成整个项目重构").unwrap(),
            Command::Control(ControlOp::StartAuto {
                turns: None,
                time_ms: None,
                cost_usd: None,
                goal: Some(g),
                unlimited: false, overnight: false, interval_ms: None,
            }) if g == "完成整个项目重构"
        ));
        assert!(parse("/auto").unwrap().runs_during_turn());
        assert!(parse("/auto off").unwrap().runs_during_turn());
        assert_eq!(kind("/steer more"), "steer");
        assert_eq!(kind("/steer 5"), "steer-seq");
        assert_eq!(kind("/steer #5"), "steer-seq");
        assert_eq!(kind("/steer 5 items stay prose"), "steer");
        assert_eq!(kind("/steer #5 updated prompt"), "steer-replace");
        assert_eq!(kind("/requeue 5"), "requeue");
        assert_eq!(kind("/requeue #5"), "requeue");
        assert_eq!(kind("/requeue #5 updated"), "requeue-text");
        assert_eq!(kind("/dequeue"), "dequeue");
        assert_eq!(kind("/dequeue 5"), "dequeue-seq");
        assert_eq!(kind("/dequeue #5"), "dequeue-seq");
        assert_eq!(kind("/queue"), "queue-open");
        assert_eq!(kind("/queue #5 edited"), "queue-edit");
        assert_eq!(kind("/queue later"), "message");
        assert_eq!(kind("/drop"), "drop");
        assert_eq!(kind("/drop 5"), "drop-seq");
        assert_eq!(kind("/drop #5"), "drop-seq");
        assert_eq!(kind("/delete all"), "drop-all");
        assert!(parse("/queue").unwrap().runs_during_turn());
        assert!(parse("/queue #5 edited").unwrap().runs_during_turn());
        assert!(parse("/drop all").unwrap().runs_during_turn());
        assert_eq!(kind("/interrupt"), "cancel");
        assert_eq!(kind("/interrupt pivot now"), "redirect");
        assert_eq!(kind("/redirect 5"), "redirect-seq");
        assert_eq!(kind("/redirect #5"), "redirect-seq");
        assert_eq!(kind("/redirect 5 items stay prose"), "redirect");
        assert_eq!(kind("/redirect #5 updated direction"), "redirect-replace");
        assert_eq!(kind("/interrupt 5"), "redirect-seq");
        assert_eq!(kind("/interrupt #5"), "redirect-seq");
        assert_eq!(kind("/interrupt 5 items stay prose"), "redirect");
        assert_eq!(kind("/interrupt #5 updated direction"), "redirect-replace");
        assert!(parse("/queue later").unwrap().runs_during_turn());
        assert!(parse("/dequeue").unwrap().runs_during_turn());
        assert!(parse("/steer 5").unwrap().runs_during_turn());
        assert!(parse("/redirect #5").unwrap().runs_during_turn());
        assert!(parse("/interrupt").unwrap().runs_during_turn());
        assert!(parse("/interrupt #5").unwrap().runs_during_turn());
        assert_eq!(kind("!sh ls -a"), "sh");
        assert_eq!(kind("!py\nx = 1\nprint(x)"), "py");
        assert_eq!(kind("!shell"), "other");
        assert!(matches!(
            parse("/grill 缓存设计").unwrap(),
            Command::Message(text) if text == crate::grill_prompt("缓存设计")
                && text.contains("praxis.ask_user")
        ));
        assert!(matches!(
            parse("/memory").unwrap(),
            Command::Memory(MemoryCommand::List)
        ));
        assert!(matches!(
            parse("/memory mode pinned").unwrap(),
            Command::Memory(MemoryCommand::Mode(ref m)) if m == "pinned"
        ));
        assert!(matches!(
            parse("/memory add --global Key :: Value body").unwrap(),
            Command::Memory(MemoryCommand::Add { global: true, ref title, ref content })
                if title == "Key" && content == "Value body"
        ));
        assert!(matches!(
            parse("/digest global").unwrap(),
            Command::Digest { global: true }
        ));
        assert!(matches!(
            parse("/ports forward 3000 dev server").unwrap(),
            Command::Ports(PortsCommand::Forward { port: 3000, label: Some(ref l) }) if l == "dev server"
        ));
        assert!(matches!(
            parse("/advisor openai/gpt-5.4 check this").unwrap(),
            Command::Advisor { target: None, ref question } if question == "openai/gpt-5.4 check this"
        ));
        assert!(matches!(
            parse("/handoff --open openai/gpt-5.4 focus tests").unwrap(),
            Command::Handoff(HandoffCommand::Open { note: Some(ref n), .. })
                if n == "openai/gpt-5.4 focus tests"
        ));
        assert!(matches!(parse("/verify").unwrap(), Command::Verify(None)));
        assert!(matches!(parse("/trace").unwrap(), Command::Trace));
        assert!(matches!(parse("/attention").unwrap(), Command::Attention));
        assert!(matches!(
            parse("/plan重构 auth 模块").unwrap(),
            Command::Plan(Some(ref task)) if task == "重构 auth 模块"
        ));
        assert!(matches!(
            parse("/plan重构").unwrap(),
            Command::Plan(Some(ref task)) if task == "重构"
        ));
        assert!(matches!(
            parse("/workspace /tmp/new-ws").unwrap(),
            Command::Workspace { ref path, git_init: false } if path == "/tmp/new-ws"
        ));
        assert!(matches!(
            parse("/workspace --git /tmp/new-ws").unwrap(),
            Command::Workspace { ref path, git_init: true } if path == "/tmp/new-ws"
        ));
        assert!(matches!(
            parse("/workspace /tmp/new-ws --git").unwrap(),
            Command::Workspace { ref path, git_init: true } if path == "/tmp/new-ws"
        ));
        assert!(matches!(
            parse("/workspace \"/tmp/my ws\" --git").unwrap(),
            Command::Workspace { ref path, git_init: true } if path == "/tmp/my ws"
        ));
        assert!(matches!(parse("/star").unwrap(), Command::Star(None)));
        assert!(matches!(parse("/fav").unwrap(), Command::Star(None)));
        assert!(matches!(
            parse("/star 12").unwrap(),
            Command::Star(Some(12))
        ));
        assert!(matches!(
            parse("/fav #12").unwrap(),
            Command::Star(Some(12))
        ));
        assert!(matches!(
            parse("/search forum").unwrap(),
            Command::SearchForum(ref q) if q.is_empty()
        ));
        assert!(matches!(
            parse("/search forum 缓存设计").unwrap(),
            Command::SearchForum(ref q) if q == "缓存设计"
        ));
        assert!(matches!(
            parse("/search --project /tmp forum").unwrap(),
            Command::Search(ref scope, ref q)
                if scope.project.as_deref() == Some("/tmp") && q == "forum"
        ));
        assert!(takes_argument("/workspace"));
        assert!(!takes_argument("/star"));
        assert!(takes_argument("/source"));
        assert!(takes_argument("!sh"));
        assert!(takes_argument("!py"));
    }

    #[test]
    fn review_command_requires_a_note() {
        assert!(matches!(
            parse("/turn-review 核对边界").unwrap(),
            Command::Review(ref note) if note == "核对边界"
        ));
        assert!(parse("/turn-review").is_err());
        assert!(parse("/turn-review   ").is_err());
        assert!(takes_argument("/turn-review"));
        assert!(parse("/turn-review 核对边界").unwrap().needs_daemon());
        assert!(!parse("/turn-review 核对边界").unwrap().runs_during_turn());
    }

    #[test]
    fn every_command_documents_itself_and_arguments_keep_it_active() {
        let mut names = std::collections::HashSet::new();
        for (name, text, help) in COMMANDS {
            assert!(names.insert(name), "重复命令 {name}");
            assert!(!text.is_empty(), "{name}");
            assert!(!help.is_empty(), "{name}");
            assert!(help.lines().count() <= 4, "{name}: {help:?}");
        }
        // Names that start with the input come first, fuzzy matches follow.
        let ranked = matches("/st");
        assert_eq!([ranked[0].0, ranked[1].0], ["/status", "/steer"]);
        assert_eq!(
            active("/steer fix the test").map(|(name, _)| name),
            Some("/steer")
        );
        assert!(help_text("/steer").is_some());
        assert_eq!(active("/unknown word"), None);
    }

    #[test]
    fn messages_keep_their_text_and_bad_arguments_are_usage_errors() {
        for text in [
            "  indented\nsecond line\n",
            "/unknown word",
            "fold the laundry ",
        ] {
            assert!(matches!(parse(text).unwrap(), Command::Message(sent) if sent == text));
        }
        assert!(parse(" \n\t").is_err());
        for text in [
            "/fold abc",
            "/fold -1",
            "/distill",
            "/distill global",
            "/distill --global",
            "/grill",
            "/pin x",
            "/pin",
            "/unpin 1 2",
            "/auto turns=abc",
            "/auto time=bogus",
            "/auto cost=-1",
            "/auto off extra",
            "/usage now",
            "/refine local",
            "/steer ",
            "/redirect ",
            "/queue #3",
            "/requeue x",
            "/dequeue x",
            "/drop x",
            "/workspace",
            "/workspace --git",
            "/workspace --unknown /tmp/a",
            "/star abc",
            "/fav -1",
        ] {
            let error = parse(text).err().unwrap_or_else(|| panic!("{text}"));
            assert!(error.to_string().starts_with("用法: /"), "{text}: {error}");
        }
    }
}
