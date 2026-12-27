//! ACP terminals belong to one authorized prompt. No process is started during replay.
use agent_client_protocol::v1::schema::*;
use std::{
    collections::HashMap,
    io,
    os::unix::{fs::FileExt, process::ExitStatusExt},
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
};
use tokio::{
    process::Command,
    sync::{oneshot, watch},
};

#[derive(Clone)]
pub(crate) struct Terminals(Arc<Mutex<State>>);
struct State {
    workspace: PathBuf,
    permissions: crate::AcpPermissions,
    session: Option<String>,
    next: u64,
    terminals: HashMap<TerminalId, Terminal>,
}
struct Terminal {
    output: Arc<Output>,
    stop: Option<oneshot::Sender<()>>,
    exit: watch::Receiver<Option<Result<TerminalExitStatus, String>>>,
}
struct Output {
    file: std::fs::File,
    limit: Option<u64>,
}
impl Output {
    fn snapshot(&self) -> io::Result<TerminalOutputResponse> {
        let len = self.file.metadata()?.len();
        let limit = self
            .limit
            .unwrap_or(crate::MAX_CLIENT_READ)
            .min(crate::MAX_CLIENT_READ);
        let size = limit.min(len);
        let offset = len - size;
        let mut bytes = vec![0; size as usize];
        self.file.read_exact_at(&mut bytes, offset)?;
        let mut tail = bytes.as_slice();
        if offset > 0 {
            while tail.first().is_some_and(|b| b & 0xc0 == 0x80) {
                tail = &tail[1..];
            }
        }
        let mut text = String::from_utf8_lossy(tail).into_owned();
        let start = text.ceil_char_boundary(text.len().saturating_sub(limit as usize));
        text.drain(..start);
        Ok(TerminalOutputResponse::new(text, offset != 0 || start != 0))
    }
}

impl Terminals {
    pub(crate) fn new(workspace: PathBuf, permissions: crate::AcpPermissions) -> Self {
        Self(Arc::new(Mutex::new(State {
            workspace,
            permissions,
            session: None,
            next: 0,
            terminals: HashMap::new(),
        })))
    }
    pub(crate) fn begin_turn(&self, session_id: &str) {
        let mut state = self.0.lock().unwrap();
        state.terminals.clear();
        state.session = Some(session_id.to_owned());
    }
    pub(crate) fn cancel_all(&self) {
        let mut state = self.0.lock().unwrap();
        state.session = None;
        state.terminals.clear(); // Dropping the stop senders also cancels on disconnect.
    }
    fn authorized(&self, session: &SessionId) -> io::Result<std::sync::MutexGuard<'_, State>> {
        let state = self.0.lock().unwrap();
        if state.session.as_deref() != Some(session.0.as_ref()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ACP terminal requires the current active session and turn",
            ));
        }
        if (state.permissions)().map(|p| p.sandbox) != Some(praxis_config::config::SandboxMode::Off)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ACP host terminals require full-access. Use the agent's own tools within current permissions.",
            ));
        }
        Ok(state)
    }
    pub(crate) fn create(&self, req: CreateTerminalRequest) -> io::Result<CreateTerminalResponse> {
        let mut state = self.authorized(&req.session_id)?;
        let cwd = req.cwd.map_or_else(
            || state.workspace.clone(),
            |path| state.workspace.join(path),
        );
        // stdout and stderr share a file offset. Snapshots use pread and never move it.
        let output = Arc::new(Output {
            file: tempfile::tempfile()?,
            limit: req.output_byte_limit,
        });
        let mut command = Command::new(req.command);
        command
            .current_dir(cwd)
            .args(req.args)
            .envs(req.env.into_iter().map(|v| (v.name, v.value)))
            .stdin(Stdio::null())
            .stdout(output.file.try_clone()?)
            .stderr(output.file.try_clone()?)
            .process_group(0)
            .kill_on_drop(true);
        praxis_execution::cancel::set_pdeathsig(command.as_std_mut());
        let mut child = command.spawn()?;
        let group = child.id().unwrap() as i32;
        let (stop, mut stopped) = oneshot::channel();
        let (done, exit) = watch::channel(None);
        state.next += 1;
        let id = TerminalId::new(format!("terminal-{}", state.next));
        state.terminals.insert(
            id.clone(),
            Terminal {
                output,
                stop: Some(stop),
                exit,
            },
        );
        tokio::spawn(async move {
            let status = tokio::select! {
                status = child.wait() => {
                    // A shell may exit while its children are still writing.
                    praxis_execution::cancel::kill_group(group);
                    status
                },
                _ = &mut stopped => {
                    praxis_execution::cancel::kill_group(group);
                    child.wait().await
                }
            };
            let result = status.map(|s| {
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
        let output = t.output.clone();
        drop(state);
        Ok(output.snapshot()?.exit_status(status))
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

    #[test]
    fn terminal_snapshot_bounds_the_default_tail() {
        let output = Output {
            file: tempfile::tempfile().unwrap(),
            limit: None,
        };
        output
            .file
            .write_all_at(b"end", crate::MAX_CLIENT_READ)
            .unwrap();
        let snapshot = output.snapshot().unwrap();
        assert!(snapshot.truncated && snapshot.output.ends_with("end"));
        assert_eq!(snapshot.output.len(), crate::MAX_CLIENT_READ as usize);
    }

    #[tokio::test]
    async fn authorized_output_keeps_utf8_tail_and_status_until_release() {
        let dir = tempfile::tempdir().unwrap();
        let terminals = Terminals::new(
            dir.path().to_owned(),
            Arc::new(|| praxis_config::config::Permissions::parse("full-access").ok()),
        );
        let request = CreateTerminalRequest::new("s", "/bin/sh")
            .args(vec![
                "-c".into(),
                "printf '%s' \"$VALUE\"; printf z >&2; exit 7".into(),
            ])
            .env(vec![EnvVariable::new("VALUE", "甲乙")])
            .output_byte_limit(5u64);
        assert!(terminals.create(request.clone()).is_err());
        terminals.begin_turn("other");
        assert!(terminals.create(request.clone()).is_err());
        terminals.begin_turn("s");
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
            Arc::new(|| praxis_config::config::Permissions::parse("full-access").ok()),
        );
        terminals.begin_turn("s");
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
