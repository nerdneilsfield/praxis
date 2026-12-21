use super::{
    Ui,
    turns::{local_model, reply},
};
use httpmock::MockServer;
use std::{os::unix::net::UnixListener, time::Duration};

#[test]
fn the_first_frame_takes_input_while_the_daemon_does_not_answer() {
    let server = MockServer::start();
    let mut ui = Ui::new(90, 24);
    local_model(&ui, &server);
    // Something listens on the socket and never replies.
    let _silent = UnixListener::bind(praxis::daemon::socket_path(ui.state())).unwrap();
    ui.open(None);
    assert!(ui.bottom().contains("连接中"), "{}", ui.bottom());

    ui.send("hello");
    ui.wait("hello");
    ui.send("\r");
    ui.wait("草稿已保留");
    assert!(
        ui.bottom().contains("hello"),
        "the draft stays\n{}",
        ui.bottom()
    );
}

#[test]
fn the_scrollback_is_written_again_at_the_new_width() {
    let server = MockServer::start();
    let words = (0..40)
        .map(|n| format!("word{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    reply(&server, "wide-question", &[], &words, Duration::ZERO);
    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("wide-question");
    ui.wait("word39");
    ui.wait_idle();
    let rows = |screen: &str| screen.lines().filter(|row| row.contains("word")).count();
    assert_eq!(rows(&ui.screen()), 3, "{}", ui.screen());

    ui.resize(40, 30);
    let screen = ui.wait_for(
        |screen| {
            rows(screen) > 4
                && screen.contains("word39")
                && screen.lines().all(|row| row.chars().count() <= 40)
        },
        "the answer wrapped at 40 columns",
    );
    assert_eq!(screen.matches("word39").count(), 1, "{screen}");
    assert_eq!(screen.matches("› wide-question").count(), 1, "{screen}");

    // A change of height alone leaves the scrollback as it is.
    ui.resize(40, 20);
    ui.wait_idle();
    assert_eq!(ui.screen().matches("word39").count(), 1);
}
