use super::Ui;
use super::turns::{local_model, reply};

fn first_tab(screen: &str) -> &str {
    screen
        .lines()
        .find(|line| line.contains("  2 "))
        .and_then(|line| line.trim_start().split("  2 ").next())
        .unwrap_or("")
}
use httpmock::MockServer;
use std::time::Duration;

#[test]
fn a_background_tab_is_marked_when_its_turn_ends_and_cleared_when_shown() {
    let server = MockServer::start();
    reply(
        &server,
        "slow-one",
        &[],
        "REPLY-SLOW",
        Duration::from_secs(2),
    );
    reply(&server, "quick-two", &[], "REPLY-QUICK", Duration::ZERO);
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("slow-one");
    ui.wait_busy();
    // A second tab, while the first one works.
    ui.enter("/new");
    ui.wait("2 新会话");
    ui.enter("quick-two");
    ui.wait("REPLY-QUICK");
    ui.wait_for(|screen| first_tab(screen).contains('●'), "the running mark");
    // The background tab ends its turn: the bar says so, and nothing of it
    // is written to the screen of the tab that is shown.
    let screen = ui.wait_for(|screen| first_tab(screen).contains('✓'), "the done mark");
    assert!(!screen.contains("REPLY-SLOW"), "{screen}");

    ui.send("\x1b1");
    let screen = ui.wait("REPLY-SLOW");
    assert!(!screen.contains("REPLY-QUICK"), "{screen}");
    ui.wait_for(
        |screen| first_tab(screen).starts_with("1 ") && !first_tab(screen).contains('✓'),
        "the mark cleared",
    );
}

#[test]
fn the_tabs_come_back_when_the_terminal_starts_again() {
    let server = MockServer::start();
    reply(&server, "first-chat", &[], "REPLY-FIRST", Duration::ZERO);
    reply(&server, "second-chat", &[], "REPLY-SECOND", Duration::ZERO);
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("first-chat");
    ui.wait("REPLY-FIRST");
    ui.wait_idle();
    ui.enter("/new");
    ui.wait("2 新会话");
    ui.enter("second-chat");
    ui.wait("REPLY-SECOND");
    ui.wait_idle();
    ui.send("\x11");
    ui.wait_exit();
    assert!(
        std::fs::read_dir(ui.state().join("tui-tabs"))
            .unwrap()
            .count()
            == 1,
        "one file for the workspace"
    );

    ui.open(None);
    let screen = ui.wait("REPLY-SECOND");
    assert!(
        screen.contains("second-chat")
            && screen.lines().any(|line| {
                line.contains("  2 ")
                    && !line.contains("first-chat")
                    && line.trim_start().split("  ").all(|part| {
                        part.split_whitespace()
                            .nth(1)
                            .is_some_and(|name| name.contains('-'))
                    })
            }),
        "{screen}"
    );
    assert!(!screen.contains("REPLY-FIRST"), "{screen}");
    ui.send("\x1b1");
    let screen = ui.wait("REPLY-FIRST");
    assert!(!screen.contains("REPLY-SECOND"), "{screen}");
}

#[test]
fn chat_runs_inline_without_restoring_tabs_and_takes_follow_up() {
    let server = MockServer::start();
    reply(
        &server,
        "saved-tab",
        &["你好", "追问"],
        "REPLY-SAVED",
        Duration::ZERO,
    );
    reply(&server, "你好", &["追问"], "REPLY-HELLO", Duration::ZERO);
    reply(&server, "追问", &[], "REPLY-FOLLOWUP", Duration::ZERO);
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("saved-tab");
    ui.wait("REPLY-SAVED");
    ui.wait_idle();
    ui.send("\x11");
    ui.wait_exit();

    // Even with fullscreen = true, `praxis chat` runs inline in a single new tab.
    std::fs::write(
        ui.root().join("config.toml"),
        "[tui]\nfullscreen = true\n[model]\nname='tui-local'\n",
    )
    .unwrap();
    ui.open_args(&["chat", "你好"]);
    let screen = ui.wait("REPLY-HELLO");
    ui.wait_idle();
    assert!(!screen.contains("saved-tab"), "{screen}");
    assert!(!screen.contains("REPLY-SAVED"), "{screen}");
    assert!(
        !ui.raw_output()
            .windows(b"\x1b[?1049h".len())
            .any(|w| w == b"\x1b[?1049h"),
        "chat must not enter alternate screen"
    );

    ui.enter("追问");
    ui.wait("REPLY-FOLLOWUP");
    ui.wait_idle();
    ui.send("\x04");
    ui.wait_exit();
}

