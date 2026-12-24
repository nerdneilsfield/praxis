use super::{
    Ui,
    turns::{local_model, reply},
};
use httpmock::{Mock, MockServer};
use serde_json::{Value, json};
use std::{
    fs, thread,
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
    ui.wait_busy();
    wait_called(&slow);
    ui.enter("message-two");
    ui.wait("待交付 · 1");
    ui.send("\x1b");
    ui.wait("已取消 · 1 待交付");
    let screen = ui.wait("已暂停");
    assert!(screen.contains("message-two"), "{screen}");
    let session = ui.session();
    let queued = ui.wait_events(&session, "inbox_queued", 1);

    ui.enter("/dequeue");
    ui.wait("已取回草稿");
    let screen = ui.screen();
    assert!(!screen.contains("已暂停"), "{screen}");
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
    ui.wait_busy();
    wait_called(&slow);
    ui.enter("message-two");
    ui.send("\x1b");
    ui.wait("已暂停");
    let session = ui.session();
    let (old, _) = ui.wait_events(&session, "inbox_queued", 1)[0].clone();

    ui.enter(&format!("/requeue {old}"));
    ui.wait("REPLY-TWO");
    let queued = ui.wait_events(&session, "inbox_queued", 2);
    assert_eq!(queued[1].1["replaces"], old);
    let dismissed = ui.wait_events(&session, "inbox_dismissed", 1);
    assert_eq!(dismissed[0].1["source_seq"], old);
    next.assert_calls(1);
    ui.wait_idle();
    assert!(!ui.screen().contains("待交付"));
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
    ui.wait_busy();
    wait_called(&first);
    ui.enter("/steer steer-text");
    ui.wait("补充 待交付");
    ui.wait("补充 已进入");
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
    ui.wait_idle();
    assert!(!ui.screen().contains("补充 已进入"));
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
    ui.wait_busy();
    wait_called(&slow);
    ui.enter("/redirect message-two");
    ui.wait("REPLY-TWO");
    let session = ui.session();
    assert_eq!(ui.events(&session, "inbox_redirected").len(), 1);
    let screen = ui.wait_idle();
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
        Duration::from_secs(6),
    );
    reply(&server, "message-two", &[], "REPLY-TWO", Duration::ZERO);
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("message-one");
    ui.wait_busy();
    wait_called(&slow);
    ui.enter("message-two");
    ui.wait("待交付 · 1");
    let session = ui.session();
    let (seq, _) = ui.wait_events(&session, "inbox_queued", 1)[0].clone();
    ui.send("\x11");
    ui.wait_exit();

    ui.terminal.take();
    ui.open(Some(&session));
    let screen = ui.wait("待交付 · 1");
    assert!(screen.contains(&format!("#{seq}")), "{screen}");
    assert!(screen.contains("排队"), "{screen}");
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
    ui.wait_busy();
    wait_called(&slow);
    ui.enter("message-two");
    ui.wait("待交付 · 1");
    ui.send("\x1b");
    ui.wait("● 已取消");
    ui.enter("/new");
    let screen = ui.wait_for(|screen| !screen.contains("message-two"), "an empty session");
    assert!(screen.contains("● 空闲"), "{screen}");

    ui.send("\x10");
    ui.wait("页 · ");
    ui.send("\r");
    ui.wait("已暂停");
    let screen = ui.wait("1 待交付");
    assert!(!screen.contains("页 · "), "{screen}");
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
    let screen = ui.wait_idle();
    assert!(screen.contains(&format!("message-one  #{seq}")), "{screen}");

    ui.enter(&format!("/pin {seq}"));
    let pinned = ui.wait_events(&session, "message_pinned", 1);
    assert_eq!(pinned[0].1["source_seq"], seq);
    ui.wait(&format!("pinned seq {seq}"));
    ui.wait_idle();
    ui.enter(&format!("/unpin {seq}"));
    ui.wait_events(&session, "message_unpinned", 1);
    ui.wait_idle();

    ui.enter("/pin 9999");
    ui.wait("not a user message");

    ui.send("/pin x\r");
    ui.wait_for(
        |screen| screen.contains("用法: /pin <seq>") && screen.contains("/pin x"),
        "用法: /pin <seq> with /pin x kept",
    );
}

