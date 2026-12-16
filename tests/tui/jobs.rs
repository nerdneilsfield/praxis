use super::{
    Ui,
    conversation::stream,
    turns::{local_model, reply},
};
use httpmock::prelude::*;
use serde_json::json;
use std::time::Duration;

#[test]
fn background_process_shows_count_elapsed_exit_code_and_survives_reconnect() {
    let server = MockServer::start();
    let code = r#"
t = await praxis.process.start("sleep 2")
print("BG_STARTED", t.taskId)
"#;
    let first_body = stream(
        "msg-jobs-1",
        "tool_use",
        10,
        &[
            (
                "content_block_start",
                json!({"type":"content_block_start","index":0,"content_block":{
                    "type":"tool_use","id":"call-bg","name":"python","input":{}
                }}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":0,"delta":{
                    "type":"input_json_delta","partial_json":json!({"code": code}).to_string()
                }}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":0}),
            ),
        ],
    );
    let start_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/messages")
            .body_excludes("BG_STARTED");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(first_body);
    });
    // Delay 4s on the follow-up model request so `sleep 2` runs and exits
    // while the turn is still active.
    let finish_mock = reply(
        &server,
        "BG_STARTED",
        &[],
        "JOBS-TURN-DONE",
        Duration::from_secs(4),
    );

    let mut ui = Ui::new(100, 30);
    local_model(&ui, &server);
    ui.start();

    ui.enter("start background sleep");
    ui.wait("后台 1");

    ui.enter("/jobs");
    let opened = ui.wait("后台任务 · 1 · 1 运行中");
    assert!(opened.contains("[进程] sleep 2  运行中"), "{opened}");

    let ticked = ui.wait_for(
        |screen| {
            screen.contains("[进程] sleep 2  运行中 · 1s")
                || screen.contains("[进程] sleep 2  运行中 · 2s")
        },
        "elapsed time to tick in /jobs",
    );
    assert!(ticked.contains("后台 1"), "{ticked}");

    let exited = ui.wait("[进程] sleep 2  已退出 (0)");
    assert!(!exited.contains("后台 1"), "{exited}");

    ui.send("q");
    ui.wait("JOBS-TURN-DONE");
    ui.wait_idle();
    let session = ui.session();

    ui.send("\x11");
    ui.wait_exit();

    ui.resume(&session);
    ui.enter("/jobs");
    let reconnected = ui.wait("[进程] sleep 2  已退出 (0)");
    assert!(reconnected.contains("后台任务 · 1"), "{reconnected}");

    ui.send("q");
    ui.send("\x11");
    ui.wait_exit();
    start_mock.assert();
    finish_mock.assert();
}
