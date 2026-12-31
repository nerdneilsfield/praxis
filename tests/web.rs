#![cfg(all(feature = "local", feature = "web"))]

mod common;

use flate2::read::GzDecoder;
use futures_util::{SinkExt, StreamExt};
use praxis::{
    Result,
    rpc::client::RpcTarget,
    web_ui::{self, WebArgs},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message as WsMessage, client::IntoClientRequest, http::HeaderValue},
};

struct DaemonGuard {
    state: PathBuf,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        common::stop_daemons(&self.state);
    }
}

fn spawn_daemon(state: &Path, config: &Path) -> Result<DaemonGuard> {
    let output = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .arg("--state-dir")
        .arg(state)
        .arg("--config")
        .arg(config)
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
    Ok(DaemonGuard {
        state: state.to_path_buf(),
    })
}

fn default_web_args(bind: SocketAddr) -> WebArgs {
    WebArgs {
        bind,
        tailscale: false,
        tailscale_no_auth: false,
        cloudflare: false,
        cloudflare_token_file: None,
        token: None,
        no_auth: false,
        unsafe_no_auth: false,
        open: false,
        trust_proxy: false,
        trust_proxies: Vec::new(),
        trust_clients: Vec::new(),
        allowed_origin: Vec::new(),
        dev_origin: None,
        allow_daemon_stop: false,
        no_qr: true,
        ready_json: false,
        exit_on_stdin_eof: false,
        fallback_ephemeral: false,
    }
}

