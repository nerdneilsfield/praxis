//! Slash commands. The terminal parses them; the daemon only receives
//! structured operations.

use super::theme;
use crate::{
    ControlOp, Result, TurnOp, auth::AuthCommand, config::SandboxMode, schedule::ScheduleKind,
};
use ratatui::text::{Line, Span};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Query {
    Usage,
    Context,
    Goal,
    Config,
    Trust,
    Skills,
    Mcp,
    Doctor,
    Status,
}

pub enum Command {
    /// Text for the model.
    Message(String),
    Turn(TurnOp),
    Control(ControlOp),
    Steer(String),
    Redirect(String),
    Requeue(i64),
    Query(Query),
    Auth(AuthCommand),
    /// `/login` without a provider: choose one.
    Login,
    /// `/model` without a name: choose one.
    Models {
        refresh: bool,
    },
    /// `/effort` without a level: show it.
    Effort,
    Help,
    Version,
    Quit,
    New,
    Close,
    Board,
    Sessions,
    /// `/fork [prompt]`
    Fork(Option<String>),
    /// `/btw <question>`
    Btw(String),
    Cancel,
    Copy,
    Diff,
    Revert,
    /// `/name <名字>`
    Name(String),
    /// `/watches`
    Watches,
    /// `/todo`: edit this session's todo list.
    Todo,
    /// `/plan`: switch between build and plan mode.
    Plan,
    /// `/sandbox`: choose the session sandbox mode.
    Sandbox,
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
}

const GOAL_USAGE: &str = "用法: /goal [--check <COMMAND>] [<text>|clear]";
const AUTO_USAGE: &str = "用法: /auto [turns=20] [time=1h] [cost=<美元>] | off";

