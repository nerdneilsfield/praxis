use super::{
    Ui,
    conversation::{reply_stream, stream},
};
use httpmock::{Mock, MockServer, prelude::*};
use serde_json::json;
use std::{fs, time::Duration};

pub(super) fn local_model(ui: &Ui, server: &MockServer) {
    fs::write(
        ui.root().join("config.toml"),
        "[tui]\nfullscreen = false\n[model]\nname='tui-local'\n",
    )
    .unwrap();
    fs::write(
        ui.root().join("models.json"),
        json!({"providers":{"local":{
            "baseUrl":format!("{}/v1", server.base_url()),
            "api":"anthropic-messages",
            "models":[{"id":"tui-local","contextWindow":128000,"maxTokens":16384}]
        }}})
        .to_string(),
    )
    .unwrap();
}

/// A reply to the request whose newest message is `message`. The history of
/// later requests contains earlier messages, so each mock excludes the ones
/// that follow it.
pub(super) fn reply<'a>(
    server: &'a MockServer,
    message: &str,
    later: &[&str],
    text: &str,
    delay: Duration,
) -> Mock<'a> {
    server.mock(|when, then| {
        let mut when = when
            .method(POST)
            .path("/v1/messages")
            .body_includes(message);
        for later in later {
            when = when.body_excludes(*later);
        }
        then.status(200)
            .header("content-type", "text/event-stream")
            .delay(delay)
            .body(reply_stream(text));
    })
}

#[test]
fn history_search_opens_persisted_messages_without_another_model_request() {
    let server = MockServer::start();
    let answer = reply(&server, "find-question", &[], "FIND-ANSWER", Duration::ZERO);
    let mut ui = Ui::new(100, 24);
    local_model(&ui, &server);
    ui.start();
    ui.enter("find-question");
    ui.wait("FIND-ANSWER");
    ui.wait_idle();

    for (command, query, original) in [
        ("/find question", "question", "find-question"),
        ("/search --project . answer", "answer", "FIND-ANSWER"),
    ] {
        let title = format!("历史 · {query}");
        ui.enter(command);
        ui.wait(&title);
        // Ctrl+P previews the persisted hit and keeps the picker underneath.
        ui.send("\x10");
        ui.wait_for(
            |s| s.contains("q/Esc 关闭") && s.contains(original),
            "persisted search result preview",
        );
        ui.send("q");
        ui.wait(&title);

        // Enter consumes the picker and jumps to the hit in the transcript.
        ui.send("\r");
        ui.wait_for(
            |s| s.contains("完整记录") && s.contains(original) && s.contains("q/Esc 关闭"),
            "search result in transcript",
        );
        ui.send("q");
        ui.wait_for(
            |s| s.contains("● 空闲") && s.contains("F1 / ? 帮助") && !s.contains(&title),
            "composer after jump",
        );
    }
    ui.enter("/jump #1");
    let screen = ui.wait_for(
        |s| s.contains("完整记录") && s.contains("FIND-ANSWER"),
        "full record body",
    );
    assert!(screen.contains("FIND-ANSWER"), "{screen}");
    answer.assert_calls(1);
}

#[test]
fn queued_messages_belong_to_the_daemon_and_ctrl_z_takes_one_back() {
    let server = MockServer::start();
    let first = reply(
        &server,
        "message-one",
        &["message-two", "message-three"],
        "REPLY-ONE",
        Duration::from_secs(2),
    );
    let second = reply(
        &server,
        "message-two",
        &["message-three"],
        "REPLY-TWO",
        Duration::ZERO,
    );
    let third = reply(&server, "message-three", &[], "REPLY-THREE", Duration::ZERO);
    let mut ui = Ui::new(90, 40);
    local_model(&ui, &server);
    ui.start();

    ui.enter("message-one");
    ui.wait_busy();
    ui.enter("message-two");
    ui.enter("message-three");
    let screen = ui.wait("待交付 · 2");
    let session = ui.session();
    let queued = ui.wait_events(&session, "inbox_queued", 2);
    assert_eq!(queued[1].1["text"], "message-three");
    assert!(screen.contains(&format!("#{}", queued[0].0)), "{screen}");
    assert!(screen.contains("另 1 条"), "{screen}");
    ui.enter("/dequeue");
    ui.wait("已取回草稿");
    let dismissed = ui.wait_events(&session, "inbox_dismissed", 1);
    assert_eq!(dismissed[0].1["source_seq"], queued[1].0);

    ui.wait("REPLY-TWO");
    // The PTY can deliver the status line before the editor in the same redraw.
    let screen = ui.wait_for(
        |s| s.contains("● 空闲") && s.contains("message-three"),
        "idle with the withdrawn draft",
    );
    let at = |needle: &str| {
        screen
            .find(needle)
            .unwrap_or_else(|| panic!("{needle}\n{screen}"))
    };
    assert!(
        at("REPLY-ONE") < at("› message-two") && at("› message-two") < at("REPLY-TWO"),
        "{screen}"
    );
    let delivered = ui.events(&session, "user_message");
    let (seq, _) = delivered
        .iter()
        .find(|(_, payload)| payload["content"] == "message-two")
        .unwrap();
    assert!(screen.contains(&format!("message-two  #{seq}")), "{screen}");
    assert!(
        screen.contains("message-three"),
        "the draft keeps it\n{screen}"
    );
    first.assert();
    second.assert();
    third.assert_calls(0);
}