#[test]
fn session_flag_with_initial_message_sends_it_instead_of_prompting_login() {
    let server = MockServer::start();
    reply(
        &server,
        "first-turn",
        &["second-prompt"],
        "REPLY-FIRST",
        Duration::ZERO,
    );
    reply(
        &server,
        "second-prompt",
        &[],
        "REPLY-SECOND",
        Duration::ZERO,
    );
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("first-turn");
    ui.wait("REPLY-FIRST");
    ui.wait_idle();
    let session = ui.session();
    ui.send("\x11");
    ui.wait_exit();

    ui.open_args(&["--session", &session, "second-prompt"]);
    let screen = ui.wait("REPLY-SECOND");
    assert!(!screen.contains("尚未选择模型"), "{screen}");
    ui.wait_idle();
    ui.send("\x11");
    ui.wait_exit();
}

#[test]
fn chat_compact_layout_preserves_shell_history_streams_and_resumes() {
    use httpmock::prelude::*;
    use serde_json::json;

    let server = MockServer::start();
    let mut chunks = Vec::new();
    for i in 0..12 {
        chunks.push((
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {
                    "type": "text_delta",
                    "text": format!("CHUNK-{i:02} streamed paragraph text for scrollback\n\n")
                }
            }),
        ));
    }
    chunks.push((
        "content_block_delta",
        json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {
                "type": "text_delta",
                "text": "FINAL-SENTINEL-END"
            }
        }),
    ));
    let mut events = vec![(
        "content_block_start",
        json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": { "type": "text", "text": "" }
        }),
    )];
    events.extend(chunks);
    events.push((
        "content_block_stop",
        json!({ "type": "content_block_stop", "index": 0 }),
    ));
    let body = super::conversation::stream("msg-quickchat-long", "end_turn", 42, &events);
    let mock = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/messages")
            .body_includes("long-stream-question");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(body);
    });

    let mut ui = Ui::new(80, 24);
    let special_ws = ui.root().join("my work's dir");
    std::fs::create_dir(&special_ws).unwrap();
    local_model(&ui, &server);
    ui.launch_daemon();
    praxis::config::set_project_trust(ui.state(), &special_ws, true).unwrap();

    // Emit a pre-existing line in the same PTY before exec-ing `praxis chat`.
    let mut cmd = portable_pty::CommandBuilder::new("sh");
    cmd.env_clear();
    for (k, v) in ui.environment() {
        cmd.env(k, v);
    }
    cmd.cwd(&special_ws);
    cmd.args([
        "-c",
        "printf '%s\\n' 'PRE_EXISTING_SHELL_LINE'; exec \"$@\"",
        "sh",
        super::BIN,
        "--config",
    ]);
    cmd.arg(ui.root().join("config.toml"));
    cmd.arg("--state-dir");
    cmd.arg(ui.state());
    cmd.arg("--workspace");
    cmd.arg(&special_ws);
    cmd.args(["chat"]);
    ui.spawn_pty(cmd);
    let screen = ui.wait_idle();

    // Single tab hides the tab bar and verbose shortcut keybar; idle keeps
    // exactly 1 status row + 1 input row beneath the pre-existing shell line.
    assert!(screen.contains("PRE_EXISTING_SHELL_LINE"), "{screen}");
    assert!(!screen.contains("1 新会话"), "{screen}");
    assert!(!screen.contains("F1 / ? 帮助"), "{screen}");
    assert!(!screen.contains("Ctrl+X 标签页"), "{screen}");
    assert!(!screen.contains("Ctrl+T 记录"), "{screen}");
    let after_banner: Vec<&str> = screen
        .split_once("PRE_EXISTING_SHELL_LINE")
        .unwrap()
        .1
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(after_banner.len(), 2, "{screen}");
    assert!(after_banner[0].contains("● 空闲"), "{after_banner:?}");
    assert!(after_banner[1].contains("输入消息"), "{after_banner:?}");

    ui.enter("long-stream-question");
    ui.wait("FINAL-SENTINEL-END");
    let screen = ui.wait_idle();
    mock.assert_calls(1);
    for i in 0..12 {
        let marker = format!("CHUNK-{i:02}");
        assert_eq!(screen.matches(&marker).count(), 1, "{marker}\n{screen}");
    }
    assert_eq!(screen.matches("FINAL-SENTINEL-END").count(), 1, "{screen}");
    assert!(screen.contains("PRE_EXISTING_SHELL_LINE"), "{screen}");
    let session = ui.session();

    // Ctrl+O updates the detail level on the dynamic line without purging history.
    ui.send("\x0f");
    ui.wait("详情：折叠（仅影响后续输出）");

    // Ctrl+X displays leader hints on demand; opening a 2nd tab reveals the tab bar.
    ui.send("\x18");
    ui.wait("^X:");
    ui.send("n");
    ui.wait("2 新会话");
    ui.send("\x18");
    ui.wait("^X:");
    ui.send("w");
    ui.wait_for(
        |s| !s.contains("2 新会话") && s.contains("● 空闲"),
        "tab closed",
    );
    let bottom = ui.bottom();
    assert!(
        !bottom.contains("1 新会话") && !bottom.contains("1 long-stream"),
        "{bottom}"
    );

    // Width/height resize must not clear or duplicate scrollback.
    ui.resize(60, 20);
    std::thread::sleep(Duration::from_millis(150));
    ui.send("z");
    ui.wait("› z");
    ui.send("\x7f");
    let screen = ui.wait_for(|s| !s.contains("› z"), "resize redraw");
    assert!(screen.contains("PRE_EXISTING_SHELL_LINE"), "{screen}");
    assert_eq!(screen.matches("FINAL-SENTINEL-END").count(), 1, "{screen}");

    let raw = ui.raw_output();
    assert!(
        !raw.windows(b"\x1b[3J".len()).any(|w| w == b"\x1b[3J"),
        "quick chat must not emit CSI 3 J"
    );
    assert!(
        !raw.windows(b"\x1b[2J".len()).any(|w| w == b"\x1b[2J"),
        "quick chat must not emit CSI 2 J"
    );

    // Exit preserves the answer and pre-existing line, and prints one quoted resume command.
    ui.send("\x04");
    let terminal = ui.terminal.as_mut().unwrap();
    assert!(terminal.child.wait().unwrap().success());
    while let Ok(buf) = terminal.output.recv_timeout(Duration::from_secs(2)) {
        terminal.feed(&buf);
    }
    let final_screen = terminal.text();
    let final_raw = terminal.raw.clone();
    ui.terminal.take();
    assert!(
        !final_raw.windows(b"\x1b[3J".len()).any(|w| w == b"\x1b[3J"),
        "quick chat must not emit CSI 3 J on exit"
    );
    assert!(
        final_screen.contains("PRE_EXISTING_SHELL_LINE"),
        "{final_screen}"
    );
    assert!(
        final_screen.contains("FINAL-SENTINEL-END"),
        "{final_screen}"
    );
    // Extract from raw PTY output so soft-wrapping at 60 columns does not split the command,
    // and skip any terminal-restore escape prefix written before eprintln!.
    let raw_text = String::from_utf8_lossy(&final_raw);
    assert!(
        raw_text.contains("\x1b[1;36m继续会话\x1b[0m"),
        "expected highlighted resume header: {raw_text}"
    );
    let resume_lines: Vec<&str> = raw_text
        .split(['\r', '\n'])
        .filter_map(|line| line.find("praxis chat --session ").map(|at| &line[at..]))
        .collect();
    assert_eq!(resume_lines.len(), 1, "{raw_text}");
    let resume_line = resume_lines[0];
    assert!(
        resume_line.contains(&format!("--session '{session}'")),
        "{resume_line}"
    );
    assert!(resume_line.contains("my work'\\''s dir"), "{resume_line}");
    assert!(resume_line.contains("--config '"), "{resume_line}");
    assert!(resume_line.contains("--state-dir '"), "{resume_line}");
    assert!(!resume_line.contains("--base-url"), "{resume_line}");
    assert!(!resume_line.contains("api_key"), "{resume_line}");

    // Execute the printed resume command through POSIX sh (swapping in BIN).
    let bin_quoted = format!("'{}'", super::BIN.replace('\'', "'\\''"));
    let exec_cmd = format!(
        "{bin_quoted}{}",
        resume_line.strip_prefix("praxis").unwrap()
    );
    let mut resume_pty = portable_pty::CommandBuilder::new("sh");
    resume_pty.env_clear();
    for (k, v) in ui.environment() {
        resume_pty.env(k, v);
    }
    resume_pty.cwd(ui.root());
    resume_pty.args(["-c", &exec_cmd]);
    ui.spawn_pty(resume_pty);
    let resumed = ui.wait("FINAL-SENTINEL-END");
    ui.wait_idle();
    assert_eq!(ui.session(), session, "{resumed}");
    ui.send("\x04");
    ui.wait_exit();
}

