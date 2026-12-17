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
