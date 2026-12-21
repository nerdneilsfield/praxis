mod common;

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
    let dir = tempfile::Builder::new()
        .prefix("praxis-chat-")
        .tempdir()
        .unwrap();
    let root = dir.path();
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

    let arguments = json!({"command": "printf chat-tool"}).to_string();
    let first_body = if api == "openai-completions" {
        openai(&[
            json!({"choices":[{"index":0,"delta":{"tool_calls":[{
                "index":0,
                "id":"call_chat",
                "type":"function",
                "function":{"name":"shell","arguments":arguments}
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
                    "type":"tool_use","id":"call_chat","name":"shell","input":{}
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
        .env("HOME", root)
        .env("TEST_GATEWAY_KEY", "gateway-token")
        .env("PRAXIS_TEST_HEADER", "header-secret")
        .arg("--workspace")
        .arg(root)
        .arg("--config")
        .arg(&config)
        .arg("--state-dir")
        .arg(root)
        .args(["exec", "--foreground", "test"])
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

mod scripted {
    use super::{anthropic, openai};
    use praxis::{
        Session,
        config::{Config, Options},
    };
    use serde_json::{Value, json};
    use std::{
        fs,
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        path::PathBuf,
        sync::{Arc, Mutex},
        thread,
    };

    pub struct Gateway {
        _dir: tempfile::TempDir,
        pub root: PathBuf,
        pub config: Config,
        pub bodies: Arc<Mutex<Vec<Value>>>,
    }

    /// Serve the scripted SSE bodies in order and record every request body.
    /// A script that starts with `HTTP/` is sent as the whole response.
    pub fn gateway(api: &str, bodies: Vec<String>) -> Gateway {
        let dir = tempfile::Builder::new()
            .prefix("praxis-chat-")
            .tempdir()
            .unwrap();
        let root = dir.path().to_path_buf();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        thread::spawn(move || {
            for body in bodies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                        length = n.trim().parse().unwrap();
                    }
                }
                let mut request = vec![0; length];
                reader.read_exact(&mut request).unwrap();
                record
                    .lock()
                    .unwrap()
                    .push(serde_json::from_slice(&request).unwrap());
                if body.starts_with("HTTP/") {
                    stream.write_all(body.as_bytes()).unwrap();
                    continue;
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        fs::write(root.join("config.toml"), "[model]\nname='local-chat'\n").unwrap();
        fs::write(
            root.join("models.json"),
            json!({"providers": {"local": {
                "baseUrl": url, "api": api, "apiKey": "key",
                "models": [{"id": "local-chat", "contextWindow": 128000, "maxTokens": 16384}]
            }}})
            .to_string(),
        )
        .unwrap();
        let config = Config::load(Options {
            workspace: Some(root.clone()),
            config: Some(root.join("config.toml")),
            state_dir: Some(root.clone()),
            ..Default::default()
        })
        .unwrap();
        Gateway {
            _dir: dir,
            root,
            config,
            bodies: seen,
        }
    }

    pub fn session(gateway: &Gateway) -> Session {
        Session::create(&gateway.config).unwrap()
    }

    pub fn tool_use(index: usize, id: &str, input: &str) -> Vec<(&'static str, Value)> {
        vec![
            (
                "content_block_start",
                json!({"type":"content_block_start","index":index,"content_block":{
                    "type":"tool_use","id":id,"name":"shell","input":{}}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":index,"delta":{
                    "type":"input_json_delta","partial_json":input}}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":index}),
            ),
        ]
    }

    pub fn anthropic_message(blocks: Vec<(&'static str, Value)>, stop: &str) -> String {
        let mut events = vec![(
            "message_start",
            json!({"type":"message_start","message":{
                "id":"m","type":"message","role":"assistant",
                "usage":{"input_tokens":10,"output_tokens":0}}}),
        )];
        events.extend(blocks);
        events.push((
            "message_delta",
            json!({"type":"message_delta","delta":{"stop_reason":stop},"usage":{"output_tokens":5}}),
        ));
        events.push(("message_stop", json!({"type":"message_stop"})));
        anthropic(&events)
    }

    pub fn completions_calls(calls: &[(&str, &str)], finish: &str) -> String {
        let mut chunks: Vec<Value> = calls
            .iter()
            .enumerate()
            .map(|(index, (id, arguments))| {
                json!({"choices":[{"index":0,"delta":{"tool_calls":[{
                    "index":index,"id":id,"type":"function",
                    "function":{"name":"shell","arguments":arguments}}]}}]})
            })
            .collect();
        chunks.push(json!({"choices":[{"index":0,"delta":{},"finish_reason":finish}]}));
        openai(&chunks)
    }

    pub fn completions_text(text: &str) -> String {
        openai(&[json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":"stop"}]})])
    }

    pub fn anthropic_text(text: &str) -> String {
        anthropic_message(
            vec![
                (
                    "content_block_start",
                    json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                ),
                (
                    "content_block_delta",
                    json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
                ),
                (
                    "content_block_stop",
                    json!({"type":"content_block_stop","index":0}),
                ),
            ],
            "end_turn",
        )
    }
}

fn calls_of(api: &str, commands: &[(&str, &str)]) -> String {
    use scripted::*;
    if api == "anthropic-messages" {
        let blocks = commands
            .iter()
            .enumerate()
            .flat_map(|(index, (id, command))| {
                tool_use(index, id, &json!({"command": command}).to_string())
            })
            .collect();
        anthropic_message(blocks, "tool_use")
    } else {
        let arguments: Vec<String> = commands
            .iter()
            .map(|(_, command)| json!({"command": command}).to_string())
            .collect();
        let calls: Vec<(&str, &str)> = commands
            .iter()
            .zip(&arguments)
            .map(|((id, _), arguments)| (*id, arguments.as_str()))
            .collect();
        completions_calls(&calls, "tool_calls")
    }
}

fn text_of(api: &str, text: &str) -> String {
    if api == "anthropic-messages" {
        scripted::anthropic_text(text)
    } else {
        scripted::completions_text(text)
    }
}

const APIS: [&str; 2] = ["anthropic-messages", "openai-completions"];

#[test]
fn parallel_calls_run_in_order_and_return_together() {
    for api in APIS {
        let g = scripted::gateway(
            api,
            vec![
                calls_of(
                    api,
                    &[
                        ("call_a", "echo one >> order.txt"),
                        ("call_b", "echo two >> order.txt"),
                    ],
                ),
                text_of(api, "done"),
            ],
        );
        let mut session = scripted::session(&g);
        let mut model = session.model().unwrap();
        session.turn(&mut model, "go").unwrap();
        assert_eq!(
            fs::read_to_string(g.root.join("order.txt")).unwrap(),
            "one\ntwo\n"
        );
        let messages = g.bodies.lock().unwrap()[1]["messages"].clone();
        let messages = messages.as_array().unwrap();
        if api == "anthropic-messages" {
            // Every tool_result of one response goes into the single user message after it.
            let ids = |message: &Value, key: &str| -> Vec<String> {
                message["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|part| part[key].as_str().unwrap().to_owned())
                    .collect()
            };
            assert_eq!(messages.len(), 3, "{messages:?}");
            assert_eq!(ids(&messages[1], "id"), ["call_a", "call_b"]);
            assert_eq!(ids(&messages[2], "tool_use_id"), ["call_a", "call_b"]);
        } else {
            let called: Vec<&str> = messages[2]["tool_calls"]
                .as_array()
                .unwrap()
                .iter()
                .map(|call| call["id"].as_str().unwrap())
                .collect();
            assert_eq!(called, ["call_a", "call_b"]);
            assert_eq!(messages[3]["role"], "tool");
            assert_eq!(messages[3]["tool_call_id"], "call_a");
            assert_eq!(messages[4]["role"], "tool");
            assert_eq!(messages[4]["tool_call_id"], "call_b");
        }
    }
}

#[test]
fn a_response_with_cut_off_call_arguments_recovers() {
    for api in APIS {
        let cut = json!({"command": "echo run > marker.txt"}).to_string();
        let cut = &cut[..cut.len() - 3];
        let body = if api == "anthropic-messages" {
            let mut blocks = scripted::tool_use(
                0,
                "call_ok",
                &json!({"command": "echo run > marker.txt"}).to_string(),
            );
            blocks.extend(scripted::tool_use(1, "call_cut", cut));
            scripted::anthropic_message(blocks, "max_tokens")
        } else {
            scripted::completions_calls(
                &[
                    (
                        "call_ok",
                        &json!({"command": "echo run > marker.txt"}).to_string(),
                    ),
                    ("call_cut", cut),
                ],
                "length",
            )
        };
        let g = scripted::gateway(api, vec![body, text_reply(api, "recovered")]);
        let mut session = scripted::session(&g);
        let mut model = session.model().unwrap();
        assert_eq!(session.turn(&mut model, "go").unwrap(), "recovered");
        assert!(
            g.root.join("marker.txt").exists(),
            "{api} skipped complete call_ok"
        );
        let db = rusqlite::Connection::open(g.root.join("history.db")).unwrap();
        let count = |kind: &str| -> i64 {
            db.query_row("SELECT COUNT(*) FROM events WHERE kind=?1", [kind], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(
            (
                count("execution_started"),
                count("turn_failed"),
                count("turn_finished")
            ),
            (1, 0, 1)
        );
    }
}

#[test]
fn compaction_declares_tools_but_forbids_calling_them() {
    for api in APIS {
        let g = scripted::gateway(
            api,
            vec![
                text_of(api, "one"),
                text_of(api, "two"),
                text_of(api, "summary"),
            ],
        );
        let mut session = scripted::session(&g);
        let mut model = session.model().unwrap();
        session.turn(&mut model, "a").unwrap();
        session.turn(&mut model, "b").unwrap();
        session.compact(&mut model).unwrap();
        let bodies = g.bodies.lock().unwrap();
        let (turn, compact) = (&bodies[1], &bodies[2]);
        let system = |body: &Value| body["system"].clone();
        if api == "anthropic-messages" {
            assert_eq!(system(compact), system(turn));
        } else {
            assert_eq!(compact["messages"][0], turn["messages"][0]);
        }
        assert_eq!(compact["tools"], turn["tools"], "{api}");
        let forbidden = &compact["tool_choice"];
        assert!(
            forbidden == "none" || forbidden["type"] == "none",
            "{api}: {forbidden}"
        );
        assert!(
            turn["tool_choice"].is_null()
                || turn["tool_choice"] == "auto"
                || turn["tool_choice"]["type"] == "auto",
            "{api}"
        );
    }
}

#[test]
fn total_input_includes_cache_reads_and_missing_statistics_stay_unknown() {
    use scripted::*;
    let reply = |usage: Option<Value>| {
        let mut chunks =
            vec![json!({"choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":"stop"}]})];
        if let Some(usage) = usage {
            chunks.push(json!({"choices":[],"usage":usage}));
        }
        openai(&chunks)
    };
    let g = gateway(
        "openai-completions",
        vec![
            reply(Some(json!({"prompt_tokens":1000,"completion_tokens":10,
                "prompt_tokens_details":{"cached_tokens":800}}))),
            reply(None),
        ],
    );
    let mut session = session(&g);
    let mut model = session.model().unwrap();
    session.turn(&mut model, "a").unwrap();
    let report = session.usage_report().unwrap();
    assert!(
        report.contains("input 1K · cached 800 (80%) · uncached 200"),
        "{report}"
    );
    session.turn(&mut model, "b").unwrap();
    let report = session.usage_report().unwrap();
    assert!(report.contains("2 requests"), "{report}");
    // One request without statistics makes the totals unknown instead of a partial sum.
    assert!(
        report.contains("input unknown · cached unknown · uncached unknown"),
        "{report}"
    );
    assert!(report.contains("output unknown"), "{report}");
    let last = report.lines().last().unwrap();
    assert!(
        last.contains("input unknown") && last.contains("cost unknown"),
        "{last}"
    );
}

#[test]
fn failed_responses_run_nothing() {
    let call = json!({"type":"function_call","name":"shell","call_id":"c",
        "arguments":json!({"command":"echo run > marker.txt"}).to_string()});
    let item_done =
        common::event(json!({"type":"response.output_item.done","output_index":0,"item":call}));
    let end = common::event(json!({"type":"response.failed","response":{
        "id":"resp-test","model":"local-chat",
        "status":"failed","output":[call],
        "incomplete_details":{"reason":"max_output_tokens"}}}));
    let g = scripted::gateway("openai-responses", vec![format!("{item_done}{end}")]);
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    assert!(session.turn(&mut model, "go").is_err());
    assert!(
        !g.root.join("marker.txt").exists(),
        "failed response ran its call"
    );
}

fn events_of(root: &std::path::Path, kind: &str) -> Vec<Value> {
    let db = rusqlite::Connection::open(root.join("history.db")).unwrap();
    let mut statement = db
        .prepare("SELECT payload FROM events WHERE kind=?1 ORDER BY seq")
        .unwrap();
    statement
        .query_map([kind], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|payload| serde_json::from_str(&payload.unwrap()).unwrap())
        .collect()
}

/// A response cut off by the output limit in each protocol: scripted text,
/// optionally followed by one complete call.
fn limited_body(api: &str, with_call: bool) -> String {
    let call = json!({"command": "echo run > marker.txt"}).to_string();
    match api {
        "anthropic-messages" => {
            let mut blocks = vec![
                (
                    "content_block_start",
                    json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                ),
                (
                    "content_block_delta",
                    json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"partial"}}),
                ),
                (
                    "content_block_stop",
                    json!({"type":"content_block_stop","index":0}),
                ),
            ];
            if with_call {
                blocks.extend(scripted::tool_use(1, "call_ok", &call));
            }
            scripted::anthropic_message(blocks, "max_tokens")
        }
        "openai-completions" => {
            let mut chunks = vec![json!({"choices":[{"index":0,"delta":{"content":"partial"}}]})];
            if with_call {
                chunks.push(json!({"choices":[{"index":0,"delta":{"tool_calls":[{
                    "index":0,"id":"call_ok","type":"function",
                    "function":{"name":"shell","arguments":call}}]}}]}));
            }
            chunks.push(json!({"choices":[{"index":0,"delta":{},"finish_reason":"length"}]}));
            openai(&chunks)
        }
        _ => {
            let message = json!({"type":"message","role":"assistant",
                "content":[{"type":"output_text","text":"partial"}]});
            let mut output = vec![message];
            let mut body = common::text_delta("partial");
            if with_call {
                let call = json!({"type":"function_call","name":"shell","call_id":"call_ok",
                    "arguments":call});
                body.push_str(&common::event(
                    json!({"type":"response.output_item.done","output_index":1,"item":call}),
                ));
                output.push(call);
            }
            body.push_str(&common::event(
                json!({"type":"response.incomplete","response":{
                "id":"resp-test","model":"local-chat",
                "status":"incomplete","output":output,
                "incomplete_details":{"reason":"max_output_tokens"}}}),
            ));
            body
        }
    }
}

fn text_reply(api: &str, text: &str) -> String {
    match api {
        "anthropic-messages" => scripted::anthropic_text(text),
        "openai-completions" => scripted::completions_text(text),
        _ => format!(
            "{}{}",
            common::text_delta(text),
            common::completed(
                "local-chat",
                &json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}]),
                None,
            )
        ),
    }
}

#[test]
fn an_output_limit_keeps_output_and_continues() {
    for api in [
        "anthropic-messages",
        "openai-completions",
        "openai-responses",
    ] {
        for with_call in [true, false] {
            let g = scripted::gateway(
                api,
                vec![limited_body(api, with_call), text_reply(api, "continued")],
            );
            let mut session = scripted::session(&g);
            let mut model = session.model().unwrap();
            let reply = session.turn(&mut model, "go").unwrap();
            let expected = if with_call {
                "continued"
            } else {
                "partialcontinued"
            };
            assert_eq!(reply, expected);
            let case = format!("{api} with_call={with_call}");
            assert_eq!(g.root.join("marker.txt").exists(), with_call, "{case}");
            assert!(events_of(&g.root, "turn_failed").is_empty(), "{case}");
            let finished = events_of(&g.root, "turn_finished");
            assert_eq!(finished.len(), 1, "{case}");
            assert_eq!(finished[0]["text"], expected, "{case}");
            let output = events_of(&g.root, "model_output");
            assert_eq!(output.len(), 2, "{case}");
            assert!(output[0].to_string().contains("partial"), "{case}");
            assert_eq!(
                output[0].to_string().contains("function_call"),
                with_call,
                "{case}"
            );
            let bodies = g.bodies.lock().unwrap();
            assert_eq!(bodies.len(), 2, "{case}");
            let second = bodies[1].to_string();
            assert!(second.contains("truncated"), "{case}: {second}");
        }
    }
}

#[test]
fn a_reported_zero_is_zero_and_a_missing_statistic_is_unknown() {
    use scripted::*;
    let completions = |details: Option<Value>| {
        let mut usage = json!({"prompt_tokens":100,"completion_tokens":5});
        if let Some(details) = details {
            usage["prompt_tokens_details"] = details;
        }
        openai(&[
            json!({"choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":"stop"}]}),
            json!({"choices":[],"usage":usage}),
        ])
    };
    let messages = |cache: Option<(u64, u64)>| {
        let mut usage = json!({"input_tokens":100,"output_tokens":0});
        if let Some((read, creation)) = cache {
            usage["cache_read_input_tokens"] = json!(read);
            usage["cache_creation_input_tokens"] = json!(creation);
        }
        anthropic(&[
            (
                "message_start",
                json!({"type":"message_start","message":{
                    "id":"m","type":"message","role":"assistant","usage":usage}}),
            ),
            (
                "content_block_start",
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":0}),
            ),
            (
                "message_delta",
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}),
            ),
            ("message_stop", json!({"type":"message_stop"})),
        ])
    };
    let responses = |details: Option<Value>| {
        let mut usage = json!({"input_tokens":100,"output_tokens":5});
        if let Some(details) = details {
            usage["input_tokens_details"] = details;
        }
        let output = json!([{"type":"message","role":"assistant",
            "content":[{"type":"output_text","text":"hi"}]}]);
        format!(
            "{}{}",
            common::text_delta("hi"),
            common::completed("local-chat", &output, Some(usage))
        )
    };
    // (api, body, cached read, cache write) as the provider reported them.
    let cases = [
        (
            "openai-completions",
            completions(Some(json!({"cached_tokens":0}))),
            json!(0),
            Value::Null,
        ),
        (
            "openai-completions",
            completions(None),
            Value::Null,
            Value::Null,
        ),
        (
            "anthropic-messages",
            messages(Some((0, 0))),
            json!(0),
            json!(0),
        ),
        (
            "anthropic-messages",
            messages(None),
            Value::Null,
            Value::Null,
        ),
        (
            "openai-responses",
            responses(Some(json!({"cached_tokens":0}))),
            json!(0),
            Value::Null,
        ),
        (
            "openai-responses",
            responses(None),
            Value::Null,
            Value::Null,
        ),
    ];
    for (api, body, cached, creation) in cases {
        let g = gateway(api, vec![body]);
        let mut session = session(&g);
        let mut model = session.model().unwrap();
        session.turn(&mut model, "go").unwrap();
        let usage = &events_of(&g.root, "model_usage")[0];
        assert_eq!(usage["input_tokens"], 100, "{api}");
        assert_eq!(usage["cached_input_tokens"], cached, "{api} {usage}");
        assert_eq!(usage["cache_creation_tokens"], creation, "{api} {usage}");
    }
}

#[test]
fn custom_provider_session_id_header_is_expanded_per_session() {
    let dir = tempfile::TempDir::new().unwrap();
    let root = dir.path();
    let server = MockServer::start();
    fs::write(root.join("config.toml"), "[model]\nname = \"local/m\"\n").unwrap();
    fs::write(
        root.join("models.json"),
        json!({"providers": {"local": {
            "baseUrl": format!("{}/v1", server.base_url()),
            "api": "openai-completions",
            "apiKey": "key",
            "headers": {"x-session-id": "{session_id}", "x-turn-id": "{turn_id}"},
            "models": [{"id": "m", "contextWindow": 128000, "maxTokens": 4096}]
        }}})
        .to_string(),
    )
    .unwrap();
    let config = praxis::config::Config::load(praxis::config::Options {
        workspace: Some(root.to_path_buf()),
        config: Some(root.join("config.toml")),
        state_dir: Some(root.to_path_buf()),
        ..Default::default()
    })
    .unwrap();
    let mut session = praxis::Session::create(&config).unwrap();
    let expected_session = session.id().to_owned();
    let body = openai(&[
        json!({"choices":[{"index":0,"delta":{"content":"ok"}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
    ]);
    let mock = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/chat/completions")
            .header("x-session-id", expected_session)
            .header("x-turn-id", "t1");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(body);
    });
    let mut model = session.model().unwrap();
    session.turn(&mut model, "hi").unwrap();
    mock.assert();
}

#[test]
fn command_code_provider_sends_stable_session_id_header_and_isolates_sessions() {
    let dir = tempfile::TempDir::new().unwrap();
    let root = dir.path();
    let server = MockServer::start();
    fs::write(
        root.join("config.toml"),
        "[model]\nname = \"command-code/deepseek/deepseek-v4-flash\"\n",
    )
    .unwrap();
    // Override only baseUrl + apiKey: built-in CommandCode-Session-Id: {session_id} must apply.
    fs::write(
        root.join("models.json"),
        json!({"providers": {"command-code": {
            "baseUrl": format!("{}/provider/v1", server.base_url()),
            "apiKey": "cmd-test-secret-value"
        }}})
        .to_string(),
    )
    .unwrap();
    let config = praxis::config::Config::load(praxis::config::Options {
        workspace: Some(root.to_path_buf()),
        config: Some(root.join("config.toml")),
        state_dir: Some(root.to_path_buf()),
        ..Default::default()
    })
    .unwrap();

    let mut session_a = praxis::Session::create(&config).unwrap();
    let mut session_b = praxis::Session::create(&config).unwrap();
    let sid_a = session_a.id().to_owned();
    let sid_b = session_b.id().to_owned();
    assert_ne!(sid_a, sid_b);

    let reply = openai(&[
        json!({"choices":[{"index":0,"delta":{"content":"ok"}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
    ]);
    let mock_a = server.mock(|when, then| {
        when.method(POST)
            .path("/provider/v1/chat/completions")
            .header("authorization", "Bearer cmd-test-secret-value")
            .header("CommandCode-Session-Id", sid_a.clone());
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(reply.clone());
    });
    let mock_b = server.mock(|when, then| {
        when.method(POST)
            .path("/provider/v1/chat/completions")
            .header("authorization", "Bearer cmd-test-secret-value")
            .header("CommandCode-Session-Id", sid_b.clone());
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(reply);
    });

    // Two turns on session A must reuse the exact same CommandCode-Session-Id.
    let mut model_a = session_a.model().unwrap();
    session_a.turn(&mut model_a, "turn 1").unwrap();
    session_a.turn(&mut model_a, "turn 2").unwrap();
    mock_a.assert_calls(2);

    // A separate session B must send its own distinct CommandCode-Session-Id.
    let mut model_b = session_b.model().unwrap();
    session_b.turn(&mut model_b, "turn b").unwrap();
    mock_b.assert_calls(1);

    // API key must never leak into history.db.
    let db_bytes = fs::read(root.join("history.db")).unwrap();
    assert!(
        !db_bytes
            .windows(b"cmd-test-secret-value".len())
            .any(|w| w == b"cmd-test-secret-value"),
        "API key leaked into history.db"
    );
}

#[test]
fn empty_model_stream_feeds_back_and_records_usage() {
    let empty_stream = openai(&[
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":0}}),
    ]);
    let g = scripted::gateway(
        "openai-completions",
        vec![empty_stream, text_reply("openai-completions", "ok")],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    assert_eq!(session.turn(&mut model, "hi").unwrap(), "ok");
    let bodies = g.bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2);
    assert!(
        bodies[1]
            .to_string()
            .contains("contained neither text nor tool calls")
    );
    assert_eq!(events_of(&g.root, "model_usage").len(), 2);
}

#[test]
fn a_rate_limited_request_is_sent_again_after_the_wait_the_server_asked_for() {
    let limited = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let g = scripted::gateway(
        "openai-completions",
        vec![limited.to_owned(), text_reply("openai-completions", "ok")],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    let started = std::time::Instant::now();
    assert_eq!(session.turn(&mut model, "hi").unwrap(), "ok");
    assert!(started.elapsed() >= std::time::Duration::from_secs(1));
    assert_eq!(g.bodies.lock().unwrap().len(), 2);
    let retries = events_of(&g.root, "model_retry");
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0]["attempt"], 1);
    assert_eq!(retries[0]["delay_ms"], 1000);
}

#[test]
fn a_rejected_request_is_not_sent_again() {
    let rejected = "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let g = scripted::gateway(
        "openai-completions",
        vec![rejected.to_owned(), text_reply("openai-completions", "ok")],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    assert!(session.turn(&mut model, "hi").is_err());
    assert_eq!(g.bodies.lock().unwrap().len(), 1);
    assert!(events_of(&g.root, "model_retry").is_empty());
}

#[test]
fn a_stream_that_breaks_mid_reply_is_retried_and_succeeds() {
    let chunk = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"par\"}}]}\n\n";
    let cut = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{chunk}",
        chunk.len() + 100
    );
    let g = scripted::gateway(
        "openai-completions",
        vec![cut, text_reply("openai-completions", "ok")],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    assert_eq!(session.turn(&mut model, "hi").unwrap(), "ok");
    assert_eq!(g.bodies.lock().unwrap().len(), 2);
    assert_eq!(events_of(&g.root, "model_retry").len(), 1);
}

#[test]
fn premature_stream_eof_is_retried_and_succeeds() {
    let empty_ok = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let g = scripted::gateway(
        "openai-completions",
        vec![empty_ok.to_owned(), text_reply("openai-completions", "ok")],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    assert_eq!(session.turn(&mut model, "hi").unwrap(), "ok");
    assert_eq!(g.bodies.lock().unwrap().len(), 2);
    let retries = events_of(&g.root, "model_retry");
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0]["error"], "stream ended before completion");
}

#[test]
fn cloudflare_522_and_408_are_retried_while_quota_429_is_not() {
    let err_522 =
        "HTTP/1.1 522 Origin Connection Time-out\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let err_408 = "HTTP/1.1 408 Request Timeout\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let g = scripted::gateway(
        "openai-completions",
        vec![
            err_522.to_owned(),
            err_408.to_owned(),
            text_reply("openai-completions", "ok"),
        ],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    assert_eq!(session.turn(&mut model, "hi").unwrap(), "ok");
    assert_eq!(g.bodies.lock().unwrap().len(), 3);
    assert_eq!(events_of(&g.root, "model_retry").len(), 2);

    let quota_body = r#"{"error":{"message":"insufficient_quota","type":"insufficient_quota"}}"#;
    let quota_429 = format!(
        "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{quota_body}",
        quota_body.len()
    );
    let g2 = scripted::gateway(
        "openai-completions",
        vec![quota_429, text_reply("openai-completions", "ok")],
    );
    let mut s2 = scripted::session(&g2);
    let mut m2 = s2.model().unwrap();
    assert!(s2.turn(&mut m2, "hi").is_err());
    assert_eq!(g2.bodies.lock().unwrap().len(), 1);
    assert!(events_of(&g2.root, "model_retry").is_empty());
}

#[test]
fn multi_account_failover_switches_and_skips_cooled_account() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen_auth = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_clone = Arc::clone(&seen_auth);
    let replies = vec![
        ("429", "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 300\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()),
        ("200", text_reply("openai-completions", "from-backup-1")),
        ("200", text_reply("openai-completions", "from-backup-2")),
    ];
    let server = thread::spawn(move || {
        for (kind, body) in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            let mut auth = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(n) = lower.strip_prefix("content-length: ") {
                    length = n.trim().parse().unwrap();
                } else if let Some(val) = lower.strip_prefix("authorization: ") {
                    auth = val.trim().to_owned();
                }
            }
            let mut buf = vec![0; length];
            reader.read_exact(&mut buf).unwrap();
            seen_clone.lock().unwrap().push(auth);
            if kind == "429" {
                stream.write_all(body.as_bytes()).unwrap();
            } else {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        }
    });

    let dir = tempfile::Builder::new()
        .prefix("praxis-acct-")
        .tempdir()
        .unwrap();
    let root = dir.path();
    fs::write(root.join("config.toml"), "[model]\nname='local-chat'\n").unwrap();
    fs::write(
        root.join("auth.json"),
        json!({
            "local": {"type": "api_key", "key": "sk-primary"},
            "local@backup": {"type": "api_key", "key": "sk-backup"}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        root.join("models.json"),
        json!({"providers": {"local": {
            "baseUrl": url, "api": "openai-completions",
            "models": [{"id": "local-chat", "contextWindow": 128000, "maxTokens": 16384}]
        }}})
        .to_string(),
    )
    .unwrap();

    let cfg = praxis::config::Config::load(praxis::config::Options {
        workspace: Some(root.to_path_buf()),
        config: Some(root.join("config.toml")),
        state_dir: Some(root.to_path_buf()),
        ..Default::default()
    })
    .unwrap();
    let mut session = praxis::Session::create(&cfg).unwrap();
    let mut model = session.model().unwrap();
    assert_eq!(session.turn(&mut model, "first").unwrap(), "from-backup-1");
    assert_eq!(session.turn(&mut model, "second").unwrap(), "from-backup-2");
    server.join().unwrap();

    assert_eq!(
        *seen_auth.lock().unwrap(),
        vec!["bearer sk-primary", "bearer sk-backup", "bearer sk-backup",]
    );
    let retries = events_of(root, "model_retry");
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0]["failover"], "切换账号 local@backup");
}

#[test]
fn fallback_model_failover_switches_when_primary_hits_cooldown() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let primary = TcpListener::bind("127.0.0.1:0").unwrap();
    let primary_url = format!("http://{}/v1", primary.local_addr().unwrap());
    let backup = TcpListener::bind("127.0.0.1:0").unwrap();
    let backup_url = format!("http://{}/v1", backup.local_addr().unwrap());

    let p_thread = thread::spawn(move || {
        let (mut stream, _) = primary.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                length = n.trim().parse().unwrap();
            }
        }
        let mut buf = vec![0; length];
        reader.read_exact(&mut buf).unwrap();
        stream
            .write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 300\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    let b_body = text_reply("openai-completions", "from-fallback");
    let b_thread = thread::spawn(move || {
        let (mut stream, _) = backup.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                length = n.trim().parse().unwrap();
            }
        }
        let mut buf = vec![0; length];
        reader.read_exact(&mut buf).unwrap();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b_body}",
            b_body.len()
        )
        .unwrap();
    });

    let dir = tempfile::Builder::new()
        .prefix("praxis-fb-")
        .tempdir()
        .unwrap();
    let root = dir.path();
    fs::write(
        root.join("config.toml"),
        "[model]\nname = 'primary/m'\nfallback = ['backup/m']\n",
    )
    .unwrap();
    fs::write(
        root.join("models.json"),
        json!({"providers": {
            "primary": {
                "baseUrl": primary_url, "api": "openai-completions", "apiKey": "k1",
                "models": [{"id": "m", "contextWindow": 128000, "maxTokens": 16384}]
            },
            "backup": {
                "baseUrl": backup_url, "api": "openai-completions", "apiKey": "k2",
                "models": [{"id": "m", "contextWindow": 128000, "maxTokens": 16384}]
            }
        }})
        .to_string(),
    )
    .unwrap();

    let cfg = praxis::config::Config::load(praxis::config::Options {
        workspace: Some(root.to_path_buf()),
        config: Some(root.join("config.toml")),
        state_dir: Some(root.to_path_buf()),
        ..Default::default()
    })
    .unwrap();
    let mut session = praxis::Session::create(&cfg).unwrap();
    let mut model = session.model().unwrap();
    assert_eq!(session.turn(&mut model, "hi").unwrap(), "from-fallback");
    p_thread.join().unwrap();
    b_thread.join().unwrap();
    let retries = events_of(root, "model_retry");
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0]["failover"], "切换备用模型 backup/m");
    let usages = events_of(root, "model_usage");
    assert_eq!(usages.len(), 1);
    assert_eq!(usages[0]["model"], "backup/m");
}

#[test]
fn long_rate_limit_parks_immediately_without_sleeping_retry_budget() {
    let long_429 = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 300\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let g = scripted::gateway("openai-completions", vec![long_429.to_owned()]);
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    let started = std::time::Instant::now();
    let err = session.turn(&mut model, "hi").unwrap_err();
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert!(err.to_string().contains("resumes in"), "{err}");
    assert!(events_of(&g.root, "model_retry").is_empty());
}

#[test]
fn context_overflow_auto_compacts_and_retries() {
    let overflow_body = r#"{"error":{"code":"context_length_exceeded","message":"maximum context length exceeded"}}"#;
    let overflow_400 = format!(
        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{overflow_body}",
        overflow_body.len()
    );
    let g = scripted::gateway(
        "openai-completions",
        vec![
            scripted::completions_calls(
                &[(
                    "call_big",
                    &json!({"command": "printf big-tool-output"}).to_string(),
                )],
                "tool_calls",
            ),
            text_reply("openai-completions", "turn1-done"),
            overflow_400,
            text_reply("openai-completions", "handoff summary"),
            text_reply("openai-completions", "recovered-after-overflow"),
        ],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    assert_eq!(session.turn(&mut model, "turn1").unwrap(), "turn1-done");
    assert_eq!(
        session.turn(&mut model, "turn2").unwrap(),
        "recovered-after-overflow"
    );
    let compacts = events_of(&g.root, "context_compact");
    assert_eq!(compacts.len(), 1);
    assert_eq!(compacts[0]["reason"], "context_overflow");
    assert_eq!(compacts.len(), 1);
    assert_eq!(compacts[0]["auto"], true);
    let bodies = g.bodies.lock().unwrap();
    assert_eq!(bodies.len(), 5);
    assert!(bodies[4].to_string().contains("handoff summary"));
}

#[test]
fn emergency_compaction_keeps_the_latest_task_when_summary_overflows() {
    let body = r#"{"error":{"code":"context_length_exceeded","message":"maximum context length exceeded"}}"#;
    let overflow = format!(
        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let g = scripted::gateway(
        "openai-completions",
        vec![
            text_reply("openai-completions", &"earlier ".repeat(500)),
            overflow.clone(),
            overflow,
            text_reply("openai-completions", "resumed"),
        ],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    session.turn(&mut model, "first").unwrap();
    assert_eq!(session.turn(&mut model, "current task").unwrap(), "resumed");
    let events = events_of(&g.root, "context_compact");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["emergency"], true);
    let bodies = g.bodies.lock().unwrap();
    let last = bodies.last().unwrap().to_string();
    assert!(last.contains("Emergency compaction") && last.contains("current task"));
    assert!(!last.contains("earlier earlier"));
}

#[test]
fn repeated_empty_replies_stop_after_three_attempts() {
    let empty_stream = openai(&[
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":0}}),
    ]);
    let g = scripted::gateway(
        "openai-completions",
        vec![empty_stream.clone(), empty_stream.clone(), empty_stream],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    let err = session.turn(&mut model, "hi").unwrap_err();
    assert!(
        err.to_string().contains("empty responses repeatedly"),
        "{err}"
    );
    assert_eq!(g.bodies.lock().unwrap().len(), 3);
}

#[test]
fn repeated_empty_output_limit_replies_stop_after_three_attempts() {
    let empty_cut = openai(&[
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"length"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":0}}),
    ]);
    let g = scripted::gateway(
        "openai-completions",
        vec![empty_cut.clone(), empty_cut.clone(), empty_cut],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    let err = session.turn(&mut model, "hi").unwrap_err();
    assert!(
        err.to_string().contains("empty responses repeatedly"),
        "{err}"
    );
    assert_eq!(g.bodies.lock().unwrap().len(), 3);
}

#[test]
fn earliest_park_survives_auth_error_on_later_candidate() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        for status in [
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 300\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut buf = vec![0; length];
            reader.read_exact(&mut buf).unwrap();
            stream.write_all(status.as_bytes()).unwrap();
        }
    });

    let dir = tempfile::Builder::new()
        .prefix("praxis-park-auth-")
        .tempdir()
        .unwrap();
    let root = dir.path();
    fs::write(root.join("config.toml"), "[model]\nname = 'local/m'\n").unwrap();
    fs::write(
        root.join("models.json"),
        json!({"providers": {"local": {
            "baseUrl": url,
            "api": "openai-completions",
            "models": [{"id": "m", "contextWindow": 128000, "maxTokens": 16384}]
        }}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        root.join("auth.json"),
        json!({
            "local": {"type": "api_key", "key": "sk-primary"},
            "local@backup": {"type": "api_key", "key": "sk-backup"}
        })
        .to_string(),
    )
    .unwrap();

    let cfg = praxis::config::Config::load(praxis::config::Options {
        workspace: Some(root.to_path_buf()),
        config: Some(root.join("config.toml")),
        state_dir: Some(root.to_path_buf()),
        ..Default::default()
    })
    .unwrap();
    let mut session = praxis::Session::create(&cfg).unwrap();
    let mut model = session.model().unwrap();
    let err = session.turn(&mut model, "hi").unwrap_err();
    server.join().unwrap();
    assert!(err.to_string().contains("resumes in"), "{err}");
}

#[test]
fn over_24h_rate_limit_cooldown_does_not_auto_park_on_retry() {
    let two_days_429 = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 172800\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let g = scripted::gateway(
        "openai-completions",
        vec![two_days_429.to_owned(), two_days_429.to_owned()],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    let err1 = session.turn(&mut model, "hi").unwrap_err();
    assert!(err1.to_string().contains("> 24h max auto-park"), "{err1}");
    let err2 = session.turn(&mut model, "retry").unwrap_err();
    assert!(err2.to_string().contains("> 24h max auto-park"), "{err2}");
    assert_eq!(g.bodies.lock().unwrap().len(), 2);
}

#[test]
fn pre_cooled_candidate_a_still_parks_when_healthy_candidate_b_hits_401() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let ok_body = text_reply("openai-completions", "ok-from-b");
    let server = thread::spawn(move || {
        let ok_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ok_body}",
            ok_body.len()
        );
        let responses = [
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 300\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
            ok_resp,
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
        ];
        for resp in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut buf = vec![0; length];
            reader.read_exact(&mut buf).unwrap();
            stream.write_all(resp.as_bytes()).unwrap();
        }
    });

    let dir = tempfile::Builder::new()
        .prefix("praxis-precooled-")
        .tempdir()
        .unwrap();
    let root = dir.path();
    fs::write(root.join("config.toml"), "[model]\nname = 'local/m'\n").unwrap();
    fs::write(
        root.join("models.json"),
        json!({"providers": {"local": {
            "baseUrl": url,
            "api": "openai-completions",
            "models": [{"id": "m", "contextWindow": 128000, "maxTokens": 16384}]
        }}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        root.join("auth.json"),
        json!({
            "local": {"type": "api_key", "key": "sk-primary"},
            "local@backup": {"type": "api_key", "key": "sk-backup"}
        })
        .to_string(),
    )
    .unwrap();

    let cfg = praxis::config::Config::load(praxis::config::Options {
        workspace: Some(root.to_path_buf()),
        config: Some(root.join("config.toml")),
        state_dir: Some(root.to_path_buf()),
        ..Default::default()
    })
    .unwrap();
    let mut session = praxis::Session::create(&cfg).unwrap();
    let mut model = session.model().unwrap();
    assert_eq!(session.turn(&mut model, "t1").unwrap(), "ok-from-b");
    let err = session.turn(&mut model, "t2").unwrap_err();
    server.join().unwrap();
    assert!(err.to_string().contains("resumes in"), "{err}");
}

#[test]
fn waited_short_cooldown_does_not_turn_subsequent_401_into_quota_parked() {
    let body_429 = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 2\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let body_401 = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let g = scripted::gateway(
        "openai-completions",
        vec![body_429.to_owned(), body_401.to_owned()],
    );
    let mut session = scripted::session(&g);
    let mut model = session.model().unwrap();
    let err = session.turn(&mut model, "hi").unwrap_err();
    assert!(!err.to_string().contains("resumes in"), "{err}");
}

#[test]
fn short_rate_limit_failover_still_parks_when_next_account_hits_401() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        for status in [
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut buf = vec![0; length];
            reader.read_exact(&mut buf).unwrap();
            stream.write_all(status.as_bytes()).unwrap();
        }
    });

    let dir = tempfile::Builder::new()
        .prefix("praxis-short-rl-park-")
        .tempdir()
        .unwrap();
    let root = dir.path();
    fs::write(root.join("config.toml"), "[model]\nname = 'local/m'\n").unwrap();
    fs::write(
        root.join("models.json"),
        json!({"providers": {"local": {
            "baseUrl": url,
            "api": "openai-completions",
            "models": [{"id": "m", "contextWindow": 128000, "maxTokens": 16384}]
        }}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        root.join("auth.json"),
        json!({
            "local": {"type": "api_key", "key": "sk-primary"},
            "local@backup": {"type": "api_key", "key": "sk-backup"}
        })
        .to_string(),
    )
    .unwrap();

    let cfg = praxis::config::Config::load(praxis::config::Options {
        workspace: Some(root.to_path_buf()),
        config: Some(root.join("config.toml")),
        state_dir: Some(root.to_path_buf()),
        ..Default::default()
    })
    .unwrap();
    let mut session = praxis::Session::create(&cfg).unwrap();
    let mut model = session.model().unwrap();
    let err = session.turn(&mut model, "hi").unwrap_err();
    server.join().unwrap();
    assert!(err.to_string().contains("resumes in"), "{err}");
}

#[test]
fn dynamic_max_tokens_and_summary_cap_over_openai_completions() {
    let r1 = openai(&[
        json!({"choices":[{"index":0,"delta":{"content":"first"},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":300_000,"completion_tokens":5}}),
    ]);
    let r2 = openai(&[
        json!({"choices":[{"index":0,"delta":{"content":"second"},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":300_010,"completion_tokens":6}}),
    ]);
    let r3 = text_reply("openai-completions", "SUMMARY");
    let g = scripted::gateway("openai-completions", vec![r1, r2, r3]);
    let mut models: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(g.root.join("models.json")).unwrap()).unwrap();
    models["providers"]["local"]["models"][0]["contextWindow"] = 400_000.into();
    models["providers"]["local"]["models"][0]["maxTokens"] = 128_000.into();
    fs::write(g.root.join("models.json"), models.to_string()).unwrap();
    fs::write(
        g.root.join("config.toml"),
        "[model]\nname = 'local-chat'\ncontext_window = 400000\nreserve_output_tokens = 128000\n[context]\nauto_compact = 0.0\n",
    )
    .unwrap();
    let cfg = praxis::config::Config::load(praxis::config::Options {
        workspace: Some(g.root.clone()),
        config: Some(g.root.join("config.toml")),
        state_dir: Some(g.root.clone()),
        ..Default::default()
    })
    .unwrap();
    let mut session = praxis::Session::create(&cfg).unwrap();
    let mut model = session.model().unwrap();
    assert_eq!(session.turn(&mut model, "first").unwrap(), "first");
    assert_eq!(session.turn(&mut model, "second").unwrap(), "second");
    session.compact(&mut model).unwrap();

    let bodies = g.bodies.lock().unwrap();
    assert_eq!(bodies.len(), 3);
    assert_eq!(bodies[0]["max_tokens"], 128_000);
    let shrunk = bodies[1]["max_tokens"].as_u64().expect("shrunk max_tokens");
    assert!(
        (4_096..100_000).contains(&shrunk),
        "expected ~100K shrunk budget with margin, got {shrunk}"
    );
    assert_eq!(bodies[2]["max_tokens"], 32_768);
    let body1 = bodies[1].to_string();
    assert!(body1.contains("context_status window=400K"), "{body1}");
    assert!(body1.contains("measured_input=300K"), "{body1}");
    assert!(!bodies[2].to_string().contains("context_status"));
}
