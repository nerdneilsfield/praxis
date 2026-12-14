use super::Ui;
use super::turns::{local_model, reply};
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
    ui.wait_for(|screen| screen.contains("1 slow-one ●"), "the running mark");
    // The background tab ends its turn: the bar says so, and nothing of it
    // is written to the screen of the tab that is shown.
    let screen = ui.wait_for(|screen| screen.contains("1 slow-one ✓"), "the done mark");
    assert!(!screen.contains("REPLY-SLOW"), "{screen}");

    ui.send("\x1b1");
    let screen = ui.wait("REPLY-SLOW");
    assert!(!screen.contains("REPLY-QUICK"), "{screen}");
    ui.wait_for(
        |screen| screen.contains("1 slow-one") && !screen.contains('✓'),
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
        screen.contains("1 first-chat") && screen.contains("2 second-chat"),
        "{screen}"
    );
    assert!(!screen.contains("REPLY-FIRST"), "{screen}");
    ui.send("\x1b1");
    let screen = ui.wait("REPLY-FIRST");
    assert!(!screen.contains("REPLY-SECOND"), "{screen}");
}