#[test]
fn chat_short_screen_works_without_panic() {
    let server = MockServer::start();
    reply(&server, "hi-short", &[], "SHORT-OK", Duration::ZERO);

    let mut ui = Ui::new(80, 8);
    local_model(&ui, &server);
    ui.launch_daemon();
    ui.open_args(&["chat", "hi-short"]);
    ui.wait("SHORT-OK");
    ui.wait_idle();
    ui.send("\x04");
    let terminal = ui.terminal.as_mut().unwrap();
    assert!(terminal.child.wait().unwrap().success());
    while let Ok(buf) = terminal.output.recv_timeout(Duration::from_secs(2)) {
        terminal.feed(&buf);
    }
    let final_screen = terminal.text();
    ui.terminal.take();
    assert!(final_screen.contains("SHORT-OK"), "{final_screen}");
    assert!(
        final_screen.contains("praxis chat --session "),
        "{final_screen}"
    );

    let mut narrow = Ui::new(60, 10);
    narrow.launch_daemon();
    narrow.open_args(&["chat"]);
    let screen = narrow.wait_idle();
    assert!(!screen.contains("1 新会话"), "{screen}");
    assert!(!screen.contains("F1 / ? 帮助"), "{screen}");
    narrow.send("\x04");
    narrow.wait_exit();
}

