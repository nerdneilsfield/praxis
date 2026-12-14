use praxis::{
    Provider, ProviderResponse, Result, Session,
    config::{Config, Options, ProjectTrust},
    run_configured,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{env, fs};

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
    fs::write(&config_path, "")?;
    let config = Config::load(Options {
        workspace: Some(workspace.to_path_buf()),
        config: Some(config_path),
        state_dir: Some(state.to_path_buf()),
        ..Default::default()
    })?;
    Session::create(&config)?.turn(model, prompt)
}

#[test]
fn turn_smoke() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work");
    let state = root.join("state");
    fs::create_dir_all(&workspace)?;
    let replies: Vec<Value> = serde_json::from_str(include_str!(
        "../docs/design/starter-kit/fixtures/turn_smoke.json"
    ))?;
    let mut model = Fixture {
        replies: replies.into_iter(),
        requests: vec![],
    };
    assert_eq!(
        run_turn(&mut model, &workspace, &state, "Print praxis")?,
        "praxis"
    );
    assert_eq!(model.requests.len(), 2);
    let input = model.requests[1]["input"].as_array().unwrap();
    assert_eq!(input.len(), 3);
    assert_eq!(input[1]["type"], "function_call");
    assert_eq!(input[2]["type"], "function_call_output");
    assert_eq!(input[2]["call_id"], "c1");
    let output: Value = serde_json::from_str(input[2]["output"].as_str().unwrap())?;
    assert_eq!(output, json!(["praxis"]));

    let db = Connection::open(state.join("history.db"))?;
    let mut stmt = db.prepare("SELECT seq,kind,payload FROM events ORDER BY seq")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let expected = [
        "user_message",
        "model_usage",
        "model_output",
        "execution_started",
        "execution_finished",
        "model_usage",
        "model_output",
        "turn_finished",
    ];
    assert_eq!(rows.len(), expected.len());
    for (i, (seq, kind, _)) in rows.iter().enumerate() {
        assert_eq!(*seq, i as i64 + 1);
        assert_eq!(kind, expected[i]);
    }
    let payload = |i: usize| serde_json::from_str::<Value>(&rows[i].2).unwrap();
    assert!(payload(3)["execution_id"].is_string());
    assert_eq!(payload(3)["execution_id"], payload(4)["execution_id"]);
    assert_eq!(payload(4)["call_id"], "c1");
    assert_eq!(payload(4)["output"], input[2]["output"]);
    assert_eq!(payload(7)["text"], "praxis");
    let path: String = db.query_row("SELECT path FROM artifacts WHERE size=6", [], |r| r.get(0))?;
    assert!(std::path::Path::new(&path).is_relative());
    assert_eq!(fs::read_to_string(state.join(path))?, "praxis");
    Ok(())
}

#[test]
fn code_mode_file_search_and_git_tools_are_scoped_and_conflict_safe() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-code-tools-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work 空 格");
    let state = root.join("state");
    let directory = workspace.join("dir 中文");
    fs::create_dir_all(&directory)?;
    let file = directory.join("檔 名.txt");
    fs::write(&file, "before\nline two\nTWO elsewhere\n")?;
    let git = |args: &[&str]| -> Result<()> {
        let output = std::process::Command::new("git")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .arg("-C")
            .arg(&workspace)
            .arg("-c")
            .arg("user.name=Praxis Test")
            .arg("-c")
            .arg("user.email=praxis@example.invalid")
            .args(args)
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        Ok(())
    };
    git(&["init", "-q"])?;
    git(&["add", "."])?;
    git(&["commit", "-qm", "initial"])?;
    let fifo = directory.join("pipe 名");
    let fifo_path =
        std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(fifo.as_os_str()))?;
    if unsafe { libc::mkfifo(fifo_path.as_ptr(), 0o600) } != 0 {
        return Err(format!("cannot create FIFO {}", fifo.display()).into());
    }
    let outside = root.join("outside 名.txt");
    fs::write(&outside, "outside\n")?;
    let linked = directory.join("linked 名.txt");
    fs::hard_link(&outside, &linked)?;

    let code = r#"
