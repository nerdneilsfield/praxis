//! ACP terminals belong to one authorized prompt. No process is started during replay.
use agent_client_protocol::v1::schema::*;
use std::{
    collections::{HashMap, VecDeque},
    io,
    os::unix::process::ExitStatusExt,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
};
use tokio::{
    io::AsyncReadExt,
    net::unix::pipe,
    process::Command,
    sync::{oneshot, watch},
};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_TERMINALS: usize = 16;

#[derive(Clone)]
pub(crate) struct Terminals(Arc<Mutex<State>>);
struct State {
    workspace: PathBuf,
    permissions: crate::acp_client::AcpPermissions,
    session: Option<String>,
    next: u64,
    terminals: HashMap<TerminalId, Terminal>,
}
struct Terminal {
    output: Arc<Mutex<Output>>,
    stop: Option<oneshot::Sender<()>>,
    exit: watch::Receiver<Option<Result<TerminalExitStatus, String>>>,
}
struct Output {
    bytes: VecDeque<u8>,
    limit: usize,
    truncated: bool,
}
impl Output {
    fn append(&mut self, bytes: &[u8]) {
        self.bytes.extend(bytes);
        if self.bytes.len() > self.limit {
            self.truncated = true;
            self.bytes.drain(..self.bytes.len() - self.limit);
            while self.bytes.front().is_some_and(|b| b & 0xc0 == 0x80) {
                self.bytes.pop_front();
            }
        }
    }
    fn snapshot(&mut self) -> TerminalOutputResponse {
        let text = String::from_utf8_lossy(self.bytes.make_contiguous());
        let start = text.ceil_char_boundary(text.len().saturating_sub(self.limit));
        TerminalOutputResponse::new(&text[start..], self.truncated || start != 0)
    }
}

