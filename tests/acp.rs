//! `praxis acp` driven through a real ACP client over stdio, against a
//! scripted model gateway.

use agent_client_protocol::{
    AcpAgent, Client,
    schema::ProtocolVersion,
    v1::schema::{
        CancelNotification, CloseSessionRequest, ContentBlock, InitializeRequest,
        NewSessionRequest, PromptRequest, RequestPermissionOutcome, RequestPermissionRequest,
        RequestPermissionResponse, SelectedPermissionOutcome, SessionConfigKind,
        SessionConfigOption, SessionId, SessionNotification, SessionUpdate,
        SetSessionConfigOptionRequest, StopReason, ToolCallStatus, ToolKind,
    },
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Updates = Arc<Mutex<Vec<SessionUpdate>>>;

struct Fixture {
    root: tempfile::TempDir,
    state: PathBuf,
    workspace: PathBuf,
    base_url: String,
    stop: Arc<AtomicBool>,
}

impl Fixture {
    /// A gateway that answers the model requests with `script`, in order.
    fn start(name: &str, script: Vec<Value>) -> Result<Self> {
        let root = tempfile::Builder::new()
            .prefix(&format!("prx-acp-{name}-"))
            .tempdir_in("/tmp")?;
        let (home, workspace, state) = (
            root.path().join("home"),
            root.path().join("work"),
            root.path().join("state"),
        );
        for dir in [&home, &workspace, &state] {
            fs::create_dir_all(dir)?;
        }
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base_url = format!("http://{}", listener.local_addr()?);
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, script) = (Arc::clone(&stop), Mutex::new(VecDeque::from(script)));
        thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let _ = serve(&mut stream, script.lock().unwrap().pop_front());
            }
        });
        Ok(Self {
            root,
            state,
            workspace,
            base_url,
            stop,
        })
    }

    fn env(&self) -> [(&'static str, String); 4] {
        [
            ("HOME", self.root.path().join("home").display().to_string()),
            ("PRAXIS_API_KEY", "acp-test-key".into()),
            ("PRAXIS_MODEL", "acp-test".into()),
            ("PRAXIS_BASE_URL", self.base_url.clone()),
        ]
    }

    fn args(&self, rest: &[&str]) -> Vec<String> {
        let mut args = vec![
            "--state-dir".into(),
            self.state.display().to_string(),
            "--workspace".into(),
            self.workspace.display().to_string(),
        ];
        args.extend(rest.iter().map(|arg| (*arg).to_owned()));
        args
    }

    fn agent(&self) -> AcpAgent {
        let env = self.env().map(|(name, value)| format!("{name}={value}"));
        let bin = env!("CARGO_BIN_EXE_praxis").to_owned();
        AcpAgent::from_args(env.into_iter().chain([bin]).chain(self.args(&["acp"]))).unwrap()
    }

    fn cli(&self, rest: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_praxis"))
            .args(self.args(rest))
            .envs(self.env())
            .output()
            .unwrap();
        assert!(output.status.success(), "{rest:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = Command::new(env!("CARGO_BIN_EXE_praxis"))
            .args(["--state-dir"])
            .arg(&self.state)
            .args(["daemon", "stop"])
            .envs(self.env())
            .output();
    }
}

/// Read one model request and answer it as a streamed response.
fn serve(stream: &mut std::net::TcpStream, output: Option<Value>) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse()?;
        }
    }
    reader.read_exact(&mut vec![0; length])?;
    let output = output.ok_or("the script has no more responses")?;
    let text: String = output
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "message")
        .filter_map(|item| item["content"][0]["text"].as_str())
        .collect();
    let mut body = String::new();
    if !text.is_empty() {
        body += &event(
            json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": text}),
        );
    }
    body += &event(json!({"type": "response.completed", "response": {
        "id": "r", "model": "acp-test", "status": "completed", "output": output,
        "usage": {"input_tokens": 1234, "output_tokens": 5}}}));
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    Ok(())
}

fn event(data: Value) -> String {
    format!(
        "event: {}\r\ndata: {data}\r\n\r\n",
        data["type"].as_str().unwrap()
    )
}

fn shell(command: &str) -> Value {
    json!([{"type": "function_call", "name": "shell", "call_id": "c1",
        "arguments": json!({"command": command}).to_string()}])
}

