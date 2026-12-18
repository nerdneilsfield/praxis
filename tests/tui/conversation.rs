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

pub(super) fn stream(
    id: &str,
    stop_reason: &str,
    output_tokens: u64,
    content: &[(&str, Value)],
) -> String {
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
    fs::write(
        ui.root().join("config.toml"),
        "[tui]\nfullscreen = false\n[model]\nname='tui-local'\n",
    )
    .unwrap();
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
    // The fixture skill is committed, so /diff shows only what the turn changed.
    run_git(&["add", "tracked.txt", ".agents"]);
    run_git(&["commit", "-q", "-m", "initial"]);
    ui.start();

    ui.send("\x0f");
    ui.wait("详情：折叠");
    ui.enter("write one file with the real tool");
    ui.wait(reply);
    ui.wait_idle();
    tool.assert();
    finished.assert();
    assert_eq!(
        fs::read_to_string(ui.workspace().join("created-by-tui.txt")).unwrap(),
        "written by shell\n"
    );

    // The scrollback is the conversation: the message, a summary of each
    // execution and the answer, with nothing of the markdown left in it.
    let screen = ui.screen();
    assert!(
        screen.contains("› write one file with the real tool"),
        "{screen}"
    );
    assert!(
        screen.contains("Shell  printf 'written by shell"),
        "{screen}"
    );
    assert!(
        screen.contains("Shell  praxis host process start"),
        "{screen}"
    );

    // Ctrl+T shows every execution in full on the alternate screen.
    ui.send("\x14");
    // The pager can reach the pty in pieces; wait for the whole page.
    ui.wait_for(
        |screen| {
            [
                "完整记录",
                "结果",
                "taskId",
                "printf background",
                "created-by-tui.txt",
            ]
            .iter()
            .all(|part| screen.contains(part))
        },
        "the full record",
    );
    ui.send("\x1b");
    ui.wait_idle();

    ui.enter("/copy");
    ui.wait("已复制最近一条答复");
    assert!(ui.clipboard().contains(reply), "{}", ui.clipboard());

    // The difference includes the file the tool created.
    fs::write(ui.workspace().join("tracked.txt"), "after tracked change\n").unwrap();
    ui.enter("/diff");
    let screen = ui.wait("? +1 -0  created-by-tui.txt");
    assert!(
        screen.contains("tracked.txt") && screen.contains("created-by-tui.txt"),
        "{screen}"
    );
    ui.send("\r");
    ui.wait("+after tracked change");
    ui.send("q");
    ui.wait_idle();

    ui.enter("/skills");
    ui.wait("fixture-skill");
    ui.enter("/mcp");
    ui.wait("fixture-mcp");
    ui.enter("/config");
    ui.wait("model tui-local");
    ui.enter("/trust");
    ui.wait("已信任");
    ui.send("\r");
    ui.wait("重载会话配置");
    ui.enter("/status");
    ui.wait_for(
        |screen| screen.contains("current session") && screen.contains("q/Esc 关闭"),
        "status overview",
    );
    ui.send("q");
    ui.wait_idle();

    ui.enter("/revert");
    ui.wait("delete created-by-tui.txt");
    ui.send("n");
    ui.wait("undo cancelled; no files were changed");
    ui.wait_idle();
    assert!(ui.workspace().join("created-by-tui.txt").exists());

    ui.enter("/revert");
    ui.wait("delete created-by-tui.txt");
    ui.send("y");
    ui.wait("undid t");
    ui.wait_idle();
    assert!(!ui.workspace().join("created-by-tui.txt").exists());

    let original = ui.session();
    assert!(!original.is_empty());
    ui.enter("/fork");
    ui.wait("已分叉");
    let fork = ui.session();
    assert_ne!(fork, original);
    ui.wait(reply);

    // The picker shows the first line of the first message and a short id.
    ui.enter("/sessions");
    let screen = ui.wait("页 · ");
    assert!(
        screen.contains(&original[..8]) && screen.contains(&fork[..8]),
        "{screen}"
    );
    assert!(screen.contains("write one file"), "{screen}");
    assert!(!screen.contains(&original), "ids are shortened\n{screen}");
    ui.send("\x1b");
    ui.wait_idle();

    ui.enter("/resume");
    ui.wait("页 · ");
    ui.send("\x1b[B\r");
    ui.wait_idle();
    ui.enter("/status");
    ui.wait_for(
        |screen| screen.contains(&original) && screen.contains("q/Esc 关闭"),
        "resumed status overview",
    );
    ui.send("q");
    ui.wait_idle();
    ui.wait(reply);

    // A side question opens an overlay; Esc closes it. A fork with a prompt
    // sends it as the fork's first message.
    ui.enter("/btw SIDE-QUESTION");
    ui.wait("/btw SIDE-QUESTION");
    ui.send("\x1b");
    ui.wait_idle();
    ui.enter("/fork FORK-PROMPT");
    ui.wait("已分叉");
    ui.wait("FORK-PROMPT");
    ui.wait_idle();
    assert_ne!(ui.session(), original);
    ui.send("\u{11}");
    ui.wait_exit();
}
