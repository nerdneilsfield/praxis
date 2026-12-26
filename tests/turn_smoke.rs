use praxis::{
    ControlOp, Provider, ProviderResponse, Result, Session,
    config::{Config, Options},
};

use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, Write},
    net::TcpListener,
    thread,
};

struct Fixture {
    replies: std::vec::IntoIter<Value>,
    requests: Vec<Value>,
}
impl Provider for Fixture {
    fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
        self.requests.push(request);
        let output = self
            .replies
            .next()
            .ok_or("scripted model replies exhausted")?["output"]
            .as_array()
            .unwrap()
            .clone();
        Ok(output.into())
    }
}

fn run_turn(
    model: &mut impl Provider,
    workspace: &std::path::Path,
    state: &std::path::Path,
    prompt: &str,
) -> Result<String> {
    fs::create_dir_all(state)?;
    let config_path = state.join("config.toml");
    fs::write(
        &config_path,
        "[execution]\nenv_exclude=['CARGO_PKG_*']\nresult_bytes=1024\n",
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace.to_path_buf()),
        config: Some(config_path),
        state_dir: Some(state.to_path_buf()),
        ..Default::default()
    })?;
    Session::create(&config)?.turn(model, prompt)
}

#[test]
fn native_shell_turn() -> Result<()> {
    let root = tempfile::tempdir()?;
    let commands = [
        "printf ran$CARGO_PKG_NAME > result; cat result; exit 7",
        "praxis host process start 'printf hello$CARGO_PKG_NAME' > task; cat task",
        "praxis host process read $(cut -d '\"' -f4 task)",
        "praxis host output lines $(cut -d '\"' -f4 task) --contains hello",
        "praxis host session context",
        "printf '%02048d' 1",
    ];
    let mut replies = Vec::new();
    for (index, cmd) in commands.iter().enumerate() {
        let command = cmd.replace("praxis ", &format!("'{}' ", env!("CARGO_BIN_EXE_praxis")));
        replies.push(json!({"output":[{
            "type":"function_call", "name":"shell", "call_id":index.to_string(),
            "arguments":json!({"command":command}).to_string()
        }]}));
    }
    replies.push(json!({"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}]}));
    let mut model = Fixture {
        requests: vec![],
        replies: replies.into_iter(),
    };
    assert_eq!(
        run_turn(&mut model, root.path(), &root.path().join("state"), "start")?,
        "done"
    );
    let outputs: Vec<Value> = model.requests.last().unwrap()["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["output"].as_str())
        .map(serde_json::from_str)
        .collect::<serde_json::Result<_>>()?;
    assert_eq!(outputs[0]["exitCode"], 7);
    assert_eq!(outputs[0]["output"], "ran");
    let read = |idx: usize| {
        serde_json::from_str::<Value>(outputs[idx]["output"].as_str().unwrap()).unwrap()
    };
    assert_eq!(read(1)["taskId"], read(1)["outputId"]);
    assert_eq!(read(2)["text"], "hello");
    assert!(read(3).to_string().contains("hello"));
    assert!(read(4)["meter"].as_str().unwrap().contains("context"));
    assert_eq!(outputs[5]["truncated"], true);
    assert_eq!(outputs[5]["output"].as_str().unwrap().len(), 1024);
    Ok(())
}

fn final_text(text: &str) -> Value {
    json!({"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}]})
}

#[test]
fn trailing_commentary_keeps_the_tool_loop_open() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut progress = final_text("checking")["output"][0].clone();
    progress["phase"] = "commentary".into();
    let mut model = Fixture {
        replies: vec![
            json!({"output":[final_text("ack")["output"][0], progress]}),
            shell_call(0, "printf verified"),
            json!({"output":[progress, final_text("done")["output"][0]]}),
        ]
        .into_iter(),
        requests: vec![],
    };
    assert_eq!(
        run_turn(&mut model, root.path(), &root.path().join("state"), "check")?,
        "done"
    );
    let result = model.requests[2]["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .unwrap();
    let output: Value = serde_json::from_str(result["output"].as_str().unwrap())?;
    assert_eq!(output["output"], "verified");
    Ok(())
}

struct Call {
    python: bool,
    command: String,
    timeout_ms: Option<u64>,
    reset: bool,
}

fn sh(command: &str) -> Call {
    Call {
        python: false,
        command: command.replace("praxis ", &format!("'{}' ", env!("CARGO_BIN_EXE_praxis"))),
        timeout_ms: None,
        reset: false,
    }
}

fn py(code: &str) -> Call {
    Call {
        python: true,
        command: code.into(),
        timeout_ms: None,
        reset: false,
    }
}

impl Call {
    fn timeout(mut self, ms: u64) -> Self {
        self.timeout_ms = Some(ms);
        self
    }
    fn reset(mut self) -> Self {
        self.reset = true;
        self
    }
}

/// Run one turn in which the model issues the calls one after another, and
/// return the parsed result of each call.
fn run_calls(workspace: &std::path::Path, execution: &str, calls: Vec<Call>) -> Vec<Value> {
    let state = workspace.join("state-dir");
    fs::create_dir_all(&state).unwrap();
    let config_path = state.join("config.toml");
    fs::write(&config_path, format!("[execution]\n{execution}\n")).unwrap();
    let config = Config::load(Options {
        workspace: Some(workspace.to_path_buf()),
        config: Some(config_path),
        state_dir: Some(state),
        ..Default::default()
    })
    .unwrap();
    let mut replies: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(index, call)| {
            let mut args = json!({"command": call.command, "reset": call.reset});
            if let Some(ms) = call.timeout_ms {
                args["timeout_ms"] = ms.into();
            }
            json!({"output":[{
                "type":"function_call",
                "name": if call.python { "python" } else { "shell" },
                "call_id": index.to_string(),
                "arguments": args.to_string()
            }]})
        })
        .collect();
    replies.push(final_text("done"));
    let mut model = Fixture {
        replies: replies.into_iter(),
        requests: vec![],
    };
    Session::create(&config)
        .unwrap()
        .turn(&mut model, "go")
        .unwrap();
    model.requests.last().unwrap()["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .map(|item| serde_json::from_str(item["output"].as_str().unwrap()).unwrap())
        .collect()
}

fn alive(pid: &str) -> bool {
    // A killed process may stay a zombie until init reaps it.
    fs::read_to_string(format!("/proc/{}/stat", pid.trim()))
        .is_ok_and(|stat| !stat.rsplit(") ").next().is_some_and(|s| s.starts_with('Z')))
}

#[test]
fn bash_keeps_state_and_exit_or_reset_starts_a_fresh_shell() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_calls(
        dir.path(),
        "",
        vec![
            sh("x=5; f() { echo fn$x; }; export Y=7; mkdir sub; cd sub"),
            sh("f; echo $Y; basename \"$PWD\""),
            sh("exit 3"),
            sh("echo ${x-unset}; basename \"$PWD\""),
            sh("x=9"),
            sh("echo ${x-unset}").reset(),
            sh("set -e; false; echo not reached"),
            sh("echo alive"),
        ],
    );
    assert_eq!(out[0]["stateReset"], false);
    assert_eq!(out[0]["exitCode"], 0);
    assert_eq!(out[1]["output"], "fn5\n7\nsub\n");
    assert_eq!(
        (out[2]["exitCode"].as_i64(), &out[2]["stateReset"]),
        (Some(3), &json!(true))
    );
    let fresh = out[3]["output"].as_str().unwrap();
    assert!(
        fresh.starts_with("unset\n") && !fresh.contains("sub"),
        "{fresh}"
    );
    assert_ne!(out[3]["cwd"], out[1]["cwd"]);
    assert_eq!(out[5]["output"], "unset\n");
    assert_eq!(out[5]["stateReset"], false);
    assert_eq!(out[6]["stateReset"], true);
    assert_eq!(out[6]["exitCode"], 1);
    assert_eq!(out[6]["output"], "");
    assert_eq!(out[7]["output"], "alive\n");
}

#[test]
fn python_displays_an_image_from_the_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    image::RgbImage::new(17, 9)
        .save(dir.path().join("chart.png"))
        .unwrap();
    let out = run_calls(
        dir.path(),
        "",
        vec![py("print((await praxis.show_image('chart.png'))['width'])")],
    );
    assert_eq!(out[0]["output"], "17\n");
    let db = rusqlite::Connection::open(dir.path().join("state-dir/history.db")).unwrap();
    let name: String = db
        .query_row(
            "SELECT json_extract(payload,'$.images[0].name') FROM events WHERE kind='tool_images'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(name, "chart.png");
}

#[test]
fn python_keeps_objects_across_exceptions_and_awaits_at_top_level() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_calls(
        dir.path(),
        "",
        vec![
            py(
                "import asyncio, os\nvalue = 41\nos.makedirs('pydir', exist_ok=True); os.chdir('pydir')\ndef bump(): return value + 1",
            ),
            py("raise RuntimeError('boom')"),
            py(
                "print(bump())\nawait asyncio.sleep(0.01)\nprint('awaited', os.path.basename(os.getcwd()))",
            ),
            py("import sys; sys.exit(4)"),
            py("print(value)"),
            sh("pwd -P | xargs basename"),
            py("print(value)").reset(),
        ],
    );
    assert_eq!(out[1]["exitCode"], 1);
    assert_eq!(out[1]["stateReset"], false);
    assert!(
        out[1]["output"]
            .as_str()
            .unwrap()
            .contains("RuntimeError: boom")
    );
    assert_eq!(out[2]["output"], "42\nawaited pydir\n");
    assert_eq!(out[3]["exitCode"], 4);
    assert_eq!(out[4]["output"], "41\n");
    // Bash and Python keep separate working directories.
    assert_ne!(out[5]["output"], "pydir\n");
    assert_eq!(out[6]["exitCode"], 1);
    assert!(out[6]["output"].as_str().unwrap().contains("NameError"));
}

#[test]
fn python_praxis_reads_history_keeps_a_process_and_rejects_calls_outside_execution() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_calls(
        dir.path(),
        "",
        vec![
            py(r#"
import asyncio, os, threading, time
await praxis.submit_report("done", validation="checked")
hit, = (await praxis.history.search("checked", kinds=["report"])).items
assert hit.session_id == praxis.self.id and "checked" in hit.snippet
events = await praxis.history.read(limit=20)
print("HIST", ",".join(event.kind for event in events))
proc = await praxis.process.start("echo praxis-proc")
print("TASK", proc.taskId)
seen = {}
def watch():
    while os.environ.get("PRAXIS_HOST") or os.environ.get("PRAXIS_CALL_TOKEN"):
        time.sleep(0.001)
    try:
        asyncio.run(praxis.history.read())
        seen["err"] = "none"
    except praxis.PraxisError as exc:
        seen["err"] = str(exc)
threading.Thread(target=watch, daemon=True).start()
"#),
            py(r#"
import time
deadline = time.monotonic() + 2
while "err" not in seen and time.monotonic() < deadline:
    time.sleep(0.01)
print("CODE", await proc.wait(timeout=5))
print("OUT", seen.get("err"))
"#),
        ],
    );
    let first = out[0]["output"].as_str().unwrap();
    let second = out[1]["output"].as_str().unwrap();
    assert!(first.contains("user_message"), "{first}");
    assert!(first.contains("agent_report"), "{first}");
    assert!(second.contains("CODE 0"), "{second}\n{first}");
    assert!(
        second.contains("praxis 只能在执行中的程序里使用"),
        "{second}\n{first}"
    );
}

#[test]
fn timeout_kills_the_interpreter_group_and_reports_partial_output() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let out = run_calls(
        dir.path(),
        "",
        vec![
            sh("x=1"),
            sh(&format!(
                "echo partial; sleep 60 & echo $! > '{}'; wait",
                pid_file.display()
            ))
            .timeout(300),
            sh("echo ${x-unset}"),
        ],
    );
    let timed = &out[1];
    assert_eq!(timed["timedOut"], true);
    assert_eq!(timed["stateReset"], true);
    assert!(timed["elapsedMs"].as_u64().unwrap() < 5000);
    assert!(timed["outputId"].as_str().is_some());
    assert!(timed.get("exitCode").is_none());
    assert_eq!(out[2]["output"], "unset\n");
    let pid = fs::read_to_string(pid_file).unwrap();
    assert!(
        !alive(&pid),
        "background job of the timed-out program survived"
    );
}

#[test]
fn the_shorter_of_call_and_configured_timeout_applies() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_calls(
        dir.path(),
        "timeout_ms=300",
        vec![sh("sleep 20").timeout(60_000), sh("sleep 20")],
    );
    assert_eq!(out[0]["timedOut"], true);
    assert_eq!(out[1]["timedOut"], true);
    let out = run_calls(
        dir.path(),
        "",
        vec![sh("set -n").timeout(300), sh("sleep 0.5; echo ok")],
    );
    assert_eq!(out[0]["timedOut"], true);
    assert_eq!(out[0]["stateReset"], true);
    assert_eq!(out[1]["output"], "ok\n");
}

#[test]
fn excluded_and_api_key_variables_reach_no_child_process() {
    let dir = tempfile::tempdir().unwrap();
    // Names are unique to this test; nothing else reads them.
    unsafe {
        env::set_var("PRX_SMOKE_KEY", "key-secret");
        env::set_var("PRX_SMOKE_HIDDEN_1", "hidden-secret");
        env::set_var("PRX_SMOKE_VISIBLE", "visible");
    }
    let config = dir.path().join("config.toml");
    fs::write(
        &config,
        "[model]\nname='m'\napi_key_env='PRX_SMOKE_KEY'\n[execution]\nenv_exclude=['PRX_SMOKE_HIDDEN_*']\n",
    )
    .unwrap();
    let state = dir.path().join("state-dir");
    let config = Config::load(Options {
        workspace: Some(dir.path().to_path_buf()),
        config: Some(config),
        state_dir: Some(state),
        ..Default::default()
    })
    .unwrap();
    let probe = "env | grep -c PRX_SMOKE_";
    let replies = vec![
        json!({"output":[{"type":"function_call","name":"shell","call_id":"a","arguments":json!({"command":probe}).to_string()}]}),
        json!({"output":[{"type":"function_call","name":"python","call_id":"b","arguments":json!({"command":"import os; print(sorted(k for k in os.environ if k.startswith('PRX_SMOKE_')))"}).to_string()}]}),
        json!({"output":[{"type":"function_call","name":"shell","call_id":"c","arguments":json!({"command":format!("'{bin}' host process start '{probe}' > task; sleep 0.5; '{bin}' host process read $(cut -d '\"' -f4 task)", bin = env!("CARGO_BIN_EXE_praxis"))}).to_string()}]}),
        final_text("done"),
    ];
    let mut model = Fixture {
        replies: replies.into_iter(),
        requests: vec![],
    };
    Session::create(&config)
        .unwrap()
        .turn(&mut model, "go")
        .unwrap();
    let outputs: Vec<Value> = model.requests.last().unwrap()["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .map(|item| serde_json::from_str(item["output"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(outputs[0]["output"], "1\n");
    assert_eq!(outputs[1]["output"], "['PRX_SMOKE_VISIBLE']\n");
    let read: Value = serde_json::from_str(outputs[2]["output"].as_str().unwrap()).unwrap();
    assert_eq!(read["text"], "1\n");
}

#[test]
fn unfinished_tool_todos_prompt_once_and_do_not_follow_the_next_question() -> Result<()> {
    let root = tempfile::tempdir()?;
    let config_path = root.path().join("config.toml");
    fs::write(&config_path, "")?;
    let config = Config::load(Options {
        workspace: Some(root.path().to_path_buf()),
        config: Some(config_path),
        state_dir: Some(root.path().join("state")),
        ..Default::default()
    })?;
    let mut session = Session::create(&config)?;
    let set = json!({"output":[{"type":"function_call","name":"python","call_id":"set","arguments":json!({
        "command":"await praxis.todo.set(['verify result', {'text':'read input','status':'done'}])"
    }).to_string()}]});
    let mut explicit = final_text("planned");
    explicit["output"][0]["phase"] = "final_answer".into();
    let mut model = Fixture {
        replies: vec![
            set.clone(),
            final_text("ack"),
            shell_call(1, "printf checked"),
            final_text("blocked"),
            shell_call(2, "printf answer"),
            final_text("answer"),
            set,
            explicit,
        ]
        .into_iter(),
        requests: vec![],
    };
    assert_eq!(session.turn(&mut model, "verify")?, "blocked");
    assert_eq!(model.requests.len(), 4);
    let note = said(&model.requests[2]);
    assert!(note.contains("[pending] verify result"), "{note}");
    assert!(!note.contains("read input"));
    assert_eq!(session.turn(&mut model, "another question")?, "answer");
    assert_eq!(session.turn(&mut model, "list the plan")?, "planned");
    Ok(())
}

#[test]
fn goal_done_runs_check_and_the_next_turn_gets_the_goal_note() -> Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("work");
    fs::create_dir_all(&workspace)?;
    let config_path = root.path().join("config.toml");
    fs::write(
        &config_path,
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n\
         [goal]\ncheck=\"if [ -f ready ]; then echo passed; else echo not-ready; exit 3; fi\"\n",
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_path),
        state_dir: Some(root.path().join("state")),
        ..Default::default()
    })?;
    let mut session = Session::create(&config)?;
    let replies = vec![
        json!({"output":[{"type":"function_call","name":"python","call_id":"set","arguments":json!({
            "command":"g = await praxis.goal.set('ship the goal')\nawait praxis.todo.set(['write ready'])\nprint(g['text'], g['done'])"
        }).to_string()}]}),
        final_text("goal set"),
        final_text(&"progress ".repeat(400)),
        final_text("first handoff"),
        final_text("still working"),
        final_text("second handoff"),
        json!({"output":[{"type":"function_call","name":"python","call_id":"done","arguments":json!({
            "command":"first = await praxis.goal.done('first try')\nprint('FIRST', first)\nopen('ready', 'w').write('ok')\nsecond = await praxis.goal.done('finished')\nprint('SECOND', second)"
        }).to_string()}]}),
        final_text("goal done"),
    ];
    let mut model = Fixture {
        replies: replies.into_iter(),
        requests: vec![],
    };
    assert_eq!(session.turn(&mut model, "set the goal")?, "goal set");
    session.turn(&mut model, "start work")?;
    let first = session.compact(&mut model)?.compacted_through_seq.unwrap();
    session.turn(&mut model, "continue")?;
    let second = session.compact(&mut model)?.compacted_through_seq.unwrap();
    assert!(second > first);
    let id = session.id().to_owned();
    drop(session);
    let mut session = Session::resume(&config, &id)?;
    assert_eq!(session.turn(&mut model, "work on it")?, "goal done");

    let note = "Active goal:\nship the goal\n\nTodo:\n1. [pending] write ready\n";
    for index in [2, 4, 6] {
        let input = model.requests[index]["input"].as_array().unwrap();
        assert_eq!(input.last().unwrap()["content"], note);
        assert_eq!(
            input.iter().filter(|item| item["content"] == note).count(),
            1
        );
    }
    let outputs: Vec<Value> = model.requests.last().unwrap()["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .filter_map(|item| serde_json::from_str(item["output"].as_str().unwrap()).ok())
        .collect();
    let text = outputs.last().unwrap()["output"].as_str().unwrap();
    assert!(text.contains("FIRST {'done': False"), "{text}");
    assert!(text.contains("'exitCode': 3"), "{text}");
    assert!(text.contains("not-ready"), "{text}");
    assert!(text.contains("SECOND {'done': True}"), "{text}");

    let db = rusqlite::Connection::open(root.path().join("state").join("history.db"))?;
    let done: (i64, String) = db.query_row(
        "SELECT COUNT(*), (SELECT json_extract(payload,'$.summary') FROM events
         WHERE session_id=?1 AND kind='goal_done' ORDER BY seq DESC LIMIT 1)
         FROM events WHERE session_id=?1 AND kind='goal_done'",
        [session.id()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(done, (1, "finished".into()));
    Ok(())
}

#[test]
fn a_failed_goal_check_reports_the_end_of_its_output() {
    let root = tempfile::tempdir().unwrap();
    // Far more than `[execution].result_bytes`, the summary last.
    let config = "[goal]\ncheck = 'seq 1 20000; echo SUMMARY >&2; exit 1'\n";
    let requests = hooked_turn(
        root.path(),
        config,
        vec![
            json!({"output":[{"type":"function_call","name":"python","call_id":"g","arguments":json!({
                "command":"await praxis.goal.set('g')\nr = await praxis.goal.done('x')\nprint(r['exitCode'], r['output'].startswith('[truncated]'), r['output'].split()[-1])"
            }).to_string()}]}),
            final_text("done"),
        ],
    );
    let output: Value =
        serde_json::from_str(last_input(&requests[1])["output"].as_str().unwrap()).unwrap();
    assert_eq!(output["output"], "1 True SUMMARY\n");
}

#[test]
fn fork_copies_the_current_goal() -> Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("work");
    fs::create_dir_all(&workspace)?;
    let config_path = root.path().join("config.toml");
    fs::write(
        &config_path,
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n",
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_path),
        state_dir: Some(root.path().join("state")),
        ..Default::default()
    })?;
    let mut session = Session::create(&config)?;
    session.run_control(
        &config,
        ControlOp::SetGoal {
            text: "ship it".into(),
            check: Some("echo check".into()),
        },
    )?;
    let forked = session.fork()?;
    let shown = Session::read_only(&config, &forked)?.show_json()?;
    assert_eq!(shown["goal"]["text"], "ship it");
    assert_eq!(shown["goal"]["check"], "echo check");
    Ok(())
}

