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
