//! Interpreter ownership, process groups and per-call files.
use super::{format_exit_cause, snippet_bytes};
use crate::{
    Result,
    agent::Execute,
    cancel::{Cancellation, ProcessGroup, set_pdeathsig},
    config::{Execution, Sandbox, SandboxMode, SessionConfig},
    history::{self, History},
    host,
};
use std::{
    env,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::{fs::DirBuilderExt, io::AsRawFd, net::UnixDatagram, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{LazyLock, OnceLock, mpsc},
    thread,
    time::Instant,
};

#[derive(Default)]
pub(crate) struct Kernels {
    bash: Option<Kernel>,
    python: Option<Kernel>,
    excluded: Vec<String>,
    shell: String,
    patterns: Vec<String>,
    sandbox: Sandbox,
}

pub(super) struct Kernel {
    child: Option<std::process::Child>,
    group: Option<ProcessGroup>,
    /// The host's end of the channel the interpreter's programs send their
    /// requests over.
    pub(super) channel: UnixDatagram,
    /// Captured stderr from the sandbox launcher and interpreter itself.
    stderr: File,
}

impl Kernel {
    pub(super) fn stderr_pos(&mut self) -> u64 {
        self.stderr.seek(SeekFrom::End(0)).unwrap_or(0)
    }

    pub(super) fn read_stderr(&mut self, offset: u64) -> String {
        read_stderr_from(&mut self.stderr, offset)
    }
}

pub(super) fn read_stderr_from(file: &mut File, offset: u64) -> String {
    const LIMIT: u64 = 4096;
    let Ok(end) = file.seek(SeekFrom::End(0)) else {
        return String::new();
    };
    if end <= offset {
        return String::new();
    }
    let start = offset.max(end.saturating_sub(LIMIT));
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    let _ = Read::by_ref(file).take(LIMIT).read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes).trim().to_owned();
    if text.is_empty() {
        return String::new();
    }
    if start > offset {
        format!("[truncated]\n{text}")
    } else {
        text
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        if let (Some(group), Some(child)) = (self.group.take(), self.child.take()) {
            let _ = group.stop(child);
        }
    }
}

pub(super) const BASH: &str = r#"
exec 3<&0 </dev/null
while IFS=' ' read -r _prx_status PRAXIS_HOST PRAXIS_CALL_TOKEN <&3; do
    export PRAXIS_HOST PRAXIS_CALL_TOKEN
    # The program and the log are under the name of the status directory.
    _prx_dir="$PRAXIS_EXEC_DIR/${_prx_status##*/}"
    if [ -f "$_prx_dir/web_url" ]; then
        IFS= read -r PRAXIS_WEB_URL <"$_prx_dir/web_url"
        export PRAXIS_WEB_URL
    else
        unset PRAXIS_WEB_URL
    fi
    . "$_prx_dir/input" 3<&- >|"$_prx_dir/log" 2>&1
    _prx_rc=$?
    unset PRAXIS_HOST PRAXIS_CALL_TOKEN PRAXIS_WEB_URL
    builtin printf '%s\n%s\n' "$_prx_rc" "$PWD" >"$_prx_status/status"
done
"#;

pub(super) const PYTHON: &str = r#"
import os, sys, traceback, ast, asyncio, inspect
_root = os.environ.get("PRAXIS_PYTHON")
if _root:
    sys.path.insert(0, _root)
import praxis
control = os.fdopen(os.dup(0))
os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
null = os.dup(1)
ns = {"__name__": "__main__", "praxis": praxis}
loop = asyncio.new_event_loop()
asyncio.set_event_loop(loop)
for line in control:
    # The program and the log are under the name of the status directory.
    report, host, token = line.split()
    root = os.path.join(os.environ["PRAXIS_EXEC_DIR"], os.path.basename(report))
    os.environ.update(PRAXIS_HOST=host, PRAXIS_CALL_TOKEN=token)
    _web_url_path = os.path.join(root, "web_url")
    if os.path.isfile(_web_url_path):
        with open(_web_url_path) as _wf:
            _web_url = _wf.read().strip()
        if _web_url:
            os.environ["PRAXIS_WEB_URL"] = _web_url
        else:
            os.environ.pop("PRAXIS_WEB_URL", None)
    else:
        os.environ.pop("PRAXIS_WEB_URL", None)
    with open(root+"/log", "wb") as log:
        os.dup2(log.fileno(), 1)
        os.dup2(log.fileno(), 2)
    status = 0
    try:
        with open(root+"/input") as f:
            code = compile(f.read(), "<praxis>", "exec", ast.PyCF_ALLOW_TOP_LEVEL_AWAIT)
        result = eval(code, ns)
        if inspect.isawaitable(result):
            loop.run_until_complete(result)
    except SystemExit as exc:
        if isinstance(exc.code, int):
            code = int(exc.code)
            status = code if -2147483648 <= code <= 2147483647 else 1
        else:
            status = int(exc.code is not None)
        if isinstance(exc.code, str):
            print(exc.code, file=sys.stderr)
    except BaseException:
        traceback.print_exc()
        status = 1
    finally:
        sys.stdout.flush()
        sys.stderr.flush()
        os.dup2(null, 1)
        os.dup2(null, 2)
        os.environ.pop("PRAXIS_HOST", None)
        os.environ.pop("PRAXIS_CALL_TOKEN", None)
        os.environ.pop("PRAXIS_WEB_URL", None)
    with open(report+"/status","w") as f:
        print(status, os.getcwd(), sep=chr(10), file=f)