#[test]
fn a_terminal_that_returns_mid_turn_shows_each_message_once() {
    let server = MockServer::start();
    let slow = reply(
        &server,
        "message-one",
        &[],
        "REPLY-ONE",
        Duration::from_secs(3),
    );
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("message-one");
    ui.wait_busy();
    ui.send("\x11");
    ui.wait_exit();
    let session = ui.session();

    ui.resume(&session);
    ui.wait("REPLY-ONE");
    let screen = ui.wait_idle();
    assert_eq!(screen.matches("REPLY-ONE").count(), 1, "{screen}");
    assert_eq!(screen.matches("› message-one").count(), 1, "{screen}");
    slow.assert_calls(1);
}

#[test]
fn streamed_reasoning_is_folded_and_ctrl_r_opens_it() {
    let server = MockServer::start();
    let thinking = "PONDER-STEP checks the workspace";
    let body = stream(
        "msg-think",
        "end_turn",
        5,
        &[
            (
                "content_block_start",
                json!({"type":"content_block_start","index":0,
                "content_block":{"type":"thinking","thinking":""}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":0,
                "delta":{"type":"thinking_delta","thinking":thinking}}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":0}),
            ),
            (
                "content_block_start",
                json!({"type":"content_block_start","index":1,
                "content_block":{"type":"text","text":""}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":1,
                "delta":{"type":"text_delta","text":"THOUGHT-REPLY"}}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":1}),
            ),
        ],
    );
    server.mock(|when, then| {
        when.method(POST).path("/v1/messages");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(body);
    });
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("think first");
    ui.wait("THOUGHT-REPLY");
    let summary = ui.wait_idle();
    assert!(!summary.contains("PONDER-STEP"), "{summary}");
    ui.send("\x0f");
    let folded = format!("▸ 思考 · {} 字", thinking.chars().count());
    let screen = ui.wait(&folded);
    assert!(screen.contains(&folded), "{screen}");
    assert!(!screen.contains("PONDER-STEP"), "{screen}");

    // Ctrl+O expands the reasoning.
    ui.send("\x0f");
    let screen = ui.wait("PONDER-STEP");
    assert!(screen.contains("▾ 思考"), "{screen}");
}

#[test]
fn pasted_lines_reach_the_model_unchanged() {
    let server = MockServer::start();
    let seen = reply(
        &server,
        "alpha\\n\\tbeta\\n  gamma",
        &[],
        "PASTE-REPLY",
        Duration::ZERO,
    );
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.send("\x1b[200~alpha\r\n\tbeta\r\n  gamma\x1b[201~");
    ui.wait("gamma");
    ui.send("\r");
    ui.wait("PASTE-REPLY");
    seen.assert();
}

#[test]
fn the_message_is_submitted_with_its_whitespace() {
    let server = MockServer::start();
    let seen = reply(
        &server,
        "\"  lead\\n  trail",
        &[],
        "SPACE-REPLY",
        Duration::ZERO,
    );
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.send("\x1b[200~  lead\r\n  trail  \x1b[201~");
    ui.wait("trail");
    ui.send("\r");
    ui.wait("SPACE-REPLY");
    seen.assert();
    // The history keeps the message exactly as typed.
    let session = ui.session();
    assert_eq!(
        ui.events(&session, "user_message")[0].1["content"],
        "  lead\n  trail  "
    );
}
