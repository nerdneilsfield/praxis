use super::{
    Ui,
    conversation::reply_stream,
    turns::{local_model, reply},
};
use httpmock::{Mock, MockServer, prelude::*};
use serde_json::{Value, json};
use std::{fs, time::Duration};

/// The model proposes one memory file whenever it is asked to refine.
fn proposal(server: &MockServer) -> Mock<'_> {
    server.mock(|when, then| {
        when.method(POST)
            .path("/v1/messages")
            .body_includes("Refine the project memory");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(reply_stream(
                r#"{"files":[{"path":"MEMORY.md","content":"hello from memory\n"}]}"#,
            ));
    })
}

fn memory(ui: &Ui) -> std::path::PathBuf {
    ui.workspace().join(".praxis/memories/MEMORY.md")
}

#[test]
fn a_session_that_waits_for_a_decision_is_offered_and_asks_when_opened() {
    let server = MockServer::start();
    let hello = reply(
        &server,
        "hello",
        &["Refine the"],
        "REPLY-HELLO",
        Duration::ZERO,
    );
    proposal(&server);
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    fs::write(
        ui.root().join("config.toml"),
        "[tui]\nfullscreen = false\n[model]\nname='tui-local'\n[decisions.write]\ntimeout = \"10m\"\non_timeout = \"deny\"\n",
    )
    .unwrap();
    ui.start();

    ui.enter("hello");
    ui.wait("REPLY-HELLO");
    ui.wait_idle();
    let session = ui.session();

    // Another connection asks for memory edits, and nobody answers.
    let started: Value = ui.rpc(
        "turn/start",
        json!({
            "session_id": session,
            "model": "tui-local",
            "base_url": server.base_url(),
            "turn": {"refine": {"global": false}},
        }),
    );
    assert!(started["turn_id"].is_string(), "{started}");
    ui.wait_events(&session, "decision_opened", 1);

    // A terminal that starts now learns from the workspace's history that
    // the session waits, and offers it first.
    // It is a terminal with no tabs of its own; one that restores the tab of
    // the session would show the question at once.
    ui.terminal.take();
    fs::remove_dir_all(ui.state().join("tui-tabs")).unwrap();
    ui.open(None);
    ui.wait("hello 等待决定 · Ctrl+P");
    ui.send("\x10");
    let screen = ui.wait("个 · 过滤");
    assert!(screen.contains("等待决定"), "{screen}");
    assert!(screen.contains("› "), "{screen}");
    ui.send("\r");

    // The question is put again, with what happens when nobody answers.
    let screen = ui.wait("确认写入 · MEMORY.md");
    assert!(
        screen.contains("剩余 ") && screen.contains("到期后拒绝"),
        "{screen}"
    );
    ui.send("n");
    ui.wait("● 空闲");
    assert!(!memory(&ui).exists());
    assert!(!ui.screen().contains("等待决定"));
    hello.assert();
}

#[test]
fn a_question_answered_by_another_connection_closes_here() {
    let server = MockServer::start();
    reply(
        &server,
        "hello",
        &["Refine the"],
        "REPLY-HELLO",
        Duration::ZERO,
    );
    proposal(&server);
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("hello");
    ui.wait("REPLY-HELLO");
    ui.wait_idle();
    let session = ui.session();

    ui.enter("/refine");
    ui.wait("确认写入 · MEMORY.md");
    let (_, opened) = ui.wait_events(&session, "decision_opened", 1)[0].clone();

    // Another connection answers first.
    let decided: Value = ui.rpc(
        "decision/answer",
        json!({
            "session_id": session,
            "decision_id": opened["decision_id"],
            "accepted": true,
        }),
    );
    assert_eq!(decided["resolved"], true, "{decided}");
    ui.wait_for(
        |screen| !screen.contains("确认写入"),
        "the question to close",
    );
    ui.wait("applied MEMORY.md");
    ui.wait("● 空闲");
    assert_eq!(
        fs::read_to_string(memory(&ui)).unwrap(),
        "hello from memory\n"
    );
}
