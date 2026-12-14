use super::Ui;
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::{fs, process::Command};

fn anthropic(events: &[(&str, Value)]) -> String {
    events
        .iter()
        .map(|(kind, data)| format!("event: {kind}\ndata: {data}\n\n"))
        .collect()
}

fn stream(id: &str, stop_reason: &str, output_tokens: u64, content: &[(&str, Value)]) -> String {
    let mut events = vec![(
        "message_start",
        json!({"type":"message_start","message":{
            "id":id,"type":"message","role":"assistant",
            "usage":{"input_tokens":100,"output_tokens":0}
        }}),
    )];
    events.extend(content.iter().cloned());
    events.extend([
        (
            "message_delta",
            json!({"type":"message_delta","delta":{"stop_reason":stop_reason},
                "usage":{"output_tokens":output_tokens}}),
        ),
        ("message_stop", json!({"type":"message_stop"})),
    ]);
    anthropic(&events)
}

pub(super) fn reply_stream(reply: &str) -> String {
    stream(
        "msg-tui-2",
        "end_turn",
        5,
        &[
            (
                "content_block_start",
                json!({"type":"content_block_start","index":0,
                "content_block":{"type":"text","text":""}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":0,
                "delta":{"type":"text_delta","text":reply}}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":0}),
            ),
        ],
    )
}

#[test]
fn conversation_tools_copy_revert_fork_and_resume() {
    let server = MockServer::start();
    let reply = "TUI-SECOND-REPLY";
    let command = "printf 'written by shell\\n' > created-by-tui.txt && printf written";
    let arguments = json!({"command": command}).to_string();
    let first_body = stream(
        "msg-tui-1",
        "tool_use",
        10,
        &[
            (
                "content_block_start",
                json!({"type":"content_block_start","index":0,"content_block":{
                    "type":"tool_use","id":"call-tui","name":"shell","input":{}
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
                "content_block_start",
                json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"background","name":"shell","input":{}}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":json!({"command":"praxis host process start 'printf background'"}).to_string()}}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":1}),
            ),
        ],
    );
    let second_body = reply_stream(reply);
    let tool = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/messages")
            .body_excludes("tool_result");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(first_body);
    });
    let finished = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/messages")
            .body_includes("tool_result");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(second_body);
    });

    let mut ui = Ui::new(90, 24);
    fs::write(ui.root().join("config.toml"), "[model]\nname='tui-local'\n").unwrap();
    fs::write(
        ui.root().join("models.json"),
        json!({"providers":{"local":{
            "baseUrl":format!("{}/v1", server.base_url()),
            "api":"anthropic-messages",
            "models":[{
                "id":"tui-local",
                "contextWindow":128000,
                "maxTokens":16384
            }]
        }}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        ui.root().join("mcp.json"),
        json!({"mcpServers":{"fixture-mcp":{"command":"/bin/true"}}}).to_string(),
    )
    .unwrap();
    let skill = ui.workspace().join(".agents/skills/fixture-skill");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: fixture-skill\ndescription: test fixture\n---\n",
    )
    .unwrap();
    fs::write(ui.workspace().join("tracked.txt"), "before\n").unwrap();
    let run_git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(ui.workspace())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run_git(&["init", "-q"]);
    run_git(&["config", "user.name", "Praxis Test"]);
    run_git(&["config", "user.email", "praxis@example.invalid"]);
    run_git(&["config", "commit.gpgsign", "false"]);
    run_git(&["add", "tracked.txt"]);
    run_git(&["commit", "-q", "-m", "initial"]);
    ui.start();

    ui.enter("write one file with the real tool");
    ui.wait(reply);
    ui.wait("● ready");
    tool.assert();
    finished.assert();
    assert_eq!(
        fs::read_to_string(ui.workspace().join("created-by-tui.txt")).unwrap(),
        "written by shell\n"
    );

    fs::write(ui.workspace().join("tracked.txt"), "after tracked change\n").unwrap();
    let screen = ui.screen();
    let row = screen
        .lines()
        .position(|line| line.contains("▸ Shell  printf"))
        .unwrap()
        + 1;
    ui.send(&format!("\x1b[<0;6;{row}M\x1b[<0;6;{row}m"));
    let details = ui.wait("▾ Shell  printf");
    assert!(
        details.contains("Command")
            && details.contains("Result")
            && details.contains("created-by-tui.txt")
            && details.contains("written"),
        "{details}"
    );
    ui.send("\u{0f}");
    assert!(ui.wait("collapsed").contains("▸ Shell  printf"));

    let screen = ui.wait("▸ Shell  praxis host process start");
    let row = screen
        .lines()
        .position(|l| l.contains("▸ Shell  praxis host process start"))
        .unwrap()
        + 1;
    ui.send(&format!("\x1b[<0;7;{row}M\x1b[<0;7;{row}m"));
    let detail = ui.wait("Task ID");
    assert!(
        detail.contains("Command")
            && detail.contains("Result")
            && detail.contains("printf background")
            && detail.contains("▸ Shell  printf"),
        "{detail}"
    );
    ui.send(&format!("\x1b[<0;7;{row}M\x1b[<0;7;{row}m"));
    ui.wait("▸ Shell  praxis host process start");
    ui.enter("/copy");
    ui.wait("copied last reply");
    assert!(ui.clipboard().contains(reply), "{}", ui.clipboard());

    ui.enter("/diff");
    let screen = ui.wait("+after tracked change");
    assert!(screen.contains("tracked.txt"), "{screen}");

    ui.enter("/skills");
    ui.wait("fixture-skill");
    ui.enter("/mcp");
    ui.wait("fixture-mcp");
    ui.enter("/config");
    ui.wait("model tui-local");
    ui.enter("/trust");
    ui.wait("trusted");
    ui.send(&"\x1b[<64;6;5M".repeat(12));
    // The tool row is on screen before the wheel events are processed, so wait
    // until the transcript has reached its top, where the layout stops moving.
    let screen = loop {
        let screen = ui.wait("▸ Shell  printf");
        if screen
            .lines()
            .nth(1)
            .is_some_and(|line| line.contains("› write one file"))
        {
            break screen;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let row = screen
        .lines()
        .position(|line| line.contains("▸ Shell  printf"))
        .unwrap()
        + 1;
    ui.send(&format!("\x1b[<0;6;{row}M\x1b[<0;6;{row}m"));
    ui.wait("▾ Shell  printf");
    ui.send("\x1b[1;5F");

    ui.enter("/revert");
    ui.wait("delete created-by-tui.txt");
    ui.send("n");
    ui.wait("undo cancelled; no files were changed");
    ui.wait("● ready");
    assert!(ui.workspace().join("created-by-tui.txt").exists());

    ui.enter("/revert");
    ui.wait("delete created-by-tui.txt");
    ui.send("y");
    ui.wait("undid t");
    ui.wait("● ready");
    assert!(!ui.workspace().join("created-by-tui.txt").exists());

    let original = ui.session();
    assert!(!original.is_empty());
    ui.enter("/fork");
    ui.wait("ready · attached");
    let fork = ui.session();
    assert_ne!(fork, original);
    ui.wait(reply);

    ui.enter("/sessions");
    let screen = ui.wait("Sessions");
    assert!(screen.contains(&original), "{screen}");
    assert!(screen.contains(&fork), "{screen}");
    ui.send("\x1b");
    ui.wait("● ready");

    ui.enter("/resume");
    let screen = ui.wait("Sessions");
    assert!(screen.contains(&original), "{screen}");
    assert!(screen.contains(&fork), "{screen}");
    ui.send("\x1b[A\r");
    ui.wait("ready · attached");
    ui.enter("/status");
    ui.wait(&original);
    ui.wait(reply);
    ui.send("\u{11}");
    ui.wait_exit();
}