#[test]
fn host_connection_with_a_wrong_token_is_closed_without_reply() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"
import os, socket, json
def ask(token):
    channel = socket.socket(fileno=os.dup(int(os.environ["PRAXIS_HOST"][3:])))
    s, theirs = socket.socketpair()
    socket.send_fds(channel, [b"p"], [theirs.fileno()])
    assert s.recv(1) == b"+"
    theirs.close()
    s.sendall(json.dumps([token, {"op": "skills.list"}]).encode())
    s.shutdown(socket.SHUT_WR)
    return s.makefile().read()
print(repr(ask("wrong")))
print("result" in ask(os.environ["PRAXIS_CALL_TOKEN"]))
"#;
    let out = run_calls(dir.path(), "", vec![py(script)]);
    assert_eq!(out[0]["output"], "''\nTrue\n");
}

#[test]
fn process_belongs_to_the_turn_and_is_reaped_when_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let start = format!(
        "praxis host process start 'echo one; echo $$ > {}; exec sleep 60'",
        pid_file.display()
    );
    let out = run_calls(
        dir.path(),
        "",
        vec![
            sh(&start),
            sh("sleep 0.5"),
            sh(&format!("cat '{}'", pid_file.display())),
        ],
    );
    assert_eq!(out[2]["exitCode"], 0);
    let pid = out[2]["output"].as_str().unwrap();
    assert!(!alive(pid), "process survived the end of its turn");
    assert_ne!(out[0]["exitCode"], json!(null));
}

