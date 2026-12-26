mod common;

use praxis::{
    Session,
    config::{Config, Options},
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::Command,
    thread,
    time::{Duration, Instant},
};

fn request(listener: &TcpListener) -> (TcpStream, Value) {
    let start = Instant::now();
    let mut stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && start.elapsed() < Duration::from_secs(5) =>
            {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => panic!("missing request: {e}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).unwrap(), 0)
    }
    let headers = headers.to_ascii_lowercase();
    assert!(headers.starts_with("post /v1/responses http/1.1"));
    assert!(headers.contains("authorization: bearer local-secret\r\n"));
    assert!(
        headers.contains("x-provider: header-secret\r\n"),
        "{headers}"
    );
    let n = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut body = vec![0; n];
    reader.read_exact(&mut body).unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["model"], "real-local");
    assert_eq!(body["reasoning"]["effort"], "high");
    assert_eq!(body["stream"], true);
    assert_eq!(body["store"], false);
    assert_eq!(body["tools"][0]["name"], "shell");
    (stream, body)
}

fn chunked(mut stream: TcpStream, data: &str) {
    write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").unwrap();
    let bytes = data.as_bytes();
    let at = data.find('雪').map(|i| i + 1).unwrap_or(bytes.len() / 2);
    for chunk in [&bytes[..at], &bytes[at..]] {
        write!(stream, "{:x}\r\n", chunk.len()).unwrap();
        stream.write_all(chunk).unwrap();
        stream.write_all(b"\r\n").unwrap();
    }
    stream.write_all(b"0\r\n\r\n").unwrap();
}

fn bad_request(mut stream: TcpStream, message: &str) {
    let body = json!({"error": {"message": message}}).to_string();
    write!(
        stream,
        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn usage() -> Value {
    json!({
        "input_tokens": 1000,
        "input_tokens_details": {"cached_tokens": 800},
        "output_tokens": 100
    })
}

fn completed(output: Value) -> String {
    format!(
        ": ping\r\n\r\n{}",
        common::completed("real-local", &output, Some(usage()))
    )
}

fn output_text_message(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}]
    })
}

fn text_stream(text: &str, output: Value) -> String {
    let mut stream = String::new();
    stream.push_str(&common::event(
        json!({"type": "response.created", "response": {}}),
    ));
    stream.push_str(&common::event(json!({
        "type": "response.output_item.added",
        "output_index": 0,
        "item": {"type": "message", "role": "assistant", "content": []}
    })));
    stream.push_str(&common::event(json!({
        "type": "response.content_part.added",
        "output_index": 0,
        "content_index": 0,
        "part": {"type": "output_text", "text": ""}
    })));
    stream.push_str(&common::text_delta(text));
    stream.push_str(&common::event(json!({
        "type": "response.output_item.done",
        "output_index": 0,
        "item": output_text_message(text)
    })));
    stream.push_str(&completed(output));
    stream
}

fn tool_stream(call: &Value) -> String {
    let arguments = call["arguments"].as_str().unwrap();
    format!(
        "{}{}{}{}{}",
        common::event(json!({"type": "response.created", "response": {}})),
        common::event(json!({
            "type": "response.output_item.added",
            "output_index": 0,
            "item": {
                "type": "function_call",
                "name": call["name"],
                "call_id": call["call_id"],
                "arguments": ""
            }
        })),
        common::event(json!({
            "type": "response.function_call_arguments.delta",
            "output_index": 0,
            "delta": arguments
        })),
        common::event(json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": call
        })),
        completed(json!([call]))
    )
}