"#;

fn install_praxis(history: &History) -> Result<std::path::PathBuf> {
    const SOURCE: &str = include_str!("../python/praxis/__init__.py");
    static HASH: LazyLock<String> = LazyLock::new(|| crate::sha256_hex(SOURCE.as_bytes()));
    let dir = history.state.join(HASH.as_str());
    let file = dir.join("praxis").join("__init__.py");
    if !file.is_file() {
        let parent = file.parent().unwrap();
        std::fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(SOURCE.as_bytes())?;
        if let Err(err) = temp.persist_noclobber(&file)
            && err.error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(err.error.into());
        }
    }
    Ok(dir)
}

/// Spawn persistent kernels on a process-lifetime thread so `PR_SET_PDEATHSIG`
/// tracks daemon termination instead of per-turn `drive` threads returning.
pub(crate) fn spawn_daemon_child(command: Command) -> io::Result<Child> {
    type SpawnReq = (Command, mpsc::Sender<io::Result<Child>>);
    static SPAWNER: OnceLock<mpsc::Sender<SpawnReq>> = OnceLock::new();
    let tx = SPAWNER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SpawnReq>();
        thread::spawn(move || {
            while let Ok((mut cmd, reply)) = rx.recv() {
                set_pdeathsig(&mut cmd);
                let _ = reply.send(cmd.spawn());
            }
        });
        tx
    });
    let (reply_tx, reply_rx) = mpsc::channel();
    tx.send((command, reply_tx))
        .map_err(|_| io::Error::other("kernel spawner exited"))?;
    reply_rx
        .recv()
        .map_err(|_| io::Error::other("kernel spawner closed"))?
}

impl Kernel {
    /// Start an interpreter under `sandbox`. It runs one program for each
    /// line `dir channel token` it reads, until its input closes.
    fn start(
        python: bool,
        history: &History,
        options: &Execution,
        env_references: &[String],
        sandbox: &Sandbox,
    ) -> Result<Self> {
        let exe = env::current_exe()?;
        let mut paths = vec![exe.parent().unwrap().to_owned()];
        paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
        let artifacts = history.state.join("artifacts");
        let mut command = if python {
            let mut cmd =
                crate::sandbox::command(sandbox, &history.workspace, &artifacts, "python3")?;
            cmd.args(["-u", "-c", PYTHON]);
            cmd
        } else {
            let mut cmd =
                crate::sandbox::command(sandbox, &history.workspace, &artifacts, &options.shell)?;
            cmd.args(["-c", BASH]);
            cmd
        };
        let (channel, inherited) = UnixDatagram::pair()?;
        channel.set_nonblocking(true)?;
        let fd = inherited.as_raw_fd();
        // Only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(move || {
                let done = if fd == host::CHANNEL_FD {
                    libc::fcntl(fd, libc::F_SETFD, 0)
                } else {
                    libc::dup2(fd, host::CHANNEL_FD)
                };
                if done == -1 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        options.filter_env(&mut command, env_references);
        command.env_remove("PRAXIS_WEB_URL");
        if python {
            command.env("PRAXIS_PYTHON", install_praxis(history)?);
            command.env("PRAXIS_SELF", &history.session);
            match history::identity(&history.state, &history.session)? {
                Some((Some(parent), _)) => {
                    command.env("PRAXIS_PARENT", parent);
                }
                _ => {
                    command.env_remove("PRAXIS_PARENT");
                }
            }
        }
        let stderr = tempfile::tempfile()?;
        command
            .process_group(0)
            .env("PATH", env::join_paths(paths)?)
            .env("PRAXIS_EXEC_DIR", history.state.join("exec"))
            .current_dir(&history.workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr.try_clone()?));
        let child = spawn_daemon_child(command)?;
        drop(inherited);
        let group = ProcessGroup::new(&Cancellation::new(), child.id() as i32)?;
        Ok(Self {
            child: Some(child),
            group: Some(group),
            channel,
            stderr,
        })
    }
}
/// The files of one execution. The program and its log are kept under the
/// state directory, where no confined program can write: one of another
/// session could otherwise replace what an approved escalation runs. The
/// exit status is the interpreter's to write, so it stays in a temporary
/// directory. The pid of this process is in both names, so a later daemon
/// removes them when this one ends without dropping them.
pub(super) struct Files {
    pub(super) program: PathBuf,
    pub(super) status: tempfile::TempDir,
}

impl Files {
    pub(super) fn new(state: &Path) -> Result<Self> {
        let status = tempfile::Builder::new()
            .prefix(&format!("prx-{}-", std::process::id()))
            .tempdir_in("/tmp")?;
        let program = state.join("exec").join(status.path().file_name().unwrap());
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&program)?;
        Ok(Self { program, status })
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.program);
    }
}