/// Everything here is done by other connections; the terminal only watches.
#[test]
fn an_idle_terminal_sees_what_other_connections_do() {
    let server = MockServer::start();
    let hello = reply(
        &server,
        "hello",
        &["from another terminal"],
        "REPLY-HELLO",
        Duration::ZERO,
    );
    let slow = reply(
        &server,
        "from another terminal",
        &["message-three"],
        "NEVER",
        Duration::from_secs(30),
    );
    let third = reply(&server, "message-three", &[], "REPLY-THREE", Duration::ZERO);
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    // The daemon admits one user of one channel to the trusted workspace.
    fs::write(
        ui.root().join("config.toml"),
        "[tui]\nfullscreen = false\n[model]\nname='tui-local'\n[[remote]]\nchannel = \"feishu\"\nuser = \"ou_1\"\nallow = [\"message\"]\n",
    )
    .unwrap();
    ui.start();

    ui.enter("hello");
    ui.wait("REPLY-HELLO");
    ui.wait_idle();
    let session = ui.session();

    // A turn that starts elsewhere is followed from here.
    let started: Value = ui.rpc(
        "turn/start",
        json!({
            "session_id": session,
            "model": "tui-local",
            "base_url": server.base_url(),
            "turn": {"message": "from another terminal"},
        }),
    );
    assert!(started["turn_id"].is_string(), "{started}");
    ui.wait("› from another terminal");
    ui.wait_busy();
    wait_called(&slow);

    // A message queued from a phone shows where it came from.
    let queued: Value = ui.rpc(
        "inbox/queue",
        json!({
            "session_id": session,
            "text": "message-two",
            "origin": {"channel": "feishu", "user": "ou_1"},
        }),
    );
    assert!(queued["seq"].is_i64(), "{queued}");
    let screen = ui.wait("待交付 · 1");
    assert!(
        screen.contains("· feishu") && screen.contains("message-two"),
        "{screen}"
    );

    let _: Value = ui.rpc("turn/cancel", json!({"session_id": session}));
    let screen = ui.wait("● 已取消");
    assert!(screen.contains("已暂停"), "{screen}");

    // A message queued elsewhere into the idle session starts a turn, which
    // is followed to its end.
    let _: Value = ui.rpc(
        "inbox/queue",
        json!({
            "session_id": session,
            "text": "message-three",
            "origin": {"channel": "feishu", "user": "ou_1"},
        }),
    );
    ui.wait("REPLY-THREE");
    let screen = ui.wait_idle();
    let seq = ui
        .events(&session, "user_message")
        .into_iter()
        .find(|(_, payload)| payload["content"] == "message-three")
        .unwrap()
        .0;
    assert!(
        screen.contains(&format!("› message-three  #{seq}  · feishu")),
        "{screen}"
    );

    // A message another connection gives up leaves the pending area while
    // this terminal is idle.
    let dismissed: Value = ui.rpc(
        "inbox/dismiss",
        json!({
            "session_id": session,
            "seq": queued["seq"],
        }),
    );
    assert_eq!(dismissed["seq"], queued["seq"], "{dismissed}");
    let screen = ui.wait_for(|screen| !screen.contains("待交付"), "no pending message");
    assert!(screen.contains("● 空闲"), "{screen}");
    hello.assert();
    slow.assert_calls(1);
    third.assert();
}

#[test]
fn ctrl_z_takes_back_a_queued_image_message_and_merges_the_draft_images() {
    let server = MockServer::start();
    let slow = reply(
        &server,
        "message-one",
        &["[image #1]", "[image #2] draft"],
        "REPLY-ONE",
        Duration::from_secs(30),
    );
    let mut ui = Ui::new(110, 30);
    local_model(&ui, &server);
    ui.start();
    for (name, color) in [
        ("red.png", [200, 30, 30, 255]),
        ("blue.png", [30, 30, 200, 255]),
    ] {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 8, image::Rgba(color))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        fs::write(ui.workspace().join(name), png.into_inner()).unwrap();
    }

    ui.enter("message-one");
    ui.wait_busy();
    wait_called(&slow);
    ui.send("/image red.png\r");
    ui.wait("[image #1]");
    ui.send("\r");
    ui.wait("待交付 · 1");
    let session = ui.session();
    let queued = ui.wait_events(&session, "inbox_queued", 1);
    assert_eq!(queued[0].1["text"], "[image #1]");
    assert_eq!(queued[0].1["images"][0]["name"], "red.png");

    ui.send("/image blue.png\r");
    ui.send(" draft");
    ui.wait("draft");
    ui.send("\x18q");
    ui.wait("待交付队列");
    ui.send("w");
    ui.wait("已取回草稿");
    ui.wait_events(&session, "inbox_dismissed", 1);

    ui.send("\r");
    let queued = ui.wait_events(&session, "inbox_queued", 2);
    let last = &queued[1].1;
    assert_eq!(last["text"], "[image #1]\n\n[image #2] draft");
    assert_eq!(last["images"][0]["name"], "red.png");
    assert_eq!(last["images"][1]["name"], "blue.png");
    slow.assert_calls(1);
}

#[test]
fn dequeue_and_steer_seq_handle_queued_messages() {
    let server = MockServer::start();
    let first = reply(
        &server,
        "message-one",
        &["queued-two"],
        "REPLY-ONE",
        Duration::from_millis(2500),
    );
    let steered = reply(&server, "queued-two", &[], "REPLY-STEER", Duration::ZERO);
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("message-one");
    ui.wait_busy();
    wait_called(&first);
    ui.enter("queued-one");
    ui.enter("queued-two");
    ui.wait("待交付 · 2");
    let session = ui.session();
    let queued = ui.wait_events(&session, "inbox_queued", 2);
    let seq1 = queued[0].0;
    let seq2 = queued[1].0;

    ui.enter(&format!("/dequeue {seq1}"));
    ui.wait(&format!("#{seq1} 已取回草稿"));
    assert!(ui.screen().contains("queued-one"), "{}", ui.screen());
    let dismissed = ui.wait_events(&session, "inbox_dismissed", 1);
    assert_eq!(dismissed[0].1["source_seq"], seq1);

    ui.send("\x15");
    ui.enter(&format!("/steer {seq2}"));
    ui.wait("REPLY-STEER");
    ui.wait_idle();
    let steers = ui.wait_events(&session, "inbox_steered", 1);
    assert_eq!(steers[0].1["text"], "queued-two");
    assert_eq!(steers[0].1["replaces"], seq2);
    let dismissed = ui.wait_events(&session, "inbox_dismissed", 2);
    assert_eq!(dismissed[1].1["source_seq"], seq2);
    first.assert();
    steered.assert();
}

