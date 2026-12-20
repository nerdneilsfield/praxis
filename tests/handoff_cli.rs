mod common;

use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
};

struct StubModel {
    base_url: String,
    handle: Option<thread::JoinHandle<()>>,
}

impl StubModel {
    fn start(reply: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let output = json!([{
                "type": "message",
                "role": "assistant",
                "status": "completed",
                "content": [{ "type": "output_text", "text": reply }],
            }]);
            let body = format!(
                "{}{}",
                common::text_delta(reply),
                common::completed("handoff-test", &output, None)
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        });
        Self {
            base_url: format!("http://{addr}"),
            handle: Some(handle),
        }
    }
}

impl Drop for StubModel {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct Env {
    _scratch: common::Scratch,
    home: PathBuf,
    state: PathBuf,
    ws: PathBuf,
    config: PathBuf,
    pyfree_bin: PathBuf,
}

impl Env {
    fn new(base_url: &str) -> Self {
        let scratch = common::Scratch::new("praxis-handoff-");
        let root = scratch.path().to_path_buf();
        let home = root.join("home");
        let state = root.join("state");
        let ws = root.join("ws");
        let pyfree_bin = root.join("bin");
        let config = root.join("config.toml");

        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&pyfree_bin).unwrap();

        symlink(env!("CARGO_BIN_EXE_praxis"), pyfree_bin.join("praxis")).unwrap();
        symlink("/bin/sh", pyfree_bin.join("sh")).unwrap();

        fs::write(
            &config,
            format!("[model]\nname = \"handoff-test\"\nbase_url = \"{base_url}\"\n"),
        )
        .unwrap();

        Self {
            _scratch: scratch,
            home,
            state,
            ws,
            config,
            pyfree_bin,
        }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(self.pyfree_bin.join("praxis"));
        cmd.env_clear()
            .env("HOME", &self.home)
            .env("PATH", &self.pyfree_bin)
            .env("PRAXIS_API_KEY", "test-only-secret")
            .current_dir(&self.ws)
            .arg("--state-dir")
            .arg(&self.state)
            .arg("--config")
            .arg(&self.config)
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> String {
        let out = self.cmd(args).output().unwrap();
        assert_ok(&out, args);
        String::from_utf8(out.stdout).unwrap()
    }