fn auto_command(arg: &str) -> Result<Command> {
    if arg == "off" {
        return Ok(Command::Control(ControlOp::StopAuto {}));
    }
    let mut turns = None;
    let mut time: Option<&str> = None;
    let mut cost = None;
    for token in arg.split_whitespace() {
        let Some((key, value)) = token.split_once('=') else {
            return Err(AUTO_USAGE.into());
        };
        if value.is_empty() {
            return Err(AUTO_USAGE.into());
        }
        match key {
            "turns" => {
                turns = Some(
                    value
                        .parse::<u32>()
                        .map_err(|_| format!("{AUTO_USAGE} · 无效 turns {value:?}"))?,
                );
            }
            "time" => time = Some(value),
            "cost" => {
                let raw = value.strip_prefix('$').unwrap_or(value);
                cost = Some(
                    raw.parse::<f64>()
                        .map_err(|_| format!("{AUTO_USAGE} · 无效 cost {value:?}"))?,
                );
            }
            _ => return Err(AUTO_USAGE.into()),
        }
    }
    let (turns, time_ms, cost_usd) = crate::parse_auto_budget(turns, time, cost)
        .map_err(|err| format!("{AUTO_USAGE} · {err}"))?;
    Ok(Command::Control(ControlOp::StartAuto {
        turns: Some(turns),
        time_ms: Some(time_ms),
        cost_usd,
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

pub fn parse(input: &str) -> Result<Command> {
    let text = input.trim();
    if text.is_empty() {
        return Err("空消息".into());
    }
    let (name, arg) = text
        .split_once(char::is_whitespace)
        .map_or((text, ""), |(name, arg)| (name, arg.trim()));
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
    let seq = |usage: &str| {
        arg.parse::<i64>()
            .ok()
            .filter(|seq| *seq >= 0)
            .ok_or_else(|| format!("用法: {usage}"))
    };
    let text_arg = |usage: &str| {
        if arg.is_empty() {
            Err(format!("用法: {usage}"))
        } else {
            Ok(arg.to_owned())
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
        "/help" => bare(Command::Help),
        "/doctor" => bare(Command::Query(Query::Doctor)),
        "/status" => bare(Command::Query(Query::Status)),
        "/version" => bare(Command::Version),
        "/quit" | "/exit" => bare(Command::Quit),
        "/new" => bare(Command::New),
        "/close" => bare(Command::Close),
        "/board" => bare(Command::Board),
        "/sessions" | "/resume" => bare(Command::Sessions),
        "/name" => Ok(Command::Name(text_arg("/name <名字>")?)),
        "/watches" => bare(Command::Watches),
        "/todo" => bare(Command::Todo),
        "/plan" => bare(Command::Plan),
        "/sandbox" if arg.is_empty() => Ok(Command::Sandbox),
        "/sandbox" => SandboxMode::parse(arg)
            .map(|mode| Command::Control(ControlOp::SetSandbox(mode)))
            .map_err(|err| {
                format!("用法: /sandbox [workspace-write|read-only|off] · {err}").into()
            }),
        "/schedule" if arg.is_empty() => Ok(Command::Schedules),
        "/schedule" => crate::schedule::parse_tui_add(arg)
            .map(|(kind, spec, prompt)| Command::ScheduleAdd { kind, spec, prompt })
            .map_err(|err| {
                format!("用法: /schedule [10m | every:30m | \"cron:0 9 * * 1-5\"] <prompt> · {err}")
                    .into()
            }),
        "/jobs" => bare(Command::Jobs),
        "/fork" => Ok(Command::Fork((!arg.is_empty()).then(|| arg.to_owned()))),
        "/btw" => Ok(Command::Btw(text_arg("/btw <question>")?)),
        "/cancel" => bare(Command::Cancel),
        "/copy" => bare(Command::Copy),
        "/diff" => bare(Command::Diff),
        "/revert" => bare(Command::Revert),
        "/usage" => bare(Command::Query(Query::Usage)),
        "/context" => bare(Command::Query(Query::Context)),
        "/goal" => goal_command(arg),
        "/auto" => auto_command(arg),
        "/config" => bare(Command::Query(Query::Config)),
        "/trust" => bare(Command::Query(Query::Trust)),
        "/skills" => bare(Command::Query(Query::Skills)),
        "/mcp" => bare(Command::Query(Query::Mcp)),
        "/models" if arg.is_empty() => Ok(Command::Models { refresh: false }),
        "/models" if arg == "refresh" => Ok(Command::Models { refresh: true }),
        "/models" => Err("用法: /models [refresh]".into()),
        "/model" if arg.is_empty() => Ok(Command::Models { refresh: false }),
        "/model" => Ok(Command::Control(ControlOp::SetModel(arg.to_owned()))),
        "/effort" if arg.is_empty() => Ok(Command::Effort),
        "/effort" => Ok(Command::Control(ControlOp::SetEffort(arg.to_owned()))),
        "/reload" => bare(Command::Control(ControlOp::Reload {})),
        "/unfold" => bare(Command::Control(ControlOp::Unfold {})),
        "/compact" => bare(Command::Turn(TurnOp::Compact {})),
        "/fold" if arg.is_empty() => Ok(Command::Control(ControlOp::Fold { through: None })),
        "/fold" => Ok(Command::Control(ControlOp::Fold {
            through: Some(seq("/fold [seq]")?),
        })),
        "/pin" => Ok(Command::Control(ControlOp::Pin(seq("/pin <seq>")?))),
        "/unpin" => Ok(Command::Control(ControlOp::Unpin(seq("/unpin <seq>")?))),
        "/steer" => Ok(Command::Steer(text_arg("/steer <text>")?)),
        "/redirect" => Ok(Command::Redirect(text_arg("/redirect <text>")?)),
        "/requeue" => Ok(Command::Requeue(seq("/requeue <seq>")?)),
        "/grill" => Ok(Command::Message(crate::grill_prompt(&text_arg(
            "/grill <主题>",
        )?))),
        "/distill" => Ok(Command::Turn(TurnOp::Distill {
            goal: text_arg("/distill <goal>")?,
        })),
        "/refine" => match arg {
            "" => Ok(Command::Turn(TurnOp::Refine { global: false })),
            "global" => Ok(Command::Turn(TurnOp::Refine { global: true })),
            _ => Err("用法: /refine [global]".into()),
        },
        "!sh" | "!py" => Ok(Command::Turn(TurnOp::Execute {
            python: name == "!py",
            command: text_arg(&format!("{name} <program>"))?,
        })),
        _ => Ok(Command::Message(input.to_owned())),
    }
}

impl Command {
    /// Whether it may be sent while a turn runs.
    pub fn runs_during_turn(&self) -> bool {
        matches!(
            self,
            Self::Control(
                ControlOp::StartAuto { .. } | ControlOp::StopAuto {} | ControlOp::SetSandbox(_)
            )
        ) || !matches!(
            self,
            Self::Turn(_)
                | Self::Control(_)
                | Self::Revert
                | Self::Fork(_)
                | Self::Auth(
                    AuthCommand::Login { .. }
                        | AuthCommand::LoginCustom { .. }
                        | AuthCommand::AddAccount
                        | AuthCommand::Use { .. }
                        | AuthCommand::Logout { .. }
                )
                | Self::Login
                | Self::Models { .. }
        )
    }
}

pub const COMMANDS: &[(&str, &str)] = &[
    ("/help", "显示命令"),
    ("/doctor", "检查本机环境"),
    ("/status", "Daemon 状态、资源与各时间窗口的用量"),
    ("/login", "登录账号"),
    ("/logout", "退出账号 · <provider>"),
    (
        "/auth",
        "切换或查看账号 · use <provider> [--account NAME] | status",
    ),
    ("/model", "选择或设置模型"),
    ("/models", "打开模型列表 · refresh 先刷新模型、上下文和价格"),
    ("/effort", "查看或设置思考强度"),
    ("/new", "在新标签页开始空会话"),
    ("/close", "关闭当前标签页 · Alt+W"),
    ("/board", "打开看板 · Ctrl+G"),
    ("/sessions", "浏览会话"),
    ("/name", "设置会话名字 · <名字>"),
    ("/watches", "列出本会话的回调"),
    ("/jobs", "查看后台进程与子会话"),
    ("/todo", "编辑本会话的 Todo 列表"),
    ("/plan", "切换 build / plan 模式"),
    (
        "/sandbox",
        "设置本会话的 sandbox · [workspace-write|read-only|off]",
    ),
    ("/schedule", "列出或新增本会话定时任务 · [<spec> <prompt>]"),
    ("/fork", "从当前会话分叉 · [prompt] 作为分叉的第一条消息"),
    ("/btw", "旁路提问，不进入对话 · <question>"),
    ("/cancel", "取消当前回合"),
    ("/quit", "退出"),
    ("/image", "附加图片 · <path> · Ctrl+V 粘贴剪贴板图片"),
    ("/steer", "补充给当前回合 · <text>"),
    ("/redirect", "取消并按新方向开始 · <text>"),
    ("/requeue", "把待交付消息放回队列 · <seq>"),
    ("/copy", "复制最近一条答复"),
    ("/diff", "查看相对 HEAD 的差异"),
    ("/revert", "撤销最近一次变更"),
    ("/context", "查看上下文"),
    ("/usage", "查看用量"),
    ("/fold", "折叠工具结果 · [seq]"),
    ("/unfold", "展开工具结果"),
    ("/pin", "固定消息 · <seq>"),
    ("/unpin", "解除固定 · <seq>"),
    ("/compact", "压缩上下文"),
    ("/goal", "查看或设置目标 · [--check <CMD>] [<text>|clear]"),
    (
        "/auto",
        "开启或关闭自主模式，无检查命令时 Todo 全部完成即停 · [turns=20] [time=1h] [cost=<美元>] | off",
    ),
    ("/reload", "重新加载入口"),
    ("/refine", "整理记忆 · [global]"),
    ("/distill", "提炼脚本或技能 · <goal>"),
    ("/grill", "让模型调研后逐轮提问，问清方案 · <主题>"),
    ("/config", "查看配置"),
    ("/trust", "查看工作区信任"),
    ("/skills", "列出技能"),
    ("/mcp", "查看 MCP 服务"),
    ("!sh", "在会话的 Bash 中运行 · <command>"),
    ("!py", "在会话的 Python 中运行 · <code>"),
];

/// The keys of the terminal, as `F1` shows them.
const KEYS: &[(&str, &str)] = &[
    ("Enter", "发送；回合运行中发入收件箱排队"),
    ("Shift+Enter / Alt+Enter / Ctrl+J", "换行"),
    ("Ctrl+E", "切换输入框高度：自适应、半屏、全屏"),
    ("Ctrl+U / Ctrl+K / Ctrl+W", "删至行首 / 删至行尾 / 删除前词"),
    ("Ctrl+_ / Ctrl+7", "撤销编辑"),
    ("↑ / ↓", "补全菜单中移动；空草稿或首末屏幕行翻阅历史输入"),
    ("Tab", "补全斜杠命令或工作区路径"),
    ("Ctrl+X", "在 $VISUAL / $EDITOR（默认 vi）里编辑草稿"),
    ("Ctrl+Z", "取回最近一条排队消息"),
    ("Esc", "逐层退出：弹窗 → 执行详情 → 输入框高度 → 取消回合"),
    ("Ctrl+C", "取消回合；清空草稿；空闲时连按两次退出"),
    ("Ctrl+D / Ctrl+Q", "退出，后台回合继续运行"),
    ("Alt+1..9 / Alt+← / Alt+→", "切换标签页"),
    ("Alt+W", "关闭当前标签页"),
    ("Ctrl+O", "展开或收起正在运行的执行"),
    ("Ctrl+R", "思维链：折叠、只展开正在生成的、全部展开"),
    ("Ctrl+T", "完整记录"),
    ("Ctrl+P", "会话选择器"),
    ("Ctrl+G", "多会话看板"),
    ("F1 / ?（输入框为空时）", "本帮助"),
];

/// What the mouse does in the full-screen layout.
const MOUSE: &[(&str, &str)] = &[
    ("滚轮 / PgUp / PgDn", "滚动对话记录"),
    ("点击标签", "切换标签页"),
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
    lines.push(Line::default());
    if fullscreen {
        lines.push(Line::styled("鼠标", theme::bold()));
        lines.extend(MOUSE.iter().map(row));
    } else {
        lines.push(Line::styled(
            "inline 模式不捕获鼠标：用终端自己的滚轮、选择与复制",
            theme::muted(),
        ));
    }
    lines.push(Line::default());
    lines.push(Line::styled("命令", theme::bold()));
    lines.extend(COMMANDS.iter().map(row));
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
            | "/requeue"
            | "/pin"
            | "/unpin"
            | "/distill"
            | "/grill"
            | "/logout"
            | "/name"
            | "/btw"
    )
}

pub fn matches(input: &str) -> Vec<(&'static str, &'static str)> {
    COMMANDS
        .iter()
        .copied()
        .filter(|(command, _)| command.starts_with(input))
        .collect()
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
            Command::Control(ControlOp::SetEffort(_)) => "set-effort",
            Command::Control(ControlOp::SetGoal { .. }) => "set-goal",
            Command::Control(ControlOp::ClearGoal {}) => "clear-goal",
            Command::Control(ControlOp::StartAuto { .. }) => "start-auto",
            Command::Control(ControlOp::StopAuto {}) => "stop-auto",
            Command::Query(Query::Goal) => "goal",
            Command::Plan => "plan",
            Command::Sandbox => "sandbox",
            Command::Control(ControlOp::SetSandbox(_)) => "set-sandbox",
            Command::Turn(TurnOp::Refine { global: true }) => "refine global",
            Command::Turn(TurnOp::Distill { .. }) => "distill",
            Command::Turn(TurnOp::Execute { python: true, .. }) => "py",
            Command::Turn(TurnOp::Execute { python: false, .. }) => "sh",
            Command::Models { .. } => "models",
            Command::Effort => "effort",
            Command::Steer(_) => "steer",
            Command::Requeue(5) => "requeue",
            _ => "other",
        };
        assert_eq!(kind("/fold"), "fold");
        assert_eq!(kind("/fold 20"), "fold 20");
        assert_eq!(kind("/pin 12"), "pin");
        assert_eq!(kind("/model"), "models");
        assert_eq!(kind("/model fast"), "set-model");
        assert_eq!(kind("/effort"), "effort");
        assert_eq!(kind("/effort high"), "set-effort");
        assert_eq!(kind("/refine global"), "refine global");
        assert_eq!(kind(" /distill speed up \n"), "distill");
        assert_eq!(kind("/goal"), "goal");
        assert_eq!(kind("/goal ship it"), "set-goal");
        assert_eq!(kind("/goal clear"), "clear-goal");
        assert_eq!(kind("/goal --check 'cargo test' ship it"), "set-goal");
        assert_eq!(kind("/plan"), "plan");
        assert_eq!(kind("/sandbox"), "sandbox");
        assert_eq!(kind("/sandbox off"), "set-sandbox");
        assert_eq!(kind("/sandbox read-only"), "set-sandbox");
        assert!(parse("/sandbox bogus").is_err());
        assert!(
            matches!(parse("/goal --check \"cargo test\" ship it").unwrap(),
                Command::Control(ControlOp::SetGoal { text, check })
                    if text == "ship it" && check.as_deref() == Some("cargo test"))
        );
        assert!(parse("/goal --check").is_err());
        assert!(parse("/goal --check \"cargo test\"").is_err());
        assert_eq!(kind("/auto"), "start-auto");
        assert_eq!(kind("/auto off"), "stop-auto");
        assert!(matches!(
            parse("/auto turns=5 time=30m cost=1.5").unwrap(),
            Command::Control(ControlOp::StartAuto {
                turns: Some(5),
                time_ms: Some(1_800_000),
                cost_usd: Some(c),
            }) if (c - 1.5).abs() < 1e-9
        ));
        assert!(parse("/auto").unwrap().runs_during_turn());
        assert!(parse("/auto off").unwrap().runs_during_turn());
        assert_eq!(kind("/steer more"), "steer");
        assert_eq!(kind("/requeue 5"), "requeue");
        assert_eq!(kind("!sh ls -a"), "sh");
        assert_eq!(kind("!py\nx = 1\nprint(x)"), "py");
        assert_eq!(kind("!shell"), "other");
        assert!(matches!(
            parse("/grill 缓存设计").unwrap(),
            Command::Message(text) if text == crate::grill_prompt("缓存设计")
                && text.contains("praxis.ask_user")
        ));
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
            "/grill",
            "/pin x",
            "/pin",
            "/unpin 1 2",
            "/auto foo",
            "/auto turns=0",
            "/auto cost=-1",
            "/auto off extra",
            "/usage now",
            "/refine local",
            "/steer ",
            "/requeue x",
        ] {
            let error = parse(text).err().unwrap_or_else(|| panic!("{text}"));
            assert!(error.to_string().starts_with("用法: /"), "{text}: {error}");
        }
    }
}
