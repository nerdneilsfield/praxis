//! Final integrated acceptance test covering the cross-component mainlines:
//! parent -> two child agents (ok + long error tail) -> tail inspection ->
//! progress + managed persistent job -> TUI exit -> Bridge read/history/watch
//! -> release -> single shared J2+W2 wake -> PNG + CSV publish -> search,
//! unread cursor, portable export preview, 80x24 light -> 180x40 PTY views,
//! and the Bridge stop branch with process-group cleanup.

mod common;

use base64::{Engine, engine::general_purpose::STANDARD};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use praxis::{
    Result, TurnOp, config, daemon,
    rpc::{
        build_id,
        client::RpcClient,
        types::{
            ArtifactReadResult, ArtifactsGetParams, ArtifactsListParams, ArtifactsListResult,
            ArtifactsReadParams, JobInfo, JobsGetParams, JobsListParams, JobsListResult,
            JobsReadParams, JobsReadResult, JobsStopParams, Origin, SearchScope,
            SessionExportParams, SessionExportResult, SessionHistoryParams, SessionHistoryResult,
            SessionImportPreviewParams, SessionImportPreviewResult, SessionNotification,
            SessionSearchParams, SessionSearchResult, SessionWatchesParams, SessionWatchesResult,
            SessionsListParams, SessionsListResult, TurnStartParams, TurnStartResult,
        },
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

struct TempDir {
    path: PathBuf,
    _dir: tempfile::TempDir,
}

impl TempDir {
    fn new() -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("prx-accept-")
            .tempdir_in("/tmp")?;
        Ok(Self {
            path: dir.path().to_path_buf(),
            _dir: dir,
        })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        common::stop_daemons(&self.path);
    }
}

struct DaemonGuard {
    state: PathBuf,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        common::stop_daemons(&self.state);
    }
}

type Router = dyn Fn(&str, usize) -> Value + Send + Sync + 'static;

struct RoutingGateway {
    addr: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    requests: Arc<AtomicUsize>,
    log: Arc<Mutex<Vec<String>>>,
}

impl RoutingGateway {
    fn start(router: impl Fn(&str, usize) -> Value + Send + Sync + 'static) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = format!("http://{}/v1", listener.local_addr()?);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let requests = Arc::new(AtomicUsize::new(0));
        let req_bg = Arc::clone(&requests);
        let log = Arc::new(Mutex::new(Vec::new()));
        let log_bg = Arc::clone(&log);
        let router: Arc<Router> = Arc::new(router);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let router = Arc::clone(&router);
                        let req_bg = Arc::clone(&req_bg);
                        let log_bg = Arc::clone(&log_bg);
                        thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = serve_routed(stream, router, req_bg, log_bg);
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            addr,
            stop,
            handle: Some(handle),
            requests,
            log,
        })
    }

    fn base_url(&self) -> String {
        self.addr.clone()
    }

    fn request_count(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    fn request_summary(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl Drop for RoutingGateway {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve_routed(
    mut stream: TcpStream,
    router: Arc<Router>,
    requests: Arc<AtomicUsize>,
    log: Arc<Mutex<Vec<String>>>,
) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    let mut length = 0usize;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let text = line.trim_end();
        if text.is_empty() {
            break;
        }
        if let Some((name, value)) = text.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse()?;
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    let raw = String::from_utf8_lossy(&body).into_owned();
    let idx = requests.fetch_add(1, Ordering::SeqCst) + 1;
    let snippet: String = raw.chars().take(120).collect();
    let has_must_not_wake = raw.contains("MUST_NOT_WAKE");
    log.lock().unwrap().push(format!(
        "#{idx}: len={} must_not_wake={has_must_not_wake} {snippet}",
        raw.len()
    ));
    let output = router(&raw, idx);

    let mut sse = String::new();
    let text = common::text(&output);
    if !text.is_empty() {
        sse.push_str(&common::text_delta(&text));
    }
    sse.push_str(&common::completed("accept-test", &output, None));
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        sse.len(),
        sse
    )?;
    stream.flush()?;
    Ok(())
}

fn tool_call(id: &str, code: &str) -> Value {
    json!([{
        "type": "function_call",
        "name": "python",
        "call_id": id,
        "arguments": json!({"code": code}).to_string()
    }])
}

fn answer(text: &str) -> Value {
    json!([{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}]
    }])
}

