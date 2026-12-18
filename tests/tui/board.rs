use super::{
    Ui,
    turns::{local_model, reply},
};
use httpmock::MockServer;
use std::time::Duration;

/// Open the board of a workspace with one session and wait until the row
/// says it is in `state`.
fn open_board(ui: &mut Ui, state: &str) {
    ui.send("\x07");
    ui.wait("看板 · 输入");
    ui.wait_for(
        |screen| screen.contains(state),
        &format!("the session to be listed as {state}"),
    );
}

#[test]
fn s_in_the_board_steers_the_running_turn() {
    let server = MockServer::start();
    let first = reply(
        &server,
        "slow-steer",
        &["keep it short"],
        "REPLY-SLOW",
        Duration::from_secs(2),
    );
    let second = reply(
        &server,
        "keep it short",
        &[],
        "REPLY-STEERED",
        Duration::ZERO,
    );
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("slow-steer");
    ui.wait_busy();
    let session = ui.session();
    open_board(&mut ui, "等待模型");

    ui.send("s");
    ui.wait("补充 (steer) ›");
    ui.enter("keep it short");
    ui.wait("已发送");

    // The daemon records the steer for the running turn and gives it to the
    // model before the turn ends.
    let steered = ui.wait_events(&session, "inbox_steered", 1);
    assert_eq!(steered[0].1["text"], "keep it short");
    // The board summary can show the reply before the transcript refreshes.
    ui.wait_for(
        |screen| screen.contains("REPLY-STEERED") && screen.contains("keep it short"),
        "the steered message and its reply in the board preview",
    );
    first.assert_calls(1);
    second.assert();

    ui.send("\x1b");
    ui.wait_idle();
}

#[test]
fn x_in_the_board_cancels_the_running_turn() {
    let server = MockServer::start();
    reply(
        &server,
        "slow-cancel",
        &[],
        "REPLY-NEVER",
        Duration::from_secs(3),
    );
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("slow-cancel");
    ui.wait_busy();
    let session = ui.session();
    open_board(&mut ui, "等待模型");

    ui.send("x");
    ui.wait_events(&session, "turn_cancelled", 1);
    ui.wait_for(|screen| screen.contains("空闲"), "the session to be idle");
}
