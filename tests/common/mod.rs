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

/// Stop every daemon whose socket lies under `root`. A command that starts the
/// daemon on its own leaves it running after the test, so the test stops it
/// before its temporary directory goes. SIGTERM ends it even while a turn is
/// still running, which `daemon stop` refuses.
pub fn stop_daemons(root: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_name() == "daemon.sock" {
            let status = std::process::Command::new(env!("CARGO_BIN_EXE_praxis"))
                .env_clear()
                .env("HOME", root)
                .arg("--state-dir")
                .arg(root)
                .args(["daemon", "status", "--json"])
                .output()
                .unwrap();
            // `null` when no daemon answers on the socket.
            let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
            let Some(pid) = status["pid"].as_u64() else {
                continue;
            };
            std::process::Command::new("kill")
                .arg(pid.to_string())
                .status()
                .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while path.exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            stop_daemons(&path);
        }
    }
}

/// A temporary directory that stops the daemons under it before it is removed.
pub struct Scratch(tempfile::TempDir);

impl Scratch {
    pub fn new(prefix: &str) -> Self {
        // Use canonical `/tmp` so Unix socket paths stay under macOS `SUN_LEN`
        // and match canonicalized daemon state paths (`/private/tmp`).
        Self(
            tempfile::Builder::new()
                .prefix(prefix)
                .tempdir_in(std::fs::canonicalize("/tmp").unwrap())
                .unwrap(),
        )
    }

    pub fn path(&self) -> &std::path::Path {
        self.0.path()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        stop_daemons(self.0.path());
    }
}