    fn run_exact(&self, args: &[&str]) -> Output {
        let out = self.cmd(args).output().unwrap();
        assert_ok(&out, args);
        out
    }
}

fn assert_ok(out: &Output, args: &[&str]) {
    assert!(
        out.status.success(),
        "{args:?} failed ({}):\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn assert_no_python_in_path(bin_dir: &Path) {
    for exe in ["python", "python3"] {
        let err = Command::new(exe)
            .env_clear()
            .env("PATH", bin_dir)
            .output()
            .unwrap_err();
        assert_eq!(
            err.kind(),
            std::io::ErrorKind::NotFound,
            "{exe} should not be available in Python-free PATH"
        );
    }
}

#[test]
fn handoff_cli_end_to_end_without_python() {
    let model = StubModel::start("handoff ready for takeover");
    let env = Env::new(&model.base_url);
    assert_no_python_in_path(&env.pyfree_bin);

    // Works in a Python-free shell before the daemon is even running.
    let skill_text = env.run(&["skill", "praxis-handoff"]);
    assert!(skill_text.contains("praxis handoff show"), "{skill_text}");
    assert!(skill_text.contains("praxis history around"), "{skill_text}");
    assert!(skill_text.contains("praxis search"), "{skill_text}");
    assert!(skill_text.contains("praxis artifacts read"), "{skill_text}");
    assert!(!skill_text.contains("praxis.handoff"), "{skill_text}");

    let skills_read_text = env.run(&["skills", "read", "praxis-handoff"]);
    assert_eq!(skills_read_text, skill_text);

    // Start a real daemon and verify `skills list --json`.
    env.run(&["daemon", "start"]);
    env.run(&["trust", "allow"]);

    let skills_list_raw = env.run(&["skills", "list", "--json"]);
    let skills_list: Value = serde_json::from_str(&skills_list_raw).unwrap();
    let names: Vec<&str> = skills_list["skills"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert!(names.contains(&"praxis-handoff"), "{skills_list_raw}");

    // Run one real turn so history and FTS5 search have committed events.
    let exec_jsonl = env.run(&["exec", "--json", "prepare handoff summary for next agent"]);
    let session_id = exec_jsonl
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find_map(|ev| {
            (ev["type"] == "session.started").then(|| ev["session_id"].as_str().unwrap().to_owned())
        })
        .expect("session.started event");

    let plan_content = "# Handoff Plan\n\n- step 1: inspect history\n- step 2: verify files\n";
    fs::write(env.ws.join("plan.md"), plan_content).unwrap();

    // Bundle handoff with attached snapshot + --output + --json.
    let handoff_file = env.home.join("handoff.md");
    let handoff_file_str = handoff_file.to_str().unwrap();
    let created_raw = env.run(&[
        "handoff",
        "create",
        &session_id,
        "--file",
        "plan.md",
        "--note",
        "continue verification",
        "--output",
        handoff_file_str,
        "--json",
    ]);
    let created: Value = serde_json::from_str(&created_raw).unwrap();
    let handoff_id = created["handoff_id"].as_str().unwrap();
    let through_seq = created["through_seq"].as_i64().unwrap();
    let prompt = created["prompt"].as_str().unwrap();
    let artifacts = created["artifacts"].as_array().unwrap();
    assert_eq!(artifacts.len(), 1, "{created_raw}");
    let artifact_id = artifacts[0]["id"].as_str().unwrap();

    let saved_prompt = fs::read_to_string(&handoff_file).unwrap();
    assert_eq!(saved_prompt, prompt);
    assert!(prompt.contains("praxis handoff show"), "{prompt}");
    assert!(prompt.contains("praxis history around"), "{prompt}");
    assert!(prompt.contains("praxis artifacts read"), "{prompt}");
    assert!(
        !prompt.contains(&env.ws.display().to_string()),
        "prompt must not leak workspace absolute path: {prompt}"
    );
    assert!(
        !prompt.contains(&env.state.display().to_string()),
        "prompt must not leak state absolute path: {prompt}"
    );
    assert!(
        !prompt.contains(&env.home.display().to_string()),
        "prompt must not leak home absolute path: {prompt}"
    );

    // Follow every pointer using only the Python-free CLI.
    let shown_raw = env.run(&["handoff", "show", handoff_id, "--json"]);
    let shown: Value = serde_json::from_str(&shown_raw).unwrap();
    assert_eq!(shown["handoff_id"], handoff_id);
    assert_eq!(shown["session_id"], session_id);
    assert_eq!(shown["through_seq"], through_seq);
    assert_eq!(shown["prompt"], prompt);

    let seq_str = through_seq.to_string();
    let around_raw = env.run(&[
        "history",
        "around",
        &session_id,
        &seq_str,
        "--before",
        "5",
        "--after",
        "5",
        "--json",
    ]);
    let around: Value = serde_json::from_str(&around_raw).unwrap();
    assert!(
        !around["events"].as_array().unwrap().is_empty(),
        "{around_raw}"
    );

    let search_raw = env.run(&["search", "handoff", "--session", &session_id, "--json"]);
    let search: Value = serde_json::from_str(&search_raw).unwrap();
    assert!(
        !search["items"].as_array().unwrap().is_empty(),
        "{search_raw}"
    );

    let art_out = env.run_exact(&["artifacts", "read", artifact_id]);
    assert_eq!(String::from_utf8(art_out.stdout).unwrap(), plan_content);

    let art_json_raw = env.run(&["artifacts", "read", artifact_id, "--json"]);
    let art_json: Value = serde_json::from_str(&art_json_raw).unwrap();
    assert_eq!(art_json["id"], artifact_id);
    assert_eq!(art_json["text"], plan_content);

    // Prompt-only handoff prints copyable prompt to stdout with zero artifacts.
    let prompt_only = env.run(&["handoff", "create", &session_id]);
    assert!(prompt_only.contains("praxis handoff show"), "{prompt_only}");
    assert!(prompt_only.contains("- Format: `prompt`"), "{prompt_only}");
    assert!(
        !prompt_only.contains("## Attached File Snapshots"),
        "{prompt_only}"
    );

    // Omitting SESSION resolves the workspace's latest session.
    let latest_raw = env.run(&["handoff", "create", "--json"]);
    let latest: Value = serde_json::from_str(&latest_raw).unwrap();
    assert_eq!(latest["session_id"], session_id);
    assert_eq!(latest["artifacts"].as_array().unwrap().len(), 0);

    env.run(&["daemon", "stop"]);
}
