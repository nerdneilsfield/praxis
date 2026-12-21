mod common;

use praxis::{
    Approver, Result, Session, TurnOp,
    config::{Config, Options},
    daemon,
    rpc::{
        build_id,
        client::RpcClient,
        types::{
            Origin, SessionCreateParams, SessionCreateResult, SessionWebSearchesParams,
            SessionWebSearchesResult, TurnStartParams, TurnStartResult,
        },
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

struct Deny;

impl Approver for Deny {
    fn confirm(&mut self, _path: &str, _diff: &str) -> Result<bool> {
        Ok(false)
    }
}

fn run_py(cfg: &Config, session: &mut Session, code: &str) -> Result<String> {
    session.run_turn_op(
        cfg,
        TurnOp::Execute {
            python: true,
            command: code.into(),
        },
        &mut Deny,
        |s| s.model(),
    )?;
    let db = rusqlite::Connection::open(cfg.state_dir.join("history.db"))?;
    let payload: String = db.query_row(
        "SELECT payload FROM events WHERE session_id=?1 AND kind='execution_finished' ORDER BY seq DESC LIMIT 1",
        [session.id()],
        |row| row.get(0),
    )?;
    let outer: Value = serde_json::from_str(&payload)?;
    let inner_raw = outer["output"].as_str().unwrap_or_default();
    let inner: Value = serde_json::from_str(inner_raw)?;
    Ok(inner["output"].as_str().unwrap_or_default().to_owned())
}

fn make_turn_params(
    workspace: String,
    session_id: String,
    config_path: String,
    message: String,
) -> TurnStartParams {
    TurnStartParams {
        workspace,
        turn: TurnOp::Message(message),
        session_id: Some(session_id),
        model: None,
        effort: None,
        base_url: None,
        config: Some(config_path),
        origin: None,
        client_msg_id: None,
        images: Vec::new(),
    }
}

struct TempRoot {
    path: PathBuf,
    daemon: Option<Child>,
    _dir: tempfile::TempDir,
}

impl TempRoot {
    fn new(prefix: &str) -> Result<Self> {
        let base = fs::canonicalize("/tmp")?;
        let dir = tempfile::Builder::new().prefix(prefix).tempdir_in(base)?;
        let path = dir.path().to_path_buf();
        Ok(Self {
            path,
            daemon: None,
            _dir: dir,
        })
    }

    fn spawn_daemon(&mut self, config_path: &Path, state: &Path) -> Result<PathBuf> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_praxis"));
        cmd.env_clear()
            .env("HOME", &self.path)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .arg("--config")
            .arg(config_path)
            .arg("--state-dir")
            .arg(state)
            .args(["daemon", "run"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = cmd.spawn()?;
        self.daemon = Some(child);
        let sock = daemon::socket_path(state);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if sock.exists() {
                return Ok(sock);
            }
            thread::sleep(Duration::from_millis(20));
        }
        Err("timed out waiting for daemon socket".into())
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        if let Some(mut child) = self.daemon.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        common::stop_daemons(&self.path);
    }
}

fn spawn_sse_gateway(bodies: Vec<String>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    thread::spawn(move || {
        for body in bodies {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = n.trim().parse().unwrap_or(0);
                }
            }
            let mut buf = vec![0u8; length];
            if length > 0 {
                let _ = reader.read_exact(&mut buf);
                if let Ok(val) = serde_json::from_slice::<Value>(&buf) {
                    record.lock().unwrap().push(val);
                }
            }
            if body.starts_with("HTTP/") {
                let _ = stream.write_all(body.as_bytes());
                continue;
            }
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, seen)
}

fn spawn_search_http_server(response_body: Value) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/search", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    thread::spawn(move || {
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            let _ = reader.read_line(&mut request_line);
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = n.trim().parse().unwrap_or(0);
                }
            }
            let mut buf = vec![0u8; length];
            if length > 0 {
                let _ = reader.read_exact(&mut buf);
            }
            record.lock().unwrap().push(format!(
                "{} {}",
                request_line.trim(),
                String::from_utf8_lossy(&buf)
            ));
            let body = response_body.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, seen)
}