fn setup_daemon(
    root: &Path,
    base_url: &str,
) -> Result<(PathBuf, PathBuf, PathBuf, PathBuf, DaemonGuard)> {
    let home = root.join("home");
    let workspace = root.join("ws");
    let state = root.join("state");
    for dir in [&home, &workspace, &state] {
        fs::create_dir_all(dir)?;
    }
    let config_path = root.join("config.toml");
    fs::write(
        &config_path,
        format!(
            "[model]\nname = \"accept-test\"\nbase_url = \"{base_url}\"\n\
             [execution]\nenv_exclude = ['CARGO_PKG_*']\nresult_bytes = 2048\n\
             [tui]\ntheme = \"light\"\n\
             [[remote]]\nchannel = \"feishu\"\nuser = \"bridge_ctrl\"\nallow = [\"read\", \"message\", \"control\"]\n\
             [[remote]]\nchannel = \"feishu\"\nuser = \"bridge_ro\"\nallow = [\"read\"]\n"
        ),
    )?;
    config::set_project_trust(&state, &workspace, true)?;
    let output = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .env("HOME", &home)
        .env("PRAXIS_API_KEY", "accept-test-key")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .arg("--state-dir")
        .arg(&state)
        .arg("--config")
        .arg(&config_path)
        .args(["daemon", "start"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "daemon start failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let sock = daemon::socket_path(&state);
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::os::unix::net::UnixStream::connect(&sock).is_err() {
        if Instant::now() >= deadline {
            return Err("daemon socket did not appear".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok((
        home,
        workspace,
        state.clone(),
        config_path,
        DaemonGuard { state },
    ))
}

async fn wait_turn_finished(
    sub: &mut jsonrpsee::core::client::Subscription<SessionNotification>,
    expected_turn: &str,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let item = tokio::time::timeout_at(deadline, sub.next())
            .await?
            .ok_or("subscription ended early")??;
        if let SessionNotification::Event { turn_id, kind, .. } = item
            && turn_id == expected_turn
            && matches!(
                kind.as_str(),
                "turn_finished" | "turn_failed" | "turn_cancelled"
            )
        {
            return Ok(());
        }
    }
}

fn capture_tui_frame(
    home: &Path,
    workspace: &Path,
    state: &Path,
    config_path: &Path,
    session_id: &str,
    cols: u16,
    rows: u16,
    slash: &str,
    expect: &str,
) -> Result<String> {
    let pair = native_pty_system().openpty(PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_praxis"));
    cmd.env_clear();
    cmd.env("HOME", home);
    cmd.env("TERM", "xterm-256color");
    cmd.env("LANG", "en_US.UTF-8");
    cmd.env("SSH_CONNECTION", "isolated-pty");
    cmd.env("PRAXIS_API_KEY", "accept-test-key");
    cmd.cwd(workspace);
    cmd.args([
        "--config",
        &config_path.display().to_string(),
        "--state-dir",
        &state.display().to_string(),
        "--session",
        session_id,
    ]);
    let mut child = pair.slave.spawn_command(cmd)?;
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            if tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut parser = vt100::Parser::new(
        std::num::NonZero::new(rows).unwrap(),
        std::num::NonZero::new(cols).unwrap(),
        200,
    );
    let mut queries = Vec::new();
    let mut pump = |parser: &mut vt100::Parser, writer: &mut Box<dyn Write + Send>| -> String {
        for chunk in rx.try_iter() {
            parser.process(&chunk);
            queries.extend_from_slice(&chunk);
            let mut asked = |q: &[u8]| {
                if let Some(pos) = queries.windows(q.len()).position(|w| w == q) {
                    queries.drain(..pos + q.len());
                    true
                } else {
                    false
                }
            };
            if asked(b"\x1b[6n") {
                let (r, c) = parser.screen().cursor_position();
                let _ = write!(writer, "\x1b[{};{}R", r + 1, c + 1);
            }
            if asked(b"\x1b[c") {
                let _ = writer.write_all(b"\x1b[?62;c");
            }
            let _ = writer.flush();
            let keep = queries.len().saturating_sub(8);
            queries.drain(..keep);
        }
        let screen = parser.screen();
        (0..rows)
            .map(|r| screen.contents_between(r, 0, r, cols).trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut sent_slash = false;
    let frame = loop {
        let text = pump(&mut parser, &mut writer);
        if !sent_slash && !text.trim().is_empty() && !text.contains("连接中") {
            let _ = write!(writer, "{slash}\r");
            let _ = writer.flush();
            sent_slash = true;
        }
        if sent_slash && text.contains(expect) {
            break text;
        }
        if Instant::now() >= deadline {
            let _ = writer.write_all(b"\x11");
            let _ = writer.flush();
            let _ = child.kill();
            return Err(format!(
                "timed out waiting for {expect:?} at {cols}x{rows}; last screen:\n{text}"
            )
            .into());
        }
        thread::sleep(Duration::from_millis(25));
    };
    let _ = writer.write_all(b"q\x11");
    let _ = writer.flush();
    let exit_deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait()?.is_none() && Instant::now() < exit_deadline {
        let _ = pump(&mut parser, &mut writer);
        thread::sleep(Duration::from_millis(20));
    }
    if child.try_wait()?.is_none() {
        let _ = child.kill();
    }
    Ok(frame)
}

#[tokio::test]
async fn final_acceptance_mainline_and_stop_branch() -> Result<()> {
    let mut png_bytes = Vec::new();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([20, 120, 200, 255])).write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )?;
    let png_b64 = STANDARD.encode(&png_bytes);
    let csv_bytes = b"metric,val\nacc,0.99\n";
    let png_b64_router = png_b64.clone();

    let job_id_cell: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let job_id_router = Arc::clone(&job_id_cell);
    let gateway = RoutingGateway::start(move |body, _idx| {
        if body.contains("ACCEPT_MAINLINE_PROMPT") {
            if body.contains("持久作业 accept-job") {
                if body.contains("PUBLISHED_OK") {
                    return answer("mainline-complete");
                }
                let jid = job_id_router.lock().unwrap().clone().unwrap_or_default();
                return tool_call(
                    "wake-publish",
                    &format!(
                        "j = await praxis.jobs.get({jid:?})\n\
                         chunk = await j.read()\n\
                         assert 'finished' in chunk.text, chunk\n\
                         pub = await praxis.publish('acceptance-bundle', text='final summary', files=[(__import__('base64').b64decode({png_b64_router:?}), 'plot.png'), (b'metric,val\\nacc,0.99\\n', 'metrics.csv')])\n\
                         print('PUBLISHED_OK', pub.id)\n"
                    ),
                );
            }
            if body.contains("PARENT_SETUP_OK") {
                return answer("parent-waiting-job");
            }
            return tool_call(
                "parent-setup",
                "ok_agent = await praxis.spawn('CHILD_OK_TASK', name='ok-worker', notify=False)\n\
                 fail_agent = await praxis.spawn('CHILD_FAIL_TASK', name='fail-worker', notify=False)\n\
                 ok_res = await ok_agent.wait(timeout=15)\n\
                 fail_res = await fail_agent.wait(timeout=15)\n\
                 hist = await praxis.session(fail_agent.id).history(limit=20)\n\
                 tail_seen = any('ROOT_CAUSE: missing_index_42' in str(e) for e in hist)\n\
                 await praxis.progress('running managed job', current=1, total=2, key='exp')\n\
                 j = await praxis.jobs.start('printf \"ready\\n\"; while [ ! -f release_accept ]; do sleep 0.05; done; printf \"finished\\n\"', name='accept-job', wake=True)\n\
                 wid = await praxis.self.watch(on=['job_exited'], wake=True, once=True, source_id=j.id, prompt='AFTER_JOB_WAKE')\n\
                 print('PARENT_SETUP_OK', ok_agent.id, fail_agent.id, j.id, wid, tail_seen, ok_res)\n",
            );
        }
        if body.contains("ACCEPT_STOP_BRANCH") {
            if body.contains("STOP_JOB_STARTED") {
                return answer("stop-job-waiting");
            }
            return tool_call(
                "stop-setup",
                "j = await praxis.jobs.start('printf \"started\\n\"; sleep 60 & echo $! > child.pid; wait', name='stop-job', wake=True)\n\
                 w_wake = await praxis.self.watch(on=['job_exited'], wake=True, once=True, source_id=j.id, prompt='MUST_NOT_WAKE')\n\
                 await praxis.self.watch(on=['job_exited'], wake=True, once=True, prompt='NEXT_JOB')\n\
                 w_note = await praxis.self.watch(on=['job_exited'], wake=False, once=False, source_id=j.id, prompt='STOP_NOTICE')\n\
                 print('STOP_JOB_STARTED', j.id, w_wake, w_note)\n",
            );
        }
        if body.contains("CHILD_OK_TASK") {
            return answer("child-ok-summary");
        }
        if body.contains("CHILD_FAIL_TASK") {
            if body.contains("ROOT_CAUSE: missing_index_42") {
                return answer("child-fail-summary");
            }
            return tool_call(
                "fail-log",
                "for i in range(30):\n    print(f'trace line {i}')\nprint('ROOT_CAUSE: missing_index_42')\nraise SystemExit(1)\n",
            );
        }
        answer("fallback-unexpected")
    })?;

    let root = TempDir::new()?;
    let (home, workspace, state, config_path, _guard) =
        setup_daemon(&root.path, &gateway.base_url())?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();
    let sock = daemon::socket_path(&state);
    let client = RpcClient::connect_unix(
        &sock,
        "praxis-accept-local",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let bridge_ctrl = Origin {
        channel: "feishu".into(),
        user: "bridge_ctrl".into(),
    };
    let bridge_ro = Origin {
        channel: "feishu".into(),
        user: "bridge_ro".into(),
    };

    // 1. Start mainline parent turn.
    let t1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("ACCEPT_MAINLINE_PROMPT".into()),
                session_id: None,
                model: Some("accept-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let parent_id = t1.session_id.clone();
    let mut parent_sub = client.subscribe_session(&parent_id, 0).await?;
    wait_turn_finished(&mut parent_sub, &t1.turn_id).await?;

    let hist1: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: parent_id.clone(),
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    let setup_event = hist1
        .events
        .iter()
        .find(|e| {
            e.kind == "execution_finished" && e.payload.to_string().contains("PARENT_SETUP_OK")
        })
        .ok_or("missing PARENT_SETUP_OK execution_finished")?;
    let out_raw: Value = serde_json::from_str(setup_event.payload["output"].as_str().unwrap())?;
    let setup_line = out_raw["output"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.starts_with("PARENT_SETUP_OK "))
        .ok_or_else(|| format!("missing PARENT_SETUP_OK line in {out_raw}"))?;
    let cols: Vec<&str> = setup_line.split_whitespace().collect();
    let ok_child_id = cols[1].to_owned();
    let fail_child_id = cols[2].to_owned();
    let job_id = cols[3].to_owned();
    let wake_watch_id = cols[4].to_owned();
    assert_eq!(
        cols[5], "True",
        "parent did not see fail child tail: {setup_line}"
    );
    *job_id_cell.lock().unwrap() = Some(job_id.clone());

    // Drop local client (simulating closing 80-col TUI) after verifying 80x24 light PTY renders /jobs.
    drop(parent_sub);
    drop(client);
    let frame_80 = capture_tui_frame(
        &home,
        &workspace,
        &state,
        &config_path,
        &parent_id,
        80,
        24,
        "/jobs",
        "accept-job",
    )?;

    // 2. Bridge client inspects the SAME running job, opens history without interruption, checks auth boundary.
    let bridge = RpcClient::connect_unix(
        &sock,
        "praxis-accept-bridge",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let bridge_jobs: JobsListResult = bridge
        .request(
            "jobs/list",
            JobsListParams {
                session_id: Some(parent_id.clone()),
                state: None,
                caller: None,
                origin: Some(bridge_ctrl.clone()),
            },
        )
        .await?;
    let b_job = bridge_jobs
        .jobs
        .iter()
        .find(|j| j.id == job_id)
        .ok_or("bridge could not find job")?;
    assert_eq!(b_job.state, "running");

    let b_read: JobsReadResult = bridge
        .request(
            "jobs/read",
            JobsReadParams {
                job_id: job_id.clone(),
                offset: 0,
                limit: Some(4096),
                tail_bytes: None,
                caller: None,
                origin: Some(bridge_ctrl.clone()),
            },
        )
        .await?;
    assert!(b_read.text.contains("ready"), "{b_read:?}");

    let b_hist: SessionHistoryResult = bridge
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: parent_id.clone(),
                after: 0,
                limit: None,
                origin: Some(bridge_ctrl.clone()),
            },
        )
        .await?;
    assert!(!b_hist.events.is_empty());

    // Read-only Bridge origin must be denied jobs/stop.
    let denied_stop = bridge
        .request::<_, JobInfo>(
            "jobs/stop",
            JobsStopParams {
                job_id: job_id.clone(),
                stopped_by: Some("bridge_ro".into()),
                caller: None,
                origin: Some(bridge_ro),
            },
        )
        .await;
    assert!(denied_stop.is_err(), "read-only bridge must not stop job");

    // 3. Release managed job -> verify single shared J2+W2 wake + PNG/CSV publish.
    fs::write(workspace.join("release_accept"), "go\n")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let _final_hist = loop {
        let hist: SessionHistoryResult = bridge
            .request(
                "session/history",
                SessionHistoryParams {
                    session_id: parent_id.clone(),
                    after: 0,
                    limit: None,
                    origin: Some(bridge_ctrl.clone()),
                },
            )
            .await?;
        let turns_done = hist
            .events
            .iter()
            .filter(|e| e.kind == "turn_finished")
            .count();
        if turns_done >= 2 {
            break hist;
        }
        if Instant::now() >= deadline {
            return Err(
                format!("timed out waiting for single wake turn; turns_done={turns_done}").into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    // Allow >2 scheduler ticks to confirm no duplicate wake follows.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let final_hist: SessionHistoryResult = bridge
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: parent_id.clone(),
                after: 0,
                limit: None,
                origin: Some(bridge_ctrl.clone()),
            },
        )
        .await?;
    let parent_turn_starts = final_hist
        .events
        .iter()
        .filter(|e| e.kind == "turn_started")
        .count();
    let parent_job_queued: Vec<_> = final_hist
        .events
        .iter()
        .filter(|e| {
            e.kind == "inbox_queued"
                && e.payload["from"]
                    .as_str()
                    .is_some_and(|f| f.starts_with("job:") || f.starts_with("watch:"))
        })
        .collect();
    let child_notify_queued = final_hist
        .events
        .iter()
        .filter(|e| {
            e.kind == "inbox_queued"
                && e.payload["from"]
                    .as_str()
                    .is_some_and(|f| f == ok_child_id || f == fail_child_id)
        })
        .count();
    assert_eq!(
        parent_turn_starts, 2,
        "expected initial + 1 shared wake turn"
    );
    assert_eq!(
        parent_job_queued.len(),
        1,
        "expected exactly 1 job/watch inbox_queued for J2+W2: {parent_job_queued:?}"
    );
    assert!(
        parent_job_queued[0].payload["text"]
            .as_str()
            .is_some_and(|t| t.contains("AFTER_JOB_WAKE") && t.contains("praxis.jobs.get")),
        "{:?}",
        parent_job_queued[0]
    );
    let published_count = final_hist
        .events
        .iter()
        .filter(|e| e.kind == "result_published")
        .count();
    assert_eq!(
        published_count,
        1,
        "events={:?}",
        final_hist
            .events
            .iter()
            .filter(|e| e.kind == "execution_finished" || e.kind == "result_published")
            .map(|e| (&e.kind, &e.payload))
            .collect::<Vec<_>>()
    );

    let done_job: JobInfo = bridge
        .request(
            "jobs/get",
            JobsGetParams {
                job_id: job_id.clone(),
                session_id: Some(parent_id.clone()),
                caller: None,
                origin: Some(bridge_ctrl.clone()),
            },
        )
        .await?;
    assert_eq!(done_job.state, "succeeded");
    assert_eq!(done_job.exit_code, Some(0));
    assert_eq!(done_job.wake_seq, Some(parent_job_queued[0].seq));
    let _ = child_notify_queued;

    let watches_after: SessionWatchesResult = bridge
        .request(
            "session/watches",
            SessionWatchesParams {
                session_id: parent_id.clone(),
                origin: Some(bridge_ctrl.clone()),
            },
        )
        .await?;
    assert!(
        !watches_after.watches.iter().any(|w| w.id == wake_watch_id),
        "once wake watch must be deleted"
    );

    // 4. Return as fresh local client (simulating 180-col TUI): search, verify PNG & CSV bytes, unread cursor, R2 export preview.
    let back = RpcClient::connect_unix(
        &sock,
        "praxis-accept-return",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let hits: SessionSearchResult = back
        .request(
            "session/search",
            SessionSearchParams {
                query: "mainline-complete".into(),
                scope: SearchScope {
                    session_id: Some(parent_id.clone()),
                    project: None,
                },
                kinds: None,
                before: None,
                limit: Some(10),
                origin: None,
            },
        )
        .await?;
    assert!(!hits.items.is_empty(), "search must find reply");

    let arts: ArtifactsListResult = back
        .request(
            "artifacts/list",
            ArtifactsListParams {
                session_id: parent_id.clone(),
                turn_id: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    let png_art = arts
        .artifacts
        .iter()
        .find(|a| a.name.as_deref() == Some("plot.png"))
        .ok_or("missing plot.png")?;
    let csv_art = arts
        .artifacts
        .iter()
        .find(|a| a.name.as_deref() == Some("metrics.csv"))
        .ok_or("missing metrics.csv")?;
    let _png_meta: praxis::rpc::types::ArtifactInfo = back
        .request(
            "artifacts/get",
            ArtifactsGetParams {
                reference: png_art.id.clone(),
                session_id: Some(parent_id.clone()),
                caller: None,
                origin: None,
            },
        )
        .await?;
    let png_read: ArtifactReadResult = back
        .request(
            "artifacts/read",
            ArtifactsReadParams {
                reference: png_art.id.clone(),
                session_id: Some(parent_id.clone()),
                offset: 0,
                limit: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(STANDARD.decode(&png_read.data)?, png_bytes);
    let csv_read: ArtifactReadResult = back
        .request(
            "artifacts/read",
            ArtifactsReadParams {
                reference: csv_art.id.clone(),
                session_id: Some(parent_id.clone()),
                offset: 0,
                limit: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(STANDARD.decode(&csv_read.data)?, csv_bytes);

    let list_before_read: SessionsListResult = back
        .request(
            "sessions/list",
            SessionsListParams {
                workspace: Some(ws_str.clone()),
                ..Default::default()
            },
        )
        .await?;
    let parent_summary = list_before_read
        .sessions
        .iter()
        .find(|s| s.session_id == parent_id)
        .ok_or("parent missing from sessions/list")?;
    let unread_before = parent_summary.unread_count;
    let _: Value = back
        .request(
            "session/markRead",
            json!({"session_id": parent_id, "through_seq": final_hist.events.last().unwrap().seq}),
        )
        .await?;
    let list_after_read: SessionsListResult = back
        .request(
            "sessions/list",
            SessionsListParams {
                workspace: Some(ws_str.clone()),
                ..Default::default()
            },
        )
        .await?;
    let unread_after = list_after_read
        .sessions
        .iter()
        .find(|s| s.session_id == parent_id)
        .ok_or("parent missing after markRead")?
        .unread_count;
    assert_eq!(unread_after, 0);

    let frame_180 = capture_tui_frame(
        &home,
        &workspace,
        &state,
        &config_path,
        &parent_id,
        180,
        40,
        "/artifacts",
        "metrics.csv",
    )?;

    // Portable R2 export + preview check of the accepted session.
    let bundle_path = root.path.join("accept_export.json");
    let exp: SessionExportResult = back
        .request(
            "session/export",
            SessionExportParams {
                session_id: parent_id.clone(),
                output: bundle_path.display().to_string(),
                include_artifacts: true,
                through_turn: None,
                workspace: Some(ws_str.clone()),
                origin: None,
            },
        )
        .await?;
    let preview: SessionImportPreviewResult = back
        .request(
            "session/importPreview",
            SessionImportPreviewParams {
                source: bundle_path.display().to_string(),
                workspace: ws_str.clone(),
                origin: None,
            },
        )
        .await?;
    assert_eq!(preview.session_count, 1);
    assert!(preview.included_artifacts >= 2);

    // 5. Stop branch: Bridge stops running job; process group dies, J2 wake skipped, W2 notify-only fires once.
    let ts: TurnStartResult = back
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("ACCEPT_STOP_BRANCH".into()),
                session_id: None,
                model: Some("accept-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let stop_session = ts.session_id.clone();
    let mut stop_sub = back.subscribe_session(&stop_session, 0).await?;
    wait_turn_finished(&mut stop_sub, &ts.turn_id).await?;
    let stop_hist1: SessionHistoryResult = back
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: stop_session.clone(),
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    let stop_ev = stop_hist1
        .events
        .iter()
        .find(|e| {
            e.kind == "execution_finished" && e.payload.to_string().contains("STOP_JOB_STARTED")
        })
        .ok_or("missing STOP_JOB_STARTED")?;
    let stop_raw: Value = serde_json::from_str(stop_ev.payload["output"].as_str().unwrap())?;
    let stop_line = stop_raw["output"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.starts_with("STOP_JOB_STARTED "))
        .ok_or_else(|| format!("missing STOP_JOB_STARTED line in {stop_raw}"))?;
    let stop_job_id = stop_line.split_whitespace().nth(1).unwrap().to_owned();

    // Wait until child.pid is written so we verify process-group kill on the real child.
    let child_pid_path = workspace.join("child.pid");
    let pid_deadline = Instant::now() + Duration::from_secs(5);
    while !child_pid_path.exists() && Instant::now() < pid_deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let child_pid: i32 = fs::read_to_string(&child_pid_path)?.trim().parse()?;

    let requests_before_stop = gateway.request_count();
    let stopped: JobInfo = bridge
        .request(
            "jobs/stop",
            JobsStopParams {
                job_id: stop_job_id.clone(),
                stopped_by: Some("bridge_ctrl".into()),
                caller: None,
                origin: Some(bridge_ctrl.clone()),
            },
        )
        .await?;
    assert_eq!(stopped.state, "stopped");
    assert_eq!(stopped.wake_status, "skipped");
    assert!(
        stopped.stopped_by.is_some(),
        "stopped_by must record caller"
    );

    let kill_deadline = Instant::now() + Duration::from_secs(5);
    while unsafe { libc::kill(child_pid, 0) } == 0 && Instant::now() < kill_deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_ne!(
        unsafe { libc::kill(child_pid, 0) },
        0,
        "child sleep {child_pid} must not survive jobs/stop"
    );

    tokio::time::sleep(Duration::from_millis(700)).await;
    let stop_hist2: SessionHistoryResult = back
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: stop_session.clone(),
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    let stop_turn_starts = stop_hist2
        .events
        .iter()
        .filter(|e| e.kind == "turn_started")
        .count();
    let stop_queued: Vec<_> = stop_hist2
        .events
        .iter()
        .filter(|e| e.kind == "inbox_queued")
        .map(|e| (&e.seq, &e.payload["from"], &e.payload["text"]))
        .collect();
    eprintln!("STOP BRANCH AUDIT: stop_turn_starts={stop_turn_starts} stop_queued={stop_queued:?}");
    assert_eq!(
        stop_turn_starts, 1,
        "stopped job must not wake stop_session via W2 MUST_NOT_WAKE: {stop_queued:?}"
    );
    let stop_notices = stop_hist2
        .events
        .iter()
        .filter(|e| {
            e.kind == "session_notice"
                && e.payload["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("STOP_NOTICE"))
        })
        .count();
    assert_eq!(stop_notices, 1, "expected exactly 1 stop session_notice");
    assert!(stop_queued.is_empty(), "{stop_queued:?}");
    assert_eq!(gateway.request_count(), requests_before_stop);
    let remaining: SessionWatchesResult = back
        .request(
            "session/watches",
            SessionWatchesParams {
                session_id: stop_session.clone(),
                origin: None,
            },
        )
        .await?;
    assert!(
        remaining
            .watches
            .iter()
            .any(|w| w.prompt.as_deref() == Some("NEXT_JOB"))
    );
    assert!(
        !remaining
            .watches
            .iter()
            .any(|w| w.prompt.as_deref() == Some("MUST_NOT_WAKE"))
    );
    let running_left: JobsListResult = back
        .request(
            "jobs/list",
            JobsListParams {
                session_id: None,
                state: Some("running".into()),
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert!(
        running_left.jobs.is_empty(),
        "no leftover running jobs allowed: {:?}",
        running_left.jobs
    );

    eprintln!(
        "ACCEPTANCE EVIDENCE:\n  parent={parent_id} ok_child={ok_child_id} fail_child={fail_child_id}\n  job={job_id} wake_seq={:?} stop_job={stop_job_id} stopped_by={:?}\n  model_requests={} reqs={:?}\n  unread_before={unread_before} unread_after={unread_after}\n  png_bytes={} csv_bytes={} export_artifacts={}\n  frame_80:\n{frame_80}\n  frame_180:\n{frame_180}",
        done_job.wake_seq,
        stopped.stopped_by,
        gateway.request_count(),
        gateway.request_summary(),
        png_bytes.len(),
        csv_bytes.len(),
        exp.included_artifacts,
    );
    Ok(())
}
