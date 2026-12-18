use super::Ui;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

fn selected_model(ui: &Ui) -> String {
    let session = ui.session();
    let db = Connection::open(ui.state().join("history.db")).unwrap();
    let config: String = db
        .query_row(
            "SELECT config FROM sessions WHERE id=?1",
            [&session],
            |row| row.get(0),
        )
        .unwrap();
    let config: Value = serde_json::from_str(&config).unwrap();
    config["model"]["key"].as_str().unwrap().to_owned()
}

#[test]
fn minimax_cn_login_picker_resume_and_cancel() {
    use httpmock::prelude::*;
    let server = MockServer::start();
    let reply = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/messages")
            .body_includes("MiniMax-M3.1-Flash");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(super::conversation::reply_stream("FLASH-REPLY"));
    });
    let mut ui = Ui::new(90, 24);
    ui.endpoint = Some(format!("{}/v1", server.base_url()));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let providers = json!({"minimax-cn":{"checkedAt":now,"models":[{"id":"MiniMax-M3.1-Flash","contextWindow":1000000,"maxTokens":65536}]}});
    fs::write(
        ui.state().join("catalog.cache"),
        json!({"providers": providers}).to_string(),
    )
    .unwrap();

    ui.start();
    ui.enter("/login minimax-cn");
    ui.wait("MiniMax M Plan CN API key");
    ui.enter("fake-minimax-cn-key");
    ui.wait("MiniMax M Plan CN connected");
    assert!(!ui.screen().contains("fake-minimax-cn-key"));
    ui.wait("minimax-cn/MiniMax-M4");

    let auth: Value =
        serde_json::from_str(&fs::read_to_string(ui.root().join("auth.json")).unwrap()).unwrap();
    assert_eq!(auth["minimax-cn"]["key"], "fake-minimax-cn-key");

    ui.enter("/models");
    ui.wait("模型");
    ui.send("flash");
    ui.wait("搜索: flash");
    ui.wait("窗口 1000000");
    ui.send("\r");
    ui.wait("model minimax-cn/MiniMax-M3.1-Flash");
    let flash_session = ui.session();
    assert_eq!(selected_model(&ui), "minimax-cn/MiniMax-M3.1-Flash");

    ui.resume(&flash_session);
    ui.wait_idle();
    ui.wait("minimax-cn/MiniMax-M3.1-Flash");
    reply.assert_calls(0);
    ui.enter("identify the active model");
    ui.wait("FLASH-REPLY");
    ui.wait_idle();
    reply.assert();

    ui.enter("/model");
    ui.wait("输入即可搜索");
    ui.send("\u{1b}[B");
    ui.send("\r");
    ui.wait("model minimax-cn/MiniMax-M4");
    assert_eq!(selected_model(&ui), "minimax-cn/MiniMax-M4");

    ui.enter("/model");
    ui.wait("输入即可搜索");
    ui.send("\u{1b}");
    ui.wait_idle();
    assert_eq!(selected_model(&ui), "minimax-cn/MiniMax-M4");

    let screen = ui.screen();
    assert!(!screen.to_lowercase().contains("unknown"), "{screen}");
    ui.send("\u{11}");
    ui.wait_exit();
}