fn run_in_pty(ui: &Ui, cols: u16, rows: u16, args: &[&str], extra_env: &[(&str, &str)]) -> Vec<u8> {
    use portable_pty::{CommandBuilder, PtySize, native_pty_system};
    use std::io::Read;
    let pair = native_pty_system()
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut cmd = CommandBuilder::new(super::BIN);
    cmd.env_clear();
    for (k, v) in ui.environment() {
        cmd.env(k, v);
    }
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.cwd(ui.root());
    cmd.args(args);
    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let reader_task = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        buf
    });
    assert!(
        child.wait().unwrap().success(),
        "pty command failed: {args:?}"
    );
    drop(pair.master);
    reader_task.join().unwrap()
}

#[test]
fn normal_tui_exit_prints_highlighted_resume_idle_and_busy_and_empty_omits_it() {
    let server = MockServer::start();
    reply(&server, "idle-hi", &[], "IDLE-OK", Duration::ZERO);
    reply(&server, "busy-hi", &[], "BUSY-OK", Duration::from_secs(5));

    // Empty session exit must not print any resume header or command.
    let mut empty = Ui::new(90, 24);
    local_model(&empty, &server);
    empty.launch_daemon();
    empty.open_args(&[]);
    empty.wait_idle();
    empty.send("\x11");
    let term = empty.terminal.as_mut().unwrap();
    assert!(term.child.wait().unwrap().success());
    while let Ok(buf) = term.output.recv_timeout(Duration::from_secs(2)) {
        term.feed(&buf);
    }
    let empty_raw = String::from_utf8_lossy(&term.raw).into_owned();
    empty.terminal.take();
    assert!(!empty_raw.contains("继续会话"), "{empty_raw}");
    assert!(!empty_raw.contains("--session "), "{empty_raw}");

    // Normal fullscreen idle exit prints highlighted header + runnable standalone command.
    let mut idle = Ui::new(90, 24);
    local_model(&idle, &server);
    idle.launch_daemon();
    idle.open_args(&["idle-hi"]);
    idle.wait("IDLE-OK");
    idle.wait_idle();
    let session = idle.session();
    idle.send("\x11");
    let term = idle.terminal.as_mut().unwrap();
    assert!(term.child.wait().unwrap().success());
    while let Ok(buf) = term.output.recv_timeout(Duration::from_secs(2)) {
        term.feed(&buf);
    }
    let idle_raw = String::from_utf8_lossy(&term.raw).into_owned();
    idle.terminal.take();
    assert!(idle_raw.contains("\x1b[1;36m继续会话\x1b[0m"), "{idle_raw}");
    assert!(
        !idle_raw.contains("turn continues in background"),
        "{idle_raw}"
    );
    let idle_lines: Vec<&str> = idle_raw
        .split(['\r', '\n'])
        .filter_map(|line| line.find("praxis --session ").map(|at| &line[at..]))
        .collect();
    assert_eq!(idle_lines.len(), 1, "{idle_raw}");
    assert!(!idle_lines[0].contains("praxis chat "), "{idle_lines:?}");
    let bin_quoted = format!("'{}'", super::BIN.replace('\'', "'\\''"));
    let exec_cmd = format!(
        "{bin_quoted}{}",
        idle_lines[0].strip_prefix("praxis").unwrap()
    );
    let mut resume_pty = portable_pty::CommandBuilder::new("sh");
    resume_pty.env_clear();
    for (k, v) in idle.environment() {
        resume_pty.env(k, v);
    }
    resume_pty.cwd(idle.root());
    resume_pty.args(["-c", &exec_cmd]);
    idle.spawn_pty(resume_pty);
    idle.wait("IDLE-OK");
    idle.wait_idle();
    assert_eq!(idle.session(), session);
    idle.send("\x11");
    idle.wait_exit();

    // Busy exit prints "turn continues in background" exactly once + highlighted resume command.
    let mut busy = Ui::new(90, 24);
    local_model(&busy, &server);
    busy.launch_daemon();
    busy.open_args(&["busy-hi"]);
    busy.wait("等待模型");
    busy.send("\x11");
    let term = busy.terminal.as_mut().unwrap();
    assert!(term.child.wait().unwrap().success());
    while let Ok(buf) = term.output.recv_timeout(Duration::from_secs(2)) {
        term.feed(&buf);
    }
    let busy_raw = String::from_utf8_lossy(&term.raw).into_owned();
    busy.terminal.take();
    assert_eq!(
        busy_raw.matches("turn continues in background").count(),
        1,
        "{busy_raw}"
    );
    assert!(
        busy_raw.contains("\x1b[33mturn continues in background\x1b[0m"),
        "{busy_raw}"
    );
    assert!(busy_raw.contains("\x1b[1;36m继续会话\x1b[0m"), "{busy_raw}");
    assert!(busy_raw.contains("praxis --session '"), "{busy_raw}");
}