fn answer(text: &str) -> Value {
    json!([{"type": "message", "role": "assistant",
        "content": [{"type": "output_text", "text": text}]}])
}

fn status(update: &SessionUpdate) -> Option<ToolCallStatus> {
    match update {
        SessionUpdate::ToolCall(call) => Some(call.status),
        SessionUpdate::ToolCallUpdate(update) => update.fields.status,
        _ => None,
    }
}

fn message_text(updates: &[SessionUpdate]) -> String {
    updates
        .iter()
        .filter_map(|update| match update {
            SessionUpdate::AgentMessageChunk(chunk) => match &chunk.content {
                ContentBlock::Text(text) => Some(text.text.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Initialize, open a session, run `body`, with every update recorded.
fn drive<F>(fixture: &Fixture, body: F) -> Result<Updates>
where
    F: AsyncFnOnce(
        agent_client_protocol::v1::ConnectionTo<agent_client_protocol::Agent>,
        SessionId,
        Updates,
    ) -> agent_client_protocol::Result<()>,
{
    let updates = Updates::default();
    let sink = Arc::clone(&updates);
    let seen = Arc::clone(&updates);
    let workspace = fixture.workspace.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(60),
            Client
                .v1()
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        sink.lock().unwrap().push(notification.update);
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async |request: RequestPermissionRequest,
                           responder: agent_client_protocol::v1::Responder<
                        RequestPermissionResponse,
                    >,
                           _cx| {
                        let option = request.options.iter().find(|option| {
                            option.name.starts_with("仅带计划执行")
                                || option.name.starts_with("低权限模式")
                        });
                        let outcome =
                            option.map_or(RequestPermissionOutcome::Cancelled, |option| {
                                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                                    option.option_id.clone(),
                                ))
                            });
                        responder.respond(RequestPermissionResponse::new(outcome))?;
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(fixture.agent(), async move |cx| {
                    let init = cx
                        .send_request(InitializeRequest::new(ProtocolVersion::V1))
                        .block_task()
                        .await?;
                    assert!(init.agent_capabilities.load_session);
                    assert!(init.agent_capabilities.prompt_capabilities.image);
                    assert!(init.agent_capabilities.session_capabilities.close.is_some());
                    let created = cx
                        .send_request(NewSessionRequest::new(workspace))
                        .block_task()
                        .await?;
                    body(cx, created.session_id, seen).await
                }),
        )
        .await
    })??;
    Ok(updates)
}

#[test]
fn prompt_streams_tool_calls_and_text() -> Result<()> {
    let fixture = Fixture::start("prompt", vec![shell("echo hi"), answer("all done")])?;
    let updates = drive(&fixture, async |cx, session, _| {
        let reply = cx
            .send_request(PromptRequest::new(session, vec!["say hi".into()]))
            .block_task()
            .await?;
        assert_eq!(reply.stop_reason, StopReason::EndTurn);
        Ok(())
    })?;
    let updates = updates.lock().unwrap();
    let call = updates
        .iter()
        .find_map(|update| match update {
            SessionUpdate::ToolCall(call) => Some(call),
            _ => None,
        })
        .expect("tool_call");
    assert_eq!(
        (call.kind, call.title.as_str()),
        (ToolKind::Execute, "echo hi")
    );
    assert_eq!(
        updates.iter().filter_map(status).collect::<Vec<_>>(),
        [ToolCallStatus::InProgress, ToolCallStatus::Completed]
    );
    assert_eq!(message_text(&updates), "all done");
    // The input of the last model call is the context in use.
    let used: Vec<u64> = updates
        .iter()
        .filter_map(|update| match update {
            SessionUpdate::UsageUpdate(usage) => Some(usage.used),
            _ => None,
        })
        .collect();
    assert_eq!(used, [1234, 1234]);
    Ok(())
}

fn current(options: &[SessionConfigOption], id: &str) -> String {
    let option = options.iter().find(|o| &*o.id.0 == id).unwrap();
    let SessionConfigKind::Select(select) = &option.kind else {
        panic!("{id} is not a select");
    };
    select.current_value.0.to_string()
}

#[test]
fn plan_review_selects_execution_and_permissions_before_resuming() -> Result<()> {
    let propose = json!([{"type":"function_call", "name":"python", "call_id":"plan",
        "arguments": json!({"code":"print(await praxis.plan.propose('inspect the workspace'))"}).to_string()}]);
    let fixture = Fixture::start("plan", vec![propose, answer("done")])?;
    let updates = drive(&fixture, async |cx, session, _| {
        cx.send_request(SetSessionConfigOptionRequest::new(
            session.clone(),
            "mode",
            "plan",
        ))
        .block_task()
        .await?;
        cx.send_request(PromptRequest::new(session, vec!["plan it".into()]))
            .block_task()
            .await?;
        Ok(())
    })?;
    let updates = updates.lock().unwrap();
    let options = updates
        .iter()
        .rev()
        .find_map(|update| match update {
            SessionUpdate::ConfigOptionUpdate(update) => Some(&update.config_options),
            _ => None,
        })
        .expect("updated session options");
    assert_eq!(current(options, "mode"), "build");
    assert_eq!(current(options, "permissions"), "low");
    Ok(())
}

#[test]
fn session_options_show_and_switch_the_mode() -> Result<()> {
    let fixture = Fixture::start("options", vec![])?;
    let workspace = fixture.workspace.clone();
    drive(&fixture, async |cx, session, _| {
        let created = cx
            .send_request(NewSessionRequest::new(workspace))
            .block_task()
            .await?;
        let options = created.config_options.unwrap();
        assert_eq!(current(&options, "mode"), "build");
        assert_eq!(current(&options, "model"), "acp-test");
        assert_eq!(current(&options, "effort"), "default");
        let switched = cx
            .send_request(SetSessionConfigOptionRequest::new(
                session.clone(),
                "mode",
                "plan",
            ))
            .block_task()
            .await?;
        assert_eq!(current(&switched.config_options, "mode"), "plan");
        let effort = cx
            .send_request(SetSessionConfigOptionRequest::new(
                session.clone(),
                "effort",
                "high",
            ))
            .block_task()
            .await?;
        assert_eq!(current(&effort.config_options, "effort"), "high");
        let cleared = cx
            .send_request(SetSessionConfigOptionRequest::new(
                session.clone(),
                "effort",
                "default",
            ))
            .block_task()
            .await?;
        assert_eq!(current(&cleared.config_options, "effort"), "default");
        // Plan mode forces read-only permissions until switched back to build.
        assert_eq!(current(&cleared.config_options, "permissions"), "read-only");
        let back_build = cx
            .send_request(SetSessionConfigOptionRequest::new(
                session.clone(),
                "mode",
                "build",
            ))
            .block_task()
            .await?;
        assert_eq!(current(&back_build.config_options, "permissions"), "auto");
        let default_p = cx
            .send_request(SetSessionConfigOptionRequest::new(
                session.clone(),
                "permissions",
                "low",
            ))
            .block_task()
            .await?;
        assert_eq!(current(&default_p.config_options, "permissions"), "low");
        let full = cx
            .send_request(SetSessionConfigOptionRequest::new(
                session,
                "permissions",
                "full-access",
            ))
            .block_task()
            .await?;
        assert_eq!(current(&full.config_options, "permissions"), "full-access");
        Ok(())
    })?;
    Ok(())
}

/// An editor that opens a session only to read the options leaves nothing
/// behind; a session that ran a prompt stays when the editor closes it.
#[test]
fn closing_removes_only_an_unused_session() -> Result<()> {
    let fixture = Fixture::start("close", vec![answer("done")])?;
    let workspace = fixture.workspace.clone();
    let ids = Arc::new(Mutex::new((String::new(), String::new())));
    let seen = Arc::clone(&ids);
    drive(&fixture, async move |cx, used, _| {
        cx.send_request(PromptRequest::new(used.clone(), vec!["go".into()]))
            .block_task()
            .await?;
        let unused = cx
            .send_request(NewSessionRequest::new(workspace))
            .block_task()
            .await?
            .session_id;
        *seen.lock().unwrap() = (used.0.to_string(), unused.0.to_string());
        for id in [used, unused] {
            cx.send_request(CloseSessionRequest::new(id))
                .block_task()
                .await?;
        }
        Ok(())
    })?;
    let (used, unused) = ids.lock().unwrap().clone();
    let listed = fixture.cli(&["sessions", "--json"]);
    assert!(listed.contains(&used), "{listed}");
    assert!(!listed.contains(&unused), "{listed}");
    Ok(())
}

#[test]
fn cancel_ends_the_turn_as_cancelled() -> Result<()> {
    let fixture = Fixture::start("cancel", vec![shell("sleep 30")])?;
    drive(&fixture, async |cx, session, updates| {
        let reply = cx.send_request(PromptRequest::new(session.clone(), vec!["wait".into()]));
        while !updates
            .lock()
            .unwrap()
            .iter()
            .any(|update| status(update) == Some(ToolCallStatus::InProgress))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cx.send_notification(CancelNotification::new(session))?;
        assert_eq!(reply.block_task().await?.stop_reason, StopReason::Cancelled);
        Ok(())
    })?;
    Ok(())
}

#[test]
fn session_outlives_the_editor_and_can_be_loaded() -> Result<()> {
    let fixture = Fixture::start("persist", vec![shell("echo kept"), answer("finished")])?;
    let id = Arc::new(Mutex::new(String::new()));
    let seen_id = Arc::clone(&id);
    drive(&fixture, async move |cx, session, _| {
        *seen_id.lock().unwrap() = session.0.to_string();
        cx.send_request(PromptRequest::new(session, vec!["go".into()]))
            .block_task()
            .await?;
        Ok(())
    })?;
    let id = id.lock().unwrap().clone();
    assert!(fixture.cli(&["sessions", "--json"]).contains(&id));
    assert!(
        fixture
            .cli(&["session", &id, "attach"])
            .contains("turn_finished")
    );

    // A new editor connection replays the history through session/load.
    let replay = {
        let workspace = fixture.workspace.clone();
        let updates = Updates::default();
        let sink = Arc::clone(&updates);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(60),
                Client
                    .v1()
                    .on_receive_notification(
                        async move |notification: SessionNotification, _cx| {
                            sink.lock().unwrap().push(notification.update);
                            Ok(())
                        },
                        agent_client_protocol::on_receive_notification!(),
                    )
                    .connect_with(fixture.agent(), async move |cx| {
                        cx.send_request(InitializeRequest::new(ProtocolVersion::V1))
                            .block_task()
                            .await?;
                        let page = cx
                            .send_request(
                                agent_client_protocol::v1::schema::ListSessionsRequest::new()
                                    .cwd(workspace.clone()),
                            )
                            .block_task()
                            .await?;
                        assert!(page.sessions.iter().any(|s| *s.session_id.0 == id));
                        cx.send_request(
                            agent_client_protocol::v1::schema::LoadSessionRequest::new(
                                SessionId::new(id),
                                workspace,
                            ),
                        )
                        .block_task()
                        .await?;
                        Ok(())
                    }),
            )
            .await
        })??;
        updates
    };
    let replay = replay.lock().unwrap();
    assert!(matches!(
        replay.first(),
        Some(SessionUpdate::UserMessageChunk(_))
    ));
    assert_eq!(
        replay.iter().filter_map(status).collect::<Vec<_>>(),
        [ToolCallStatus::InProgress, ToolCallStatus::Completed]
    );
    assert_eq!(message_text(&replay), "finished");
    Ok(())
}

#[test]
fn load_session_rejects_mismatched_cwd_and_concurrent_prompt_is_rejected() -> Result<()> {
    let other = tempfile::tempdir()?;
    let fixture = Fixture::start("acp-guards", vec![shell("sleep 1"), answer("first done")])?;
    drive(&fixture, async |cx, session, updates| {
        let wrong = cx
            .send_request(agent_client_protocol::v1::schema::LoadSessionRequest::new(
                session.clone(),
                other.path().to_path_buf(),
            ))
            .block_task()
            .await;
        assert!(wrong.is_err(), "expected workspace mismatch error");

        let first = cx.send_request(PromptRequest::new(session.clone(), vec!["slow".into()]));
        while !updates
            .lock()
            .unwrap()
            .iter()
            .any(|update| status(update) == Some(ToolCallStatus::InProgress))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let second = cx
            .send_request(PromptRequest::new(session, vec!["overlap".into()]))
            .block_task()
            .await;
        assert!(second.is_err(), "expected concurrent prompt rejection");
        assert_eq!(first.block_task().await?.stop_reason, StopReason::EndTurn);
        Ok(())
    })?;
    Ok(())
}
