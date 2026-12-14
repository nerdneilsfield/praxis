use super::{
    Ui,
    turns::{local_model, reply},
};
use httpmock::{Mock, MockServer};
use std::{
    thread,
    time::{Duration, Instant},
};

/// The turn is only cancelled or redirected once its request is in flight.
fn wait_called(mock: &Mock) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while mock.calls() == 0 {
        assert!(Instant::now() < deadline, "the model was never asked");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn cancel_keeps_pending_messages_with_the_daemon_and_ctrl_z_takes_one_back() {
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
    wait_called(&slow);
    ui.enter("message-two");
    ui.wait("Pending · 1");
    ui.send("\x1b");
    ui.wait("turn cancelled · 1 pending");
    let screen = ui.wait("paused");
    assert!(screen.contains("message-two"), "{screen}");
    let session = ui.session();
    let queued = ui.wait_events(&session, "inbox_queued", 1);

    ui.send("\x1a");
    ui.wait("taken back into the draft");
    let screen = ui.screen();
    assert!(!screen.contains("paused"), "{screen}");
    assert!(screen.contains("message-two"), "the draft has it\n{screen}");
    let dismissed = ui.wait_events(&session, "inbox_dismissed", 1);
    assert_eq!(dismissed[0].1["source_seq"], queued[0].0);
    next.assert_calls(0);
    slow.assert_calls(1);
}

#[test]
fn requeue_starts_a_paused_message_again() {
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
    wait_called(&slow);
    ui.enter("message-two");
    ui.send("\x1b");
    ui.wait("paused");
    let session = ui.session();
    let (old, _) = ui.wait_events(&session, "inbox_queued", 1)[0].clone();

    ui.enter(&format!("/requeue {old}"));
    ui.wait("REPLY-TWO");
    let queued = ui.wait_events(&session, "inbox_queued", 2);
    assert_eq!(queued[1].1["replaces"], old);
    let dismissed = ui.wait_events(&session, "inbox_dismissed", 1);
    assert_eq!(dismissed[0].1["source_seq"], old);
    next.assert_calls(1);
    ui.wait("● ready");
    assert!(!ui.screen().contains("Pending"));
}

#[test]
fn steer_shows_pending_then_delivered() {
    let server = MockServer::start();
    let first = reply(
        &server,
        "message-one",
        &["steer-text"],
        "REPLY-ONE",
        Duration::from_millis(1500),
    );
    let steered = reply(
        &server,
        "steer-text",
        &[],
        "REPLY-STEER",
        Duration::from_secs(3),
    );
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("message-one");
    ui.wait("running");
    wait_called(&first);
    ui.enter("/steer steer-text");
    ui.wait("steer pending");
    ui.wait("steer delivered");
    ui.wait("REPLY-STEER");
    let session = ui.session();
    let steers = ui.events(&session, "inbox_steered");
    assert_eq!(steers.len(), 1);
    assert_eq!(steers[0].1["text"], "steer-text");
    assert!(steers[0].1["target_turn"].is_string());
    let delivered = ui
        .events(&session, "user_message")
        .into_iter()
        .filter(|(_, payload)| payload["source_seq"] == steers[0].0)
        .count();
    assert_eq!(delivered, 1);
    ui.wait("● ready");
    assert!(!ui.screen().contains("steer delivered"));
    first.assert();
    steered.assert();
}

#[test]
fn redirect_cancels_the_turn_and_follows_the_new_direction() {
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
    wait_called(&slow);
    ui.enter("/redirect message-two");
    ui.wait("REPLY-TWO");
    let session = ui.session();
    assert_eq!(ui.events(&session, "inbox_redirected").len(), 1);
    let screen = ui.wait("● ready");
    assert!(screen.contains("› message-two"), "{screen}");
    slow.assert_calls(1);
    next.assert_calls(1);
}

#[test]
fn a_returning_terminal_sees_the_pending_messages_again() {
    let server = MockServer::start();
    let slow = reply(
        &server,
        "message-one",
        &["message-two"],
        "REPLY-ONE",
        Duration::from_secs(4),
    );
    reply(&server, "message-two", &[], "REPLY-TWO", Duration::ZERO);
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("message-one");
    ui.wait("running");
    wait_called(&slow);
    ui.enter("message-two");
    ui.wait("Pending · 1");
    let session = ui.session();
    let (seq, _) = ui.wait_events(&session, "inbox_queued", 1)[0].clone();
    ui.send("\x11");
    ui.wait_exit();

    ui.resume(&session);
    let screen = ui.wait("following an active turn");
    assert!(screen.contains(&format!("#{seq}")), "{screen}");
    assert!(screen.contains("queued"), "{screen}");
    let screen = ui.wait("REPLY-TWO");
    assert_eq!(screen.matches("REPLY-ONE").count(), 1, "{screen}");
}

#[test]
fn switching_back_to_a_session_shows_its_pending_count() {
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
    wait_called(&slow);
    ui.enter("message-two");
    ui.wait("Pending · 1");
    ui.send("\x1b");
    ui.wait("● turn cancelled");
    ui.enter("/new");
    let screen = ui.wait("Connect an account");
    assert!(!screen.contains("message-two"), "{screen}");

    ui.send("\x10");
    ui.wait("Sessions");
    ui.send("\r");
    let screen = ui.wait("1 pending");
    assert!(screen.contains("paused"), "{screen}");
    next.assert_calls(0);
}

#[test]
fn pin_and_unpin_use_the_seq_shown_on_the_message() {
    let server = MockServer::start();
    reply(&server, "message-one", &[], "REPLY-ONE", Duration::ZERO);
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("message-one");
    ui.wait("REPLY-ONE");
    let session = ui.session();
    let (seq, _) = ui.events(&session, "user_message")[0].clone();
    let screen = ui.wait("● ready");
    assert!(screen.contains(&format!("message-one  #{seq}")), "{screen}");

    ui.enter(&format!("/pin {seq}"));
    let pinned = ui.wait_events(&session, "message_pinned", 1);
    assert_eq!(pinned[0].1["source_seq"], seq);
    ui.wait(&format!("pinned seq {seq}"));
    ui.wait("● ready");
    ui.enter(&format!("/unpin {seq}"));
    ui.wait_events(&session, "message_unpinned", 1);
    // A command is refused while the previous one is still running.
    std::thread::sleep(Duration::from_millis(200));
    ui.wait("● ready");

    ui.enter("/pin 9999");
    ui.wait("not a user message");

    ui.send("/pin x\r");
    ui.wait("usage: /pin <seq>");
    assert!(ui.screen().contains("/pin x"));
}