impl Terminals {
    pub(crate) fn new(workspace: PathBuf, permissions: crate::acp_client::AcpPermissions) -> Self {
        Self(Arc::new(Mutex::new(State {
            workspace,
            permissions,
            session: None,
            next: 0,
            terminals: HashMap::new(),
        })))
    }
    pub(crate) fn enabled(preset: &str, plan: bool) -> bool {
        preset == "full-access" && !plan
    }
    pub(crate) fn begin_turn(&self, session_id: &str, preset: &str, plan: bool) {
        let mut state = self.0.lock().unwrap();
        state.terminals.clear();
        state.session = (Self::enabled(preset, plan) && !session_id.trim().is_empty())
            .then(|| session_id.to_owned());
    }
    pub(crate) fn cancel_all(&self) {
        let mut state = self.0.lock().unwrap();
        state.session = None;
        state.terminals.clear(); // Dropping the stop senders also cancels on disconnect.
    }
    fn authorized(&self, session: &SessionId) -> io::Result<std::sync::MutexGuard<'_, State>> {
        let state = self.0.lock().unwrap();
        if state.session.as_deref() != Some(session.0.as_ref())
            || (state.permissions)().and_then(|p| p.preset()) != Some("full-access")
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ACP terminal unavailable for this session or turn",
            ));
        }
        Ok(state)
    }
    pub(crate) fn create(&self, req: CreateTerminalRequest) -> io::Result<CreateTerminalResponse> {
        let mut state = self.authorized(&req.session_id)?;
        if state.terminals.len() >= MAX_TERMINALS {
            return Err(io::Error::other(
                "release an ACP terminal before creating another",
            ));
        }
        let cwd = req.cwd.as_ref().unwrap_or(&state.workspace);
        if !cwd.is_absolute() {
            return Err(io::Error::other("terminal cwd must be absolute"));
        }
        // One pipe preserves the relative order of stdout and stderr writes.
        let (writer, mut reader) = pipe::pipe()?;
        let writer = writer.into_blocking_fd()?;
        let mut command = Command::new(req.command);
        command.current_dir(cwd).args(req.args).env_clear();
        for key in ["PATH", "HOME", "LANG", "TMPDIR", "USER", "SHELL"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .envs(req.env.into_iter().map(|v| (v.name, v.value)))
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .process_group(0)
            .kill_on_drop(true);
        crate::cancel::set_pdeathsig(command.as_std_mut());
        let mut child = command.spawn()?;
        let group = child.id().unwrap() as i32;
        let output = Arc::new(Mutex::new(Output {
            bytes: VecDeque::new(),
            limit: req
                .output_byte_limit
                .unwrap_or(MAX_BYTES as u64)
                .min(MAX_BYTES as u64) as usize,
            truncated: false,
        }));
        let (stop, mut stopped) = oneshot::channel();
        let (done, exit) = watch::channel(None);
        state.next += 1;
        let id = TerminalId::new(format!("terminal-{}", state.next));
        state.terminals.insert(
            id.clone(),
            Terminal {
                output: output.clone(),
                stop: Some(stop),
                exit,
            },
        );
        tokio::spawn(async move {
            let drain = async {
                let mut buf = [0; 8192];
                loop {
                    let n = reader.read(&mut buf).await?;
                    if n == 0 {
                        return Ok::<_, io::Error>(());
                    }
                    output.lock().unwrap().append(&buf[..n]);
                }
            };
            let reap = async {
                tokio::select! {
                    status = child.wait() => {
                        // A shell may exit while its children still hold the pipe.
                        crate::cancel::kill_group(group);
                        status
                    },
                    _ = &mut stopped => {
                        crate::cancel::kill_group(group);
                        child.wait().await
                    }
                }
            };
            let (status, drained) = tokio::join!(reap, drain);
            let result = drained.and(status).map(|s| {
                TerminalExitStatus::new()
                    .exit_code(s.code().map(|c| c as u32))
                    .signal(s.signal().map(|n| {
                        if n == libc::SIGKILL {
                            "SIGKILL".into()
                        } else {
                            n.to_string()
                        }
                    }))
            });
            done.send_replace(Some(result.map_err(|e| e.to_string())));
        });
        Ok(CreateTerminalResponse::new(id))
    }
    pub(crate) fn output(&self, req: TerminalOutputRequest) -> io::Result<TerminalOutputResponse> {
        let state = self.authorized(&req.session_id)?;
        let t = state.terminals.get(&req.terminal_id).ok_or_else(unknown)?;
        let status = t
            .exit
            .borrow()
            .clone()
            .transpose()
            .map_err(io::Error::other)?;
        Ok(t.output.lock().unwrap().snapshot().exit_status(status))
    }
    pub(crate) fn kill(&self, req: KillTerminalRequest) -> io::Result<KillTerminalResponse> {
        let mut state = self.authorized(&req.session_id)?;
        state
            .terminals
            .get_mut(&req.terminal_id)
            .ok_or_else(unknown)?
            .stop
            .take();
        Ok(KillTerminalResponse::new())
    }
    pub(crate) fn release(
        &self,
        req: ReleaseTerminalRequest,
    ) -> io::Result<ReleaseTerminalResponse> {
        self.authorized(&req.session_id)?
            .terminals
            .remove(&req.terminal_id)
            .ok_or_else(unknown)?;
        Ok(ReleaseTerminalResponse::new())
    }
    // Subscribe synchronously, before the next RPC can release this terminal.
    pub(crate) fn wait(
        &self,
        req: WaitForTerminalExitRequest,
    ) -> impl std::future::Future<Output = io::Result<WaitForTerminalExitResponse>> + use<> {
        let exit = self.authorized(&req.session_id).and_then(|state| {
            state
                .terminals
                .get(&req.terminal_id)
                .map(|t| t.exit.clone())
                .ok_or_else(unknown)
        });
        async move {
            let mut exit = exit?;
            let value = exit
                .wait_for(Option::is_some)
                .await
                .map_err(io::Error::other)?;
            value
                .clone()
                .unwrap()
                .map(WaitForTerminalExitResponse::new)
                .map_err(io::Error::other)
        }
    }
}
fn unknown() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "unknown ACP terminal")
}