const file = "dir 中文/檔 名.txt";
const full = await praxis.fs.read(file);
const limited = await praxis.fs.read(file, {limit: 1});
let writeConflict = "";
try {
  await praxis.fs.write(file, "bad", {});
} catch (error) {
  writeConflict = error.message;
}
let patchConflict = "";
try {
  await praxis.fs.patch(file, [{oldText: "two", newText: "changed"}], {expected: "wrong"});
} catch (error) {
  patchConflict = error.message;
}
let escape = "";
try {
  await praxis.fs.write("../escape.txt", "bad");
} catch (error) {
  escape = error.message;
}
let fifoWrite = "";
try {
  await praxis.fs.write("dir 中文/pipe 名", "bad");
} catch (error) {
  fifoWrite = error.message;
}
let fifoPatch = "";
try {
  await praxis.fs.patch("dir 中文/pipe 名", [{oldText: "x", newText: "y"}]);
} catch (error) {
  fifoPatch = error.message;
}
let hardWrite = "";
try {
  await praxis.fs.write("dir 中文/linked 名.txt", "bad", {expected: "outside\n"});
} catch (error) {
  hardWrite = error.message;
}
let hardPatch = "";
try {
  await praxis.fs.patch("dir 中文/linked 名.txt", [{oldText: "outside", newText: "bad"}]);
} catch (error) {
  hardPatch = error.message;
}
await praxis.fs.patch(file, [{oldText: "two", newText: "TWO"}], {expected: full.text});
const created = await praxis.fs.write("dir 中文/新 檔.txt", "雪\n");
const text = await praxis.search.text("TWO", {path: "dir 中文", limit: 1});
const files = await praxis.search.files("*.txt", {path: "dir 中文", limit: 1});
const status = await praxis.git.status();
const diff = await praxis.git.diff({path: file});
return {
  full, limited, writeConflict, patchConflict, escape,
  fifoWrite, fifoPatch, hardWrite, hardPatch,
  created, text, files, status, diff
};
"#;
    let mut model = Fixture {
        replies: vec![
            json!({"output": [{
                "type": "function_call",
                "name": "execute",
                "call_id": "tools",
                "arguments": json!({"code": code}).to_string()
            }]}),
            json!({"output": [{
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "ok"}]
            }]}),
        ]
        .into_iter(),
        requests: vec![],
    };
    assert_eq!(
        run_turn(&mut model, &workspace, &state, "exercise tools")?,
        "ok"
    );
    let output: Value =
        serde_json::from_str(model.requests[1]["input"][2]["output"].as_str().unwrap())?;
    assert_eq!(output["full"]["text"], "before\nline two\nTWO elsewhere\n");
    assert_eq!(output["limited"]["text"], "before\n");
    assert_eq!(output["limited"]["truncated"], true);
    assert!(
        output["writeConflict"]
            .as_str()
            .unwrap()
            .contains("requires expected")
    );
    assert!(
        output["patchConflict"]
            .as_str()
            .unwrap()
            .contains("conflict")
    );
    assert!(
        output["escape"]
            .as_str()
            .unwrap()
            .contains("outside the workspace")
    );
    for field in ["fifoWrite", "fifoPatch"] {
        assert!(
            output[field]
                .as_str()
                .unwrap()
                .contains("requires a regular file"),
            "{field}: {}",
            output[field]
        );
    }
    for field in ["hardWrite", "hardPatch"] {
        assert!(
            output[field]
                .as_str()
                .unwrap()
                .contains("refuses hard-linked file"),
            "{field}: {}",
            output[field]
        );
    }
    assert!(!root.join("escape.txt").exists());
    assert_eq!(fs::read_to_string(&outside)?, "outside\n");
    assert_eq!(
        fs::read_to_string(&file)?,
        "before\nline TWO\nTWO elsewhere\n"
    );
    assert_eq!(fs::read_to_string(directory.join("新 檔.txt"))?, "雪\n");
    assert_eq!(output["created"]["created"], true);
    assert_eq!(output["text"]["matches"][0]["path"], "dir 中文/檔 名.txt");
    assert_eq!(output["text"]["truncated"], true);
    assert_eq!(output["files"]["truncated"], true);
    let status = output["status"]["text"].as_str().unwrap();
    assert!(status.contains("dir 中文/檔 名.txt"), "{status}");
    assert!(status.contains("dir 中文/新 檔.txt"), "{status}");
    let diff = output["diff"]["text"].as_str().unwrap();
    assert!(diff.contains("-line two"), "{diff}");
    assert!(diff.contains("+line TWO"), "{diff}");
    Ok(())
}

