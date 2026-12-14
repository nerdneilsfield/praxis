use super::{Ui, conversation::reply_stream};
use httpmock::{Mock, MockServer, prelude::*};
use serde_json::json;
use std::{fs, time::Duration};

fn local_model(ui: &Ui, server: &MockServer) {
    fs::write(ui.root().join("config.toml"), "[model]\nname='tui-local'\n").unwrap();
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
fn reply<'a>(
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
fn queued_messages_are_sent_in_order_and_ctrl_z_takes_one_back() {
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
    ui.wait("running");
    ui.enter("message-two");
    ui.enter("message-three");
    ui.wait("2 waiting");
    ui.send("\x1a");
    ui.wait("last queued prompt restored to draft");

    ui.wait("REPLY-TWO");
    let screen = ui.wait("● ready");
    let at = |needle: &str| {
        screen
            .find(needle)
            .unwrap_or_else(|| panic!("{needle}\n{screen}"))
    };
    assert!(
        at("REPLY-ONE") < at("› message-two") && at("› message-two") < at("REPLY-TWO"),
        "{screen}"
    );
    assert!(
        screen.contains("message-three"),
        "the draft keeps it\n{screen}"
    );
    first.assert();
    second.assert();
    third.assert_calls(0);
}

#[test]
fn esc_cancels_the_turn_and_keeps_queued_messages_out_of_the_daemon() {
    let server = MockServer::start();
    let slow = reply(
        &server,
        "message-one",
        &["message-two"],
        "REPLY-ONE",
        Duration::from_secs(30),
    );
    let next = reply(&server, "message-two", &[], "REPLY-TWO", Duration::ZERO);
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("message-one");
    ui.wait("running");
    ui.enter("message-two");
    ui.wait("1 waiting");
    ui.send("\x1b");
    ui.wait("turn cancelled · 1 queued in ↑");
    ui.wait("● turn cancelled");
    assert!(!ui.screen().contains("message-two"));
    ui.send("\x1b[A");
    ui.wait("message-two");
    next.assert_calls(0);
    slow.assert_calls(1);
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
    ui.wait("running");
    ui.send("\x11");
    ui.wait_exit();
    let session = ui.session();

    ui.resume(&session);
    ui.wait("following an active turn");
    ui.wait("REPLY-ONE");
    let screen = ui.wait("● ready");
    assert_eq!(screen.matches("REPLY-ONE").count(), 1, "{screen}");
    assert_eq!(screen.matches("message-one").count(), 1, "{screen}");
    slow.assert_calls(1);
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
