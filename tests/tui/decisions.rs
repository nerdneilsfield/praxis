use super::{
    Ui,
    conversation::{reply_stream, stream},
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
    ui.wait("等待决定 · Ctrl+P");
    ui.send("\x10");
    let screen = ui.wait("页 · ");
    assert!(screen.contains("等待决定"), "{screen}");
    assert!(screen.contains("› "), "{screen}");
    ui.send("\r");

    // The question is put again, with what happens when nobody answers.
    ui.wait_for(
        |screen| {
            screen.contains("确认写入 · MEMORY.md")
                && screen.contains("剩余 ")
                && screen.contains("到期后拒绝")
        },
        "确认写入 · MEMORY.md with expiry countdown",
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

/// The model's first reply runs `code` in Python.
fn python_call<'a>(server: &'a MockServer, code: &str) -> Mock<'a> {
    let arguments = json!({"code": code}).to_string();
    server.mock(|when, then| {
        when.method(POST)
            .path("/v1/messages")
            .body_excludes("tool_result");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(stream(
                "msg-ask",
                "tool_use",
                10,
                &[
                    (
                        "content_block_start",
                        json!({"type":"content_block_start","index":0,"content_block":{
                            "type":"tool_use","id":"call-ask","name":"python","input":{}
                        }}),
                    ),
                    (
                        "content_block_delta",
                        json!({"type":"content_block_delta","index":0,"delta":{
                            "type":"input_json_delta","partial_json":arguments
                        }}),
                    ),
                    (
                        "content_block_stop",
                        json!({"type":"content_block_stop","index":0}),
                    ),
                ],
            ));
    })
}

#[test]
fn a_program_asks_the_user_and_gets_the_answers_back() {
    let server = MockServer::start();
    let code = r#"print(await praxis.ask_user([
    {"question": "Pick one", "options": [{"label": "A"}, {"label": "B"}]},
    {"question": "Pick some", "multi": True, "options": [{"label": "X"}, {"label": "Y"}]},
]))"#;
    let ask = python_call(&server, code);
    // Python prints the answers, and the model reads them in the tool result.
    let answered = server.mock(|when, then| {
        when.method(POST).path("/v1/messages").body_includes(
            "[{'choices': ['B'], 'text': None}, {'choices': ['X'], 'text': 'more'}]",
        );
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(reply_stream("ANSWERS-RECEIVED"));
    });
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("ask me");
    ui.wait("提问 1/2");
    // Single choice: move to B and take it.
    ui.send("\x1b[B");
    ui.send("\r");
    ui.wait("Pick some");
    // Multiple choice: check X, then type "other" and confirm.
    ui.send(" ");
    ui.send("\x1b[B");
    ui.send("\x1b[B");
    ui.send("\r");
    ui.send("more");
    ui.wait("more");
    ui.send("\r");
    ui.send("\r");
    ui.wait("ANSWERS-RECEIVED");
    ask.assert();
    answered.assert();
    let resolved = ui.wait_events(&ui.session(), "decision_resolved", 1);
    assert_eq!(resolved[0].1["answers"][1]["text"], "more", "{resolved:?}");
}

#[test]
fn a_question_left_waiting_ends_with_its_execution() {
    let server = MockServer::start();
    // The task keeps its connection open in the interpreter's namespace.
    let code = r#"import asyncio
pending = asyncio.ensure_future(praxis.ask_user({"question": "Left?"}))
await asyncio.sleep(0.5)
print("left " + "it")"#;
    let ask = python_call(&server, code);
    let done = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/messages")
            .body_includes("left it");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(reply_stream("LEFT-IT"));
    });
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("ask and leave");
    ui.wait("LEFT-IT");
    let resolved = ui.wait_events(&ui.session(), "decision_resolved", 1);
    assert_eq!(resolved[0].1["accepted"], false, "{resolved:?}");
    ask.assert();
    done.assert();
}