#[tokio::test]
async fn web_gateway_rejects_no_auth_on_non_loopback() {
    let scratch = common::Scratch::new("prx-web-noauth-");
    let state = scratch.path().join("state");
    fs::create_dir_all(&state).unwrap();
    let mut args = default_web_args("0.0.0.0:0".parse().unwrap());
    args.no_auth = true;

    let target = RpcTarget::Local {
        state_dir: state,
        config: None,
    };
    let err = web_ui::prepare(&args, target, None)
        .await
        .err()
        .expect("non-loopback --no-auth must fail");
    assert!(
        err.to_string().contains("loopback"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn web_gateway_auth_origin_ws_relay_and_media_endpoints() -> Result<()> {
    let scratch = common::Scratch::new("prx-web-e2e-");
    let workspace = scratch.path().join("ws");
    let state = scratch.path().join("state");
    let config_path = scratch.path().join("config.toml");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;
    fs::write(&config_path, "")?;
    fs::write(workspace.join("hello.txt"), "hello praxis web\n")?;

    let _daemon = spawn_daemon(&state, &config_path)?;

    let mut args = default_web_args("127.0.0.1:0".parse().unwrap());
    args.token = Some("secret-owner-token".to_owned());

    let target = RpcTarget::Local {
        state_dir: state.clone(),
        config: Some(config_path.clone()),
    };
    let (listener, app, info) =
        web_ui::prepare(&args, target, Some(workspace.display().to_string())).await?;
    let router = web_ui::build_router(app);
    let addr = info.local_addr;
    let pair_code = info.pair_code.expect("pair code generated");

    let server_task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    let base = format!("http://{addr}");
    let http = reqwest::Client::builder().no_proxy().build()?;

    // 1. Health check is public; auth status reports unauthenticated initially.
    assert_eq!(
        http.get(format!("{base}/healthz")).send().await?.status(),
        200
    );
    let index_resp = http.get(format!("{base}/")).send().await?;
    assert!(
        index_resp.status() == 200 || index_resp.status() == 503,
        "unexpected index status: {}",
        index_resp.status()
    );
    if index_resp.status() == 200 {
        assert_eq!(
            index_resp
                .headers()
                .get("vary")
                .and_then(|v| v.to_str().ok()),
            Some("Accept-Encoding")
        );
        assert!(index_resp.headers().get("content-encoding").is_none());
        let html = index_resp.text().await?;
        assert!(
            html.contains("Praxis"),
            "embedded index.html should contain Praxis"
        );

        let mut tcp = tokio::net::TcpStream::connect(addr).await?;
        tcp.write_all(
            format!("GET / HTTP/1.1\r\nHost: {addr}\r\nAccept-Encoding: gzip\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await?;
        let mut raw_resp = Vec::new();
        tcp.read_to_end(&mut raw_resp).await?;
        let split = raw_resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP header separator");
        let resp_headers = std::str::from_utf8(&raw_resp[..split])?.to_ascii_lowercase();
        assert!(
            resp_headers.contains("vary: accept-encoding"),
            "missing Vary header in:\n{resp_headers}"
        );
        assert!(
            resp_headers.contains("content-encoding: gzip"),
            "missing Content-Encoding: gzip in:\n{resp_headers}"
        );
        let mut decoder = GzDecoder::new(&raw_resp[split + 4..]);
        let mut decompressed = String::new();
        decoder.read_to_string(&mut decompressed)?;
        assert!(
            decompressed.contains("Praxis"),
            "gzipped index.html should decompress to Praxis HTML"
        );
    }

    // Missing static assets must return 404 rather than falling back to index.html.
    for missing in [
        "/favicon.ico",
        "/apple-touch-icon.png",
        "/assets/missing-1234.js",
    ] {
        assert_eq!(
            http.get(format!("{base}{missing}")).send().await?.status(),
            404,
            "expected 404 for {missing}"
        );
    }
    let status: Value = http
        .get(format!("{base}/api/auth/status"))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(status["authenticated"], false);

    // 2. Unauthenticated media & WS endpoints return 401.
    assert_eq!(
        http.get(format!(
            "{base}/api/files/raw?workspace={}&path=hello.txt",
            urlencoding(&workspace.display().to_string())
        ))
        .send()
        .await?
        .status(),
        401
    );
    let ws_unauth_req = format!("ws://{addr}/ws").into_client_request()?;
    let ws_unauth_err = connect_async(ws_unauth_req)
        .await
        .expect_err("unauthenticated WS must fail");
    assert!(
        ws_unauth_err.to_string().contains("401"),
        "expected 401 on unauthenticated WS, got: {ws_unauth_err}"
    );

    // 3. Cross-origin POST /api/auth/login and /ws must be rejected with 403 (CSWSH / CSRF).
    assert_eq!(
        http.post(format!("{base}/api/auth/login"))
            .header("Origin", "https://evil.example")
            .json(&json!({ "token": "secret-owner-token" }))
            .send()
            .await?
            .status(),
        403
    );
    let mut evil_ws_req = format!("ws://{addr}/ws").into_client_request()?;
    evil_ws_req
        .headers_mut()
        .insert("Origin", HeaderValue::from_static("https://evil.example"));
    evil_ws_req.headers_mut().insert(
        "Authorization",
        HeaderValue::from_static("Bearer secret-owner-token"),
    );
    let evil_ws_err = connect_async(evil_ws_req)
        .await
        .expect_err("cross-origin WS must be rejected");
    assert!(
        evil_ws_err.to_string().contains("403"),
        "expected 403 on cross-origin WS, got: {evil_ws_err}"
    );

    // 4. Pairing code succeeds, issues HttpOnly cookie, and stays reusable within its 30m TTL.
    let pair_resp = http
        .post(format!("{base}/api/auth/pair"))
        .header("Origin", &base)
        .json(&json!({ "code": pair_code }))
        .send()
        .await?;
    assert_eq!(pair_resp.status(), 200);
    let set_cookie = pair_resp
        .headers()
        .get("set-cookie")
        .expect("set-cookie header")
        .to_str()?
        .to_owned();
    assert!(set_cookie.contains("HttpOnly"));
    let cookie_kv = set_cookie
        .split(';')
        .next()
        .expect("cookie key=val")
        .to_owned();

    // Second use of the same pairing code within TTL succeeds (e.g. mobile preview + PWA).
    assert_eq!(
        http.post(format!("{base}/api/auth/pair"))
            .header("Origin", &base)
            .json(&json!({ "code": pair_code }))
            .send()
            .await?
            .status(),
        200
    );
    // An invalid pairing code is still rejected.
    assert_eq!(
        http.post(format!("{base}/api/auth/pair"))
            .header("Origin", &base)
            .json(&json!({ "code": "definitely-wrong-code" }))
            .send()
            .await?
            .status(),
        401
    );

    // Cookie authenticates /api/auth/status and /api/files/raw with ETag / 304.
    let auth_status: Value = http
        .get(format!("{base}/api/auth/status"))
        .header("Cookie", &cookie_kv)
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(auth_status["authenticated"], true);

    let file_url = format!(
        "{base}/api/files/raw?workspace={}&path=hello.txt",
        urlencoding(&workspace.display().to_string())
    );
    let file_resp = http
        .get(&file_url)
        .header("Cookie", &cookie_kv)
        .send()
        .await?;
    assert_eq!(file_resp.status(), 200);
    let etag = file_resp
        .headers()
        .get("etag")
        .expect("etag header")
        .to_str()?
        .to_owned();
    assert_eq!(file_resp.text().await?, "hello praxis web\n");

    let not_mod = http
        .get(&file_url)
        .header("Cookie", &cookie_kv)
        .header("If-None-Match", &etag)
        .send()
        .await?;
    assert_eq!(not_mod.status(), 304);

    // 5. Connect WS with cookie + same-origin Origin header, run JSON-RPC lifecycle.
    let mut ws_req = format!("ws://{addr}/ws").into_client_request()?;
    ws_req
        .headers_mut()
        .insert("Origin", HeaderValue::from_str(&base)?);
    ws_req
        .headers_mut()
        .insert("Cookie", HeaderValue::from_str(&cookie_kv)?);
    let (mut ws, _) = connect_async(ws_req).await?;

    // initialize
    ws.send(WsMessage::Text(
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "client": { "name": "browser-test", "version": "0.1.0" } }
        })
        .to_string()
        .into(),
    ))
    .await?;
    let init_resp = recv_json(&mut ws).await?;
    assert_eq!(init_resp["id"], 1);
    assert_eq!(
        init_resp["result"]["protocol"],
        praxis::rpc::PROTOCOL_VERSION
    );

    // daemon/stop is blocked by default on praxis web
    ws.send(WsMessage::Text(
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "daemon/stop",
            "params": {}
        })
        .to_string()
        .into(),
    ))
    .await?;
    let stop_resp = recv_json(&mut ws).await?;
    assert_eq!(stop_resp["id"], 2);
    assert_eq!(stop_resp["error"]["data"]["code"], "denied");

    // NDJSON newline smuggling and batch array frames must be rejected without reaching the daemon.
    ws.send(WsMessage::Text(
        "{\"jsonrpc\":\"2.0\",\"id\":21,\"method\":\"daemon/stop\",\"params\":{}}\n{}".into(),
    ))
    .await?;
    let smuggle_resp = recv_json(&mut ws).await?;
    assert_eq!(smuggle_resp["error"]["code"], -32700);

    ws.send(WsMessage::Text(
        "[{\"jsonrpc\":\"2.0\",\"id\":22,\"method\":\"daemon/stop\",\"params\":{}}]".into(),
    ))
    .await?;
    let batch_resp = recv_json(&mut ws).await?;
    assert_eq!(batch_resp["error"]["code"], -32600);

    // Cross-scheme Origin mismatch under --trust-proxy must be rejected, and HTTPS Origin on HTTP without --trust-proxy must also be rejected.
    {
        let peer: std::net::IpAddr = "127.0.0.1".parse().unwrap();
        let (non_proxy_auth, _, _) =
            praxis::web_ui::auth::AuthManager::new(praxis::web_ui::auth::AuthConfig {
                port: 3847,
                token: Some("tok".to_owned()),
                no_auth: false,
                trusted_proxies: Vec::new(),
                trusted_clients: Vec::new(),
                allowed_origins: Vec::new(),
            });
        let mut https_hdrs = axum::http::HeaderMap::new();
        https_hdrs.insert(
            axum::http::header::ORIGIN,
            axum::http::HeaderValue::from_static("https://praxis.example.com"),
        );
        https_hdrs.insert(
            axum::http::header::HOST,
            axum::http::HeaderValue::from_static("praxis.example.com"),
        );
        assert!(
            !non_proxy_auth.check_origin(&https_hdrs, peer),
            "https origin must be rejected on http listener without --trust-proxy"
        );

        let (proxy_auth, _, _) =
            praxis::web_ui::auth::AuthManager::new(praxis::web_ui::auth::AuthConfig {
                port: 443,
                token: Some("tok".to_owned()),
                no_auth: false,
                trusted_proxies: vec![praxis::web_ui::auth::IpRule::Any],
                trusted_clients: Vec::new(),
                allowed_origins: Vec::new(),
            });
        let mut h = axum::http::HeaderMap::new();
        h.insert(
            axum::http::header::ORIGIN,
            axum::http::HeaderValue::from_static("http://praxis.example.com"),
        );
        h.insert(
            "x-forwarded-host",
            axum::http::HeaderValue::from_static("praxis.example.com"),
        );
        h.insert(
            "x-forwarded-proto",
            axum::http::HeaderValue::from_static("https"),
        );
        assert!(
            !proxy_auth.check_origin(&h, peer),
            "http origin must be rejected when proxied request is https"
        );
        h.insert(
            axum::http::header::ORIGIN,
            axum::http::HeaderValue::from_static("https://praxis.example.com"),
        );
        assert!(
            proxy_auth.check_origin(&h, peer),
            "matching https origin must be accepted"
        );
    }

    // Client-injected `origin` is stripped by owner gateway, so owner-only calls succeed.
    ws.send(WsMessage::Text(
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/create",
            "params": {
                "workspace": workspace.display().to_string(),
                "origin": { "channel": "fake", "user": "attacker" }
            }
        })
        .to_string()
        .into(),
    ))
    .await?;
    let create_resp = recv_json(&mut ws).await?;
    assert_eq!(create_resp["id"], 3);
    let session_id = create_resp["result"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_owned();

    // Subscribe to the session and verify state caught_up arrives over WS.
    ws.send(WsMessage::Text(
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/subscribe",
            "params": { "session_id": session_id, "after": 0 }
        })
        .to_string()
        .into(),
    ))
    .await?;
    let mut got_sub_id = false;
    let mut got_caught_up = false;
    for _ in 0..8 {
        let msg = recv_json(&mut ws).await?;
        if msg["id"] == 4 && msg.get("result").is_some() {
            got_sub_id = true;
        }
        if msg["method"] == "session/notification"
            && msg["params"]["result"]["type"] == "state"
            && msg["params"]["result"]["caught_up"] == true
        {
            got_caught_up = true;
        }
        if got_sub_id && got_caught_up {
            break;
        }
    }
    assert!(
        got_sub_id && got_caught_up,
        "expected subscription ack and caught_up"
    );

    // Create a handoff bundle with hello.txt and download the artifact via single-use token.
    ws.send(WsMessage::Text(
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "session/handoff",
            "params": {
                "session_id": session_id,
                "format": "bundle",
                "files": ["hello.txt"]
            }
        })
        .to_string()
        .into(),
    ))
    .await?;
    let handoff_resp = recv_until_id(&mut ws, 5).await?;
    let artifact_id = handoff_resp["result"]["artifacts"][0]["id"]
        .as_str()
        .expect("artifact id")
        .to_owned();

    let tok_resp: Value = http
        .post(format!("{base}/api/artifacts/token"))
        .header("Origin", &base)
        .header("Cookie", &cookie_kv)
        .json(&json!({ "ref": artifact_id, "session_id": session_id }))
        .send()
        .await?
        .json()
        .await?;
    let dl_url = format!("{base}{}", tok_resp["url"].as_str().expect("download url"));
    let dl_resp = http
        .get(&dl_url)
        .header("Cookie", &cookie_kv)
        .send()
        .await?;
    assert_eq!(dl_resp.status(), 200);
    assert_eq!(dl_resp.text().await?, "hello praxis web\n");

    // Download token is single-use.
    assert_eq!(
        http.get(&dl_url)
            .header("Cookie", &cookie_kv)
            .send()
            .await?
            .status(),
        404
    );

    ws.close(None).await?;
    server_task.abort();
    Ok(())
}