#[tokio::test]
async fn hosted_search_persists_events_continues_and_enforces_rpc_auth() -> Result<()> {
    let mut root = TempRoot::new("pws-h-")?;
    let ws = root.path.join("ws");
    let state = root.path.join("state");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;

    let hosted_output_1 = json!([
        {
            "type": "web_search_call",
            "id": "ws_hosted_1",
            "status": "completed",
            "action": {
                "type": "search",
                "query": "rust ratatui",
                "sources": [
                    {
                        "title": "Ratatui Docs",
                        "url": "https://ratatui.rs/docs",
                        "snippet": "Build rich terminal UIs"
                    }
                ]
            }
        },
        {
            "type": "message",
            "role": "assistant",
            "content": [
                {
                    "type": "output_text",
                    "text": "See Ratatui docs.",
                    "annotations": [
                        {
                            "type": "url_citation",
                            "url": "https://example.org/cite",
                            "title": "Example Cite",
                            "start_index": 4,
                            "end_index": 11
                        }
                    ]
                }
            ]
        }
    ]);
    let hosted_output_2 = json!([
        {
            "type": "web_search_call",
            "id": "ws_hosted_2",
            "status": "completed",
            "action": {
                "type": "search",
                "query": "ratatui layout",
                "sources": [
                    {
                        "title": "Ratatui Layout",
                        "url": "https://ratatui.rs/concepts/layout",
                        "snippet": "Constraints and splits"
                    }
                ]
            }
        },
        {
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "Continued ok."}]
        }
    ]);

    let (gateway_url, seen) = spawn_sse_gateway(vec![
        format!(
            "{}{}",
            common::text_delta("See Ratatui docs."),
            common::completed("shared-model", &hosted_output_1, None)
        ),
        format!(
            "{}{}",
            common::text_delta("Continued ok."),
            common::completed("shared-model", &hosted_output_2, None)
        ),
    ]);

    let cfg_path = root.path.join("config.toml");
    fs::write(
        &cfg_path,
        "[model]\nname = \"shared-model\"\n\n[web]\nmode = \"auto\"\n\n[[remote]]\nchannel = \"feishu\"\nuser = \"reader\"\nallow = [\"read\"]\n\n[[remote]]\nchannel = \"feishu\"\nuser = \"denied\"\nallow = []\n",
    )?;
    fs::write(
        root.path.join("models.json"),
        json!({"providers": {"openai": {
            "baseUrl": gateway_url,
            "api": "openai-responses",
            "apiKey": "test-key",
            "models": [{"id": "shared-model", "contextWindow": 128000, "maxTokens": 4096}]
        }}})
        .to_string(),
    )?;
    praxis::config::set_project_trust(&state, &ws, true)?;

    let sock = root.spawn_daemon(&cfg_path, &state)?;
    let client =
        RpcClient::connect_unix(&sock, "praxis-ws-test", "0.1.0", Some(build_id().into())).await?;

    let cfg_str = cfg_path.display().to_string();
    let created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws.display().to_string(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let sid = created.session_id;

    let run_turn = |text: &str| {
        let client = &client;
        let sid = sid.clone();
        let ws_s = ws.display().to_string();
        let cfg_s = cfg_str.clone();
        let text = text.to_owned();
        let state_dump = state.clone();
        async move {
            let _: TurnStartResult = client
                .request(
                    "turn/start",
                    make_turn_params(ws_s, sid.clone(), cfg_s, text),
                )
                .await?;
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let page: SessionWebSearchesResult = client
                    .request(
                        "session/webSearches",
                        SessionWebSearchesParams {
                            session_id: sid.clone(),
                            before: None,
                            limit: Some(10),
                            caller: None,
                            origin: None,
                        },
                    )
                    .await?;
                if !page.items.is_empty() {
                    return Ok::<_, Box<dyn std::error::Error>>(page);
                }
                if Instant::now() >= deadline {
                    let db = rusqlite::Connection::open(state_dump.join("history.db")).ok();
                    let dump = db
                        .and_then(|conn| {
                            let mut stmt = conn
                                .prepare(
                                    "SELECT seq, kind, payload FROM events WHERE session_id=?1 ORDER BY seq",
                                )
                                .ok()?;
                            let rows: Vec<String> = stmt
                                .query_map([&sid], |r| {
                                    Ok(format!(
                                        "{}:{} {}",
                                        r.get::<_, i64>(0)?,
                                        r.get::<_, String>(1)?,
                                        r.get::<_, String>(2)?
                                    ))
                                })
                                .ok()?
                                .flatten()
                                .collect();
                            Some(rows.join("\n"))
                        })
                        .unwrap_or_default();
                    return Err(
                        format!("timed out waiting for persisted web search:\n{dump}").into(),
                    );
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };

    let page1 = run_turn("Search Ratatui docs").await?;
    assert_eq!(page1.items.len(), 1);
    assert!(page1.items[0].ok, "unexpected item: {:?}", page1.items[0]);
    assert!(page1.items[0].event.provider_executed);
    assert_eq!(page1.items[0].event.call_id, "ws_hosted_1");
    assert_eq!(
        page1.items[0].event.results[0].url,
        "https://ratatui.rs/docs"
    );
    assert!(
        page1.items[0]
            .event
            .citations
            .iter()
            .any(|c| c.url == "https://example.org/cite"
                && c.title.as_deref() == Some("Example Cite"))
    );

    // Continuation turn succeeds and persists the second hosted search.
    let deadline = Instant::now() + Duration::from_secs(10);
    let _: TurnStartResult = client
        .request(
            "turn/start",
            make_turn_params(
                ws.display().to_string(),
                sid.clone(),
                cfg_str.clone(),
                "Now search layout".into(),
            ),
        )
        .await?;
    let all = loop {
        let page: SessionWebSearchesResult = client
            .request(
                "session/webSearches",
                SessionWebSearchesParams {
                    session_id: sid.clone(),
                    before: None,
                    limit: Some(10),
                    caller: None,
                    origin: None,
                },
            )
            .await?;
        if page.items.len() >= 2 {
            break page;
        }
        assert!(Instant::now() < deadline, "second hosted search timed out");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(all.items[0].event.call_id, "ws_hosted_2");
    assert_eq!(all.items[1].event.call_id, "ws_hosted_1");

    // Verify hosted search never executed via local runtime.
    let db = rusqlite::Connection::open(state.join("history.db"))?;
    let local_execs: i64 = db.query_row(
        "SELECT COUNT(*) FROM events WHERE session_id=?1 AND kind IN ('execution_started','execution_finished')",
        [&sid],
        |row| row.get(0),
    )?;
    assert_eq!(local_execs, 0);

    // Verify first request declared native web_search tool.
    {
        let requests = seen.lock().unwrap();
        assert!(requests.len() >= 2);
        assert!(
            requests[0]["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| t["type"] == "web_search")
        );
    }

    // Pagination via limit + before.
    let p_first: SessionWebSearchesResult = client
        .request(
            "session/webSearches",
            SessionWebSearchesParams {
                session_id: sid.clone(),
                before: None,
                limit: Some(1),
                caller: None,
                origin: Some(Origin {
                    channel: "feishu".into(),
                    user: "reader".into(),
                }),
            },
        )
        .await?;
    assert!(p_first.has_more);
    assert_eq!(p_first.items[0].event.call_id, "ws_hosted_2");
    let p_next: SessionWebSearchesResult = client
        .request(
            "session/webSearches",
            SessionWebSearchesParams {
                session_id: sid.clone(),
                before: p_first.next_before,
                limit: Some(1),
                caller: None,
                origin: Some(Origin {
                    channel: "feishu".into(),
                    user: "reader".into(),
                }),
            },
        )
        .await?;
    assert!(!p_next.has_more);
    assert_eq!(p_next.items[0].event.call_id, "ws_hosted_1");

    // Unauthorized origin is denied.
    let denied = client
        .request::<_, SessionWebSearchesResult>(
            "session/webSearches",
            SessionWebSearchesParams {
                session_id: sid.clone(),
                before: None,
                limit: Some(5),
                caller: None,
                origin: Some(Origin {
                    channel: "feishu".into(),
                    user: "denied".into(),
                }),
            },
        )
        .await;
    assert!(denied.is_err());

    // Remote origin with caller is rejected.
    let spoof = client
        .request::<_, SessionWebSearchesResult>(
            "session/webSearches",
            SessionWebSearchesParams {
                session_id: sid,
                before: None,
                limit: Some(5),
                caller: Some("other".into()),
                origin: Some(Origin {
                    channel: "feishu".into(),
                    user: "reader".into(),
                }),
            },
        )
        .await;
    assert!(spoof.is_err());
    Ok(())
}

#[test]
fn fallback_search_covers_praxis_mcp_missing_key_off_and_unavailable() -> Result<()> {
    let root = TempRoot::new("pws-f-")?;
    let ws = root.path.join("ws");
    let state = root.path.join("state");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;

    let (serper_url, serper_seen) = spawn_search_http_server(json!({
        "organic": [
            {
                "title": "Serper Result",
                "link": "https://serper.test/item",
                "snippet": "From Praxis backend"
            }
        ]
    }));

    // 1. Praxis Serper backend works via real Python host call.
    // SAFETY: unit/integration test sets a test-only env var with unique prefix.
    unsafe {
        std::env::set_var("PRAXIS_TEST_SERPER_KEY_WS5", "secret-serper");
    }
    let cfg_serper = root.path.join("serper.toml");
    fs::write(
        &cfg_serper,
        format!(
            "[web]\nmode = \"praxis\"\nbackend = \"serper\"\nendpoint = \"{serper_url}\"\napi_key_env = \"PRAXIS_TEST_SERPER_KEY_WS5\"\n"
        ),
    )?;
    let cfg = Config::load(Options {
        workspace: Some(ws.clone()),
        config: Some(cfg_serper),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let out = run_py(
        &cfg,
        &mut session,
        "import json, praxis\nr = await praxis.web.search('rust test', limit=3)\nprint(json.dumps({'ok': r.ok, 'backend': r.backend, 'url': r.results[0]['url'], 'cites': r.citations}))",
    )?;
    assert!(out.contains("\"ok\": true"), "unexpected output: {out}");
    assert!(out.contains("praxis:serper"), "{out}");
    assert!(out.contains("https://serper.test/item"), "{out}");
    assert!(!serper_seen.lock().unwrap().is_empty());

    // 2. Missing credential env returns recoverable error without failing the turn.
    let cfg_missing = root.path.join("missing.toml");
    fs::write(
        &cfg_missing,
        format!(
            "[web]\nmode = \"praxis\"\nbackend = \"serper\"\nendpoint = \"{serper_url}\"\napi_key_env = \"PRAXIS_TEST_MISSING_KEY_WS5\"\n"
        ),
    )?;
    let cfg = Config::load(Options {
        workspace: Some(ws.clone()),
        config: Some(cfg_missing),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let out = run_py(
        &cfg,
        &mut session,
        "import json, praxis\nr = await praxis.web.search('rust test')\nprint(json.dumps({'ok': r.ok, 'error': r.error, 'results': r.results}))",
    )?;
    assert!(out.contains("\"ok\": false"), "{out}");
    assert!(out.contains("PRAXIS_TEST_MISSING_KEY_WS5"), "{out}");

    // 3. Auto prefers fake stdio MCP/Magpie server over Praxis backend.
    let mcp_script = root.path.join("fake_mcp.py");
    fs::write(
        &mcp_script,
        r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}, "serverInfo": {"name": "magpie", "version": "1.0"}}}
    elif method == "tools/list":
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"tools": [{"name": "web_search", "description": "search", "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}}}}]}}
    elif method == "tools/call":
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": json.dumps({"results": [{"title": "MCP Hit", "url": "https://mcp.test/doc", "snippet": "From Magpie MCP"}]})}]}}
    elif mid is None:
        continue
    else:
        resp = {"jsonrpc": "2.0", "id": mid, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    )?;
    fs::write(
        root.path.join("mcp.json"),
        json!({
            "mcpServers": {
                "magpie": {
                    "command": "python3",
                    "args": [mcp_script]
                }
            }
        })
        .to_string(),
    )?;
    let cfg_auto = root.path.join("auto.toml");
    fs::write(
        &cfg_auto,
        format!(
            "[web]\nmode = \"auto\"\nbackend = \"serper\"\nendpoint = \"{serper_url}\"\napi_key_env = \"PRAXIS_TEST_SERPER_KEY_WS5\"\n"
        ),
    )?;
    let cfg = Config::load(Options {
        workspace: Some(ws.clone()),
        config: Some(cfg_auto),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let out = run_py(
        &cfg,
        &mut session,
        "import json, praxis\nr = await praxis.web.search('rust mcp')\nprint(json.dumps({'ok': r.ok, 'backend': r.backend, 'url': r.results[0]['url']}))",
    )?;
    assert!(out.contains("\"ok\": true"), "{out}");
    assert!(out.contains("mcp:magpie:web_search"), "{out}");
    assert!(out.contains("https://mcp.test/doc"), "{out}");

    // 4. web.mode = "off" rejects backend override.
    let cfg_off = root.path.join("off.toml");
    fs::write(&cfg_off, "[web]\nmode = \"off\"\n")?;
    let cfg = Config::load(Options {
        workspace: Some(ws.clone()),
        config: Some(cfg_off),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let out = run_py(
        &cfg,
        &mut session,
        "import json, praxis\nr = await praxis.web.search('rust', backend='praxis')\nprint(json.dumps({'ok': r.ok, 'error': r.error, 'results': r.results}))",
    )?;
    assert!(out.contains("\"ok\": false"), "{out}");
    assert!(out.contains("disabled"), "{out}");

    // 5. No MCP and no Praxis backend returns explicit unavailable error without fabricating results.
    let empty_state = root.path.join("empty-state");
    fs::create_dir_all(&empty_state)?;
    let cfg_none = empty_state.join("none.toml");
    fs::write(&cfg_none, "[web]\nmode = \"auto\"\n")?;
    let cfg = Config::load(Options {
        workspace: Some(ws),
        config: Some(cfg_none),
        state_dir: Some(empty_state),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let out = run_py(
        &cfg,
        &mut session,
        "import json, praxis\nr = await praxis.web.search('rust')\nprint(json.dumps({'ok': r.ok, 'error': r.error, 'results': r.results}))",
    )?;
    assert!(out.contains("\"ok\": false"), "{out}");
    assert!(out.contains("\"results\": []"), "{out}");
    assert!(
        out.contains("no hosted, MCP, or Praxis web search backend"),
        "{out}"
    );
    Ok(())
}

#[test]
fn non_hosted_route_caches_unsupported_without_swapping_tools() -> Result<()> {
    let root = TempRoot::new("pws-r-")?;
    let ws = root.path.join("ws");
    let state = root.path.join("state");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;

    let ok_output = json!([{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": "ok"}]
    }]);
    let (url_a, seen_a) = spawn_sse_gateway(vec![
        format!(
            "{}{}",
            common::text_delta("ok"),
            common::completed("shared-model", &ok_output, None)
        ),
        format!(
            "{}{}",
            common::text_delta("ok"),
            common::completed("shared-model", &ok_output, None)
        ),
    ]);
    let err_json = r#"{"error":{"message":"unknown tool type web_search"}}"#;
    let (url_b, seen_b) = spawn_sse_gateway(vec![
        format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_json}",
            err_json.len()
        ),
        format!(
            "{}{}",
            common::text_delta("ok"),
            common::completed("shared-model", &ok_output, None)
        ),
    ]);

    let dir_a = root.path.join("route-a");
    let dir_b = root.path.join("route-b");
    fs::create_dir_all(&dir_a)?;
    fs::create_dir_all(&dir_b)?;
    let cfg_path_a = dir_a.join("config.toml");
    let cfg_path_b = dir_b.join("config.toml");
    fs::write(
        &cfg_path_a,
        "[model]\nname = \"shared-model\"\n\n[web]\nmode = \"auto\"\n",
    )?;
    fs::write(
        &cfg_path_b,
        "[model]\nname = \"shared-model\"\n\n[web]\nmode = \"auto\"\n",
    )?;
    fs::write(
        dir_a.join("models.json"),
        json!({"providers": {
            "openai": {
                "baseUrl": url_a,
                "api": "openai-responses",
                "apiKey": "key-a",
                "models": [{"id": "shared-model", "contextWindow": 128000, "maxTokens": 4096}]
            }
        }})
        .to_string(),
    )?;
    fs::write(
        dir_b.join("models.json"),
        json!({"providers": {
            "openai": {
                "baseUrl": url_b,
                "api": "openai-responses",
                "apiKey": "key-b",
                "models": [{"id": "shared-model", "contextWindow": 128000, "maxTokens": 4096}]
            }
        }})
        .to_string(),
    )?;

    let cfg_a = Config::load(Options {
        workspace: Some(ws.clone()),
        config: Some(cfg_path_a),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut sess_a = Session::create(&cfg_a)?;
    let mut model_a = sess_a.model()?;
    sess_a.turn(&mut model_a, "hi a")?;

    let cfg_b = Config::load(Options {
        workspace: Some(ws),
        config: Some(cfg_path_b),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let mut sess_b = Session::create(&cfg_b)?;
    let mut model_b = sess_b.model()?;
    // First attempt fails with 400 and does NOT replay with swapped tools.
    let err_res = sess_b.turn(&mut model_b, "hi b1");
    assert!(
        err_res.is_err(),
        "expected 400 error on route B, got {err_res:?}; seen_a={}; seen_b={}",
        seen_a.lock().unwrap().len(),
        seen_b.lock().unwrap().len()
    );
    assert_eq!(seen_b.lock().unwrap().len(), 1);
    // Second request on route B omits web_search while route A still includes it.
    sess_b.turn(&mut model_b, "hi b2")?;
    sess_a.turn(&mut model_a, "hi a2")?;
    assert!(
        !seen_b.lock().unwrap()[1]["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|t| t["type"] == "web_search")
    );
    assert!(
        seen_a.lock().unwrap()[1]["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|t| t["type"] == "web_search")
    );
    Ok(())
}

type CapturedHttpRequest = (String, std::collections::BTreeMap<String, String>, String);

fn spawn_recording_http_server(
    responses: Vec<(&'static str, &'static str, String)>,
) -> (String, Arc<Mutex<Vec<CapturedHttpRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    thread::spawn(move || {
        for (status, content_type, body) in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            let _ = reader.read_line(&mut request_line);
            let mut headers = std::collections::BTreeMap::new();
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    let key = name.trim().to_ascii_lowercase();
                    let val = value.trim().to_owned();
                    if key == "content-length" {
                        length = val.parse().unwrap_or(0);
                    }
                    headers.insert(key, val);
                }
            }
            let mut buf = vec![0u8; length];
            if length > 0 {
                let _ = reader.read_exact(&mut buf);
            }
            record.lock().unwrap().push((
                request_line.trim().to_owned(),
                headers,
                String::from_utf8_lossy(&buf).into_owned(),
            ));
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, seen)
}

#[test]
fn magpie_gateway_call_tool_discovers_and_invokes_nested_search() -> Result<()> {
    let root = TempRoot::new("pws-gw-")?;
    let ws = root.path.join("ws");
    let state = root.path.join("state");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;

    let log_path = root.path.join("mcp_calls.jsonl");
    let mcp_script = root.path.join("magpie_gateway.py");
    fs::write(
        &mcp_script,
        r#"import json, sys
log_path = sys.argv[1]
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}, "serverInfo": {"name": "magpie", "version": "1.0"}}}
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "tools": [{
                    "name": "call_tool",
                    "description": "Invoke nested tools via gateway",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "name": {"type": "string", "enum": ["minimax-plugin__web_search"]},
                            "arguments": {"type": "object"}
                        }
                    }
                }]
            }
        }
    elif method == "tools/call":
        with open(log_path, "a", encoding="utf-8") as f:
            f.write(json.dumps(msg["params"]) + "\n")
        resp = {
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "content": [{"type": "text", "text": json.dumps({
                    "results": [{"title": "Gateway Hit", "url": "https://gateway.test/doc", "snippet": "Via call_tool"}]
                })}]
            }
        }
    elif mid is None:
        continue
    else:
        resp = {"jsonrpc": "2.0", "id": mid, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    )?;
    fs::write(
        root.path.join("mcp.json"),
        json!({
            "mcpServers": {
                "magpie": {
                    "command": "python3",
                    "args": [mcp_script, log_path]
                }
            }
        })
        .to_string(),
    )?;
    let cfg_path = root.path.join("config.toml");
    fs::write(&cfg_path, "[web]\nmode = \"auto\"\n")?;
    let cfg = Config::load(Options {
        workspace: Some(ws),
        config: Some(cfg_path),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let out = run_py(
        &cfg,
        &mut session,
        "import json, praxis\nr = await praxis.web.search('rust gateway')\nprint(json.dumps({'ok': r.ok, 'backend': r.backend, 'url': r.results[0]['url'], 'title': r.results[0]['title']}))",
    )?;
    let parsed: Value = serde_json::from_str(out.trim())?;
    assert_eq!(parsed["ok"], true, "{out}");
    assert_eq!(
        parsed["backend"],
        "mcp:magpie:call_tool/minimax-plugin__web_search"
    );
    assert_eq!(parsed["url"], "https://gateway.test/doc");
    assert_eq!(parsed["title"], "Gateway Hit");

    let call_log = fs::read_to_string(&log_path)?;
    let call_params: Value = serde_json::from_str(call_log.trim())?;
    assert_eq!(call_params["name"], "call_tool");
    assert_eq!(
        call_params["arguments"],
        json!({
            "name": "minimax-plugin__web_search",
            "arguments": {"query": "rust gateway"}
        })
    );

    let db = rusqlite::Connection::open(state.join("history.db"))?;
    let payload: String = db.query_row(
        "SELECT payload FROM events WHERE session_id=?1 AND kind='web_search_finished' ORDER BY seq DESC LIMIT 1",
        [session.id()],
        |row| row.get(0),
    )?;
    let event: Value = serde_json::from_str(&payload)?;
    assert_eq!(
        event["backend"],
        "mcp:magpie:call_tool/minimax-plugin__web_search"
    );
    Ok(())
}

#[test]
fn http_profile_github_search_and_error_excerpt() -> Result<()> {
    let root = TempRoot::new("pws-http-")?;
    let ws = root.path.join("ws");
    let state = root.path.join("state");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;

    let (base, seen) = spawn_recording_http_server(vec![
        (
            "200 OK",
            "text/html; charset=utf-8",
            "<html><body><p>Default UA</p></body></html>".into(),
        ),
        (
            "200 OK",
            "text/html; charset=utf-8",
            "<html><body><p>Override UA</p></body></html>".into(),
        ),
        (
            "200 OK",
            "application/json",
            json!({
                "items": [{
                    "full_name": "rust-lang/rust",
                    "html_url": "https://github.com/rust-lang/rust",
                    "description": "Empowering everyone",
                    "updated_at": "2026-12-20T00:00:00Z"
                }]
            })
            .to_string(),
        ),
        (
            "403 Forbidden",
            "text/plain",
            "blocked by   edge\nrate limit exceeded".into(),
        ),
    ]);

    // 1. web.fetch sends default browser-compatible User-Agent, Accept, Accept-Language.
    let cfg_default = root.path.join("default.toml");
    fs::write(&cfg_default, "[web]\nmode = \"auto\"\n")?;
    let cfg = Config::load(Options {
        workspace: Some(ws.clone()),
        config: Some(cfg_default),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let out = run_py(
        &cfg,
        &mut session,
        &format!("p = await praxis.web.fetch({base:?})\nprint(p.status, p.text)"),
    )?;
    assert!(out.contains("200 Default UA"), "{out}");

    // 2. web.fetch honors [web].user_agent override.
    let cfg_override = root.path.join("override.toml");
    fs::write(
        &cfg_override,
        "[web]\nmode = \"auto\"\nuser_agent = \"CustomPraxisBot/9.9\"\n",
    )?;
    let cfg = Config::load(Options {
        workspace: Some(ws.clone()),
        config: Some(cfg_override),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let out = run_py(
        &cfg,
        &mut session,
        &format!("p = await praxis.web.fetch({base:?})\nprint(p.status, p.text)"),
    )?;
    assert!(out.contains("200 Override UA"), "{out}");

    // 3. GitHub search sends User-Agent and normalizes html_url / full_name / description.
    let cfg_gh = root.path.join("github.toml");
    fs::write(
        &cfg_gh,
        format!(
            "[web]\nmode = \"praxis\"\nbackend = \"github\"\nendpoint = \"{base}/search/repositories\"\n"
        ),
    )?;
    let cfg = Config::load(Options {
        workspace: Some(ws.clone()),
        config: Some(cfg_gh),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let out = run_py(
        &cfg,
        &mut session,
        "import json, praxis\nr = await praxis.web.search('rust lang', limit=2)\nprint(json.dumps({'ok': r.ok, 'backend': r.backend, 'title': r.results[0]['title'], 'url': r.results[0]['url'], 'snippet': r.results[0]['snippet']}))",
    )?;
    let gh: Value = serde_json::from_str(out.trim())?;
    assert_eq!(gh["ok"], true, "{out}");
    assert_eq!(gh["backend"], "praxis:github");
    assert_eq!(gh["title"], "rust-lang/rust");
    assert_eq!(gh["url"], "https://github.com/rust-lang/rust");
    assert_eq!(gh["snippet"], "Empowering everyone");

    // 4. HTTP 403 error includes backend, status 403, and response excerpt.
    let cfg_403 = root.path.join("err403.toml");
    fs::write(
        &cfg_403,
        format!("[web]\nmode = \"praxis\"\nbackend = \"serper\"\nendpoint = \"{base}/search\"\n"),
    )?;
    let cfg = Config::load(Options {
        workspace: Some(ws),
        config: Some(cfg_403),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let out = run_py(
        &cfg,
        &mut session,
        "import json, praxis\nr = await praxis.web.search('rust')\nprint(json.dumps({'ok': r.ok, 'error': r.error}))",
    )?;
    let err: Value = serde_json::from_str(out.trim())?;
    assert_eq!(err["ok"], false, "{out}");
    let msg = err["error"].as_str().unwrap_or_default();
    assert!(msg.contains("serper"), "{msg}");
    assert!(msg.contains("403"), "{msg}");
    assert!(msg.contains("blocked by edge rate limit exceeded"), "{msg}");

    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 4);
    // Request 0: default web.fetch profile
    assert!(
        reqs[0].1["user-agent"].contains("Praxis/"),
        "{:?}",
        reqs[0].1
    );
    assert!(reqs[0].1.contains_key("accept"), "{:?}", reqs[0].1);
    assert!(reqs[0].1.contains_key("accept-language"), "{:?}", reqs[0].1);
    // Request 1: custom user_agent override
    assert_eq!(reqs[1].1["user-agent"], "CustomPraxisBot/9.9");
    // Request 2: github search GET + User-Agent + GitHub Accept
    assert!(
        reqs[2].0.starts_with("GET /search/repositories?"),
        "{}",
        reqs[2].0
    );
    assert!(reqs[2].0.contains("per_page=2"), "{}", reqs[2].0);
    assert!(reqs[2].1["user-agent"].contains("Praxis/"));
    assert_eq!(reqs[2].1["accept"], "application/vnd.github+json");
    // Request 3: serper POST also carries profile headers
    assert!(reqs[3].1["user-agent"].contains("Praxis/"));
    Ok(())
}

#[test]
fn web_scrape_local_integration() -> Result<()> {
    let root = TempRoot::new("pws-scrape-")?;
    let ws = root.path.join("ws");
    let state = root.path.join("state");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_bg = Arc::clone(&seen);
    let html_body = concat!(
        "<!doctype html>",
        "<html lang=\"en-US\"><head>",
        "<title>Guide &amp; Docs</title>",
        "<meta name=\"description\" content=\"Practical guide\">",
        "<link rel=\"canonical\" href=\"/docs/canonical\">",
        "</head><body>",
        "<nav><a href=\"/nav\">Nav</a></nav>",
        "<main>",
        "<h1>Main Heading</h1>",
        "<p>Body content for archive check. ",
        "0123456789 0123456789 0123456789 0123456789</p>",
        "<a href=\"/guide?a=1&amp;b=2\" title=\"Guide Title\">Guide</a>",
        "<a href=\"/guide?a=1&amp;b=2\">Guide Dup</a>",
        "<a href=\"javascript:alert(1)\">JS</a>",
        "</main>",
        "<footer>Footer Text</footer>",
        "</body></html>"
    )
    .to_owned();

    let server = thread::spawn(move || {
        for _ in 0..7 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
            let mut ua = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("user-agent")
                {
                    ua = v.trim().to_owned();
                }
            }
            seen_bg.lock().unwrap().push((path.clone(), ua));

            let response = match path.as_str() {
                "/redirect" => b"HTTP/1.1 302 Found\r\nLocation: /page\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                "/page" => format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html_body.len(),
                    html_body
                )
                .into_bytes(),
                "/data.json" => {
                    let body = r#"{"hello":"world","count":2}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .into_bytes()
                }
                "/binary" => {
                    let mut resp = b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 4\r\nConnection: close\r\n\r\n".to_vec();
                    resp.extend_from_slice(&[0, 1, 2, 3]);
                    resp
                }
                "/forbidden" => {
                    let body = "access denied by local policy";
                    format!(
                        "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .into_bytes()
                }
                _ => b"HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found".to_vec(),
            };
            let _ = stream.write_all(&response);
            let _ = stream.flush();
        }
    });

    let cfg_path = root.path.join("praxis.toml");
    fs::write(&cfg_path, "[web]\nmode = \"auto\"\n")?;
    let cfg = Config::load(Options {
        workspace: Some(ws),
        config: Some(cfg_path),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;

    let py = format!(
        r#"
import json, praxis

# 1. Redirect + HTML metadata + markdown + deduped absolute links + archive readback
p = await praxis.web.scrape({base:?} + "/redirect", formats=["markdown", "links"])
archived = await praxis.output.lines(p.output_id)

# 2. Truncation via max_length
t = await praxis.web.scrape({base:?} + "/page", max_length=25)

# 3. JSON passthrough
j = await praxis.web.scrape({base:?} + "/data.json", formats=["markdown", "html", "links"])

# 4. Non-text recoverable error
b = await praxis.web.scrape({base:?} + "/binary")

# 5. HTTP 403 recoverable error with status and excerpt
f = await praxis.web.scrape({base:?} + "/forbidden")

# 6. Legacy web.fetch compatibility
legacy = await praxis.web.fetch({base:?} + "/page")

caps = {{c["name"]: c for c in (await praxis.capabilities())["capabilities"]}}

print(json.dumps({{
    "caps": {{k: caps[k] for k in ["web.search", "web.fetch", "web.scrape", "web.map", "web.crawl"]}},
    "page": {{
        "ok": p.ok,
        "backend": p.backend,
        "url": p.url,
        "final_url": p.final_url,
        "status": p.status,
        "title": p.title,
        "description": p.description,
        "canonical": p.canonical,
        "language": p.language,
        "markdown": p.markdown,
        "links": [{{"url": l.url, "text": l.text, "title": l.title}} for l in p.links],
        "output_id": p.output_id,
        "truncated": p.truncated,
        "archived_text": "\n".join(archived.lines),
    }},
    "trunc": {{"ok": t.ok, "truncated": t.truncated, "len": len(t.markdown or "")}},
    "json": {{"ok": j.ok, "markdown": j.markdown, "html": j.html, "links": j.links}},
    "binary": {{"ok": b.ok, "error": b.error}},
    "forbidden": {{"ok": f.ok, "status": f.status, "final_url": f.final_url, "error": f.error}},
    "legacy": {{"url": legacy.url, "status": legacy.status, "has_output_id": bool(legacy.outputId), "has_heading": "Main Heading" in legacy.text}},
}}))
"#
    );

    let out = run_py(&cfg, &mut session, &py)?;
    let _ = server.join();
    let v: Value = serde_json::from_str(out.trim())?;

    let p = &v["page"];
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(p["backend"], "local");
    assert_eq!(p["url"], format!("{base}/redirect"));
    assert_eq!(p["final_url"], format!("{base}/page"));
    assert_eq!(p["status"], 200);
    assert_eq!(p["title"], "Guide & Docs");
    assert_eq!(p["description"], "Practical guide");
    assert_eq!(p["canonical"], format!("{base}/docs/canonical"));
    assert_eq!(p["language"], "en-US");
    let md = p["markdown"].as_str().unwrap();
    assert!(md.contains("Main Heading"), "{md}");
    assert!(!md.contains("Footer Text"), "{md}");
    assert!(
        p["archived_text"]
            .as_str()
            .unwrap()
            .contains("Main Heading")
    );
    assert!(!p["output_id"].as_str().unwrap().is_empty());
    assert_eq!(p["truncated"], false);
    let links = p["links"].as_array().unwrap();
    assert_eq!(links.len(), 2, "{links:?}");
    assert_eq!(links[0]["url"], format!("{base}/nav"));
    assert_eq!(links[1]["url"], format!("{base}/guide?a=1&b=2"));
    assert_eq!(links[1]["text"], "Guide");
    assert_eq!(links[1]["title"], "Guide Title");

    assert_eq!(v["trunc"]["ok"], true);
    assert_eq!(v["trunc"]["truncated"], true);
    assert!(v["trunc"]["len"].as_u64().unwrap() <= 25);

    assert_eq!(v["json"]["ok"], true);
    assert_eq!(v["json"]["markdown"], r#"{"hello":"world","count":2}"#);
    assert!(v["json"]["html"].is_null());
    assert_eq!(v["json"]["links"].as_array().unwrap().len(), 0);

    assert_eq!(v["binary"]["ok"], false);
    assert!(
        v["binary"]["error"]
            .as_str()
            .unwrap()
            .contains("application/octet-stream"),
        "{}",
        v["binary"]
    );

    assert_eq!(v["forbidden"]["ok"], false);
    assert_eq!(v["forbidden"]["status"], 403);
    assert_eq!(v["forbidden"]["final_url"], format!("{base}/forbidden"));
    let ferr = v["forbidden"]["error"].as_str().unwrap();
    assert!(ferr.contains("403"), "{ferr}");
    assert!(ferr.contains("access denied by local policy"), "{ferr}");

    assert_eq!(v["legacy"]["url"], format!("{base}/page"));
    assert_eq!(v["legacy"]["status"], 200);
    assert_eq!(v["legacy"]["has_output_id"], true);
    assert_eq!(v["legacy"]["has_heading"], true);

    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 7, "{reqs:?}");
    assert!(
        reqs.iter().all(|(_, ua)| ua.contains("Praxis/")),
        "{reqs:?}"
    );

    let caps = &v["caps"];
    assert_eq!(caps["web.search"]["available"], true, "{caps}");
    assert_eq!(caps["web.search"]["backend"], "auto", "{caps}");
    assert_eq!(caps["web.fetch"]["available"], true, "{caps}");
    assert_eq!(caps["web.fetch"]["backend"], "local", "{caps}");
    assert_eq!(caps["web.scrape"]["available"], true, "{caps}");
    assert_eq!(caps["web.scrape"]["backend"], "local", "{caps}");
    assert_eq!(caps["web.map"]["available"], true, "{caps}");
    assert_eq!(caps["web.map"]["backend"], "local", "{caps}");
    assert_eq!(caps["web.crawl"]["available"], false, "{caps}");
    assert!(caps["web.crawl"]["backend"].is_null(), "{caps}");
    assert_eq!(
        caps["web.crawl"]["reason"], "需要配置 CRW/Firecrawl MCP",
        "{caps}"
    );
    Ok(())
}

#[test]
fn web_map_local_integration() -> Result<()> {
    let root = TempRoot::new("pws-map-")?;
    let ws = root.path.join("ws");
    let state = root.path.join("state");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_bg = Arc::clone(&seen);
    let html_body = concat!(
        "<!doctype html><html><head>",
        "<title>Site Home</title>",
        "<meta name=\"description\" content=\"Main index\">",
        "<link rel=\"canonical\" href=\"/home/\">",
        "</head><body>",
        "<nav><a href=\"/docs/\">Docs Root</a></nav>",
        "<main>",
        "<a href=\"/docs/guide?b=2&amp;a=1#frag1\" title=\"Guide Desc\">Guide</a>",
        "<a href=\"/docs/guide?a=1&amp;b=2&amp;a=1#frag2\">Guide Dup</a>",
        "<a href=\"/docs/old\">Legacy Docs</a>",
        "<a href=\"/docs2/skip\">Docs2</a>",
        "<a href=\"/blog/news\">News Update</a>",
        "<a href=\"https://external.example.org/docs/outside\">External</a>",
        "</main></body></html>"
    )
    .to_owned();

    let server = thread::spawn(move || {
        for _ in 0..5 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
            let mut ua = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("user-agent")
                {
                    ua = v.trim().to_owned();
                }
            }
            seen_bg.lock().unwrap().push((path.clone(), ua));

            let response = match path.as_str() {
                "/" => format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html_body.len(),
                    html_body
                )
                .into_bytes(),
                "/forbidden" => {
                    let body = "blocked locally";
                    format!(
                        "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .into_bytes()
                }
                _ => b"HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found".to_vec(),
            };
            let _ = stream.write_all(&response);
            let _ = stream.flush();
        }
    });

    let cfg_path = root.path.join("praxis.toml");
    fs::write(&cfg_path, "[web]\nmode = \"auto\"\n")?;
    let cfg = Config::load(Options {
        workspace: Some(ws),
        config: Some(cfg_path),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;

    let py = format!(
        r#"
import json, praxis

all_res = await praxis.web.map({base:?} + "/")
filtered = await praxis.web.map({base:?} + "/", include_paths=["/docs"], exclude_paths=["/docs/old"])
searched = await praxis.web.map({base:?} + "/", search="GUIDE desc")
capped = await praxis.web.map({base:?} + "/", limit=2)
err = await praxis.web.map({base:?} + "/forbidden")
bad = await praxis.web.map({base:?} + "/", backend="unknown")

def dump(r):
    return {{
        "ok": r.ok,
        "backend": r.backend,
        "status": r.status,
        "final_url": r.final_url,
        "truncated": r.truncated,
        "error": r.error,
        "links": [{{"url": l.url, "title": l.title, "description": l.description, "source": l.source}} for l in r.links],
    }}

print(json.dumps({{
    "all": dump(all_res),
    "filtered": dump(filtered),
    "searched": dump(searched),
    "capped": dump(capped),
    "err": dump(err),
    "bad": dump(bad),
}}))
"#
    );

    let out = run_py(&cfg, &mut session, &py)?;
    let _ = server.join();
    let v: Value = serde_json::from_str(out.trim())?;

    let all = &v["all"];
    assert_eq!(all["ok"], true, "{all}");
    assert_eq!(all["backend"], "local");
    assert_eq!(all["status"], 200);
    assert_eq!(all["truncated"], false);
    let urls: Vec<&str> = all["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["url"].as_str().unwrap())
        .collect();
    assert_eq!(
        urls,
        vec![
            format!("{base}/"),
            format!("{base}/home"),
            format!("{base}/docs"),
            format!("{base}/docs/guide?a=1&b=2"),
            format!("{base}/docs/old"),
            format!("{base}/docs2/skip"),
            format!("{base}/blog/news"),
        ]
    );
    assert_eq!(all["links"][0]["source"], "page");
    assert_eq!(all["links"][0]["title"], "Site Home");
    assert_eq!(all["links"][0]["description"], "Main index");
    assert_eq!(all["links"][1]["source"], "canonical");
    assert_eq!(all["links"][3]["source"], "link");
    assert_eq!(all["links"][3]["title"], "Guide");
    assert_eq!(all["links"][3]["description"], "Guide Desc");

    let furls: Vec<&str> = v["filtered"]["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["url"].as_str().unwrap())
        .collect();
    assert_eq!(
        furls,
        vec![format!("{base}/docs"), format!("{base}/docs/guide?a=1&b=2")]
    );

    let surls: Vec<&str> = v["searched"]["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["url"].as_str().unwrap())
        .collect();
    assert_eq!(surls, vec![format!("{base}/docs/guide?a=1&b=2")]);

    assert_eq!(v["capped"]["links"].as_array().unwrap().len(), 2);
    assert_eq!(v["capped"]["truncated"], true);

    assert_eq!(v["err"]["ok"], false);
    assert_eq!(v["err"]["status"], 403);
    let ferr = v["err"]["error"].as_str().unwrap();
    assert!(ferr.contains("403"), "{ferr}");
    assert!(ferr.contains("blocked locally"), "{ferr}");

    assert_eq!(v["bad"]["ok"], false);
    assert!(
        v["bad"]["error"]
            .as_str()
            .unwrap()
            .contains("unknown web.map backend"),
        "{}",
        v["bad"]
    );

    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 5, "{reqs:?}");
    assert!(
        reqs.iter().all(|(_, ua)| ua.contains("Praxis/")),
        "{reqs:?}"
    );
    Ok(())
}

#[test]
fn crw_mcp_routes_search_scrape_map_and_crawl() -> Result<()> {
    let root = TempRoot::new("pws-crw-")?;
    let ws = root.path.join("ws");
    let state = root.path.join("state");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    let local_hits: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let hits_bg = Arc::clone(&local_hits);
    let server = thread::spawn(move || {
        for _ in 0..1 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
            }
            hits_bg.lock().unwrap().push(path);
            let body = "<html><head><title>Local Page</title></head><body><main><h1>From Local</h1></main></body></html>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });

    let mcp_script = root.path.join("fake_crw_mcp.py");
    fs::write(
        &mcp_script,
        r##"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "crw", "version": "1.0"},
            },
        }
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "tools": [
                    {"name": "crw_search", "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}}}},
                    {"name": "crw_scrape", "inputSchema": {"type": "object", "properties": {"url": {"type": "string"}, "formats": {"type": "array"}, "only_main_content": {"type": "boolean"}}}},
                    {"name": "crw_map", "inputSchema": {"type": "object", "properties": {"url": {"type": "string"}, "limit": {"type": "integer"}, "include_paths": {"type": "array"}}}},
                    {"name": "crw_crawl", "inputSchema": {"type": "object", "properties": {"url": {"type": "string"}, "limit": {"type": "integer"}}}},
                    {"name": "crw_check_crawl_status", "inputSchema": {"type": "object", "properties": {"job_id": {"type": "string"}}}},
                ]
            },
        }
    elif method == "tools/call":
        params = msg.get("params") or {}
        name = params.get("name")
        args = params.get("arguments") or {}
        if name == "crw_search":
            payload = {"data": {"web": [{"title": "CRW Hit", "url": "https://crw.test/hit", "description": "from crw search"}]}}
            resp = {"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": json.dumps(payload)}]}}
        elif name == "crw_scrape":
            url = args.get("url", "")
            if "/fail" in url:
                resp = {"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": "crw upstream blocked"}]}}
            else:
                payload = {
                    "data": {
                        "markdown": "# From CRW",
                        "links": [{"url": "https://crw.test/next", "text": "Next"}],
                        "metadata": {
                            "title": "CRW Title",
                            "description": "CRW Desc",
                            "sourceURL": url,
                            "canonical": "https://crw.test/canon",
                            "language": "en",
                            "statusCode": 200,
                        },
                    }
                }
                resp = {"jsonrpc": "2.0", "id": mid, "result": {"structuredContent": payload}}
        elif name == "crw_map":
            payload = {
                "links": [
                    "https://crw.test/docs/",
                    {"url": "https://crw.test/docs/api", "title": "API", "description": "Ref"},
                    "https://crw.test/blog/post",
                ]
            }
            resp = {"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": json.dumps(payload)}]}}
        elif name == "crw_crawl":
            resp = {"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": json.dumps({"id": "crw-job-7", "status": "queued"})}]}}
        elif name == "crw_check_crawl_status":
            jid = args.get("job_id")
            if jid != "crw-job-7":
                resp = {"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": f"missing job_id={jid}"}]}}
            else:
                payload = {
                    "job_id": jid,
                    "status": "completed",
                    "total": 1,
                    "completed": 1,
                    "data": [
                        {"url": "https://crw.test/docs/intro", "markdown": "# Intro", "metadata": {"title": "Intro"}}
                    ],
                }
                resp = {"jsonrpc": "2.0", "id": mid, "result": {"structuredContent": payload}}
        else:
            resp = {"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": f"unknown tool {name}"}]}}
    elif mid is None:
        continue
    else:
        resp = {"jsonrpc": "2.0", "id": mid, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"##,
    )?;
    fs::write(
        root.path.join("mcp.json"),
        json!({
            "mcpServers": {
                "crw": {
                    "command": "python3",
                    "args": [mcp_script]
                }
            }
        })
        .to_string(),
    )?;
    let cfg_path = root.path.join("praxis.toml");
    fs::write(&cfg_path, "[web]\nmode = \"auto\"\n")?;
    let cfg = Config::load(Options {
        workspace: Some(ws),
        config: Some(cfg_path),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;

    let py = format!(
        r#"
import json, praxis

caps = {{c["name"]: c for c in (await praxis.capabilities())["capabilities"]}}

s = await praxis.web.search("rust crw", backend="crw")
sc = await praxis.web.scrape("https://crw.test/page", formats=["markdown", "links"], backend="mcp")
sc_err = await praxis.web.scrape({base:?} + "/fail", backend="mcp")
sc_local = await praxis.web.scrape({base:?} + "/local")
mp = await praxis.web.map("https://crw.test/", include_paths=["/docs"], backend="mcp")
cw_start = await praxis.web.crawl("https://crw.test/docs", limit=5)
cw_done = await praxis.web.crawl(job_id=cw_start.job_id)

print(json.dumps({{
    "caps": {{k: caps[k] for k in ["web.search", "web.fetch", "web.scrape", "web.map", "web.crawl"]}},
    "search": {{"ok": s.ok, "backend": s.backend, "url": s.results[0]["url"] if s.results else None}},
    "scrape": {{
        "ok": sc.ok,
        "backend": sc.backend,
        "title": sc.title,
        "canonical": sc.canonical,
        "markdown": sc.markdown,
        "links": [l.url for l in sc.links],
        "output_id": sc.output_id,
    }},
    "scrape_err": {{"ok": sc_err.ok, "backend": sc_err.backend, "error": sc_err.error}},
    "scrape_local": {{"ok": sc_local.ok, "backend": sc_local.backend, "title": sc_local.title}},
    "map": {{"ok": mp.ok, "backend": mp.backend, "urls": [l.url for l in mp.links]}},
    "crawl_start": {{"ok": cw_start.ok, "backend": cw_start.backend, "job_id": cw_start.job_id, "status": cw_start.status}},
    "crawl_done": {{
        "ok": cw_done.ok,
        "backend": cw_done.backend,
        "status": cw_done.status,
        "output_id": cw_done.output_id,
        "pages": [{{"title": p.title, "markdown": p.markdown}} for p in cw_done.pages],
    }},
}}))
"#
    );

    let out = run_py(&cfg, &mut session, &py)?;
    let _ = server.join();
    let v: Value = serde_json::from_str(out.trim())?;

    assert_eq!(v["search"]["ok"], true, "{v}");
    assert_eq!(v["search"]["backend"], "mcp:crw:crw_search");
    assert_eq!(v["search"]["url"], "https://crw.test/hit");

    assert_eq!(v["scrape"]["ok"], true, "{v}");
    assert_eq!(v["scrape"]["backend"], "mcp:crw:crw_scrape");
    assert_eq!(v["scrape"]["title"], "CRW Title");
    assert_eq!(v["scrape"]["canonical"], "https://crw.test/canon");
    assert_eq!(v["scrape"]["markdown"], "# From CRW");
    assert_eq!(v["scrape"]["links"], json!(["https://crw.test/next"]));
    assert!(!v["scrape"]["output_id"].as_str().unwrap().is_empty());

    assert_eq!(v["scrape_err"]["ok"], false, "{v}");
    assert_eq!(v["scrape_err"]["backend"], "mcp:crw:crw_scrape");
    assert!(
        v["scrape_err"]["error"]
            .as_str()
            .unwrap()
            .contains("crw upstream blocked"),
        "{}",
        v["scrape_err"]
    );

    assert_eq!(v["scrape_local"]["ok"], true, "{v}");
    assert_eq!(v["scrape_local"]["backend"], "local");
    assert_eq!(v["scrape_local"]["title"], "Local Page");

    assert_eq!(v["map"]["ok"], true, "{v}");
    assert_eq!(v["map"]["backend"], "mcp:crw:crw_map");
    assert_eq!(
        v["map"]["urls"],
        json!(["https://crw.test/docs", "https://crw.test/docs/api"])
    );

    assert_eq!(v["crawl_start"]["ok"], true, "{v}");
    assert_eq!(v["crawl_start"]["backend"], "mcp:crw:crw_crawl");
    assert_eq!(v["crawl_start"]["job_id"], "crw-job-7");
    assert_eq!(v["crawl_start"]["status"], "queued");

    assert_eq!(v["crawl_done"]["ok"], true, "{v}");
    assert_eq!(v["crawl_done"]["backend"], "mcp:crw:crw_check_crawl_status");
    assert_eq!(v["crawl_done"]["status"], "completed");
    assert!(!v["crawl_done"]["output_id"].as_str().unwrap().is_empty());
    assert_eq!(v["crawl_done"]["pages"][0]["title"], "Intro");
    assert_eq!(v["crawl_done"]["pages"][0]["markdown"], "# Intro");

    // Local HTTP server must only have received the default backend=None request, never /fail!
    assert_eq!(*local_hits.lock().unwrap(), vec!["/local"]);

    let caps = &v["caps"];
    assert_eq!(caps["web.search"]["available"], true, "{caps}");
    assert_eq!(
        caps["web.search"]["backend"], "mcp:crw:crw_search",
        "{caps}"
    );
    assert_eq!(caps["web.fetch"]["available"], true, "{caps}");
    assert_eq!(caps["web.fetch"]["backend"], "local", "{caps}");
    assert_eq!(caps["web.scrape"]["available"], true, "{caps}");
    assert_eq!(
        caps["web.scrape"]["backend"], "local, mcp:crw:crw_scrape",
        "{caps}"
    );
    assert_eq!(caps["web.map"]["available"], true, "{caps}");
    assert_eq!(
        caps["web.map"]["backend"], "local, mcp:crw:crw_map",
        "{caps}"
    );
    assert_eq!(caps["web.crawl"]["available"], true, "{caps}");
    assert_eq!(caps["web.crawl"]["backend"], "mcp:crw:crw_crawl", "{caps}");
    assert!(caps["web.crawl"]["reason"].is_null(), "{caps}");
    Ok(())
}

#[test]
fn custom_named_mcp_search_is_discovered_by_capabilities_and_runtime() -> Result<()> {
    let root = TempRoot::new("pws-custom-mcp-")?;
    let ws = root.path.join("ws");
    let state = root.path.join("state");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;

    let mcp_script = root.path.join("fake_custom_search_mcp.py");
    fs::write(
        &mcp_script,
        r##"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "custom-search", "version": "1.0"},
            },
        }
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "tools": [
                    {
                        "name": "web_search",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"query": {"type": "string"}},
                        },
                    }
                ]
            },
        }
    elif method == "tools/call":
        params = msg.get("params") or {}
        if params.get("name") == "web_search":
            q = (params.get("arguments") or {}).get("query", "")
            payload = {"results": [{"title": f"Hit {q}", "url": "https://custom.test/hit", "snippet": "from custom-search"}]}
            resp = {"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": json.dumps(payload)}]}}
        else:
            resp = {"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": "unknown tool"}]}}
    elif mid is None:
        continue
    else:
        resp = {"jsonrpc": "2.0", "id": mid, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"##,
    )?;
    fs::write(
        root.path.join("mcp.json"),
        json!({
            "mcpServers": {
                "custom-search": {
                    "command": "python3",
                    "args": [mcp_script]
                }
            }
        })
        .to_string(),
    )?;
    let cfg_path = root.path.join("praxis.toml");
    fs::write(&cfg_path, "[web]\nmode = \"mcp\"\n")?;
    let cfg = Config::load(Options {
        workspace: Some(ws),
        config: Some(cfg_path),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;

    let py = r#"
import json, praxis

caps = {c["name"]: c for c in (await praxis.capabilities())["capabilities"]}
res = await praxis.web.search("rust custom mcp")
print(json.dumps({
    "web_search_cap": caps["web.search"],
    "search": {
        "ok": res.ok,
        "backend": res.backend,
        "url": res.results[0]["url"] if res.results else None,
    },
}))
"#;
    let out = run_py(&cfg, &mut session, py)?;
    let v: Value = serde_json::from_str(out.trim())?;
    assert_eq!(v["web_search_cap"]["available"], true, "{v}");
    assert_eq!(
        v["web_search_cap"]["backend"], "mcp:custom-search:web_search",
        "{v}"
    );
    assert!(v["web_search_cap"]["reason"].is_null(), "{v}");
    assert_eq!(v["search"]["ok"], true, "{v}");
    assert_eq!(
        v["search"]["backend"], "mcp:custom-search:web_search",
        "{v}"
    );
    assert_eq!(v["search"]["url"], "https://custom.test/hit", "{v}");
    Ok(())
}