#[test]
fn tool_continuation_and_interrupted_stream() {
    let dir = common::Scratch::new("praxis-sse-");
    let root = dir.path().to_path_buf();
    let config = root.join("config.toml");
    fs::write(&config, "[model]\nname='real-local'\neffort='high'\n").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    fs::write(
        root.join("models.json"),
        format!(
            r#"{{
              "providers": {{
                "local": {{
                  "baseUrl": "{url}",
                  "api": "openai-responses",
                  "apiKey": "$TEST_GATEWAY_KEY",
                  "headers": {{"x-provider": "$PRAXIS_TEST_HEADER"}},
                  "models": [{{
                    "id": "real-local",
                    "name": "Local",
                    "contextWindow": 128000,
                    "maxTokens": 16384,
                    "cost": {{"input": 3, "cacheRead": 0.3, "output": 15}}
                  }}]
                }}
              }}
            }}"#
        ),
    )
    .unwrap();
    let loaded = Config::load(Options {
        workspace: Some(root.clone()),
        config: Some(config.clone()),
        state_dir: Some(root.clone()),
        ..Default::default()
    })
    .unwrap();
    let created = Session::create(&loaded).unwrap();
    let session = created.id().to_owned();
    drop(created);
    let server = thread::spawn(move || {
        let (stream, body) = request(&listener);
        assert!(
            body["input"][0]["content"]
                .as_str()
                .unwrap()
                .starts_with("test\n\n[Praxis meter")
        );
        let call = json!({
            "type": "function_call",
            "name": "shell",
            "call_id": "x",
            "arguments": json!({"command": "printf '%s|雪' \"${TEST_GATEWAY_KEY:-}\""}).to_string()
        });
        chunked(stream, &tool_stream(&call));
        let (stream, body) = request(&listener);
        assert_eq!(body["input"][1], call);
        let result = &body["input"][2];
        assert_eq!(result["type"], "function_call_output");
        assert_eq!(result["call_id"], "x");
        let output = result["output"].as_str().unwrap();
        let (payload, meter) = output
            .split_once("\n\n[Praxis meter")
            .expect("tool output should end with meter");
        assert!(!meter.is_empty(), "{output}");
        let parsed: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(parsed["exitCode"], 0, "{parsed}");
        assert_eq!(parsed["output"], "|雪", "{parsed}");
        assert!(
            parsed["outputId"].as_str().is_some_and(|id| !id.is_empty()),
            "{parsed}"
        );
        assert_eq!(parsed["truncated"], false, "{parsed}");
        chunked(
            stream,
            &text_stream("雪", json!([output_text_message("雪")])),
        );
        let (stream, _) = request(&listener);
        let partial = common::event(
            json!({"type": "response.output_item.done", "output_index": 0, "item": call}),
        );
        chunked(
            stream,
            &format!("{partial}data: {{\"type\":\"response.completed\""),
        );
        let (stream, retry_body) = request(&listener);
        assert_eq!(
            retry_body["input"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["type"] == "function_call_output")
                .count(),
            1,
            "partial stream must not execute its tool call before retry"
        );
        bad_request(stream, "stream cut");
        let (stream, _) = request(&listener);
        let invalid =
            json!({"type":"function_call","name":"shell","call_id":"bad","arguments":"{"});
        chunked(stream, &completed(json!([call, invalid])));
        let (stream, body) = request(&listener);
        let input_text = body["input"].to_string();
        assert!(
            input_text.contains("EOF while parsing an object"),
            "missing parse error feedback in retry input: {input_text}"
        );
        let mut recovered = output_text_message("recovered");
        recovered["content"][0]["audio_url"] = "data:audio/L16;rate=24000;base64,AQI=".into();
        chunked(
            stream,
            &text_stream(
                "recovered",
                json!([recovered, {
                    "type":"image_generation_call", "output_format":"png", "result":"iVBORw0KGgo="
                }]),
            ),
        );
        let (stream, _) = request(&listener);
        let data = json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "output": [{
                    "type": "function_call",
                    "name": "shell",
                    "call_id": "unterminated",
                    "arguments": json!({
                        "command": "echo run > unterminated.marker"
                    }).to_string()
                }]
            }
        });
        chunked(
            stream,
            &format!("event: response.completed\r\ndata: {data}"),
        );
        let (stream, retry_body) = request(&listener);
        assert!(
            !retry_body["input"].to_string().contains("unterminated"),
            "unterminated SSE frame must not execute its tool call before retry"
        );
        bad_request(stream, "unterminated stream");
        let mut call = call;
        call["call_id"] = "interrupted-call".into();
        let (stream, _) = request(&listener);
        chunked(
            stream,
            &common::event(json!({
                "type": "response.incomplete",
                "response": {"id":"cut", "model":"real-local", "status":"incomplete",
                    "incomplete_details":{"reason":"interrupted"}, "output":[call]}
            })),
        );
        let (stream, _) = request(&listener);
        chunked(
            stream,
            &completed(json!([output_text_message("partial"), {
                "type":"message", "role":"assistant",
                "content":[{"type":"refusal", "refusal":"declined"}]
            }])),
        );
    });
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_praxis"))
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap())
            .env("TEST_GATEWAY_KEY", "local-secret")
            .env("PRAXIS_TEST_HEADER", "header-secret")
            .arg("--workspace")
            .arg(&root)
            .arg("--config")
            .arg(&config)
            .arg("--state-dir")
            .arg(&root)
            .args(["exec", "--foreground", "--session", &session, "test"])
            .output()
            .unwrap()
    };
    let ok = run();
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert_eq!(String::from_utf8(ok.stdout).unwrap().trim(), "雪");
    let failed = run();
    assert!(!failed.status.success());
    let failed_stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(!failed_stderr.contains("local-secret"));
    assert!(!failed_stderr.contains("header-secret"));
    let malformed = run();
    assert!(
        malformed.status.success(),
        "{}",
        String::from_utf8_lossy(&malformed.stderr)
    );
    let recovered = String::from_utf8(malformed.stdout).unwrap();
    assert!(recovered.trim().starts_with("recovered"), "{recovered}");
    assert!(!recovered.contains("base64,"));
    let unterminated = run();
    assert!(!unterminated.status.success());
    assert!(!root.join("unterminated.marker").exists());
    for reason in ["interrupted", "refusal"] {
        let result = run();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && stderr.contains(reason),
            "{stderr}"
        );
    }
    server.join().unwrap();
    let db = Connection::open(root.join("history.db")).unwrap();
    let count = |kind: &str| {
        db.query_row("SELECT COUNT(*) FROM events WHERE kind=?1", [kind], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(count("artifact_added"), 2);
    for (mime, expected) in [
        ("audio/L16;rate=24000", &[1u8, 2][..]),
        ("image/png", &b"\x89PNG\r\n\x1a\n"[..]),
    ] {
        let (id, path, payload): (String, String, String) = db
            .query_row(
                "SELECT a.id, a.path, e.payload FROM artifacts a JOIN events e
                 ON e.session_id=a.session_id AND e.turn_id=a.turn_id
                 WHERE a.session_id=?1 AND a.mime=?2 AND e.kind='model_output'
                 AND instr(e.payload, a.id)>0",
                [session.as_str(), mime],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(fs::read(root.join(path)).unwrap(), expected);
        assert!(payload.contains(&format!("\"artifact_id\":\"{id}\"")));
        assert!(!payload.contains("base64,"));
    }
    assert_eq!(count("user_message"), 6);
    let secrets: i64 = db
        .query_row(
            "SELECT count(*) FROM sessions WHERE config LIKE '%local-secret%' \
             OR config LIKE '%header-secret%' OR config LIKE '%apiKey%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(secrets, 0);
    assert_eq!(count("execution_started"), 2);
    assert_eq!(count("turn_finished"), 2);
    assert_eq!(count("model_retry"), 2);
    assert_eq!(count("model_usage"), 4);
    let duration: Option<i64> = db
        .query_row(
            "SELECT json_extract(payload, '$.duration_ms') FROM events \
             WHERE kind='execution_finished'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(duration.is_some());

    let usage = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .env_clear()
        .env("HOME", &root)
        .arg("--workspace")
        .arg(&root)
        .arg("--config")
        .arg(&config)
        .arg("--state-dir")
        .arg(&root)
        .args(["session", &session, "usage"])
        .output()
        .unwrap();
    assert!(
        usage.status.success(),
        "{}",
        String::from_utf8_lossy(&usage.stderr)
    );
    let usage = String::from_utf8(usage.stdout).unwrap();
    for expected in [
        "usage · 4 requests",
        "input 4K",
        "cached 3.2K (80%)",
        "uncached 800",
        "cost $0.009360",
        "first token ",
        "tools 2 calls",
        "request t",
        "purpose turn",
        "model real-local",
    ] {
        assert!(usage.contains(expected), "{usage}");
    }
}