#[test]
fn process_read_reports_end_of_output_apart_from_exit() {
    let dir = tempfile::tempdir().unwrap();
    let start = "praxis host process start 'echo first; sleep 1; echo second' | python3 -c 'import json,sys; print(json.load(sys.stdin)[\"taskId\"])' > task";
    let out = run_calls(
        dir.path(),
        "",
        vec![
            sh(start),
            sh("sleep 0.4; praxis host process read $(cat task)"),
            sh("sleep 1.5; praxis host process read $(cat task) --offset 6"),
        ],
    );
    let first: Value = serde_json::from_str(out[1]["output"].as_str().unwrap()).unwrap();
    assert_eq!(first["text"], "first\n");
    assert_eq!(first["eof"], true);
    assert_eq!(first["running"], true);
    let rest: Value = serde_json::from_str(out[2]["output"].as_str().unwrap()).unwrap();
    assert_eq!(rest["text"], "second\n");
    assert_eq!(rest["running"], false);
    assert_eq!(rest["exitCode"], 0);
}

#[test]
fn observing_the_leader_exit_leaves_the_rest_of_the_process_group_to_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    // Ask the descendant to acknowledge a file after the leader has exited.
    // macOS denies kill -0 across sandboxed processes even for a live target.
    let start = "praxis host process start '(while [ ! -f probe ]; do sleep 0.05; done; echo alive > reply) &' > task; sleep 0.5; praxis host process read $(cut -d '\"' -f4 task)";
    let out = run_calls(
        dir.path(),
        "",
        vec![
            sh(start),
            sh(
                "touch probe; for i in {1..30}; do [ -s reply ] && break; sleep 0.05; done; cat reply",
            ),
        ],
    );
    assert!(
        out[0]["output"]
            .as_str()
            .unwrap()
            .contains("\"running\":false")
    );
    assert_eq!(out[1]["output"], "alive\n");
}

