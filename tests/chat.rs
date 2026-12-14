use httpmock::prelude::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, env, fs, process::Command};

fn anthropic(events: &[(&str, Value)]) -> String {
    events
        .iter()
        .map(|(kind, data)| format!("event: {kind}\ndata: {data}\n\n"))
        .collect()
}

fn openai(chunks: &[Value]) -> String {
    let events = chunks
        .iter()
        .map(|data| format!("data: {data}\n\n"))
        .collect::<String>();
    format!("{events}data: [DONE]\n\n")
}

fn run_chat(
    api: &str,
    path: &str,
    auth: Option<(&str, &str)>,
    provider_api_key: Option<&str>,
    auth_headers: &[(&str, &str)],
    marker: &str,
    final_text: &str,
) {
    let test = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_owned();
    let root = env::temp_dir().join(format!(
        "praxis-chat-{test}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    let config = root.join("config.toml");
    fs::write(&config, "[model]\nname='local-chat'\n").unwrap();

    let server = MockServer::start();
    let mut headers = BTreeMap::from([("x-provider", "$PRAXIS_TEST_HEADER")]);
    headers.extend(auth_headers.iter().copied());
    let mut provider = json!({
        "baseUrl": format!("{}/v1", server.base_url()),
        "api": api,
        "headers": headers,
        "models": [{
            "id": "local-chat",
            "contextWindow": 128000,
            "maxTokens": 16384,
            "cost":{"input":1,"cacheRead":0.1,"cacheWrite":2,"output":4}
        }]
    });
    if let Some(api_key) = provider_api_key {
        provider["apiKey"] = json!(api_key);
    }
    fs::write(
        root.join("models.json"),
        json!({"providers": {"local": provider}}).to_string(),
    )
    .unwrap();

    let code = "const r=await praxis.shell('printf chat-tool');\
                return (await praxis.output.lines(r.outputId,{limit:1}))[0]";
    let arguments = json!({"code": code}).to_string();
    let first_body = if api == "openai-completions" {
        openai(&[
            json!({"choices":[{"index":0,"delta":{"tool_calls":[{
                "index":0,
                "id":"call_chat",
                "type":"function",
                "function":{"name":"execute","arguments":arguments}
            }]}}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":10}}),
        ])
    } else {
        anthropic(&[
            (
                "message_start",
                json!({"type":"message_start","message":{
                    "id":"msg","type":"message","role":"assistant",
                    "usage":{"input_tokens":100,"cache_read_input_tokens":800,"cache_creation_input_tokens":100,"output_tokens":0}
                }}),
            ),
            (
                "content_block_start",
                json!({"type":"content_block_start","index":0,"content_block":{
                    "type":"tool_use","id":"call_chat","name":"execute","input":{}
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
            (
                "message_delta",
                json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},
                    "usage":{"output_tokens":10}}),
            ),
            ("message_stop", json!({"type":"message_stop"})),
        ])
    };
    let second_body = if api == "openai-completions" {
        openai(&[
            json!({"choices":[{"index":0,"delta":{"content":"openai"}}]}),
            json!({"choices":[{"index":0,"delta":{"content":"-ok"},
                "finish_reason":"stop"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":50,"completion_tokens":5}}),
        ])
    } else {
        anthropic(&[
            (
                "message_start",
                json!({"type":"message_start","message":{
                    "id":"msg2","type":"message","role":"assistant",
                    "usage":{"input_tokens":100,"cache_read_input_tokens":800,"cache_creation_input_tokens":100,"output_tokens":0}
                }}),
            ),
            (
                "content_block_start",
                json!({"type":"content_block_start","index":0,
                    "content_block":{"type":"text","text":""}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":0,
                    "delta":{"type":"text_delta","text":"anthropic"}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":0,
                    "delta":{"type":"text_delta","text":"-ok"}}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":0}),
            ),
            (
                "message_delta",
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},
                    "usage":{"output_tokens":5}}),
            ),
            ("message_stop", json!({"type":"message_stop"})),
        ])
    };

    let tool_call = server.mock(|when, then| {
        let when = when
            .method(POST)
            .path(path)
            .header("x-provider", "header-secret")
            .body_excludes(marker);
        if let Some((name, value)) = auth {
            if value.is_empty() {
                when.header_exists(name);
            } else {
                when.header_count(format!("(?i)^{name}$"), format!("^{value}$"), 1);
            }
        }
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(first_body);
    });
    let final_reply = server.mock(|when, then| {
        let when = when
            .method(POST)
            .path(path)
            .header("x-provider", "header-secret")
            .body_includes(marker);
        if let Some((name, value)) = auth {
            if value.is_empty() {
                when.header_exists(name);
            } else {
                when.header_count(format!("(?i)^{name}$"), format!("^{value}$"), 1);
            }
        }
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(second_body);
    });

    let output = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .env_clear()
        .env("PATH", env::var_os("PATH").unwrap())
        .env("HOME", &root)
        .env("TEST_GATEWAY_KEY", "gateway-token")
        .env("PRAXIS_TEST_HEADER", "header-secret")
        .arg("--workspace")
        .arg(&root)
        .arg("--config")
        .arg(&config)
        .arg("--state-dir")
        .arg(&root)
        .args(["run", "test"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), final_text);
    tool_call.assert();
    final_reply.assert();
    if api == "anthropic-messages" {
        let db = rusqlite::Connection::open(root.join("history.db")).unwrap();
        let payload: String = db
            .query_row(
                "SELECT payload FROM events WHERE kind='model_usage' ORDER BY seq LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let usage: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(usage["input_tokens"], 1000);
        assert_eq!(usage["cost_usd"], 0.00042);
    }
}

#[test]
fn streams_real_tool_round_trip_for_both_apis() {
    run_chat(
        "openai-completions",
        "/v1/chat/completions",
        Some(("authorization", "Bearer gateway-token")),
        Some("wrong-token"),
        &[("Authorization", "Bearer $TEST_GATEWAY_KEY")],
        "tool_call_id",
        "openai-ok",
    );
    run_chat(
        "anthropic-messages",
        "/v1/messages",
        Some(("x-api-key", "gateway-token")),
        Some("wrong-token"),
        &[("x-api-key", "$TEST_GATEWAY_KEY")],
        "tool_result",
        "anthropic-ok",
    );
}

#[test]
fn local_gateway_runs_without_a_key() {
    run_chat(
        "openai-completions",
        "/v1/chat/completions",
        Some(("authorization", "")),
        None,
        &[],
        "tool_call_id",
        "openai-ok",
    );
}