#[test]
fn process_tasks_cross_execute_observe_exit_and_cleanup_groups() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-process-tools-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    let key = "PRAXIS_PROCESS_TEST_SECRET_8D7C";
    unsafe { env::set_var(key, "must-not-reach-child") };
    let config_path = root.join("config.toml");
    fs::write(
        &config_path,
        format!("[model]\napi_key_env='{key}'\n[execution]\ntimeout_ms=3000"),
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace.clone()),
        config: Some(config_path),
        state_dir: Some(root.clone()),
        ..Default::default()
    })?;
    let call = |id: &str, code: &str| {
        json!({"output": [{
            "type": "function_call",
            "name": "execute",
            "call_id": id,
            "arguments": json!({"code": code}).to_string()
        }]})
    };
    let reply = json!({"output": [{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": "ok"}]
    }]});
    let mut model = Fixture {
        replies: vec![
            call(
                "start",
                &format!(
                    "const exited = await praxis.process.start(\"if [ -n \\\"${{{key}:-}}\\\" ]; then echo leaked > leaked.txt; fi; exit 7\");\
                     const long = await praxis.process.start(\"echo $$ > long-parent.pid; sleep 30 & echo $! > long-child.pid; printf 'hello\\\\n'; wait\");\
                     await praxis.fs.write('exit-task.txt', exited.taskId);\
                     await praxis.fs.write('long-task.txt', long.taskId);\
                     return {{exited, long}}"
                ),
            ),
            call(
                "read-exit-and-first-chunk",
                "const task = (await praxis.fs.read('exit-task.txt')).text;\
                 let exited;\
                 for (let i = 0; i < 100; i++) {\
                   exited = await praxis.process.read(task, {offset: 0, limit: 100});\
                   if (exited.exitCode !== null) break;\
                   await new Promise(resolve => setTimeout(resolve, 10));\
                 }\
                 await new Promise(resolve => setTimeout(resolve, 100));\
                 const long = await praxis.process.read((await praxis.fs.read('long-task.txt')).text, {offset: 0, limit: 3});\
                 return {exited, long}",
            ),
            call(
                "read-rest-and-stop",
                "const id = (await praxis.fs.read('long-task.txt')).text;\
                 const rest = await praxis.process.read(id, {offset: 3, limit: 20});\
                 const stopped = await praxis.process.stop(id);\
                 return {rest, stopped}",
            ),
            call(
                "start-cleanup",
                "return await praxis.process.start(\"echo $$ > cleanup-parent.pid; sleep 30 & echo $! > cleanup-child.pid; wait\")",
            ),
            call(
                "recover-after-invalid-task",
                "const task = (await praxis.fs.read('long-task.txt')).text;\
                 let caught = '';\
                 try {\
                   await praxis.process.read('not-a-task', {offset: 0, limit: 10});\
                 } catch (error) {\
                   caught = error.message;\
                 }\
                 const recovered = await praxis.process.read(task, {offset: 0, limit: 10});\
                 return {caught, recovered}",
            ),
            reply,
        ]
        .into_iter(),
        requests: vec![],
    };
    assert_eq!(
        run_configured(&mut model, &config, "exercise persistent process tasks")?,
        "ok"
    );
    let output = |index: usize| -> Result<Value> {
        let request = &model.requests[index];
        let value = request["input"]
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .rev()
                    .find(|item| item["type"] == "function_call_output")
            })
            .and_then(|item| item["output"].as_str())
            .ok_or("missing execute output")?;
        Ok(serde_json::from_str(value)?)
    };
    let exited = output(2)?;
    assert_eq!(exited["exited"]["exitCode"], 7);
    assert_eq!(exited["exited"]["running"], false);
    assert_eq!(exited["long"]["text"], "hel");
    assert_eq!(exited["long"]["nextOffset"], 3);
    let stopped = output(3)?;
    assert_eq!(stopped["rest"]["text"], "lo\n");
    assert_eq!(stopped["rest"]["nextOffset"], 6);
    assert!(stopped["stopped"]["exitCode"].is_number());
    assert!(!workspace.join("leaked.txt").exists());
    let recover = output(5)?;
    assert!(recover["caught"].as_str().unwrap().contains("unknown"));
    assert_eq!(recover["recovered"]["text"], "hello\n");
    assert_eq!(recover["recovered"]["running"], false);
    assert!(recover["recovered"]["exitCode"].is_number());

    let pid = |name: &str| -> Result<u32> {
        Ok(fs::read_to_string(workspace.join(name))?.trim().parse()?)
    };
    for name in [
        "long-parent.pid",
        "long-child.pid",
        "cleanup-parent.pid",
        "cleanup-child.pid",
    ] {
        let pid = pid(name)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if !std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .output()?
                .status
                .success()
            {
                break;
            }
            if std::time::Instant::now() >= deadline {
                return Err(format!("process {name} with pid {pid} is still alive").into());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    unsafe { env::remove_var(key) };
    Ok(())
}

#[test]
fn pre_execute_and_environment_filter_cover_all_execution_paths() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-pre-execute-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work");
    let state = root.join("state");
    fs::create_dir_all(workspace.join(".praxis"))?;
    let suffix = format!("{}_{}", std::process::id(), std::process::id());
    let token_key = format!("PRAXIS_HOOK_TOKEN_{suffix}");
    let api_key = format!("PRAXIS_SESSION_KEY_{suffix}");
    let visible_key = format!("PRAXIS_HOOK_VISIBLE_{suffix}");
    let token_value = "token-must-not-leak";
    let api_value = "api-key-must-not-leak";
    unsafe {
        env::set_var(&token_key, token_value);
        env::set_var(&api_key, api_value);
        env::set_var(&visible_key, "visible");
    }

    let hook_code = root.join("hook-code.txt");
    let hook = root.join("hook.sh");
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\nset -eu\ncat > \"$PRAXIS_HOOK_CODE_OUT\"\n\
             test -z \"${{{token_key}:-}}\"\n\
             test -z \"${{{api_key}:-}}\"\n\
             test \"${{{visible_key}:-}}\" = visible\n"
        ),
    )?;
    unsafe { env::set_var("PRAXIS_HOOK_CODE_OUT", &hook_code) };

    let check = root.join("check.sh");
    fs::write(
        &check,
        format!(
            "#!/bin/sh\nset -eu\n\
             test -z \"${{{token_key}:-}}\"\n\
             test -z \"${{{api_key}:-}}\"\n\
             test \"${{{visible_key}:-}}\" = visible\n\
             printf checked > check-env.txt\n"
        ),
    )?;
    fs::write(
        workspace.join(".praxis/project.toml"),
        format!("[check]\ncommand=['/bin/sh','{}']", check.display()),
    )?;
    ProjectTrust::resolve(workspace.canonicalize()?, state.clone())?.record(true)?;

    let config_path = root.join("config.toml");
    fs::write(
        &config_path,
        format!(
            "[model]\napi_key_env='{api_key}'\n\
             [execution]\ntimeout_ms=3000\nenv_exclude=['*TOKEN*']\n\
             pre_execute=['/bin/sh','{}']",
            hook.display()
        ),
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace.clone()),
        config: Some(config_path),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let code = r#"