fn run_piped(ui: &Ui, args: &[&str]) -> std::process::Output {
    let mut cmd = std::process::Command::new(super::BIN);
    cmd.env_clear();
    for (k, v) in ui.environment() {
        cmd.env(k, v);
    }
    cmd.current_dir(ui.root()).args(args).output().unwrap()
}

#[test]
fn cli_output_styles_on_pty_and_stays_pure_when_piped_or_no_color() {
    let mut ui = Ui::new(100, 24);
    ui.launch_daemon();

    let help_tty =
        String::from_utf8_lossy(&run_in_pty(&ui, 100, 24, &["--help"], &[])).into_owned();
    assert!(
        help_tty.contains("\x1b["),
        "help on TTY should be styled: {help_tty}"
    );
    let help_no_color =
        String::from_utf8_lossy(&run_in_pty(&ui, 100, 24, &["--help"], &[("NO_COLOR", "1")]))
            .into_owned();
    assert!(
        !help_no_color.contains("\x1b["),
        "NO_COLOR help leaked ANSI: {help_no_color}"
    );
    let help_dumb =
        String::from_utf8_lossy(&run_in_pty(&ui, 100, 24, &["--help"], &[("TERM", "dumb")]))
            .into_owned();
    assert!(
        !help_dumb.contains("\x1b["),
        "TERM=dumb help leaked ANSI: {help_dumb}"
    );

    let state = ui.state.to_string_lossy().into_owned();
    let status_args = ["--state-dir", state.as_str(), "daemon", "status"];
    let status_tty =
        String::from_utf8_lossy(&run_in_pty(&ui, 100, 24, &status_args, &[])).into_owned();
    assert!(
        status_tty.contains("\x1b[1;32mdaemon running\x1b[0m"),
        "{status_tty}"
    );
    assert!(status_tty.contains("\x1b[1mWindow\x1b[0m"), "{status_tty}");
    let status_no_color = String::from_utf8_lossy(&run_in_pty(
        &ui,
        100,
        24,
        &status_args,
        &[("NO_COLOR", "1")],
    ))
    .into_owned();
    assert!(!status_no_color.contains("\x1b["), "{status_no_color}");
    let status_dumb =
        String::from_utf8_lossy(&run_in_pty(&ui, 100, 24, &status_args, &[("TERM", "dumb")]))
            .into_owned();
    assert!(!status_dumb.contains("\x1b["), "{status_dumb}");
    let status_piped = run_piped(&ui, &status_args);
    assert!(status_piped.status.success());
    let status_plain = String::from_utf8_lossy(&status_piped.stdout);
    assert!(!status_plain.contains("\x1b["), "{status_plain}");
    assert!(status_plain.contains("daemon running"), "{status_plain}");
    let status_json = run_piped(
        &ui,
        &["--state-dir", state.as_str(), "daemon", "status", "--json"],
    );
    assert!(status_json.status.success());
    assert!(!String::from_utf8_lossy(&status_json.stdout).contains("\x1b["));

    let ws_tty = String::from_utf8_lossy(&run_in_pty(
        &ui,
        100,
        24,
        &["--state-dir", state.as_str(), "--list-workspaces"],
        &[],
    ))
    .into_owned();
    assert!(!ws_tty.contains("fatal"), "{ws_tty}");
    let sessions_piped = run_piped(&ui, &["--state-dir", state.as_str(), "--list-sessions"]);
    assert!(sessions_piped.status.success());
    assert!(!String::from_utf8_lossy(&sessions_piped.stdout).contains("\x1b["));
}

