//! Persistent Bash and Python execution. The caller owns artifacts and host services.
mod ipc;
mod kernel;
use kernel::{Files, Kernel};
pub use kernel::{KernelEnd, Kernels, remove_stale_dirs, spawn_daemon_child};
use praxis_config::config::Sandbox;
use praxis_execution::{Result, cancel::Cancellation};
use serde_json::Value;
use std::{
    fs::File,
    os::unix::{
        net::{UnixDatagram, UnixStream},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
    time::Instant,
};

/// Files, interpreter and inherited descriptor for one invocation.
pub struct Program<'a> {
    pub state: &'a Path,
    pub workspace: &'a Path,
    pub log: &'a Path,
    pub command: &'a str,
    pub shell: &'a str,
    pub sandbox: &'a Sandbox,
    pub env_exclude: &'a [String],
    pub env_references: &'a [String],
    pub python: bool,
    pub escalate: bool,
    pub reset: bool,
    pub channel_fd: i32,
    pub web_url: Option<&'a str>,
}

/// Dropping an unfinished invocation tears down its process group.
pub struct Running {
    kernel: Kernel,
    _files: Files,
    status_path: PathBuf,
    token: String,
    pending: Vec<(UnixStream, Vec<u8>)>,
    idle_step: usize,
    stderr_offset: u64,
    python: bool,
    escalate: bool,
    rebuilt: bool,
    started: Instant,
    log: File,
}
pub fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(-1)
}
fn snippet_bytes(text: &str, max_bytes: usize) -> &str {
    let trimmed = text.trim();
    if trimmed.len() <= max_bytes {
        return trimmed;
    }
    let mut start = trimmed.len() - max_bytes;
    while !trimmed.is_char_boundary(start) {
        start += 1;
    }
    &trimmed[start..]
}

fn format_exit_cause(status: i32) -> String {
    if status > 128 {
        format!("signal({})", status - 128)
    } else if status == 0 {
        "eof (exit 0)".to_owned()
    } else {
        format!("exit({status})")
    }
}

impl Kernels {
    /// Configure the child only on first use or after a reset.
    pub fn start(
        &mut self,
        program: Program<'_>,
        cancel: &Cancellation,
        started: Instant,
        configure: impl FnOnce(&mut Command) -> Result<()>,
    ) -> Result<Running> {
        let token = format!("{:032x}", rand::random::<u128>());
        let files = Files::new(program.state)?;
        std::fs::write(files.program.join("input"), program.command)?;
        if let Some(url) = program.web_url {
            std::fs::write(files.program.join("web_url"), url)?;
        }
        std::os::unix::fs::symlink(program.log.canonicalize()?, files.program.join("log"))?;
        let interpreter = if program.python { "python" } else { "bash" };
        let (mut kernel, rebuilt) = self.acquire(&program, configure)?;
        let log = File::open(program.log)?;
        let stderr_offset = kernel.stderr_pos();
        // A deadline reached during startup follows the same cleanup path as a running call.
        if let Err(err) = kernel.dispatch(program.channel_fd, files.status.path(), &token, cancel)
            && !cancel.is_cancelled()
        {
            let stderr = kernel.read_stderr(stderr_offset);
            tracing::warn!(
                interpreter,
                cause = "stdin write failed (EOF/broken pipe)",
                error = %err,
                stderr = %snippet_bytes(&stderr, 512),
                "kernel stdin write failed"
            );
            return Err(if stderr.is_empty() {
                err
            } else {
                format!("{err}\n{stderr}").into()
            });
        }
        let status_path = files.status.path().join("status");
        Ok(Running {
            kernel,
            _files: files,
            status_path,
            token,
            pending: Vec::new(),
            idle_step: 0,
            stderr_offset,
            python: program.python,
            escalate: program.escalate,
            rebuilt,
            started,
            log,
        })
    }

    /// Recycle a successful persistent interpreter and return state reset and diagnostics.
    pub fn finish(&mut self, running: Running, outcome: &KernelEnd) -> (bool, String) {
        let Running {
            mut kernel,
            stderr_offset,
            python,
            escalate,
            rebuilt,
            started,
            ..
        } = running;
        let interpreter = if python { "python" } else { "bash" };
        let cancelled = matches!(outcome, KernelEnd::Cancelled);
        let timed_out = matches!(outcome, KernelEnd::TimedOut);
        let reset = !matches!(outcome, KernelEnd::Reported { .. });
        let kernel_stderr = if reset {
            kernel.read_stderr(stderr_offset)
        } else {
            String::new()
        };
        if timed_out || cancelled {
            let cause = if cancelled { "cancelled" } else { "timeout" };
            let snippet = snippet_bytes(&kernel_stderr, 512);
            if snippet.is_empty() {
                tracing::warn!(
                    interpreter,
                    cause,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "kernel execution interrupted"
                );
            } else {
                tracing::warn!(
                    interpreter,
                    cause,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    stderr = %snippet,
                    "kernel execution interrupted"
                );
            }
        }
        if !reset && !escalate {
            self.recycle(python, kernel);
        }
        let reset = (reset && !escalate) || rebuilt;
        if reset {
            let cause = match outcome {
                KernelEnd::Cancelled => "cancelled".to_owned(),
                KernelEnd::TimedOut => "timeout".to_owned(),
                KernelEnd::Exited(status) => format_exit_cause(*status),
                KernelEnd::Reported { .. } => "interpreter_replaced".to_owned(),
            };
            let snippet = snippet_bytes(&kernel_stderr, 512);
            if snippet.is_empty() {
                tracing::warn!(interpreter, cause = %cause, "kernel stateReset");
            } else {
                tracing::warn!(
                    interpreter,
                    cause = %cause,
                    stderr = %snippet,
                    "kernel stateReset"
                );
            }
        }
        (reset, kernel_stderr)
    }
}
impl Running {
    pub fn poll(
        &mut self,
        execution: &Cancellation,
        turn: &Cancellation,
        deadline: Option<Instant>,
    ) -> Result<Option<KernelEnd>> {
        self.kernel
            .poll(&self.status_path, execution, turn, deadline)
    }
    pub fn log(&mut self) -> &mut File {
        &mut self.log
    }
    pub fn requests(
        &mut self,
        receive: impl FnOnce(&UnixDatagram) -> Result<Vec<UnixStream>>,
    ) -> Result<(bool, Vec<(UnixStream, Value)>)> {
        let received = receive(&self.kernel.channel)?;
        let activity = !received.is_empty();
        self.pending
            .extend(received.into_iter().map(|stream| (stream, Vec::new())));
        let ready = ipc::take_requests(&mut self.pending, &self.token)?;
        Ok((activity || !ready.is_empty(), ready))
    }
    pub fn wait(&mut self, activity: bool) {
        if activity {
            self.idle_step = 0;
            return;
        }
        let timeout = ipc::IPC_POLL_BACKOFF_MS[self.idle_step];
        self.idle_step = (self.idle_step + 1).min(ipc::IPC_POLL_BACKOFF_MS.len() - 1);
        ipc::poll_ipc(&self.kernel.channel, &self.pending, timeout);
    }
}
#[cfg(test)]
mod tests;