#[test]
fn a_silent_host_connection_blocks_neither_other_calls_nor_the_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let hang = "import os, socket\nchannel = socket.socket(fileno=os.dup(int(os.environ[\"PRAXIS_HOST\"][3:])))\nhung, theirs = socket.socketpair()\nsocket.send_fds(channel, [b\"x\"], [theirs.fileno()])\n";
    // A child process keeps the channel only when it is passed on.
    let read = format!(
        "{hang}import subprocess\nr = subprocess.run([{:?}, 'host', 'history', 'read'], capture_output=True, timeout=10, pass_fds=[99])\nprint(r.returncode)\n",
        env!("CARGO_BIN_EXE_praxis")
    );
    let out = run_calls(
        dir.path(),
        "",
        vec![
            py(&read),
            py(&format!("{hang}import time\ntime.sleep(60)")).timeout(500),
        ],
    );
    assert_eq!(out[0]["output"], "0\n");
    assert_eq!(out[1]["timedOut"], true);
    assert!(out[1]["elapsedMs"].as_u64().unwrap() < 5000);
}

#[test]
fn output_lines_hold_back_an_unfinished_tail_until_its_writer_ends() {
    let dir = tempfile::tempdir().unwrap();
    let start =
        "praxis host process start 'printf \"one\\ntwo\"; sleep 1.5; printf \"three\\n\"' > task";
    let out = run_calls(
        dir.path(),
        "",
        vec![
            sh(start),
            sh("sleep 0.4; praxis host output lines $(cut -d '\"' -f4 task)"),
            sh("sleep 1.5; praxis host output lines $(cut -d '\"' -f4 task) --offset 4"),
        ],
    );
    let running: Value = serde_json::from_str(out[1]["output"].as_str().unwrap()).unwrap();
    assert_eq!(running, json!({"lines":["one"],"nextOffset":4,"eof":true}));
    let ended: Value = serde_json::from_str(out[2]["output"].as_str().unwrap()).unwrap();
    assert_eq!(
        ended,
        json!({"lines":["twothree"],"nextOffset":13,"eof":true})
    );
}