#[test]
fn f1b_files_peek_promote_close_and_standalone_open_without_model() {
    use std::io::{Read, Write};

    let server = MockServer::start();
    reply(
        &server,
        "hist-keep",
        &[],
        "HISTORY-SENTINEL",
        Duration::ZERO,
    );

    let mut ui = Ui::new(100, 24);
    let doc_dir = ui.workspace.join("笔记 目录");
    std::fs::create_dir_all(&doc_dir).unwrap();
    let doc_path = doc_dir.join("测试 计划.md");
    std::fs::write(&doc_path, "第一行\n第二行\n第三行\n第四行\n").unwrap();

    // 1. Standalone `praxis open` works with NO model config and creates NO session.
    let empty_cfg = ui.state().join("empty.toml");
    std::fs::write(&empty_cfg, "").unwrap();
    let state_dir = ui.state().join("open-state");
    std::fs::create_dir_all(&state_dir).unwrap();
    let pty_system = portable_pty::native_pty_system();
    let pair = pty_system
        .openpty(portable_pty::PtySize {
            rows: 24,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut cmd = portable_pty::CommandBuilder::new(super::BIN);
    cmd.env_remove("OPENAI_API_KEY");
    cmd.env("TERM", "xterm-256color");
    cmd.cwd(&ui.workspace);
    cmd.args([
        "--state-dir",
        &state_dir.to_string_lossy(),
        "--config",
        &empty_cfg.to_string_lossy(),
        "open",
        "笔记 目录/测试 计划.md:2",
    ]);
    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut writer = pair.master.take_writer().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            if tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut parser = vt100::Parser::new(
        std::num::NonZeroU16::new(24).unwrap(),
        std::num::NonZeroU16::new(100).unwrap(),
        200,
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut saw_file = false;
    while std::time::Instant::now() < deadline {
        for chunk in rx.try_iter() {
            parser.process(&chunk);
        }
        let text = parser.screen().contents();
        if text.contains("第二行") && text.contains("测试 计划.md") {
            saw_file = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        saw_file,
        "standalone open screen: {}",
        parser.screen().contents()
    );
    writer.write_all(b"\x18w").unwrap();
    writer.flush().unwrap();
    let exit = child.wait().unwrap();
    assert!(exit.success(), "praxis open exit: {exit:?}");
    let sessions_after_open = std::process::Command::new(super::BIN)
        .args([
            "--state-dir",
            &state_dir.to_string_lossy(),
            "--workspace",
            &ui.workspace.to_string_lossy(),
            "--list-sessions",
        ])
        .output()
        .unwrap();
    let list_out = String::from_utf8_lossy(&sessions_after_open.stdout);
    let _ = std::process::Command::new(super::BIN)
        .args([
            "--state-dir",
            &state_dir.to_string_lossy(),
            "daemon",
            "stop",
        ])
        .output();
    assert!(
        !list_out.contains("session"),
        "standalone open must not create sessions: {list_out}"
    );

    // 2. Inline session: `/files` -> peek -> Enter promote -> Ctrl+X w close keeps scrollback.
    local_model(&ui, &server);
    ui.start();
    ui.enter("hist-keep");
    ui.wait("HISTORY-SENTINEL");
    ui.wait_idle();
    ui.enter("/files");
    ui.wait("工作区文件");
    ui.send("计划");
    std::thread::sleep(Duration::from_millis(80));
    ui.send("\r");
    ui.wait("[快看]");
    ui.wait("第二行");
    ui.send("\r");
    let promoted = ui.wait_for(
        |s| !s.contains("[快看]") && s.contains("测试 计划.md") && s.contains("第二行"),
        "promoted file tab",
    );
    assert!(promoted.contains("Ctrl+X w 关闭"), "{promoted}");
    ui.send("\x18w");
    let back = ui.wait("HISTORY-SENTINEL");
    assert!(back.contains("hist-keep"), "{back}");
}

#[test]
fn file_workbench_roundtrip() {
    use super::conversation::{reply_stream, stream};
    use httpmock::prelude::*;
    use serde_json::json;
    use std::fs;
    for (cols, rows, theme) in [(80, 24, "light"), (180, 40, "dark")] {
        let server = MockServer::start();
        let mut ui = Ui::new(cols, rows);
        local_model(&ui, &server);
        fs::write(
            ui.root().join("config.toml"),
            format!("[tui]\nfullscreen=true\ntheme='{theme}'\n[model]\nname='tui-local'\n"),
        )
        .unwrap();
        let args = json!({"command": "printf '# PLAN\\n\\n- [ ] CHECK-ME\\n' > PLAN.md && printf 'epoch,loss\\n2,20\\n1,10\\n' > metrics.csv"}).to_string();
        let first = server.mock(|when, then| {
            when.method(POST).path("/v1/messages").body_excludes("tool_result");
            then.status(200).header("content-type", "text/event-stream").body(stream("m1","tool_use",10,&[
                ("content_block_start",json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"write","name":"shell","input":{}}})),
                ("content_block_delta",json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":args}})),
                ("content_block_stop",json!({"type":"content_block_stop","index":0}))
            ]));
        });
        let second = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/messages")
                .body_includes("tool_result");
            then.status(200)
                .header("content-type", "text/event-stream")
                .body(reply_stream("FILES-READY"));
        });
        ui.start();
        ui.enter("write the files");
        ui.wait("FILES-READY");
        ui.wait_idle();
        ui.enter("/open PLAN.md");
        ui.wait("CHECK-ME");
        ui.send("f");
        ui.wait("跟随");
        let plan = ui.workspace.join("PLAN.md");
        fs::write(&plan, "# PLAN\n\n- [ ] CHECK-ME\n\nAPPENDED\n").unwrap();
        ui.wait("APPENDED");
        ui.send("x");
        ui.wait("切换任务复选框");
        ui.send("\r");
        ui.wait("已切换复选框");
        ui.send("\x13");
        ui.wait("已保存");
        assert!(fs::read_to_string(plan).unwrap().contains("[x] CHECK-ME"));
        ui.send("\x1b");
        ui.wait("FILES-READY");
        ui.enter("/open metrics.csv");
        ui.wait("A2 [CSV]");
        ui.send("o");
        ui.wait("升序");
        ui.send("\x1b[H\x1b[C\r9\r");
        ui.wait("已更新单元格");
        ui.send("\x13");
        ui.wait("已保存");
        assert_eq!(
            fs::read_to_string(ui.workspace.join("metrics.csv")).unwrap(),
            "epoch,loss\n2,20\n1,109\n"
        );
        ui.send("\x1b[H\x1b[1;2C\x1b[1;2BP");
        ui.wait("Vega-Lite · 文本");
        ui.send("\t");
        ui.wait("109");
        ui.send("\x1b");
        ui.wait("A:epoch");
        ui.send("@");
        ui.wait("交接选区");
        ui.send("\x1b[B\r");
        ui.wait("原始记录");
        ui.send("\x1b");
        ui.wait("FILES-READY");
        ui.send("\x11");
        ui.wait_exit();
        first.assert_calls(1);
        second.assert_calls(1);
    }
}
