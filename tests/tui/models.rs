use super::Ui;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::ErrorKind,
    net::TcpListener,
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
    let paid_endpoint = TcpListener::bind("127.0.0.1:0").unwrap();
    paid_endpoint.set_nonblocking(true).unwrap();

    let mut ui = Ui::new(90, 24);
    fs::write(ui.root().join("config.toml"), "").unwrap();
    fs::write(
        ui.root().join("models.json"),
        json!({
            "providers": {
                "minimax-cn": {
                    "baseUrl": format!("http://{}/v1", paid_endpoint.local_addr().unwrap()),
                    "api": "anthropic-messages",
                    "models": [
                        {"id": "MiniMax-M4"}
                    ]
                }
            }
        })
        .to_string(),
    )
    .unwrap();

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
    ui.wait("MiniMax M Plan CN API key:");
    ui.enter("fake-minimax-cn-key");
    ui.wait("MiniMax M Plan CN connected");
    ui.wait("minimax-cn/MiniMax-M4");

    let auth: Value =
        serde_json::from_str(&fs::read_to_string(ui.root().join("auth.json")).unwrap()).unwrap();
    assert_eq!(auth["minimax-cn"]["key"], "fake-minimax-cn-key");

    ui.enter("/models");
    ui.wait("Models");
    ui.enter("flash");
    ui.wait("model minimax-cn/MiniMax-M3.1-Flash");
    let flash_session = ui.session();
    assert_eq!(selected_model(&ui), "minimax-cn/MiniMax-M3.1-Flash");

    ui.resume(&flash_session);
    ui.wait("ready · attached");
    ui.wait("minimax-cn/MiniMax-M3.1-Flash");
    assert_eq!(ui.session(), flash_session);

    ui.enter("/model");
    ui.wait("select a model · type to filter");
    ui.send("\u{1b}[B");
    ui.enter("");
    ui.wait("model minimax-cn/MiniMax-M4");
    assert_eq!(selected_model(&ui), "minimax-cn/MiniMax-M4");

    ui.enter("/model");
    ui.wait("select a model · type to filter");
    ui.send("\u{1b}");
    ui.wait("● ready");
    assert_eq!(selected_model(&ui), "minimax-cn/MiniMax-M4");

    let screen = ui.screen();
    assert!(!screen.to_lowercase().contains("unknown"), "{screen}");
    match paid_endpoint.accept() {
        Err(error) => assert_eq!(error.kind(), ErrorKind::WouldBlock),
        Ok(_) => panic!("model selection contacted the paid endpoint"),
    }

    ui.send("\u{11}");
    ui.wait_exit();
}