#[test]
fn unknown_function_returns_feedback_and_turn_recovers() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut model = Fixture {
        requests: vec![],
        replies: vec![
            json!({"output": [{
                "type": "function_call",
                "name": "bash",
                "call_id": "bad-call-1",
                "arguments": "{\"command\":\"echo hi\"}"
            }]}),
            final_text("recovered after unknown function"),
        ]
        .into_iter(),
    };
    let reply = run_turn(&mut model, root.path(), &root.path().join("state"), "go")?;
    assert_eq!(reply, "recovered after unknown function");
    assert_eq!(model.requests.len(), 2);
    let feedback = model.requests[1]["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == "bad-call-1")
        .expect("missing function_call_output feedback in second request");
    assert!(
        feedback["output"]
            .as_str()
            .unwrap_or_default()
            .contains("unknown function"),
        "{feedback}"
    );
    Ok(())
}

/// Answer one request per page on a local port and return the base URL. The
/// thread ends after the last page.
fn serve_pages(pages: &[(&str, &[u8])]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let pages: Vec<(String, Vec<u8>)> = pages
        .iter()
        .map(|(kind, body)| (kind.to_string(), body.to_vec()))
        .collect();
    thread::spawn(move || {
        for (kind, body) in pages {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    base
}

#[test]
fn web_fetch_converts_html_and_archives_the_whole_page() {
    let page = "<html><head><style>p{color:red}</style></head><body><h1>Hello</h1><p>world <a href=\"/x\">link</a></p><script>let x = 0;</script></body></html>";
    let base = serve_pages(&[
        ("text/html; charset=utf-8", page.as_bytes()),
        ("text/html", page.as_bytes()),
        ("application/json", b"{\"a\":1}".as_slice()),
        ("text/html", page.as_bytes()),
        ("text/html", page.as_bytes()),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let out = run_calls(
        dir.path(),
        "",
        vec![
            py(&format!(
                "page = await praxis.web.fetch({base:?})\nprint(page.status, page.contentType, page.truncated, page.url)\nprint(page.outputId)\nprint(page.text, end=\"\")"
            )),
            py(
                "whole = await praxis.output.lines(page.outputId)\nprint(whole.nextOffset, whole.eof)",
            ),
            py(&format!(
                "raw = await praxis.web.fetch({base:?}, raw=True)\nprint(raw.contentType)\nprint(raw.text, end=\"\")"
            )),
            py(&format!(
                "data = await praxis.web.fetch({base:?})\nprint(data.contentType, data.text)"
            )),
            sh(&format!(
                "praxis host web fetch {base} | python3 -c 'import json,sys; print(json.load(sys.stdin)[\"text\"].splitlines()[0])'"
            )),
            py(
                "try:\n    await praxis.web.fetch(\"ftp://example.com/x\")\nexcept ValueError as exc:\n    print(\"ValueError\", exc)",
            ),
        ],
    );
    let first = out[0]["output"].as_str().unwrap();
    let lines: Vec<&str> = first.lines().collect();
    assert_eq!(
        lines[0],
        format!("200 text/html; charset=utf-8 False {base}/"),
        "{first}"
    );
    assert_eq!(lines[2], "# Hello", "{first}");
    let markdown = lines[2..].join("\n");
    assert_eq!(markdown, "# Hello\n\nworld [link](/x)", "{first}");
    assert!(
        !first.contains("let x") && !first.contains("color:red"),
        "{first}"
    );
    let id = lines[1];
    assert!(!id.is_empty(), "{first}");
    let whole: Vec<&str> = out[1]["output"].as_str().unwrap().lines().collect();
    assert_eq!(whole[0], format!("{} True", markdown.len()), "{:?}", out[1]);
    let raw = out[2]["output"].as_str().unwrap();
    assert_eq!(raw, format!("text/html\n{page}"), "{raw}");
    assert_eq!(
        out[3]["output"].as_str().unwrap(),
        "application/json {\"a\":1}\n"
    );
    assert_eq!(out[4]["output"].as_str().unwrap(), "# Hello\n");
    let refused = out[5]["output"].as_str().unwrap();
    assert!(refused.starts_with("ValueError "), "{refused}");

    // A small result_bytes cuts the text; the outputId still reads the whole page.
    let out = run_calls(
        dir.path(),
        "result_bytes=10",
        vec![
            py(&format!(
                "page = await praxis.web.fetch({base:?})\nprint(page.truncated, len(page.text))"
            )),
            py("print((await praxis.output.lines(page.outputId)).nextOffset)"),
        ],
    );
    assert_eq!(out[0]["output"].as_str().unwrap(), "True 10\n");
    assert_eq!(
        out[1]["output"].as_str().unwrap(),
        format!("{}\n", markdown.len())
    );
}

#[test]
fn web_fetch_stops_at_a_limit_and_refuses_what_is_not_text() {
    // `中文` in GBK.
    let chinese = [0xd6, 0xd0, 0xce, 0xc4];
    let big = vec![b'a'; 300 * 1024];
    let base = serve_pages(&[
        ("text/plain", &big),
        ("application/octet-stream", b"abc".as_slice()),
        ("image/png", b"abc".as_slice()),
        ("text/plain; charset=gbk", &chinese),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let out = run_calls(
        dir.path(),
        "result_bytes=1024",
        vec![
            py(&format!(
                "page = await praxis.web.fetch({base:?})\nprint(page.truncated, len(page.text))\nprint((await praxis.output.lines(page.outputId)).nextOffset)"
            )),
            py(&format!(
                "for kind in ['application/octet-stream', 'image/png']:\n    try:\n        await praxis.web.fetch({base:?})\n    except ValueError as exc:\n        print('ValueError', exc)"
            )),
            py(&format!("print((await praxis.web.fetch({base:?})).text)")),
        ],
    );
    // 256 times result_bytes are kept; the rest of the page is dropped.
    assert_eq!(out[0]["output"].as_str().unwrap(), "True 1024\n262144\n");
    let refused = out[1]["output"].as_str().unwrap();
    assert!(
        refused.matches("ValueError web.fetch").count() == 2,
        "{refused}"
    );
    assert_eq!(out[2]["output"].as_str().unwrap(), "中文\n");
}

/// One turn in a session whose configuration, hooks directory and workspace
/// all live under `root`. Returns what the model was asked.
fn hooked_turn(root: &std::path::Path, config: &str, replies: Vec<Value>) -> Vec<Value> {
    let workspace = root.join("work");
    let state = root.join("state");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&state).unwrap();
    let config_path = root.join("config.toml");
    fs::write(&config_path, config).unwrap();
    let config = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_path),
        state_dir: Some(state),
        ..Default::default()
    })
    .unwrap();
    let mut model = Fixture {
        replies: replies.into_iter(),
        requests: vec![],
    };
    let mut session = Session::create(&config).unwrap();
    session.turn(&mut model, "go").unwrap();
    model.requests
}

/// The last item of a request: a tool's output, or the note that follows it.
fn last_input(request: &Value) -> Value {
    request["input"].as_array().unwrap().last().unwrap().clone()
}

fn shell_call(index: usize, command: &str) -> Value {
    json!({"output":[{
        "type":"function_call", "name":"shell", "call_id":index.to_string(),
        "arguments":json!({"command":command}).to_string()
    }]})
}

/// What the request ends with, when that is a note to the model.
fn said(request: &Value) -> String {
    last_input(request)["content"].as_str().unwrap().to_owned()
}

/// How many items a request has more than the one before.
fn added(before: &Value, after: &Value) -> usize {
    after["input"].as_array().unwrap().len() - before["input"].as_array().unwrap().len()
}

fn events(root: &std::path::Path, kind: &str) -> Vec<String> {
    let db = rusqlite::Connection::open(root.join("state/history.db")).unwrap();
    let mut stmt = db
        .prepare("SELECT payload FROM events WHERE kind=?1 ORDER BY seq")
        .unwrap();
    let rows = stmt
        .query_map([kind], |row| row.get::<_, String>(0))
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

#[test]
fn a_command_hook_after_an_execution_is_a_note_of_the_next_request() {
    let root = tempfile::tempdir().unwrap();
    let hook = "cat > hook-event.json; printf 'the hook ran'";
    let config = format!("[[hooks]]\nevent = \"after_execution\"\ncommand = \"{hook}\"\n");
    let requests = hooked_turn(
        root.path(),
        &config,
        vec![shell_call(0, "printf ok > result"), final_text("done")],
    );
    assert_eq!(requests.len(), 2);
    // The hook ran in the workspace, after the program, and read the event.
    let event: Value = serde_json::from_str(
        &fs::read_to_string(root.path().join("work/hook-event.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(event["event"], "after_execution");
    assert_eq!(event["code"], "printf ok > result");
    assert_eq!(event["python"], false);
    assert_eq!(event["exitCode"], 0);
    assert_eq!(event["call_id"], "0");
    assert!(event["session_id"].is_string() && event["turn_id"].is_string());
    assert!(event["workspace"].as_str().unwrap().ends_with("/work"));
    // What it printed is what the model reads next, right after the output.
    assert_eq!(added(&requests[0], &requests[1]), 3);
    assert_eq!(
        last_input(&requests[1]),
        json!({"role": "user", "content": format!(
            "Hook `{hook}` (after_execution) says:\nthe hook ran"
        )})
    );
}

#[test]
fn a_command_hook_before_an_execution_can_stop_the_program() {
    let root = tempfile::tempdir().unwrap();
    let config = r#"
[[hooks]]
event = "before_execution"
command = "read -r event; case $event in *forbidden*) echo 'not allowed by the project hook' >&2; exit 2;; esac"
"#;
    let requests = hooked_turn(
        root.path(),
        config,
        vec![
            shell_call(0, "touch forbidden; echo ran"),
            shell_call(1, "echo fine"),
            final_text("done"),
        ],
    );
    let output = |request: &Value| -> Value {
        serde_json::from_str(last_input(request)["output"].as_str().unwrap()).unwrap()
    };
    // Exit code 2 with stderr stops the program; the model gets the reason
    // in place of its output, and nothing of the program ran.
    assert_eq!(
        output(&requests[1])["error"],
        "not allowed by the project hook"
    );
    assert!(!root.path().join("work/forbidden").exists());
    assert_eq!(events(root.path(), "execution_started").len(), 1);
    // Any other end lets the program run.
    assert_eq!(output(&requests[2])["output"], "fine\n");
}

#[test]
fn a_python_hook_of_a_trusted_project_can_use_praxis() {
    let root = tempfile::tempdir().unwrap();
    let hooks = root.path().join("work/.praxis/hooks");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(
        hooks.join("after.py"),
        r#"
async def after_execution(event):
    events = await praxis.history.read()
    asked = sum(e.kind == "user_message" for e in events)
    return f"python hook: {event['code']!r} exited {event['exitCode']}, user messages read: {asked}"
"#,
    )
    .unwrap();
    let replies = || vec![shell_call(0, "echo hi"), final_text("done")];
    let (state, workspace) = (root.path().join("state"), root.path().join("work"));

    // An untrusted project's hooks are not loaded: nothing follows the
    // output of the program.
    let requests = hooked_turn(root.path(), "", replies());
    assert_eq!(last_input(&requests[1])["type"], "function_call_output");

    praxis::config::set_project_trust(&state, &workspace, true).unwrap();
    let requests = hooked_turn(root.path(), "", replies());
    assert_eq!(
        said(&requests[1]),
        "Hook `.praxis/hooks/after.py` (after_execution) says:\n\
         python hook: 'echo hi' exited 0, user messages read: 1"
    );
}

#[test]
fn a_turn_end_hook_can_send_the_model_on() {
    let root = tempfile::tempdir().unwrap();
    let hook = "if test -f result; then echo 'the result exists'; else echo 'write result first' >&2; exit 2; fi";
    let config = format!("[[hooks]]\nevent = \"turn_end\"\ncommand = \"{hook}\"\n");
    let requests = hooked_turn(
        root.path(),
        &config,
        vec![
            final_text("done too early"),
            shell_call(0, "printf x > result"),
            final_text("done"),
        ],
    );
    // The first answer stays where it was. The hook's reason follows it,
    // and the model goes on.
    assert_eq!(requests.len(), 3);
    assert_eq!(added(&requests[0], &requests[1]), 2);
    assert_eq!(said(&requests[1]), "write result first");
    let done: Value =
        serde_json::from_str(last_input(&requests[2])["output"].as_str().unwrap()).unwrap();
    assert_eq!(done["exitCode"], 0);
    // Once the hook is satisfied its output is not for the model: it is an
    // event the user can read.
    assert_eq!(added(&requests[1], &requests[2]), 2);
    // What the hook said both times is an event the user can read.
    let shown = |text: String| json!({"event": "turn_end", "text": text}).to_string();
    assert_eq!(
        events(root.path(), "hook_output"),
        [
            shown("write result first".into()),
            shown(format!("Hook `{hook}` (turn_end) says:\nthe result exists"))
        ]
    );
}

#[test]
fn goal_checks_and_command_hooks_run_in_the_sandbox() {
    let root = tempfile::tempdir().unwrap();
    let outside_dir = tempfile::tempdir_in("/var/tmp").unwrap();
    let outside = outside_dir.path().join("praxis");
    let touch = |name: &str| format!("touch '{}-{name}' 2>/dev/null", outside.display());
    let config = format!(
        "[goal]\ncheck = '''! {}'''\n[[hooks]]\nevent = \"after_execution\"\ncommand = '''{} && echo escaped || echo confined'''\n",
        touch("check"),
        touch("hook")
    );
    let requests = hooked_turn(
        root.path(),
        &config,
        vec![
            json!({"output":[{"type":"function_call","name":"python","call_id":"g","arguments":json!({
                "command":"await praxis.goal.set('g')\nprint(await praxis.goal.done('x'))"
            }).to_string()}]}),
            final_text("done"),
        ],
    );
    let output: Value = serde_json::from_str(
        requests[1]["input"]
            .as_array()
            .unwrap()
            .iter()
            .rfind(|item| item["type"] == "function_call_output")
            .unwrap()["output"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(output["output"], "{'done': True}\n");
    assert!(
        said(&requests[1]).ends_with("confined"),
        "{}",
        said(&requests[1])
    );
    for name in ["check", "hook"] {
        assert!(!std::path::Path::new(&format!("{}-{name}", outside.display())).exists());
    }
}
