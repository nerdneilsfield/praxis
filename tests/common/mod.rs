#![allow(dead_code)]

use serde_json::{Value, json};

pub fn event(data: Value) -> String {
    let kind = data["type"].as_str().expect("SSE data has no type");
    format!("event: {kind}\r\ndata: {data}\r\n\r\n")
}

pub fn text_delta(delta: &str) -> String {
    event(json!({
        "type": "response.output_text.delta",
        "output_index": 0,
        "content_index": 0,
        "delta": delta
    }))
}

pub fn completed(model: &str, output: &Value, usage: Option<Value>) -> String {
    let mut response = json!({
        "id": "resp-test",
        "model": model,
        "status": "completed",
        "output": output
    });
    if let Some(usage) = usage {
        response["usage"] = usage;
    }
    event(json!({"type": "response.completed", "response": response}))
}

pub fn text(output: &Value) -> String {
    output
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "message")
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .collect()
}

pub fn output_text_message(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}]
    })
}
