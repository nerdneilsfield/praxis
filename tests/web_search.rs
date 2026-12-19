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
