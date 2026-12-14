use super::Ui;
use super::turns::{local_model, reply};
use httpmock::MockServer;
use serde_json::{Value, json};
use std::time::Duration;

#[test]
fn the_watch_of_the_workspace_survives_a_daemon_restart() {
    let server = MockServer::start();
    reply(
        &server,
        "hello",
        &["after the restart"],
        "REPLY-HELLO",
        Duration::ZERO,
    );
    reply(
        &server,
        "after the restart",
        &[],
        "REPLY-AFTER",
        Duration::ZERO,
    );
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("hello");
    ui.wait("REPLY-HELLO");
    ui.wait_idle();
    let session = ui.session();

    ui.restart_daemon();
    let started: Value = ui.rpc(
        "turn/start",
        json!({
            "session_id": session,
            "model": "tui-local",
            "base_url": server.base_url(),
            "turn": {"message": "after the restart"},
        }),
    );
    assert!(started["turn_id"].is_string(), "{started}");
    ui.wait("REPLY-AFTER");
    ui.wait_idle();
}