impl Kernels {
    pub(crate) fn clear(&mut self) {
        self.bash = None;
        self.python = None;
    }

    pub(crate) fn active(&self) -> &'static str {
        match (self.bash.is_some(), self.python.is_some()) {
            (true, true) => "bash, python",
            (true, false) => "bash",
            (false, true) => "python",
            (false, false) => "none",
        }
    }
    fn slot(&mut self, python: bool) -> &mut Option<Kernel> {
        if python {
            &mut self.python
        } else {
            &mut self.bash
        }
    }

    pub(super) fn recycle(&mut self, python: bool, kernel: Kernel) {
        *self.slot(python) = Some(kernel);
    }

    pub(super) fn acquire(
        &mut self,
        history: &History,
        program: &Execute,
        config: &SessionConfig,
        env_references: &[String],
    ) -> Result<(Kernel, bool)> {
        let options = &config.execution;
        // Interpreters keep the options they started with, so new options
        // replace them, and the program learns its state is gone.
        let mut rebuilt = false;
        if self.excluded != env_references
            || self.shell != options.shell
            || self.patterns != options.env_exclude
            || self.sandbox != config.sandbox
        {
            rebuilt = if program.python {
                self.python.is_some()
            } else {
                self.bash.is_some()
            };
            *self = Self {
                excluded: env_references.to_vec(),
                shell: options.shell.clone(),
                patterns: options.env_exclude.clone(),
                sandbox: config.sandbox.clone(),
                ..Default::default()
            };
        }
        let slot = self.slot(program.python);
        // An approved escalation runs in an interpreter of its own, outside
        // the sandbox, that ends after this one program.
        let unconfined = Sandbox {
            mode: SandboxMode::Off,
            ..Sandbox::default()
        };
        let sandbox = if program.escalate {
            &unconfined
        } else {
            &config.sandbox
        };
        let interpreter = if program.python { "python" } else { "bash" };
        if !program.escalate
            && let Some(mut old) = slot.take()
            && !program.reset
        {
            let Some(code) = old.exit()? else {
                return Ok((old, false));
            };
            let stderr = old.read_stderr(0);
            tracing::warn!(interpreter, cause = %format_exit_cause(code as i32), stderr = %snippet_bytes(&stderr,512), "previous kernel exited before execution; restarting");
            rebuilt = true;
        }
        let kernel = Kernel::start(program.python, history, options, env_references, sandbox)?;
        Ok((kernel, rebuilt))
    }
}

pub(super) enum KernelEnd {
    Reported { code: i32, cwd: String },
    Exited(i32),
    Cancelled,
    TimedOut,
}

// A status file has no completion timestamp. After the deadline it cannot
// establish that the interpreter finished in time.
fn reported(status: &Path, deadline: Option<Instant>) -> Option<KernelEnd> {
    let text = std::fs::read_to_string(status).ok()?;
    if deadline.is_some_and(|end| Instant::now() >= end) {
        return None;
    }
    let (code, cwd) = text.strip_suffix('\n')?.split_once('\n')?;
    Some(KernelEnd::Reported {
        code: code.parse().ok()?,
        cwd: cwd.to_owned(),
    })
}

impl Kernel {
    pub(super) fn poll(
        &mut self,
        status: &Path,
        execution: &Cancellation,
        turn: &Cancellation,
        deadline: Option<Instant>,
    ) -> Result<Option<KernelEnd>> {
        // Preserve a timely result even if the user has since cancelled.
        if let Some(end) = reported(status, deadline) {
            return Ok(Some(end));
        }
        if execution.is_cancelled() {
            let end = if turn.is_cancelled() {
                KernelEnd::Cancelled
            } else {
                KernelEnd::TimedOut
            };
            execution.cancel();
            self.stop()?;
            return Ok(Some(end));
        }
        Ok(self.exit()?.map(|code| KernelEnd::Exited(code as i32)))
    }

    fn exit(&self) -> io::Result<Option<i64>> {
        self.group
            .as_ref()
            .unwrap()
            .observe_exit(self.child.as_ref().unwrap())
    }

    fn stop(&mut self) -> io::Result<()> {
        self.group
            .take()
            .unwrap()
            .stop(self.child.take().unwrap())?;
        Ok(())
    }

    pub(super) fn dispatch(
        &mut self,
        status: &Path,
        token: &str,
        cancel: &Cancellation,
    ) -> Result<()> {
        cancel.while_running(|| {
            writeln!(
                self.child.as_mut().unwrap().stdin.as_mut().unwrap(),
                "{} fd:{} {}",
                status.display(),
                host::CHANNEL_FD,
                token
            )?;
            Ok(())
        })
    }
}

#[test]
fn expired_execution_cannot_reuse_a_status_file() {
    let status = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(status.path(), "0\n/work\n").unwrap();
    assert!(matches!(
        reported(status.path(), None),
        Some(KernelEnd::Reported { code: 0, .. })
    ));
    assert!(reported(status.path(), Some(Instant::now())).is_none());
}