const bun = {
  token: process.env.__TOKEN__ ?? null,
  apiKey: process.env.__API__ ?? null,
  visible: process.env.__VISIBLE__ ?? null,
};
await praxis.shell('printf \'%s|%s|%s\\n\' "${__TOKEN__:-}" "${__API__:-}" "${__VISIBLE__:-}" > shell-env.txt');
await praxis.process.start('printf \'%s|%s|%s\\n\' "${__TOKEN__:-}" "${__API__:-}" "${__VISIBLE__:-}" > process-env.txt');
for (let i = 0; i < 100; i++) {
  try {
    await praxis.fs.read('process-env.txt');
    break;
  } catch {}
  await new Promise(resolve => setTimeout(resolve, 10));
}
return bun;
"#
    .replace("__TOKEN__", &token_key)
    .replace("__API__", &api_key)
    .replace("__VISIBLE__", &visible_key);
    let mut model = Fixture {
        replies: vec![
            json!({"output": [{
                "type": "function_call",
                "name": "execute",
                "call_id": "pre-execute",
                "arguments": json!({"code": code.clone()}).to_string()
            }]}),
            json!({"output": [{
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "ok"}]
            }]}),
        ]
        .into_iter(),
        requests: vec![],
    };
    let answer = run_configured(&mut model, &config, "run the pre_execute gate")?;
    assert!(answer.starts_with("ok"), "{answer}");
    let output: Value =
        serde_json::from_str(model.requests[1]["input"][2]["output"].as_str().unwrap())?;
    assert_eq!(output["token"], Value::Null);
    assert_eq!(output["apiKey"], Value::Null);
    assert_eq!(output["visible"], "visible");
    assert_eq!(fs::read_to_string(hook_code)?, code);
    for path in ["shell-env.txt", "process-env.txt"] {
        assert_eq!(fs::read_to_string(workspace.join(path))?, "||visible\n");
    }
    assert_eq!(
        fs::read_to_string(workspace.join("check-env.txt"))?,
        "checked"
    );

    let shown = config.show(true);
    let hook_path = hook.display().to_string();
    for expected in [
        "execution.pre_execute",
        hook_path.as_str(),
        "execution.env_exclude",
        "*TOKEN*",
    ] {
        assert!(shown.contains(expected), "{shown}");
    }
    assert!(!shown.contains(token_value), "{shown}");
    assert!(!shown.contains(api_value), "{shown}");
    unsafe {
        env::remove_var(&token_key);
        env::remove_var(&api_key);
        env::remove_var(&visible_key);
        env::remove_var("PRAXIS_HOOK_CODE_OUT");
    }
    Ok(())
}