#[test]
fn queue_edit_preserves_order_and_drop_deletes_without_restoring_draft() {
    let server = MockServer::start();
    let first = reply(
        &server,
        "message-one",
        &["first-edited", "third"],
        "REPLY-ONE",
        Duration::from_millis(2000),
    );
    let edited = reply(
        &server,
        "first-edited",
        &["third"],
        "REPLY-EDITED",
        Duration::ZERO,
    );
    let dropped = reply(&server, "second-drop", &[], "NEVER", Duration::ZERO);
    let third = reply(&server, "third", &[], "REPLY-THIRD", Duration::ZERO);
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("message-one");
    ui.wait_busy();
    wait_called(&first);
    ui.enter("first");
    ui.enter("second-drop");
    ui.enter("third");
    ui.wait("待交付 · 3");
    let session = ui.session();
    let queued = ui.wait_events(&session, "inbox_queued", 3);
    let seq1 = queued[0].0;
    let seq2 = queued[1].0;

    ui.enter(&format!("/queue #{seq1} first-edited"));
    ui.wait("first-edited");
    ui.enter(&format!("/drop {seq2}"));
    ui.wait(&format!("已删除 #{seq2}"));
    assert!(!ui.screen().contains("second-drop"), "{}", ui.screen());

    ui.wait("REPLY-EDITED");
    ui.wait("REPLY-THIRD");
    let screen = ui.wait_idle();
    let pos_edited = screen.find("REPLY-EDITED").expect("edited reply");
    let pos_third = screen.find("REPLY-THIRD").expect("third reply");
    assert!(pos_edited < pos_third, "{screen}");
    first.assert();
    edited.assert();
    dropped.assert_calls(0);
    third.assert();
}

#[test]
fn interrupt_seq_redirects_active_turn_using_queued_message() {
    let server = MockServer::start();
    let slow = reply(
        &server,
        "message-one",
        &["queued-target"],
        "REPLY-ONE",
        Duration::from_secs(30),
    );
    let target = reply(
        &server,
        "queued-target",
        &[],
        "REPLY-TARGET",
        Duration::ZERO,
    );
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("message-one");
    ui.wait_busy();
    wait_called(&slow);
    ui.enter("queued-target");
    ui.wait("待交付 · 1");
    let session = ui.session();
    let queued = ui.wait_events(&session, "inbox_queued", 1);
    let seq = queued[0].0;

    ui.enter(&format!("/interrupt #{seq}"));
    ui.wait("REPLY-TARGET");
    ui.wait_idle();
    let redirected = ui.wait_events(&session, "inbox_redirected", 1);
    assert_eq!(redirected[0].1["text"], "queued-target");
    assert_eq!(redirected[0].1["replaces"], seq);
    let dismissed = ui.wait_events(&session, "inbox_dismissed", 1);
    assert_eq!(dismissed[0].1["source_seq"], seq);
    slow.assert_calls(1);
    target.assert();
}

#[test]
fn editing_a_paused_queued_message_keeps_it_paused_without_starting_a_turn() {
    let server = MockServer::start();
    let slow = reply(
        &server,
        "message-one",
        &["paused-edited"],
        "REPLY-ONE",
        Duration::from_secs(30),
    );
    let edited = reply(
        &server,
        "paused-edited",
        &[],
        "REPLY-EDITED",
        Duration::ZERO,
    );
    let mut ui = Ui::new(90, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("message-one");
    ui.wait_busy();
    wait_called(&slow);
    ui.enter("paused-orig");
    ui.wait("待交付 · 1");
    ui.send("\x1b");
    ui.wait("已暂停");
    let session = ui.session();
    let queued = ui.wait_events(&session, "inbox_queued", 1);
    let seq = queued[0].0;

    ui.enter(&format!("/queue #{seq} paused-edited"));
    let screen = ui.wait("paused-edited");
    assert!(screen.contains("已暂停"), "{screen}");
    edited.assert_calls(0);

    let updated = ui.wait_events(&session, "inbox_queued", 2);
    let new_seq = updated[1].0;
    assert_eq!(updated[1].1["paused"], true);

    ui.enter(&format!("/requeue {new_seq}"));
    ui.wait("REPLY-EDITED");
    ui.wait_idle();
    slow.assert_calls(1);
    edited.assert();
}