// Keep wait off the ordered request dispatcher so kill/release can interrupt it.
macro_rules! with_terminals {
    ($builder:expr, $terminals:expr) => {{
        use agent_client_protocol::v1::{Responder, schema::*};
        let create = $terminals.clone();
        let output = $terminals.clone();
        let kill = $terminals.clone();
        let release = $terminals.clone();
        let wait = $terminals.clone();
        $builder
            .on_receive_request(
                async move |r: CreateTerminalRequest, tx: Responder<CreateTerminalResponse>, _| {
                    match create.create(r) {
                        Ok(v) => tx.respond(v),
                        Err(e) => tx.respond_with_internal_error(e),
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |r: TerminalOutputRequest, tx: Responder<TerminalOutputResponse>, _| {
                    match output.output(r) {
                        Ok(v) => tx.respond(v),
                        Err(e) => tx.respond_with_internal_error(e),
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |r: KillTerminalRequest, tx: Responder<KillTerminalResponse>, _| {
                    match kill.kill(r) {
                        Ok(v) => tx.respond(v),
                        Err(e) => tx.respond_with_internal_error(e),
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |r: ReleaseTerminalRequest,
                            tx: Responder<ReleaseTerminalResponse>,
                            _| {
                    match release.release(r) {
                        Ok(v) => tx.respond(v),
                        Err(e) => tx.respond_with_internal_error(e),
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |r: WaitForTerminalExitRequest,
                            tx: Responder<WaitForTerminalExitResponse>,
                            _| {
                    let pending = wait.wait(r);
                    tokio::spawn(async move {
                        let _ = match pending.await {
                            Ok(v) => tx.respond(v),
                            Err(e) => tx.respond_with_internal_error(e),
                        };
                    });
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
    }};
}
pub(crate) use with_terminals;

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{Duration, timeout};

    #[tokio::test]
    async fn authorized_output_keeps_utf8_tail_and_status_until_release() {
        let dir = tempfile::tempdir().unwrap();
        let terminals = Terminals::new(
            dir.path().to_owned(),
            Arc::new(|| crate::config::Permissions::parse("full-access").ok()),
        );
        let request = CreateTerminalRequest::new("s", "/bin/sh")
            .args(vec![
                "-c".into(),
                "printf '%s' \"$VALUE\"; printf z >&2; exit 7".into(),
            ])
            .env(vec![EnvVariable::new("VALUE", "甲乙")])
            .output_byte_limit(5u64);
        assert!(terminals.create(request.clone()).is_err());
        for (sid, preset, plan) in [
            ("s", "auto", false),
            ("s", "full-access", true),
            ("other", "full-access", false),
        ] {
            terminals.begin_turn(sid, preset, plan);
            assert!(terminals.create(request.clone()).is_err());
        }
        terminals.begin_turn("s", "full-access", false);
        let id = terminals.create(request).unwrap().terminal_id;
        assert!(
            terminals
                .kill(KillTerminalRequest::new("other", id.clone()))
                .is_err()
        );
        let status = terminals
            .wait(WaitForTerminalExitRequest::new("s", id.clone()))
            .await
            .unwrap()
            .exit_status;
        assert_eq!(status.exit_code, Some(7));
        let query = TerminalOutputRequest::new("s", id.clone());
        let result = terminals.output(query.clone()).unwrap();
        assert_eq!(result.output, "乙z");
        assert!(result.truncated);
        assert_eq!(result.exit_status, Some(status));
        terminals
            .release(ReleaseTerminalRequest::new("s", id))
            .unwrap();
        assert!(terminals.output(query).is_err());
    }

    #[tokio::test]
    async fn kill_release_and_cancel_unblock_waiters_and_stop_group() {
        let dir = tempfile::tempdir().unwrap();
        let terminals = Terminals::new(
            dir.path().to_owned(),
            Arc::new(|| crate::config::Permissions::parse("full-access").ok()),
        );
        terminals.begin_turn("s", "full-access", false);
        for action in ["kill", "release", "cancel"] {
            let id = terminals
                .create(
                    CreateTerminalRequest::new("s", "/bin/sh")
                        .args(vec!["-c".into(), "sleep 30 & printf ready; wait".into()]),
                )
                .unwrap()
                .terminal_id;
            let query = TerminalOutputRequest::new("s", id.clone());
            timeout(Duration::from_secs(3), async {
                while terminals.output(query.clone()).unwrap().output != "ready" {
                    tokio::task::yield_now().await;
                }
                let waiting = terminals.wait(WaitForTerminalExitRequest::new("s", id.clone()));

                match action {
                    "kill" => {
                        terminals.kill(KillTerminalRequest::new("s", id)).unwrap();
                    }
                    "release" => {
                        terminals
                            .release(ReleaseTerminalRequest::new("s", id))
                            .unwrap();
                    }
                    _ => terminals.cancel_all(),
                }
                let status = waiting.await;
                assert_eq!(
                    status.unwrap().exit_status.signal.as_deref(),
                    Some("SIGKILL")
                );
                assert_eq!(terminals.output(query).is_ok(), action == "kill");
            })
            .await
            .unwrap();
        }
        assert!(
            terminals
                .create(CreateTerminalRequest::new("s", "/bin/true"))
                .is_err()
        );
    }
}