#[tokio::test]
async fn web_ready_json_and_stdin_eof_shutdown() -> Result<()> {
    let scratch = common::Scratch::new("prx-web-ready-");
    let workspace = scratch.path().join("ws");
    let state = scratch.path().join("state");
    let config_path = scratch.path().join("config.toml");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;
    fs::write(&config_path, "")?;

    let _daemon = spawn_daemon(&state, &config_path)?;
    let daemon_before = praxis::rpc::client::status_local(&state)
        .await?
        .expect("daemon running before praxis web");

    let busy_listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let busy_port = busy_listener.local_addr()?.port();

    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_praxis"))
        .env("HOME", scratch.path())
        .env("PRAXIS_LOG_STDOUT", "debug")
        .arg("--state-dir")
        .arg(&state)
        .arg("--config")
        .arg(&config_path)
        .arg("--workspace")
        .arg(&workspace)
        .args([
            "web",
            "--bind",
            &format!("127.0.0.1:{busy_port}"),
            "--fallback-ephemeral",
            "--no-qr",
            "--ready-json",
            "--exit-on-stdin-eof",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    let child_stdin = child.stdin.take().expect("piped stdin");
    let child_stdout = child.stdout.take().expect("piped stdout");
    let child_stderr = child.stderr.take().expect("piped stderr");
    let stderr_task = tokio::spawn(async move {
        let mut buf = String::new();
        let mut r = child_stderr;
        let _ = r.read_to_string(&mut buf).await;
        buf
    });

    let mut stdout_reader = tokio::io::BufReader::new(child_stdout);
    let mut first_line = String::new();
    let n = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::io::AsyncBufReadExt::read_line(&mut stdout_reader, &mut first_line),
    )
    .await
    .map_err(|_| "timed out waiting for --ready-json stdout line")??;
    assert!(n > 0, "praxis web exited without printing ready JSON");

    let ready: Value = serde_json::from_str(first_line.trim_end_matches(['\r', '\n']))
        .map_err(|err| format!("invalid ready JSON line {first_line:?}: {err}"))?;
    let port = ready["port"].as_u64().expect("ready port") as u16;
    assert_ne!(port, 0);
    assert_ne!(
        port, busy_port,
        "expected fallback ephemeral port != busy_port"
    );
    let url = ready["url"].as_str().expect("ready url");
    assert_eq!(url, format!("http://127.0.0.1:{port}"));
    assert_eq!(ready["version"].as_str(), Some(env!("CARGO_PKG_VERSION")));
    assert_eq!(ready["no_auth"].as_bool(), Some(false));
    assert!(ready["remote"].is_null());
    let pair_code = ready["pair_code"]
        .as_str()
        .expect("ready pair_code")
        .to_owned();
    assert!(!pair_code.is_empty());

    let http = reqwest::Client::builder().no_proxy().build()?;
    assert_eq!(
        http.get(format!("{url}/healthz")).send().await?.status(),
        200
    );

    let pair_resp = http
        .post(format!("{url}/api/auth/pair"))
        .header("Origin", url)
        .json(&json!({ "code": pair_code }))
        .send()
        .await?;
    assert_eq!(pair_resp.status(), 200);
    let set_cookie = pair_resp
        .headers()
        .get("set-cookie")
        .expect("set-cookie header")
        .to_str()?
        .to_owned();
    let cookie_kv = set_cookie
        .split(';')
        .next()
        .expect("cookie key=val")
        .to_owned();

    let mut ws_req = format!("ws://127.0.0.1:{port}/ws").into_client_request()?;
    ws_req
        .headers_mut()
        .insert("Origin", HeaderValue::from_str(url)?);
    ws_req
        .headers_mut()
        .insert("Cookie", HeaderValue::from_str(&cookie_kv)?);
    let (mut ws, _) = connect_async(ws_req).await?;

    ws.send(WsMessage::Text(
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "client": { "name": "desktop-test", "version": "0.1.0" } }
        })
        .to_string()
        .into(),
    ))
    .await?;
    let init_resp = recv_json(&mut ws).await?;
    assert_eq!(init_resp["id"], 1);

    drop(busy_listener);
    drop(child_stdin);

    let status = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
        .await
        .map_err(|_| "praxis web did not exit within 2s after stdin EOF")??;
    assert!(
        status.success(),
        "expected exit code 0, got {status:?}; stderr:\n{}",
        stderr_task.await.unwrap_or_default()
    );

    let mut trailing_stdout = String::new();
    stdout_reader.read_to_string(&mut trailing_stdout).await?;
    assert!(
        trailing_stdout.is_empty(),
        "unexpected extra stdout output after ready JSON: {trailing_stdout:?}"
    );

    let daemon_after = praxis::rpc::client::status_local(&state)
        .await?
        .expect("daemon must still be alive after praxis web exits");
    assert_eq!(daemon_after.pid, daemon_before.pid);
    Ok(())
}