#[test]
fn pre_execute_shares_the_execute_timeout_budget() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-pre-execute-budget-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work");
    let state = root.join("state");
    fs::create_dir_all(&workspace)?;
    let hook = root.join("slow-hook.sh");
    fs::write(&hook, "#!/bin/sh\nsleep 0.08\n")?;
    let config_path = root.join("config.toml");
    fs::write(
        &config_path,
        format!(
            "[execution]\ntimeout_ms=120\npre_execute=['/bin/sh','{}']",
            hook.display()
        ),
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace.clone()),
        config: Some(config_path),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let mut model = Fixture {
        replies: vec![
            json!({"output": [{
                "type": "function_call",
                "name": "execute",
                "call_id": "shared-budget",
                "arguments": json!({
                    "code": "await new Promise(resolve => setTimeout(resolve, 80)); return 'ok'"
                })
                .to_string()
            }]}),
            json!({"output": [{
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "unexpected"}]
            }]}),
        ]
        .into_iter(),
        requests: vec![],
    };
    let error = run_configured(&mut model, &config, "share the budget").unwrap_err();
    assert!(error.to_string().contains("timeout"), "{error}");
    Ok(())
}

#[test]
fn configured_execution_limits() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-limits-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    fs::create_dir_all(&root)?;
    let path = root.join("config.toml");
    fs::write(&path, "[execution]\nresult_bytes=100\ntimeout_ms=1000")?;
    let cfg = Config::load(Options {
        workspace: Some(root.clone()),
        config: Some(path),
        state_dir: Some(root.clone()),
        ..Default::default()
    })?;
    let fixture = |code: &str| {
        Fixture{
        replies:vec![
            json!({"output":[{"type":"function_call","name":"execute","call_id":"x","arguments":json!({"code":code}).to_string()}]}),
            json!({"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]})
        ].into_iter(),requests:vec![]
    }
    };
    let mut model = fixture("return '雪'.repeat(200)");
    run_configured(&mut model, &cfg, "large")?;
    let output = model.requests[1]["input"][2]["output"].as_str().unwrap();
    let summary: Value = serde_json::from_str(output)?;
    assert!(output.len() <= 100 && summary["truncated"] == true);
    let db = Connection::open(root.join("history.db"))?;
    let path: String = db.query_row(
        "SELECT path FROM artifacts WHERE id=?1",
        [summary["outputId"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(
        fs::read_to_string(root.join(path))?,
        json!("雪".repeat(200)).to_string()
    );
    let mut model = fixture("return {error: {type: 'domain', message: '雪'.repeat(200)}}");
    run_configured(&mut model, &cfg, "ordinary JSON")?;
    let output = model.requests[1]["input"][2]["output"].as_str().unwrap();
    let summary: Value = serde_json::from_str(output)?;
    assert!(output.len() <= 100 && summary["truncated"] == true);
    assert!(summary.get("error").is_none(), "{summary}");
    let mut model = fixture("await praxis.shell('echo $$ > pid; exec sleep 15')");
    let err = run_configured(&mut model, &cfg, "timeout").unwrap_err();
    assert!(err.to_string().contains("timeout"), "{err}");
    let pid = fs::read_to_string(root.join("pid"))?;
    assert!(
        !std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .output()?
            .status
            .success()
    );
    let events: i64 = db.query_row(
        "SELECT count(*) FROM events WHERE kind='execution_finished' AND payload LIKE '%timeout%'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(events, 1);
    let mut model = fixture(
        "await praxis.process.start('echo $$ > timeout-parent.pid; sleep 30 & echo $! > timeout-child.pid; wait');\
         await new Promise(() => {})",
    );
    let err = run_configured(&mut model, &cfg, "process timeout").unwrap_err();
    assert!(err.to_string().contains("timeout"), "{err}");
    for name in ["timeout-parent.pid", "timeout-child.pid"] {
        let pid: u32 = fs::read_to_string(root.join(name))?.trim().parse()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()?
            .status
            .success()
        {
            if std::time::Instant::now() >= deadline {
                return Err(format!("timed-out process {pid} is still alive").into());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    Ok(())
}

#[test]
fn javascript_throw_is_returned_and_history_restores_it() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-js-error-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    fs::create_dir_all(&root)?;
    let config_path = root.join("config.toml");
    fs::write(&config_path, "[execution]\nresult_bytes=100\n")?;
    let config = Config::load(Options {
        workspace: Some(root.clone()),
        config: Some(config_path),
        state_dir: Some(root.clone()),
        ..Default::default()
    })?;
    let call = |id: &str, code: &str| {
        json!({"output": [{
            "type": "function_call",
            "name": "execute",
            "call_id": id,
            "arguments": json!({"code": code}).to_string()
        }]})
    };
    let reply = |text: &str| {
        json!({"output": [{
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": text}]
        }]})
    };
    fs::write(root.join("check.sh"), "#!/bin/sh\nprintf wrong\n")?;

    let mut model = Fixture {
        replies: vec![
            call("throw-1", "throw new Error('boom'.repeat(100))"),
            call(
                "retry-1",
                "await praxis.shell(\"printf '%s\\\\n' '#!/bin/sh' 'printf fixed' > check.sh\");\
                 const run = await praxis.shell('sh check.sh');\
                 return await praxis.output.lines(run.outputId, {limit: 1})",
            ),
            call(
                "catch-api-1",
                "try { await praxis.output.lines('missing', {limit: 1}); return 'unexpected'; }\
                 catch (error) { return error.message; }",
            ),
            reply("fixed"),
        ]
        .into_iter(),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    assert_eq!(session.turn(&mut model, "repair the failure")?, "fixed");
    assert_eq!(model.requests.len(), 4);
    let instructions = model.requests[0]["instructions"].as_str().unwrap();
    for expected in [
        "execute tool",
        "praxis.shell",
        "praxis.output.lines",
        "praxis.history.read",
        "verify",
        "API argument",
        "irreversible actions",
    ] {
        assert!(instructions.contains(expected), "missing {expected:?}");
    }
    let failed_output = model.requests[1]["input"][2]["output"].as_str().unwrap();
    assert!(failed_output.len() <= 100);
    let failed: Value = serde_json::from_str(failed_output)?;
    assert_eq!(failed["error"], "javascript");
    assert!(failed["outputId"].is_string());
    assert_eq!(failed["truncated"], true);
    assert!(failed["preview"].is_string());
    let retried = model.requests[2]["input"].as_array().unwrap();
    assert_eq!(retried[1]["call_id"], "throw-1");
    assert_eq!(retried[2]["call_id"], "throw-1");
    assert_eq!(retried[2]["output"], failed_output);
    assert_eq!(retried[3]["call_id"], "retry-1");
    assert_eq!(retried[4]["call_id"], "retry-1");
    assert_eq!(retried[4]["output"], "[\"fixed\"]");
    let after_catch = model.requests[3]["input"].as_array().unwrap();
    assert_eq!(after_catch[5]["call_id"], "catch-api-1");
    assert_eq!(after_catch[6]["call_id"], "catch-api-1");
    assert!(
        after_catch[6]["output"]
            .as_str()
            .is_some_and(|output| output.contains("unknown output id missing"))
    );
    assert_eq!(
        fs::read_to_string(root.join("check.sh"))?,
        "#!/bin/sh\nprintf fixed\n"
    );

    drop(session);
    let mut resumed = Session::resume(&config, &id)?;
    let mut later = Fixture {
        replies: vec![reply("later")].into_iter(),
        requests: vec![],
    };
    assert_eq!(resumed.turn(&mut later, "continue")?, "later");
    let restored = later.requests[0]["input"].as_array().unwrap();
    assert_eq!(restored[0]["content"], "repair the failure");
    assert_eq!(restored[1]["call_id"], "throw-1");
    assert_eq!(restored[2]["call_id"], "throw-1");
    assert_eq!(restored[2]["output"], failed_output);
    assert_eq!(restored[3]["call_id"], "retry-1");
    assert_eq!(restored[4]["call_id"], "retry-1");
    assert_eq!(restored[5]["call_id"], "catch-api-1");
    assert_eq!(restored[6]["call_id"], "catch-api-1");
    assert_eq!(restored.last().unwrap()["content"], "continue");
    Ok(())
}

#[test]
fn stable_javascript_errors_and_turn_rounds_are_bounded() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-loop-limit-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work");
    let state = root.join("state");
    fs::create_dir_all(&workspace)?;
    let reply = json!({"output": [{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": "ok"}]
    }]});
    let succeed = |index: usize| {
        json!({"output": [{
            "type": "function_call",
            "name": "execute",
            "call_id": format!("success-{index}"),
            "arguments": json!({"code": "return 1"}).to_string()
        }]})
    };
    let mut successes = Fixture {
        replies: (0..3)
            .map(succeed)
            .chain([reply.clone()])
            .collect::<Vec<_>>()
            .into_iter(),
        requests: vec![],
    };
    assert_eq!(
        run_turn(&mut successes, &workspace, &state, "repeat success")?,
        "ok"
    );
    assert_eq!(successes.requests.len(), 4);

    let fail = |index: usize| {
        json!({"output": [{
            "type": "function_call",
            "name": "execute",
            "call_id": format!("failure-{index}"),
            "arguments": json!({"code": "throw new Error('same')"}).to_string()
        }]})
    };
    let mut repeated = Fixture {
        replies: (0..8).map(fail).collect::<Vec<_>>().into_iter(),
        requests: vec![],
    };
    let error = run_turn(&mut repeated, &workspace, &state, "repeat")
        .unwrap_err()
        .to_string();
    assert!(error.contains("identical JavaScript error"), "{error}");
    assert_eq!(repeated.requests.len(), 3);

    let call = |index: usize| {
        json!({"output": [{
            "type": "function_call",
            "name": "execute",
            "call_id": format!("round-{index}"),
            "arguments": json!({"code": format!("return {index}")}).to_string()
        }]})
    };
    let mut budget = Fixture {
        replies: (0..70).map(call).collect::<Vec<_>>().into_iter(),
        requests: vec![],
    };
    let error = run_turn(&mut budget, &workspace, &state, "budget")
        .unwrap_err()
        .to_string();
    assert!(error.contains("model round limit"), "{error}");
    assert_eq!(budget.requests.len(), 64);
    Ok(())
}