#[tokio::test]
async fn web_gateway_streams_session_file_uploads_to_temp_dir() -> Result<()> {
    let scratch = common::Scratch::new("prx-web-upload-");
    let workspace = scratch.path().join("ws");
    let state = scratch.path().join("state");
    let config_path = scratch.path().join("config.toml");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;
    fs::write(&config_path, "")?;

    let _daemon = spawn_daemon(&state, &config_path)?;

    let mut args = default_web_args("127.0.0.1:0".parse().unwrap());
    args.token = Some("upload-secret".to_owned());

    let target = RpcTarget::Local {
        state_dir: state.clone(),
        config: Some(config_path.clone()),
    };
    let (listener, app, info) =
        web_ui::prepare(&args, target, Some(workspace.display().to_string())).await?;
    let router = web_ui::build_router(app);
    let addr = info.local_addr;
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    let base = format!("http://{addr}");
    let http = reqwest::Client::builder().no_proxy().build()?;

    let login_resp = http
        .post(format!("{base}/api/auth/login"))
        .header("Origin", &base)
        .json(&json!({ "token": "upload-secret" }))
        .send()
        .await?;
    assert_eq!(login_resp.status(), 200);
    let cookie_kv = login_resp
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .expect("session cookie")
        .to_owned();

    // Create a session via RPC so upload authorization succeeds.
    let rpc_client = RpcTarget::Local {
        state_dir: state.clone(),
        config: Some(config_path.clone()),
    }
    .connect_required(false, "upload-test")
    .await?;
    let created: praxis::rpc::types::SessionCreateResult = rpc_client
        .request(
            "session/create",
            praxis::rpc::types::SessionCreateParams {
                workspace: workspace.display().to_string(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(config_path.display().to_string()),
                worktree: None,
                branch: None,
                backend: None,
                profile: None,
                origin: None,
            },
        )
        .await?;
    let sid = created.session_id;

    // 1. Unauthenticated upload rejected with 401.
    let unauth = http
        .post(format!("{base}/api/uploads?session_id={sid}&name=a.txt"))
        .header("Origin", &base)
        .body("hello")
        .send()
        .await?;
    assert_eq!(unauth.status(), 401);

    // 2. Cross-origin upload rejected with 403.
    let cross = http
        .post(format!("{base}/api/uploads?session_id={sid}&name=a.txt"))
        .header("Origin", "https://evil.example")
        .header("Cookie", &cookie_kv)
        .body("hello")
        .send()
        .await?;
    assert_eq!(cross.status(), 403);

    // 3. Multi-chunk (>256 KiB) upload with traversal attempt in filename lands in temp dir sanitized.
    let payload: Vec<u8> = (0..(300 * 1024)).map(|i| (i % 251) as u8).collect();
    let up = http
        .post(format!(
            "{base}/api/uploads?session_id={sid}&name={}",
            urlencoding("../../evil/report.csv")
        ))
        .header("Origin", &base)
        .header("Cookie", &cookie_kv)
        .header("Content-Type", "text/csv")
        .body(payload.clone())
        .send()
        .await?;
    assert_eq!(up.status(), 200);
    let body: Value = up.json().await?;
    assert_eq!(body["name"], "report.csv");
    assert_eq!(body["size"], payload.len() as u64);
    assert_eq!(body["mime"], "text/csv");
    let uploaded_path = PathBuf::from(body["path"].as_str().expect("uploaded path"));
    assert!(
        uploaded_path.starts_with(std::env::temp_dir().join("praxis-uploads").join(&sid)),
        "expected upload inside temp praxis-uploads/{sid}, got {}",
        uploaded_path.display()
    );
    let on_disk = fs::read(&uploaded_path)?;
    assert_eq!(on_disk, payload);

    // 4. Empty 0-byte upload also creates the file cleanly.
    let empty_up = http
        .post(format!(
            "{base}/api/uploads?session_id={sid}&name=empty.txt"
        ))
        .header("Origin", &base)
        .header("Cookie", &cookie_kv)
        .body(Vec::<u8>::new())
        .send()
        .await?;
    assert_eq!(empty_up.status(), 200);
    let empty_body: Value = empty_up.json().await?;
    assert_eq!(empty_body["size"], 0);
    let empty_path = PathBuf::from(empty_body["path"].as_str().expect("empty path"));
    assert_eq!(fs::read(&empty_path)?.len(), 0);

    // Cleanup temp upload dir for this test session.
    let _ = fs::remove_dir_all(std::env::temp_dir().join("praxis-uploads").join(&sid));
    server_task.abort();
    Ok(())
}

#[tokio::test]
async fn web_gateway_local_tcp_port_forward_lifecycle() -> Result<()> {
    let scratch = common::Scratch::new("prx-web-local-tcp-");
    let workspace = scratch.path().join("ws");
    let state = scratch.path().join("state");
    let config_path = scratch.path().join("config.toml");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;
    fs::write(&config_path, "")?;

    let _daemon = spawn_daemon(&state, &config_path)?;

    // Start a raw TCP echo server standing in for a remote service (e.g. DB / dev server).
    let echo_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let echo_port = echo_listener.local_addr()?.port();
    let echo_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = echo_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 256];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    let mut args = default_web_args("127.0.0.1:0".parse().unwrap());
    args.token = Some("tcp-forward-secret".to_owned());
    let target = RpcTarget::Local {
        state_dir: state.clone(),
        config: Some(config_path.clone()),
    };
    let (listener, app, info) =
        web_ui::prepare(&args, target, Some(workspace.display().to_string())).await?;
    let router = web_ui::build_router(app);
    let addr = info.local_addr;
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    let base = format!("http://{addr}");
    let http = reqwest::Client::builder().no_proxy().build()?;

    // 1. Unauthenticated requests are rejected.
    assert_eq!(
        http.get(format!("{base}/api/local-ports"))
            .send()
            .await?
            .status(),
        401
    );
    assert_eq!(
        http.post(format!("{base}/api/local-ports"))
            .header("Origin", &base)
            .json(&json!({ "port_id": "missing" }))
            .send()
            .await?
            .status(),
        401
    );

    // 2. Authenticate and register the echo server via `ports/forward`.
    let login_resp = http
        .post(format!("{base}/api/auth/login"))
        .header("Origin", &base)
        .json(&json!({ "token": "tcp-forward-secret" }))
        .send()
        .await?;
    assert_eq!(login_resp.status(), 200);
    let cookie_kv = login_resp
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .expect("session cookie")
        .to_owned();

    let rpc_client = RpcTarget::Local {
        state_dir: state.clone(),
        config: Some(config_path.clone()),
    }
    .connect_required(false, "local-tcp-test")
    .await?;
    let forwarded: praxis::rpc::types::ForwardedPortInfo = rpc_client
        .request(
            "ports/forward",
            praxis::rpc::types::PortsForwardParams {
                port: echo_port,
                label: Some("echo-db".into()),
                session_id: None,
                workspace: None,
                origin: None,
            },
        )
        .await?;

    // Cross-origin POST is rejected.
    assert_eq!(
        http.post(format!("{base}/api/local-ports"))
            .header("Origin", "https://evil.example")
            .header("Cookie", &cookie_kv)
            .json(&json!({ "port_id": forwarded.id, "local_port": 0 }))
            .send()
            .await?
            .status(),
        403
    );

    // 3. Bind an ephemeral local TCP listener and verify raw TCP bytes round-trip.
    let bind_resp = http
        .post(format!("{base}/api/local-ports"))
        .header("Origin", &base)
        .header("Cookie", &cookie_kv)
        .json(&json!({ "port_id": forwarded.id, "local_port": 0 }))
        .send()
        .await?;
    assert_eq!(bind_resp.status(), 200);
    let bound: Value = bind_resp.json().await?;
    let local_port = bound["local_port"].as_u64().expect("local_port") as u16;
    assert_ne!(local_port, 0);
    assert_ne!(local_port, echo_port);
    assert_eq!(bound["remote_port"], echo_port);
    assert_eq!(bound["label"], "echo-db");

    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", local_port)).await?;
    tcp.write_all(b"PING-RAW-TCP-0123").await?;
    let mut reply = [0u8; 17];
    tcp.read_exact(&mut reply).await?;
    assert_eq!(&reply, b"PING-RAW-TCP-0123");
    drop(tcp);

    // 4. List reports the active binding with connection count >= 1.
    let list_body: Value = http
        .get(format!("{base}/api/local-ports"))
        .header("Cookie", &cookie_kv)
        .send()
        .await?
        .json()
        .await?;
    let bindings = list_body["bindings"].as_array().expect("bindings array");
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0]["port_id"], forwarded.id);
    assert!(bindings[0]["total_connections"].as_u64().unwrap_or(0) >= 1);

    // 5. Binding to an already-occupied port returns 409 Conflict unless fallback_ephemeral is set.
    let conflict = http
        .post(format!("{base}/api/local-ports"))
        .header("Origin", &base)
        .header("Cookie", &cookie_kv)
        .json(&json!({ "port_id": forwarded.id, "local_port": echo_port, "fallback_ephemeral": false }))
        .send()
        .await?;
    assert_eq!(conflict.status(), 409);

    // 6. Unbind closes the local TCP listener.
    let unbind = http
        .delete(format!("{base}/api/local-ports/{}", forwarded.id))
        .header("Origin", &base)
        .header("Cookie", &cookie_kv)
        .send()
        .await?;
    assert_eq!(unbind.status(), 200);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", local_port))
            .await
            .is_err(),
        "local TCP port should stop listening after unbind"
    );

    // An upgraded proxy must close both socket halves when its cookie is revoked.
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let ws_port: praxis::rpc::types::ForwardedPortInfo = rpc_client
        .request(
            "ports/forward",
            praxis::rpc::types::PortsForwardParams {
                port: upstream.local_addr()?.port(),
                label: None,
                session_id: None,
                workspace: None,
                origin: None,
            },
        )
        .await?;
    let mut req = format!("ws://{addr}/api/ports/{}/", ws_port.id).into_client_request()?;
    req.headers_mut()
        .insert("Origin", HeaderValue::from_str(&base)?);
    req.headers_mut()
        .insert("Cookie", HeaderValue::from_str(&cookie_kv)?);
    let accept = async {
        let (socket, _) = upstream.accept().await.unwrap();
        tokio_tungstenite::accept_async(socket).await.unwrap()
    };
    let (browser, mut service) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(connect_async(req), accept)
    })
    .await?;
    let (mut browser, _) = browser?;
    browser
        .send(WsMessage::Text("before logout".into()))
        .await?;
    assert_eq!(
        service.next().await.unwrap()?,
        WsMessage::Text("before logout".into())
    );
    http.post(format!("{base}/api/auth/logout"))
        .header("Origin", &base)
        .header("Cookie", &cookie_kv)
        .send()
        .await?
        .error_for_status()?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        for frame in [browser.next().await, service.next().await] {
            assert!(matches!(
                frame,
                None | Some(Err(_)) | Some(Ok(WsMessage::Close(_)))
            ));
        }
    })
    .await?;
    echo_task.abort();
    server_task.abort();
    Ok(())
}

async fn recv_json<S>(ws: &mut S) -> Result<Value>
where
    S: StreamExt<Item = std::result::Result<WsMessage, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
{
    let timeout = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(msg) = ws.next().await {
            match msg? {
                WsMessage::Text(text) => {
                    return Ok::<Value, Box<dyn std::error::Error>>(serde_json::from_str(&text)?);
                }
                WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
                WsMessage::Close(_) => return Err("ws closed unexpectedly".into()),
                _ => continue,
            }
        }
        Err("ws stream ended".into())
    })
    .await
    .map_err(|_| "timed out waiting for ws frame")??;
    Ok(timeout)
}

async fn recv_until_id<S>(ws: &mut S, target_id: i64) -> Result<Value>
where
    S: StreamExt<Item = std::result::Result<WsMessage, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
{
    for _ in 0..32 {
        let msg = recv_json(ws).await?;
        if msg["id"] == target_id {
            return Ok(msg);
        }
    }
    Err(format!("never received response for id {target_id}").into())
}

fn urlencoding(input: &str) -> String {
    url::form_urlencoded::byte_serialize(input.as_bytes()).collect()
}
