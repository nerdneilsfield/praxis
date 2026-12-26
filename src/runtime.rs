use crate::{
    ControlOp, Result, TurnOp,
    agent::{Delegation, Execute, LocalAgents},
    cancel::{Cancellation, ProcessGroup, set_pdeathsig},
    config::{Execution, ModelCatalog, Sandbox, SandboxMode, SessionConfig},
    daemon,
    history::{self, History, TurnWatch, text_of},
    host::{self, Request},
    mcp::Mcp,
    mode::Mode,
    rpc::{
        client::{RpcClient, RpcClientError},
        types::{
            AgentCallerParams, AgentListResult, AgentSendParams, AgentSendResult, AgentSpawnParams,
            AgentSpawnResult, AgentStatusResult, AgentTargetParams, AgentWaitNotification,
            AgentWaitParams, CallOutputParams, ControlApplyResult, EmptyResult, GroupAddParams,
            GroupCancelResult, GroupGetResult, GroupMembersResult, GroupNameParams,
            GroupSendParams, GroupSendResult, GroupWaitNotification, GroupWaitParams, OutputPage,
            PeerEventsParams, ScheduleAddParams, ScheduleInfo, ScheduleListParams,
            ScheduleListResult, ScheduleRemoveParams, ScheduleRunsParams, ScheduleRunsResult,
            SessionAskNotification, SessionAskParams, SessionEnqueueParams, SessionForkParams,
            SessionForkResult, SessionIdParams, SessionNotification, SessionPeerControlParams,
            SessionPeerStatusResult, SessionPeersResult, SessionQuestionReplyParams,
            SessionUnwatchParams, SessionWatchParams, SessionWatchResult, SessionWatchesParams,
            SessionWatchesResult,
        },
    },
    schedule::ScheduleKind,
    skills::Skills,
    undo,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    env,
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::{
        fs::DirBuilderExt,
        io::AsRawFd,
        net::{UnixDatagram, UnixStream},
        process::{CommandExt, ExitStatusExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc, LazyLock, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// Puts the questions of `user.ask` to the user and waits for the answers;
/// `None` when nobody gave any. The predicate tells it that the program
/// stopped waiting.
pub(crate) type Ask = Arc<dyn Fn(Value, &dyn Fn() -> bool) -> Result<Option<Value>> + Send + Sync>;

/// Opens a decision for `auto.start` or `revert` (kind `"auto"` or `"undo"`):
/// `(kind, summary, paths, diff, gone) -> accepted`. Only the daemon can ask.
pub(crate) type Confirm = Arc<
    dyn Fn(&'static str, String, Vec<String>, String, &dyn Fn() -> bool) -> Result<bool>
        + Send
        + Sync,
>;

pub(crate) fn call_error<T>(message: impl Into<String>) -> Result<T> {
    Err(message.into().into())
}

pub(crate) fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(-1)
}

const DEFAULT_SHELL_TIMEOUT_MS: u64 = 600_000;
const GOAL_CHECK_TIMEOUT: Duration = Duration::from_secs(600);
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TCP_KEEPALIVE: Duration = Duration::from_secs(30);
const HTTP_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const IPC_POLL_BACKOFF_MS: [libc::c_int; 4] = [2, 5, 15, 25];
const MAX_UNLIMITED_LINES: usize = 10_000;
const MAX_UNLIMITED_BYTES: usize = 4 * 1024 * 1024;

static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("praxis-runtime")
        .enable_all()
        .build()
        .expect("failed to build shared runtime")
});

static HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(HTTP_CONNECT_TIMEOUT)
        .tcp_keepalive(Some(HTTP_TCP_KEEPALIVE))
        .pool_idle_timeout(HTTP_POOL_IDLE_TIMEOUT)
        .timeout(HTTP_TIMEOUT)
        .build()
        .expect("failed to build shared HTTP client")
});

fn poll_ipc(channel: &UnixDatagram, pending: &[(UnixStream, Vec<u8>)], timeout_ms: libc::c_int) {
    let mut fds = Vec::with_capacity(1 + pending.len());
    fds.push(libc::pollfd {
        fd: channel.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    for (stream, _) in pending {
        fds.push(libc::pollfd {
            fd: stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
    }
    let _ = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
}

struct GoalCheck {
    exit_code: i32,
    output: String,
}

/// Run the goal's check command like a command hook: with the session shell
/// in the workspace, inside the session's sandbox. It has its own ten-minute
/// limit and follows `cancel`, which ends with the execution's deadline.
fn run_goal_check(
    history: &History,
    config: &crate::config::SessionConfig,
    command: &str,
    cancel: &Cancellation,
) -> Result<GoalCheck> {
    let ran = crate::hooks::command(
        command,
        &history.workspace,
        &history.state.join("artifacts"),
        config,
    )
    .and_then(|process| {
        crate::hooks::run(
            process,
            "",
            cancel,
            config.execution.result_bytes,
            GOAL_CHECK_TIMEOUT,
        )
    })
    .map_err(|error| host::failure("failed", format!("goal check failed: {error}")))?;
    if cancel.is_cancelled() {
        return Err("turn cancelled".into());
    }
    let mut output = ran.stdout;
    if !output.is_empty() && !output.ends_with('\n') && !ran.stderr.is_empty() {
        output.push('\n');
    }
    output.push_str(&ran.stderr);
    let exit_code = match ran.code {
        Some(code) => code as i32,
        None => {
            if !output.is_empty() && !output.ends_with('\n') {
                output.push('\n');
            }
            output.push_str("goal check timed out after 600 seconds\n");
            124
        }
    };
    Ok(GoalCheck { exit_code, output })
}

#[derive(Default)]
pub(crate) struct Kernels {
    bash: Option<Kernel>,
    python: Option<Kernel>,
    excluded: Vec<String>,
    shell: String,
    patterns: Vec<String>,
    sandbox: Sandbox,
}

struct Kernel {
    child: Option<std::process::Child>,
    group: Option<ProcessGroup>,
    /// The host's end of the channel the interpreter's programs send their
    /// requests over.
    channel: UnixDatagram,
    /// Captured stderr from the sandbox launcher and interpreter itself.
    stderr: File,
}

impl Kernel {
    fn stderr_pos(&mut self) -> u64 {
        self.stderr.seek(SeekFrom::End(0)).unwrap_or(0)
    }

    fn read_stderr(&mut self, offset: u64) -> String {
        read_stderr_from(&mut self.stderr, offset)
    }
}

fn read_stderr_from(file: &mut File, offset: u64) -> String {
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

fn spawn_scoped<'scope, 'env, F>(scope: &'scope thread::Scope<'scope, 'env>, f: F)
where
    F: FnOnce() + Send + 'scope,
{
    let span = tracing::Span::current();
    scope.spawn(move || {
        let _enter = span.enter();
        f();
    });
}

fn spawn_with_span<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    let span = tracing::Span::current();
    thread::spawn(move || {
        let _enter = span.enter();
        f();
    });
}

impl Drop for Kernel {
    fn drop(&mut self) {
        if let (Some(group), Some(child)) = (self.group.take(), self.child.take()) {
            let _ = group.stop(child);
        }
    }
}

const BASH: &str = r#"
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

const PYTHON: &str = r#"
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
    const SOURCE: &str = include_str!("python/praxis/__init__.py");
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
        let group = ProcessGroup::new(&crate::cancel::Cancellation::new(), child.id() as i32)?;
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
struct Files {
    program: PathBuf,
    status: tempfile::TempDir,
}

impl Files {
    fn new(state: &Path) -> Result<Self> {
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

fn progress_snapshot<'a>(
    log: &mut (impl Read + Seek),
    previous: &'a mut String,
    limit: usize,
) -> io::Result<Option<&'a str>> {
    let position = log.stream_position()?;
    let end = log.seek(SeekFrom::End(0))?;
    if end == position {
        return Ok(None);
    }
    // Allow up to three pending UTF-8 bytes beyond the visible tail.
    let start = end.saturating_sub(limit as u64 + 3);
    log.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; (end - start) as usize];
    log.read_exact(&mut bytes)?;
    let complete = crate::process::output_chunk(&bytes, bytes.len(), false);
    let text = String::from_utf8_lossy(complete);
    let tail = &text[text.ceil_char_boundary(text.len().saturating_sub(limit))..];
    if tail.is_empty() || tail == previous.as_str() {
        return Ok(None);
    }
    previous.clear();
    previous.push_str(tail);
    Ok(Some(previous.as_str()))
}

fn execution_timeout_ms(
    configured: Option<u64>,
    requested: Option<u64>,
    python: bool,
) -> Option<u64> {
    configured
        .into_iter()
        .chain(requested)
        .min()
        .or((!python).then_some(DEFAULT_SHELL_TIMEOUT_MS))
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
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn execute(
        &mut self,
        history: &mut History,
        program: &mut Execute,
        config: &SessionConfig,
        mcp: &mut Mcp,
        skills: &mut Skills,
        delegation: Option<&Delegation>,
        hosted: bool,
        agents: &Arc<LocalAgents>,
        ask: Option<&Ask>,
        catalog: &ModelCatalog,
        confirm: Option<&Confirm>,
        web_url: Option<&str>,
    ) -> Result<Value> {
        let options = &config.execution;
        let env_references = &config.env_references()[..];
        let started = Instant::now();
        let deadline = execution_timeout_ms(options.timeout_ms, program.timeout_ms, program.python)
            .and_then(|ms| started.checked_add(Duration::from_millis(ms)));
        let (cancel, deadline) = history.cancellation().follow_with_deadline(deadline);
        history.cancellation().check()?;
        let files = Files::new(&history.state)?;
        let token = format!("{:032x}", rand::random::<u128>());
        let (output_id, path, ()) = history.archive("log", |_| Ok(()))?;
        std::fs::write(files.program.join("input"), &program.command)?;
        if let Some(url) = web_url.map(str::trim).filter(|u| !u.is_empty()) {
            std::fs::write(files.program.join("web_url"), url)?;
        }
        std::os::unix::fs::symlink(path.canonicalize()?, files.program.join("log"))?;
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
        let slot = if program.python {
            &mut self.python
        } else {
            &mut self.bash
        };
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
        let mut kernel = if program.escalate {
            Kernel::start(program.python, history, options, env_references, sandbox)?
        } else {
            match slot.take() {
                Some(kernel)
                    if !program.reset
                        && kernel
                            .group
                            .as_ref()
                            .unwrap()
                            .observe_exit(kernel.child.as_ref().unwrap())?
                            .is_none() =>
                {
                    kernel
                }
                Some(mut old) => {
                    if !program.reset
                        && let Some(code) = old
                            .group
                            .as_ref()
                            .unwrap()
                            .observe_exit(old.child.as_ref().unwrap())?
                    {
                        let cause = format_exit_cause(code as i32);
                        let stderr = old.read_stderr(0);
                        let stderr_snippet = snippet_bytes(&stderr, 512);
                        tracing::warn!(
                            interpreter,
                            cause = %cause,
                            stderr = %stderr_snippet,
                            "previous kernel exited before execution; restarting"
                        );
                    }
                    Kernel::start(program.python, history, options, env_references, sandbox)?
                }
                None => Kernel::start(program.python, history, options, env_references, sandbox)?,
            }
        };
        let mut log = File::open(&path)?;
        let stderr_offset = kernel.stderr_pos();
        if let Err(err) = writeln!(
            kernel.child.as_mut().unwrap().stdin.as_mut().unwrap(),
            "{} fd:{} {}",
            files.status.path().display(),
            host::CHANNEL_FD,
            token
        ) {
            let stderr = kernel.read_stderr(stderr_offset);
            tracing::warn!(
                interpreter,
                cause = "stdin write failed (EOF/broken pipe)",
                error = %err,
                stderr = %snippet_bytes(&stderr, 512),
                "kernel stdin write failed"
            );
            return Err(if stderr.is_empty() {
                err.into()
            } else {
                format!("{err}\n{stderr}").into()
            });
        }
        let status_path = files.status.path().join("status");
        mcp.set_env_references(env_references);
        let servers = mcp.servers();
        let mcp = &*mcp;
        let mut pending = Vec::new();
        let mut fetches: Vec<(
            UnixStream,
            mpsc::Receiver<std::result::Result<Fetched, String>>,
        )> = Vec::new();
        let mut scrapes: Vec<(
            UnixStream,
            mpsc::Receiver<crate::web::ScrapedPage>,
            Option<usize>,
        )> = Vec::new();
        let mut maps: Vec<(UnixStream, mpsc::Receiver<crate::web::WebMapResult>)> = Vec::new();
        let mut crawls: Vec<(UnixStream, mpsc::Receiver<crate::web::WebCrawlResult>)> = Vec::new();
        let mut searches: Vec<(UnixStream, mpsc::Receiver<WebSearchUpdate>)> = Vec::new();
        type AskReply = std::result::Result<Option<Value>, String>;
        let mut proposals: Vec<mpsc::Receiver<(UnixStream, AskReply)>> = Vec::new();
        // Set when this execution ends: a `user.ask` it left waiting is over.
        let ended = Arc::new(AtomicBool::new(false));
        let mut idle_step = 0usize;
        // Only foreground calls start with a recorded operation. Hooks share
        // History and would otherwise publish under the last execution ID.
        let execution_id = if program.operations.is_empty() {
            None
        } else {
            history.current_execution()
        };
        let mut preview = String::new();
        let preview_limit = options.result_bytes.min(4096);
        let mut next_preview = started + Duration::from_millis(200);
        struct EndGuard<'a> {
            ended: &'a AtomicBool,
            cancel: &'a Cancellation,
        }
        impl Drop for EndGuard<'_> {
            fn drop(&mut self) {
                self.ended.store(true, Ordering::Release);
                self.cancel.cancel();
            }
        }
        let outcome = thread::scope(|scope| -> Result<_> {
            let _end = EndGuard {
                ended: &ended,
                cancel: &cancel,
            };
            loop {
                if cancel.is_cancelled() {
                    cancel.cancel();
                    kernel
                        .group
                        .take()
                        .unwrap()
                        .stop(kernel.child.take().unwrap())?;
                    break Ok((130, true, true, None));
                }
                if let Ok(text) = std::fs::read_to_string(&status_path)
                    && let Some((code, cwd)) =
                        text.strip_suffix('\n').and_then(|v| v.split_once('\n'))
                    && let Ok(code) = code.parse::<i32>()
                {
                    break Ok((code, false, false, Some(cwd.to_owned())));
                }
                if let Some(code) = kernel
                    .group
                    .as_ref()
                    .unwrap()
                    .observe_exit(kernel.child.as_ref().unwrap())?
                {
                    break Ok((code as i32, false, true, None));
                }
                if let Some(id) = &execution_id
                    && preview_limit > 0
                    && Instant::now() >= next_preview
                {
                    // History persists events. Poll silent logs cheaply and
                    // coalesce active output into at most one write per second.
                    if let Some(output) = progress_snapshot(&mut log, &mut preview, preview_limit)?
                    {
                        history.event(
                            "execution_progress",
                            &json!({"execution_id": id, "output": output}),
                        )?;
                        next_preview = Instant::now() + Duration::from_secs(1);
                    } else {
                        next_preview = Instant::now() + Duration::from_millis(200);
                    }
                }
                let received = host::receive(&kernel.channel)?;
                let mut activity = !received.is_empty();
                pending.extend(received.into_iter().map(|stream| (stream, Vec::new())));
                let ready = take_requests(&mut pending, &token)?;
                if !ready.is_empty() {
                    activity = true;
                }
                // A fetch answers when its request returns, so that the
                // connection it came in on does not hold the loop.
                for (stream, fetched) in std::mem::take(&mut fetches) {
                    match fetched.try_recv() {
                        Ok(result) => {
                            activity = true;
                            host::respond(
                                stream,
                                result.map_err(Into::into).and_then(|fetched| {
                                    store(history, fetched, options.result_bytes)
                                }),
                            );
                        }
                        Err(mpsc::TryRecvError::Empty) => fetches.push((stream, fetched)),
                        Err(mpsc::TryRecvError::Disconnected) => {
                            activity = true;
                            tracing::error!(
                                channel = "web_fetch",
                                "worker thread disconnected before sending result"
                            );
                        }
                    }
                }
                for (stream, scraped, max_length) in std::mem::take(&mut scrapes) {
                    match scraped.try_recv() {
                        Ok(page) => {
                            activity = true;
                            let budget = max_length.unwrap_or(options.result_bytes);
                            host::respond(stream, store_scrape(history, page, budget));
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            scrapes.push((stream, scraped, max_length))
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            activity = true;
                            tracing::error!(
                                channel = "web_scrape",
                                "worker thread disconnected before sending result"
                            );
                        }
                    }
                }
                for (stream, mapped) in std::mem::take(&mut maps) {
                    match mapped.try_recv() {
                        Ok(result) => {
                            activity = true;
                            host::respond(stream, serde_json::to_value(result).map_err(Into::into));
                        }
                        Err(mpsc::TryRecvError::Empty) => maps.push((stream, mapped)),
                        Err(mpsc::TryRecvError::Disconnected) => {
                            activity = true;
                            tracing::error!(
                                channel = "web_map",
                                "worker thread disconnected before sending result"
                            );
                        }
                    }
                }
                for (stream, crawled) in std::mem::take(&mut crawls) {
                    match crawled.try_recv() {
                        Ok(result) => {
                            activity = true;
                            host::respond(
                                stream,
                                store_crawl(history, result, options.result_bytes),
                            );
                        }
                        Err(mpsc::TryRecvError::Empty) => crawls.push((stream, crawled)),
                        Err(mpsc::TryRecvError::Disconnected) => {
                            activity = true;
                            tracing::error!(
                                channel = "web_crawl",
                                "worker thread disconnected before sending result"
                            );
                        }
                    }
                }
                for (stream, rx) in std::mem::take(&mut searches) {
                    let mut current = Some((stream, rx));
                    while let Some((stream, rx)) = current.take() {
                        match rx.try_recv() {
                            Ok(WebSearchUpdate::Call(event)) => {
                                activity = true;
                                let _ = history.event("web_search_call", &json!(event));
                                current = Some((stream, rx));
                            }
                            Ok(WebSearchUpdate::Done(event)) => {
                                activity = true;
                                if event.error.is_some() {
                                    let _ = history.event("web_search_failed", &json!(event));
                                } else {
                                    let _ = history.event("web_search_result", &json!(event));
                                    let _ = history.event("web_search_finished", &json!(event));
                                }
                                let reply = serde_json::to_value(&event)
                                    .map(|mut out| {
                                        out["ok"] = json!(event.error.is_none());
                                        out
                                    })
                                    .map_err(Into::into);
                                host::respond(stream, reply);
                            }
                            Err(mpsc::TryRecvError::Empty) => searches.push((stream, rx)),
                            Err(mpsc::TryRecvError::Disconnected) => {
                                activity = true;
                                tracing::error!(
                                    channel = "web_search",
                                    "worker thread disconnected before sending result"
                                );
                            }
                        }
                    }
                }
                for rx in std::mem::take(&mut proposals) {
                    match rx.try_recv() {
                        Ok((stream, result)) => {
                            activity = true;
                            let reply = ask_value(result, "the user declined the plan").and_then(
                                |answers| {
                                    let first = &answers[0];
                                    let choice =
                                        first["choices"][0].as_str().unwrap_or_default().to_owned();
                                    if choice == "批准并执行" {
                                        let turn = history.turn_id().to_owned();
                                        history.set_mode(&turn, Mode::Build)?;
                                        Ok(json!("已批准，开始执行"))
                                    } else {
                                        Ok(json!({"choice": choice, "text": first["text"].clone()}))
                                    }
                                },
                            );
                            host::respond(stream, reply);
                        }
                        Err(mpsc::TryRecvError::Empty) => proposals.push(rx),
                        Err(mpsc::TryRecvError::Disconnected) => {
                            activity = true;
                            tracing::error!(
                                channel = "plan_propose",
                                "worker thread disconnected before sending result"
                            );
                        }
                    }
                }
                for (stream, req) in ready {
                    let cancellation = cancel.clone();
                    match req {
                        Request::AgentSpawn { .. }
                        | Request::AgentReuse { .. }
                        | Request::AgentList
                        | Request::AgentStatus { .. }
                        | Request::AgentWait { .. }
                        | Request::AgentEvents { .. }
                        | Request::AgentSend { .. }
                        | Request::AgentCancel { .. } => {
                            serve_agent(
                                stream,
                                req,
                                history,
                                delegation,
                                &cancellation,
                                hosted,
                                agents,
                            )?;
                        }
                        Request::SessionControl {
                            session,
                            control,
                            name,
                            effort,
                            through,
                            seq,
                        } if session == "self" => {
                            let result = self_control(
                                history, catalog, &control, name, effort, through, seq,
                            );
                            host::respond(stream, result);
                        }
                        Request::SessionList
                        | Request::SessionStatus { .. }
                        | Request::SessionHistory { .. }
                        | Request::SessionCallOutput(_)
                        | Request::SessionEvents { .. }
                        | Request::SessionSend { .. }
                        | Request::SessionInbox { .. }
                        | Request::SessionDelivery { .. }
                        | Request::SessionCancel { .. }
                        | Request::SessionControl { .. }
                        | Request::SessionWatch { .. }
                        | Request::SessionUnwatch { .. }
                        | Request::SessionWatches
                        | Request::SessionAsk { .. }
                        | Request::SessionReply { .. }
                        | Request::GroupGet { .. }
                        | Request::GroupAdd { .. }
                        | Request::GroupMembers { .. }
                        | Request::GroupSend { .. }
                        | Request::GroupWait { .. }
                        | Request::GroupCancel { .. }
                        | Request::Sleep { .. } => {
                            serve_session(stream, req, history, hosted, agents)?;
                        }
                        Request::UserAsk { questions } => {
                            if let Err(err) = validate_ask_questions(&questions) {
                                host::respond(stream, Err(host::failure("invalid", err)));
                            } else {
                                spawn_ask(
                                    ask,
                                    stream,
                                    questions,
                                    cancellation,
                                    &ended,
                                    "user.ask needs the daemon; this turn runs in the foreground",
                                    |stream, result| {
                                        host::respond(
                                            stream,
                                            ask_value(result, "the user declined to answer"),
                                        );
                                    },
                                );
                            }
                        }
                        Request::PlanPropose { summary } => {
                            if history.mode()? != Mode::Plan {
                                host::respond(
                                    stream,
                                    Err(host::failure(
                                        "invalid",
                                        "plan.propose is only available in plan mode",
                                    )),
                                );
                            } else {
                                let question = json!([{
                                    "question": format!("Approve this plan?\n\n{summary}"),
                                    "header": "计划审批",
                                    "options": [
                                        {"label": "批准并执行", "description": "切换到 build 模式并立即开始执行"},
                                        {"label": "继续修改", "description": "留在 plan 模式继续修改计划"},
                                        {"label": "留在 plan", "description": "留在 plan 模式，不开始执行"}
                                    ],
                                    "multi": false
                                }]);
                                let (tx, rx) = mpsc::channel();
                                proposals.push(rx);
                                spawn_ask(
                                    ask,
                                    stream,
                                    question,
                                    cancellation,
                                    &ended,
                                    "plan.propose needs the daemon; this turn runs in the foreground",
                                    move |stream, result| {
                                        let _ = tx.send((stream, result));
                                    },
                                );
                            }
                        }
                        Request::ModelsList => {
                            let result = stored_session(history).and_then(|stored| {
                                catalog.agent_json(stored.model.name.as_deref())
                            });
                            host::respond(stream, result);
                        }
                        Request::ModeSet { mode } => {
                            host::respond(stream, set_plan_mode(history, &mode));
                        }
                        Request::AutoStart {
                            overnight,
                            goal,
                            check,
                            turns,
                            time,
                            cost,
                        } => {
                            let peer = stream.try_clone().ok();
                            let gone = || {
                                ended.load(Ordering::Acquire)
                                    || cancellation.is_cancelled()
                                    || peer.as_ref().is_some_and(peer_closed)
                            };
                            let result = start_auto(
                                history, goal, check, turns, time, cost, overnight, confirm, &gone,
                            );
                            host::respond(stream, result);
                        }
                        Request::AutoStop => {
                            host::respond(stream, stop_auto(history));
                        }
                        Request::SessionFork {
                            prompt,
                            name,
                            turn_id,
                            boundary,
                        } => {
                            let result = if !hosted {
                                Err(host::failure(
                                    "denied",
                                    "session.fork needs the daemon; this turn runs in the foreground",
                                ))
                            } else {
                                stored_session(history).and_then(|stored| {
                                    daemon_call::<_, SessionForkResult>(
                                        &history.state,
                                        "session/fork",
                                        SessionForkParams {
                                            expected_seq: None,
                                            turn_id,
                                            boundary,
                                            session_id: history.session.clone(),
                                            workspace: Some(
                                                history.workspace.to_string_lossy().into_owned(),
                                            ),
                                            config: stored
                                                .config_path
                                                .map(|path| path.to_string_lossy().into_owned()),
                                            origin: None,
                                            prompt,
                                            name,
                                            by_model: true,
                                            btw_turns: Vec::new(),
                                        },
                                    )
                                    .map(|res| json!(res))
                                })
                            };
                            host::respond(stream, result);
                        }
                        Request::Refine { global } => {
                            let result = enqueue_turn(history, hosted, TurnOp::Refine { global });
                            host::respond(stream, result);
                        }
                        Request::Distill { goal, global } => {
                            let result =
                                enqueue_turn(history, hosted, TurnOp::Distill { goal, global });
                            host::respond(stream, result);
                        }
                        Request::SessionRevert => {
                            let peer = stream.try_clone().ok();
                            let gone = || {
                                ended.load(Ordering::Acquire)
                                    || cancellation.is_cancelled()
                                    || peer.as_ref().is_some_and(peer_closed)
                            };
                            host::respond(stream, revert_changes(history, confirm, &gone));
                        }
                        Request::SessionName { name } => {
                            host::respond(stream, rename_session(history, &name));
                        }
                        Request::SessionReload => {
                            host::respond(stream, reload_session(history, skills));
                        }
                        Request::McpServers => host::respond(stream, Ok(servers.clone())),
                        Request::ScheduleAdd { .. }
                        | Request::ScheduleRuns { .. }
                        | Request::ScheduleList
                        | Request::ScheduleRemove { .. } => {
                            serve_schedule(stream, req, history, hosted)?;
                        }
                        Request::JobsStart { .. }
                        | Request::JobsList { .. }
                        | Request::JobsGet { .. }
                        | Request::JobsRead { .. }
                        | Request::JobsStop { .. } => {
                            serve_jobs(stream, req, history, hosted)?;
                        }
                        Request::ArtifactsList { .. }
                        | Request::ArtifactsGet { .. }
                        | Request::ArtifactsRead { .. } => {
                            serve_artifacts(stream, req, history, hosted)?;
                        }
                        Request::HandoffCreate { .. } | Request::HandoffRead { .. } => {
                            serve_handoff(stream, req, history, hosted)?;
                        }
                        Request::PortsForward { .. }
                        | Request::PortsList
                        | Request::PortsClose { .. } => {
                            serve_ports(stream, req, history, hosted)?;
                        }
                        Request::MemoryList { .. }
                        | Request::MemorySearch { .. }
                        | Request::MemoryCreate { .. }
                        | Request::MemoryUpdate { .. }
                        | Request::MemoryDelete { .. } => {
                            serve_memory(stream, req, history, hosted)?;
                        }
                        Request::McpSearch { query, limit } => {
                            spawn_scoped(scope, move || {
                                let result = mcp
                                    .search(&query, limit, &cancellation, deadline)
                                    .map_err(host::mcp_failure);
                                host::respond(stream, result);
                            });
                        }
                        Request::McpTools { server } => {
                            spawn_scoped(scope, move || {
                                let result = mcp
                                    .tools(&server, &cancellation, deadline)
                                    .map_err(host::mcp_failure);
                                host::respond(stream, result);
                            });
                        }
                        Request::McpCall {
                            server,
                            tool,
                            arguments,
                        } => {
                            spawn_scoped(scope, move || {
                                let result = mcp
                                    .call(&server, &tool, &arguments, &cancellation, deadline)
                                    .map_err(host::mcp_failure);
                                host::respond(stream, result);
                            });
                        }
                        Request::OutputLines {
                            id,
                            offset,
                            contains,
                            limit,
                        } => {
                            let path = history.artifact(&id).map_err(|e| e.to_string());
                            let writing = id == output_id || history.processes().writing(&id);
                            spawn_scoped(scope, move || {
                                host::respond(
                                    stream,
                                    path.map_err(Into::into).and_then(|path| {
                                        output_lines(
                                            File::open(path)?,
                                            offset,
                                            contains,
                                            limit,
                                            writing,
                                        )
                                        .map(|page| json!(page))
                                    }),
                                )
                            });
                        }
                        Request::WebFetch { url, raw } => {
                            let web = config.web.clone();
                            let (tx, rx) = mpsc::channel();
                            spawn_scoped(scope, move || {
                                let _ = tx.send(
                                    fetch(
                                        &web,
                                        &url,
                                        raw,
                                        options.result_bytes * FETCH_FACTOR,
                                        &cancellation,
                                    )
                                    .map_err(|e| e.to_string()),
                                );
                            });
                            fetches.push((stream, rx));
                        }
                        Request::WebScrape {
                            url,
                            formats,
                            only_main_content,
                            include_tags,
                            exclude_tags,
                            max_length,
                            backend,
                        } => {
                            let web = config.web.clone();
                            let scrape_options = crate::web::WebScrapeOptions {
                                formats,
                                only_main_content,
                                include_tags,
                                exclude_tags,
                                max_length,
                                backend,
                            };
                            let (tx, rx) = mpsc::channel();
                            spawn_scoped(scope, move || {
                                let _ = tx.send(execute_web_scrape(
                                    &web,
                                    mcp,
                                    &url,
                                    &scrape_options,
                                    options.result_bytes * FETCH_FACTOR,
                                    &cancellation,
                                    deadline,
                                ));
                            });
                            scrapes.push((stream, rx, max_length));
                        }
                        Request::WebMap {
                            url,
                            search,
                            limit,
                            include_paths,
                            exclude_paths,
                            backend,
                        } => {
                            let web = config.web.clone();
                            let map_options = crate::web::WebMapOptions {
                                search,
                                limit: limit.unwrap_or(100),
                                include_paths,
                                exclude_paths,
                                backend,
                            };
                            let (tx, rx) = mpsc::channel();
                            spawn_scoped(scope, move || {
                                let _ = tx.send(execute_web_map(
                                    &web,
                                    mcp,
                                    &url,
                                    &map_options,
                                    options.result_bytes * FETCH_FACTOR,
                                    &cancellation,
                                    deadline,
                                ));
                            });
                            maps.push((stream, rx));
                        }
                        Request::WebCrawl {
                            url,
                            job_id,
                            limit,
                            max_depth,
                            include_paths,
                            exclude_paths,
                            backend,
                        } => {
                            let web = config.web.clone();
                            let crawl_options = crate::web::WebCrawlOptions {
                                url,
                                job_id,
                                limit,
                                max_depth,
                                include_paths,
                                exclude_paths,
                                backend,
                            };
                            let (tx, rx) = mpsc::channel();
                            spawn_scoped(scope, move || {
                                let _ = tx.send(execute_web_crawl(
                                    &web,
                                    mcp,
                                    &crawl_options,
                                    &cancellation,
                                    deadline,
                                ));
                            });
                            crawls.push((stream, rx));
                        }
                        Request::WebSearch {
                            query,
                            limit,
                            backend,
                        } => match prepare_web_search(
                            history,
                            config,
                            &query,
                            limit.unwrap_or(5).clamp(1, 20),
                            backend.as_deref(),
                        ) {
                            Err(event) => {
                                let reply = serde_json::to_value(&event)
                                    .map(|mut out| {
                                        out["ok"] = json!(false);
                                        out
                                    })
                                    .map_err(Into::into);
                                host::respond(stream, reply);
                            }
                            Ok(prepared) => {
                                let web = config.web.clone();
                                let (tx, rx) = mpsc::channel();
                                spawn_scoped(scope, move || {
                                    let _ = execute_web_search(
                                        prepared,
                                        &web,
                                        mcp,
                                        &cancellation,
                                        deadline,
                                        Some(tx),
                                    );
                                });
                                searches.push((stream, rx));
                            }
                        },
                        req => {
                            let result = (|| -> Result<Value> {
                                Ok(match req {
                                    Request::BotWorkspaces | Request::BotCreateChat { .. } => {
                                        if !hosted || history.prompt_key()?.1.is_none() {
                                            return Err(host::failure("denied", "requires a daemon bot session"));
                                        }
                                        let mut list = daemon_call::<_, crate::rpc::types::WorkspaceListResult>(
                                            &history.state, "workspace/list", crate::rpc::types::WorkspaceListParams::default(),
                                        )?;
                                        if let Some(ws) = history::bot_workspace(&history.state, &history.session)? {
                                            list.workspaces.retain(|path| path == &ws);
                                        }
                                        if let Request::BotCreateChat { workspace } = req {
                                            if !list.workspaces.contains(&workspace) {
                                                return Err(host::failure("denied", "choose a registered workspace from praxis.workspaces()"));
                                            }
                                            daemon_call::<_, Value>(&history.state, "session/create", json!({
                                                "workspace": workspace,
                                                "config": stored_session(history)?.config_path,
                                            }))?
                                        } else {
                                            json!(list.workspaces)
                                        }
                                    }
                                    Request::HistorySearch(mut params) => {
                                        let mut resolved = history::resolve_search(&params)?;
                                        resolved.workspace = history::bot_workspace(&history.state, &history.session)?;
                                        if hosted && resolved.workspace.is_some() {
                                            if let Some(id) = &resolved.session_id {
                                                let id = history::resolve_session(&history.state, id)?;
                                                history::require_workspace(&history.workspace, &history.state, &id)?;
                                                resolved.session_id = Some(id);
                                            }
                                            let project = resolved.project.as_ref().map(|p| history.workspace.join(p));
                                            serde_json::to_value(history::search(&history.state, &resolved, project.as_deref(), None)?)?
                                        } else if hosted {
                                            if let Some(id) = resolved.session_id.take() {
                                                params.scope.session_id =
                                                    Some(history::resolve_session(&history.state, &id)?);
                                                params.query =
                                                    history::search_query::strip_inline_session_filter(
                                                        &params.query,
                                                    );
                                            }
                                            daemon_call::<_, Value>(&history.state, "session/search", params)?
                                        } else {
                                            let id = resolved
                                                .session_id
                                                .get_or_insert_with(|| history.session.clone());
                                            if id != &history.session {
                                                agents.status(&history.state, id)?;
                                            }
                                            let project = resolved
                                                .project
                                                .as_ref()
                                                .map(|p| history.workspace.join(p));
                                            serde_json::to_value(history::search(
                                                &history.state,
                                                &resolved,
                                                project.as_deref(),
                                                None,
                                            )?)?
                                        }
                                    }
                                    Request::HistoryAround {
                                        session_id,
                                        seq,
                                        before,
                                        after,
                                    } => {
                                        let id = session_id
                                            .unwrap_or_else(|| history.session.clone());
                                        if hosted {
                                            let resolved =
                                                history::resolve_session(&history.state, &id)?;
                                            history::check_bot_target(&history.state, &history.session, &resolved)?;
                                            daemon_call::<_, Value>(
                                                &history.state,
                                                "session/historyAround",
                                                crate::rpc::types::SessionHistoryAroundParams {
                                                    session_id: resolved,
                                                    seq,
                                                    before,
                                                    after,
                                                    origin: None,
                                                },
                                            )?
                                        } else {
                                            if id != history.session {
                                                agents.status(&history.state, &id)?;
                                            }
                                            let (events, before_truncated, after_truncated) =
                                                history::read_around(
                                                    &history.state,
                                                    &id,
                                                    seq,
                                                    before.unwrap_or(20),
                                                    after.unwrap_or(20),
                                                )?;
                                            serde_json::to_value(
                                                crate::rpc::types::SessionHistoryAroundResult {
                                                    session_id: id,
                                                    center_seq: seq,
                                                    events: events
                                                        .into_iter()
                                                        .map(|e| crate::rpc::types::SessionEvent {
                                                            seq: e.seq,
                                                            cursor: e.cursor,
                                                            at: e.at,
                                                            turn_id: e.turn,
                                                            kind: e.kind,
                                                            payload: e.payload,
                                                        })
                                                        .collect(),
                                                    before_truncated,
                                                    after_truncated,
                                                },
                                            )?
                                        }
                                    }
                                    Request::HistoryRead { after, limit } => Value::Array(
                                        history
                                            .events(after, limit.unwrap_or(-1))?
                                            .into_iter()
                                            .map(|e| {
                                                json!({"seq":e.seq,"kind":e.kind,"text":text_of(&e.kind,&e.payload)})
                                            })
                                            .collect(),
                                    ),
                                    Request::SkillsRead { name } => skills.read(&name)?,
                                    Request::Capabilities => {
                                        let web_caps = host::web_capabilities(
                                            &config.web,
                                            mcp,
                                            Some((&cancellation, deadline)),
                                        );
                                        json!({
                                            "workspace": history.workspace,
                                            "permissions": config.sandbox.permissions(),
                                            "model": config.model.name,
                                            "context_window": config.model.context_window,
                                            "capabilities": host::capabilities(
                                                if hosted { host::Access::Daemon } else { host::Access::Foreground },
                                                &config.sandbox,
                                                &servers,
                                                &web_caps,
                                            ),
                                        })
                                    }
                                    Request::SkillsList => skills.list(),
                                    // The approval was for one program, not for what it starts.
                                    Request::ProcessStart { command } => history.processes().start(
                                        history,
                                        options,
                                        &config.sandbox,
                                        env_references,
                                        &[json!(command)],
                                    )?,
                                    Request::ProcessRead { id, offset, limit } => {
                                        history.processes().read(
                                            history,
                                            &[json!(id), json!({"offset":offset,"limit":limit})],
                                        )?
                                    }
                                    Request::ProcessStop { id } => {
                                        history.processes().stop(history, &[json!(id)])?
                                    }
                                    Request::SessionContext => program.context.clone(),
                                    Request::SessionContextStatus => program.context_status.clone(),
                                    Request::SessionFold { through } => {
                                        let through = through
                                            .unwrap_or(history.last_seq())
                                            .clamp(0, history.last_seq());
                                        history.event("context_fold", &json!({"through":through}))?;
                                        json!({"through":through})
                                    }
                                    Request::SessionUnfold => {
                                        history.event("context_fold", &json!({"through":0}))?;
                                        json!({"through":0})
                                    }
                                    Request::SessionCompact { instructions } => {
                                        history.event(
                                            "context_compact_requested",
                                            &json!({"instructions": instructions}),
                                        )?;
                                        Value::Null
                                    }
                                    Request::SessionPin { seq } => {
                                        history.pin_user_message(seq, true)?;
                                        json!({"seq":seq})
                                    }
                                    Request::SessionUnpin { seq } => {
                                        history.pin_user_message(seq, false)?;
                                        json!({"seq":seq})
                                    }
                                    Request::ModeGet => json!(history.mode()?.as_str()),
                                    Request::GoalGet => {
                                        let mut goal = history.goal_state()?;
                                        if let Some(goal) = &mut goal
                                            && goal.check.is_none()
                                        {
                                            goal.check = config.goal.check.clone();
                                        }
                                        serde_json::to_value(goal)?
                                    }
                                    Request::GoalSet { text } => {
                                        if text.trim().is_empty() {
                                            return Err(host::failure(
                                                "invalid",
                                                "goal.set needs text",
                                            ));
                                        }
                                        // The model may update the text but never drop a
                                        // check command the user configured.
                                        let check =
                                            history.goal_state()?.and_then(|goal| goal.check);
                                        let mut payload = json!({"text": text});
                                        if let Some(check) = check {
                                            payload["check"] = json!(check);
                                        }
                                        history.event("goal_set", &payload)?;
                                        let mut goal = history.goal_state()?;
                                        if let Some(goal) = &mut goal
                                            && goal.check.is_none()
                                        {
                                            goal.check = config.goal.check.clone();
                                        }
                                        serde_json::to_value(goal)?
                                    }
                                    Request::GoalDone { summary } => {
                                        let goal = history
                                            .goal_state()?
                                            .filter(|goal| !goal.done)
                                            .ok_or_else(|| {
                                                host::failure("invalid", "no active goal")
                                            })?;
                                        let check = goal
                                            .check
                                            .or_else(|| config.goal.check.clone())
                                            .filter(|command| !command.trim().is_empty());
                                        match check {
                                            None => {
                                                history.event(
                                                    "goal_done",
                                                    &json!({"summary": summary,"goal_seq":goal.seq}),
                                                )?;
                                                json!({"done": true})
                                            }
                                            Some(command) => {
                                                let check = run_goal_check(
                                                    history,
                                                    config,
                                                    &command,
                                                    &cancellation,
                                                )?;
                                                if check.exit_code == 0 {
                                                    history.event(
                                                        "goal_done",
                                                        &json!({"summary": summary,"goal_seq":goal.seq}),
                                                    )?;
                                                    json!({"done": true})
                                                } else {
                                                    json!({
                                                        "done": false,
                                                        "exitCode": check.exit_code,
                                                        "output": check.output,
                                                    })
                                                }
                                            }
                                        }
                                    }
                                    Request::GoalBlock { reason, category } => {
                                        let reason = reason.trim().to_owned();
                                        if reason.is_empty() {
                                            return Err(host::failure(
                                                "invalid",
                                                "goal.block needs a reason",
                                            ));
                                        }
                                        let category = category
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned);
                                        let payload = json!({
                                            "reason": reason,
                                            "category": category,
                                        });
                                        history.event("goal_blocked", &payload)?;
                                        json!({
                                            "blocked": true,
                                            "reason": reason,
                                            "category": category,
                                        })
                                    }
                                    Request::SubmitReport {
                                        summary,
                                        validation,
                                        blockers,
                                        data,
                                    } => {
                                        let mut payload = json!({
                                            "summary": summary,
                                            "validation": validation,
                                            "blockers": blockers,
                                        });
                                        if let Some(data) = data {
                                            payload["data"] = data;
                                        }
                                        history.event("agent_report", &payload)?;
                                        Value::Null
                                    }
                                    Request::Progress {
                                        label,
                                        current,
                                        total,
                                        key,
                                    } => {
                                        let label = label.trim();
                                        if label.is_empty() {
                                            return Err(host::failure(
                                                "invalid",
                                                "progress label must not be empty",
                                            ));
                                        }
                                        let payload = json!({
                                            "key": key.as_deref().map(str::trim).filter(|s| !s.is_empty()),
                                            "label": label,
                                            "current": current,
                                            "total": total,
                                            "execution_id": history.current_execution(),
                                            "updated_at": crate::schedule::now_millis(),
                                        });
                                        history.event("progress_updated", &payload)?;
                                        payload
                                    }
                                    Request::Notify { text, level } => {
                                        let text = text.trim();
                                        if text.is_empty() {
                                            return Err(host::failure(
                                                "invalid",
                                                "notify text must not be empty",
                                            ));
                                        }
                                        let level = level
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or("info");
                                        if !matches!(level, "info" | "warn" | "error") {
                                            return Err(host::failure(
                                                "invalid",
                                                "notify level must be info, warn or error",
                                            ));
                                        }
                                        let payload = json!({
                                            "text": text,
                                            "level": level,
                                            "execution_id": history.current_execution(),
                                            "created_at": crate::schedule::now_millis(),
                                        });
                                        history.event("session_notice", &payload)?;
                                        payload
                                    }
                                    Request::ArtifactsAdd { data, name, mime } => {
                                        serde_json::to_value(store_artifact_bytes(
                                            history,
                                            &data,
                                            name.as_deref(),
                                            mime.as_deref(),
                                        )?)?
                                    }
                                    Request::Publish {
                                        title,
                                        text,
                                        files,
                                        data,
                                    } => publish_result(
                                        history,
                                        &title,
                                        text.as_deref(),
                                        files,
                                        data,
                                    )?,
                                    Request::UiTable {
                                        title,
                                        columns,
                                        rows,
                                    } => emit_ui_table(history, title.as_deref(), columns, rows)?,
                                    Request::UiPanel {
                                        id,
                                        key,
                                        title,
                                        body,
                                        actions,
                                    } => upsert_ui_panel(
                                        history,
                                        id.as_deref(),
                                        key.as_deref(),
                                        title.as_deref(),
                                        body.as_deref(),
                                        actions,
                                    )?,
                                    Request::UiOpenFile { path, mode, line } => {
                                        let trimmed = path.trim();
                                        if trimmed.is_empty()
                                            || trimmed.contains(['\0', '\n', '\r'])
                                        {
                                            return Err(host::failure(
                                                "invalid",
                                                "ui.open_file path must be non-empty single-line",
                                            ));
                                        }
                                        let mode = mode
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or("preview");
                                        if !matches!(mode, "preview" | "source" | "table") {
                                            return Err(host::failure(
                                                "invalid",
                                                "ui.open_file mode must be preview, source or table",
                                            ));
                                        }
                                        if matches!(line, Some(0)) {
                                            return Err(host::failure(
                                                "invalid",
                                                "ui.open_file line must be >= 1",
                                            ));
                                        }
                                        let payload = json!({
                                            "path": trimmed,
                                            "mode": mode,
                                            "line": line,
                                            "execution_id": history.current_execution(),
                                            "created_at": crate::schedule::now_millis(),
                                        });
                                        history.event("ui_open_file", &payload)?;
                                        payload
                                    }
                                    Request::ImageShow { image } => {
                                        let stored=crate::images::store(&history.state,&image)?;
                                        history.event("tool_images",&json!({"images":[stored]}))?;
                                        json!(stored)
                                    }
                                    Request::TodoGet => json!(history.todo_items()?),
                                    Request::TodoSet { items } => {
                                        let turn = history.turn_id().to_owned();
                                        json!(history.set_todo(&turn, items)?)
                                    }
                                    Request::TodoUpdate {
                                        id,
                                        status,
                                        text,
                                        notes,
                                    } => {
                                        let turn = history.turn_id().to_owned();
                                        json!(history.update_todo(&turn, id, status, text, notes)?)
                                    }
                                    Request::ForumList {
                                        category,
                                        status,
                                        tag,
                                        workspace,
                                        search,
                                        limit,
                                        offset,
                                    } => {
                                        let params = crate::rpc::types::ForumListParams {
                                            category,
                                            status,
                                            tag,
                                            workspace,
                                            search,
                                            limit,
                                            offset,
                                            origin: None,
                                        };
                                        serde_json::to_value(crate::forum::list_posts(
                                            &history.state,
                                            &params,
                                        )?)?
                                    }
                                    Request::ForumGet { post_id } => {
                                        let resolved_id =
                                            crate::forum::resolve_post_id(&history.state, &post_id)?;
                                        serde_json::to_value(crate::forum::get_post(
                                            &history.state,
                                            &resolved_id,
                                        )?)?
                                    }
                                    Request::ForumPost {
                                        title,
                                        body,
                                        category,
                                        tags,
                                    } => {
                                        let params = crate::rpc::types::ForumCreatePostParams {
                                            title,
                                            body,
                                            category,
                                            tags,
                                            workspace: Some(
                                                history.workspace.to_string_lossy().into_owned(),
                                            ),
                                            author_kind: Some("agent".into()),
                                            author_session_id: Some(history.session.clone()),
                                            author_name: None,
                                            origin: None,
                                        };
                                        serde_json::to_value(crate::forum::create_post(
                                            &history.state,
                                            &params,
                                        )?)?
                                    }
                                    Request::ForumReply {
                                        post_id,
                                        body,
                                        parent_reply_id,
                                    } => {
                                        let resolved_id =
                                            crate::forum::resolve_post_id(&history.state, &post_id)?;
                                        let params = crate::rpc::types::ForumCreateReplyParams {
                                            post_id: resolved_id,
                                            body,
                                            parent_reply_id,
                                            author_kind: Some("agent".into()),
                                            author_session_id: Some(history.session.clone()),
                                            author_name: None,
                                            origin: None,
                                        };
                                        serde_json::to_value(crate::forum::create_reply(
                                            &history.state,
                                            &params,
                                        )?)?
                                    }
                                    Request::ForumUpdate {
                                        post_id,
                                        status,
                                        pinned,
                                        category,
                                        tags,
                                    } => {
                                        let resolved_id =
                                            crate::forum::resolve_post_id(&history.state, &post_id)?;
                                        let params = crate::rpc::types::ForumUpdatePostParams {
                                            post_id: resolved_id,
                                            title: None,
                                            body: None,
                                            category,
                                            tags,
                                            pinned,
                                            status,
                                            origin: None,
                                        };
                                        serde_json::to_value(crate::forum::update_post(
                                            &history.state,
                                            &params,
                                        )?)?
                                    }
                                    Request::AgentSpawn { .. }
                                    | Request::AgentReuse { .. }
                                    | Request::AgentList
                                    | Request::AgentStatus { .. }
                                    | Request::AgentWait { .. }
                                    | Request::AgentEvents { .. }
                                    | Request::AgentSend { .. }
                                    | Request::AgentCancel { .. }
                                    | Request::SessionList
                                    | Request::SessionStatus { .. }
                                    | Request::SessionHistory { .. }
                                    | Request::SessionCallOutput(_)
                                    | Request::SessionEvents { .. }
                                    | Request::SessionSend { .. }
                                    | Request::SessionInbox { .. } | Request::SessionDelivery { .. }
                                    | Request::SessionCancel { .. }
                                    | Request::SessionControl { .. }
                                    | Request::SessionWatch { .. }
                                    | Request::SessionUnwatch { .. }
                                    | Request::SessionWatches
                                    | Request::SessionAsk { .. }
                                    | Request::SessionReply { .. }
                                    | Request::GroupGet { .. }
                                    | Request::GroupAdd { .. }
                                    | Request::GroupMembers { .. }
                                    | Request::GroupSend { .. }
                                    | Request::GroupWait { .. }
                                    | Request::GroupCancel { .. }
                                    | Request::Sleep { .. }
                                    | Request::McpServers
                                    | Request::McpTools { .. }
                                    | Request::McpSearch { .. }
                                    | Request::McpCall { .. }
                                    | Request::OutputLines { .. }
                                    | Request::UserAsk { .. }
                                    | Request::PlanPropose { .. }
                                    | Request::ModelsList
                                    | Request::ModeSet { .. }
                                    | Request::AutoStart { .. }
                                    | Request::AutoStop
                                    | Request::SessionFork { .. }
                                    | Request::Refine { .. }
                                    | Request::Distill { .. }
                                    | Request::SessionRevert
                                    | Request::SessionName { .. }
                                    | Request::SessionReload
                                    | Request::ScheduleAdd { .. }
                                    | Request::ScheduleRuns { .. } | Request::ScheduleList
                                    | Request::ScheduleRemove { .. }
                                    | Request::JobsStart { .. }
                                    | Request::JobsList { .. }
                                    | Request::JobsGet { .. }
                                    | Request::JobsRead { .. }
                                    | Request::JobsStop { .. }
                                    | Request::ArtifactsList { .. }
                                    | Request::ArtifactsGet { .. }
                                    | Request::ArtifactsRead { .. }
                                    | Request::HandoffCreate { .. }
                                    | Request::HandoffRead { .. }
                                    | Request::PortsForward { .. }
                                    | Request::PortsList
                                    | Request::PortsClose { .. }
                                    | Request::MemoryList { .. }
                                    | Request::MemorySearch { .. }
                                    | Request::MemoryCreate { .. }
                                    | Request::MemoryUpdate { .. }
                                    | Request::MemoryDelete { .. }
                                    | Request::WebFetch { .. }
                                    | Request::WebScrape { .. }
                                    | Request::WebMap { .. }
                                    | Request::WebCrawl { .. }
                                    | Request::WebSearch { .. } => unreachable!(),
                                })
                            })();
                            host::respond(stream, result);
                        }
                    }
                }
                if activity {
                    idle_step = 0;
                } else {
                    let timeout = IPC_POLL_BACKOFF_MS[idle_step];
                    idle_step = (idle_step + 1).min(IPC_POLL_BACKOFF_MS.len() - 1);
                    poll_ipc(&kernel.channel, &pending, timeout);
                }
            }
        });
        let (status, timed_out, reset, cwd) = outcome?;
        let cancelled = history.cancellation().is_cancelled();
        let kernel_stderr = if timed_out || cancelled || cwd.is_none() {
            kernel.read_stderr(stderr_offset)
        } else {
            String::new()
        };
        if cancelled || timed_out {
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
        if !reset && !program.escalate {
            *slot = Some(kernel);
        }
        let reset = (reset && !program.escalate) || rebuilt;
        if reset {
            let cause = if rebuilt {
                "config_changed".to_owned()
            } else if cancelled {
                "cancelled".to_owned()
            } else if timed_out {
                "timeout".to_owned()
            } else {
                format_exit_cause(status)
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
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        history.update_artifact_size(&output_id, size)?;
        if cancelled {
            return Ok(json!({"error":"turn cancelled","stateReset":reset,"outputId":output_id}));
        }
        if timed_out {
            return Ok(
                json!({"timedOut":true,"stateReset":reset,"elapsedMs":started.elapsed().as_millis(),"outputId":output_id}),
            );
        }
        let mut bytes = Vec::new();
        file.take(options.result_bytes as u64)
            .read_to_end(&mut bytes)?;
        let mut output = String::from_utf8_lossy(&bytes).into_owned();
        if !kernel_stderr.is_empty() {
            if !output.is_empty() && !output.ends_with('\n') {
                output.push('\n');
            }
            output.push_str(&kernel_stderr);
        }
        Ok(
            json!({"exitCode":status,"cwd":cwd,"stateReset":reset,"outputId":output_id,"output":output,"truncated":size>bytes.len() as u64}),
        )
    }
}
/// How many times `[execution].result_bytes` of a fetched page are kept at
/// most: 4 MiB with the default.
const FETCH_FACTOR: usize = 256;

/// The response of `web.fetch`, before its body is archived.
struct Fetched {
    page: crate::web::FetchedPage,
    raw: bool,
}

fn fetch(
    web: &crate::config::Web,
    url: &str,
    raw: bool,
    limit: usize,
    cancellation: &Cancellation,
) -> Result<Fetched> {
    let page = crate::web::fetch_page(&HTTP_CLIENT, &RUNTIME, web, url, limit, cancellation)?;
    Ok(Fetched { page, raw })
}

fn find_mcp_tool(
    mcp: &Mcp,
    preferred_server: Option<&str>,
    prefer_hint: Option<&str>,
    matcher: fn(&str) -> bool,
    cancellation: &Cancellation,
    deadline: Option<Instant>,
) -> Option<(String, crate::web_search::McpToolInvocation, Value)> {
    let cfg = mcp.config();
    let hint = prefer_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let pref = preferred_server
        .filter(|s| !s.trim().is_empty())
        .filter(|s| {
            cfg.servers
                .get(*s)
                .is_some_and(|srv| srv.enabled.unwrap_or(true))
        });
    let mut order: Vec<String> = Vec::new();
    let mut hint_servers: Vec<String> = Vec::new();
    if let Some(h) = hint.as_deref() {
        for (name, server) in &cfg.servers {
            if server.enabled.unwrap_or(true) && name.to_ascii_lowercase().contains(h) {
                hint_servers.push(name.clone());
                order.push(name.clone());
            }
        }
    }
    if let Some(pref) = pref
        && !order.iter().any(|s| s == pref)
    {
        order.push(pref.to_owned());
    }
    if cfg.servers.contains_key("magpie")
        && cfg.servers["magpie"].enabled.unwrap_or(true)
        && !order.iter().any(|s| s == "magpie")
    {
        order.push("magpie".into());
    }
    for (name, server) in &cfg.servers {
        if server.enabled.unwrap_or(true) && !order.iter().any(|s| s == name) {
            order.push(name.clone());
        }
    }
    let mut checked = HashSet::new();
    let mut check_server = |server: &str, cached_only: bool| {
        if checked.contains(server) {
            return None;
        }
        let tools = if cached_only {
            mcp.cached_tools(server)
        } else {
            mcp.tools(server, cancellation, deadline).ok()
        }?;
        checked.insert(server.to_owned());
        crate::web_search::discover_mcp_tool(&tools, matcher, hint.as_deref())
            .map(|invocation| (server.to_owned(), invocation, tools))
    };
    for server in &hint_servers {
        if let Some(found) = check_server(server, false) {
            return Some(found);
        }
    }
    if hint.is_none()
        && let Some(pref) = pref
        && let Some(found) = check_server(pref, false)
    {
        return Some(found);
    }
    for server in &order {
        if let Some(found) = check_server(server, true) {
            return Some(found);
        }
    }
    for server in order {
        if let Some(found) = check_server(&server, false) {
            return Some(found);
        }
    }
    None
}

enum WebRoute<'a> {
    Local,
    Auto,
    Mcp {
        label: &'a str,
        prefer_hint: Option<&'a str>,
    },
    Unknown(String),
}

fn parse_web_backend(raw: Option<&str>) -> WebRoute<'static> {
    match raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("local") => WebRoute::Local,
        Some("auto") => WebRoute::Auto,
        Some("mcp") => WebRoute::Mcp {
            label: "mcp",
            prefer_hint: None,
        },
        Some("crw") => WebRoute::Mcp {
            label: "crw",
            prefer_hint: Some("crw"),
        },
        Some("firecrawl") => WebRoute::Mcp {
            label: "firecrawl",
            prefer_hint: Some("firecrawl"),
        },
        Some(other) => WebRoute::Unknown(other.to_owned()),
    }
}

fn scraped_page_from_result(result: crate::web::WebScrapeResult) -> crate::web::ScrapedPage {
    let (archive_ext, archive_body) = if let Some(md) = &result.markdown {
        (Some("md"), Some(md.clone()))
    } else if let Some(h) = &result.html {
        (Some("html"), Some(h.clone()))
    } else {
        (None, None)
    };
    let cut = result.truncated;
    crate::web::ScrapedPage {
        result,
        archive_ext,
        archive_body,
        cut,
    }
}

fn failed_scraped_page(url: &str, backend: &str, error: String) -> crate::web::ScrapedPage {
    crate::web::ScrapedPage {
        result: crate::web::WebScrapeResult {
            ok: false,
            backend: backend.to_owned(),
            url: url.to_owned(),
            error: Some(error),
            ..Default::default()
        },
        archive_ext: None,
        archive_body: None,
        cut: false,
    }
}

fn execute_web_scrape(
    web: &crate::config::Web,
    mcp: &Mcp,
    url: &str,
    options: &crate::web::WebScrapeOptions,
    fetch_limit: usize,
    cancellation: &Cancellation,
    deadline: Option<Instant>,
) -> crate::web::ScrapedPage {
    let (prefer_hint, required, label) = match parse_web_backend(options.backend.as_deref()) {
        WebRoute::Local => {
            let mut local_opts = options.clone();
            local_opts.backend = Some("local".into());
            return crate::web::scrape_page(
                &HTTP_CLIENT,
                &RUNTIME,
                web,
                url,
                &local_opts,
                fetch_limit,
                cancellation,
            );
        }
        WebRoute::Auto => (None, false, "auto"),
        WebRoute::Mcp { label, prefer_hint } => (prefer_hint, true, label),
        WebRoute::Unknown(other) => {
            return failed_scraped_page(
                url,
                &other,
                format!("unknown web.scrape backend `{other}`"),
            );
        }
    };
    let found = find_mcp_tool(
        mcp,
        web.mcp_server.as_deref(),
        prefer_hint,
        crate::web_search::is_mcp_scrape_tool,
        cancellation,
        deadline,
    );
    let Some((server, invocation, tools)) = found else {
        if !required {
            let mut local_opts = options.clone();
            local_opts.backend = Some("local".into());
            return crate::web::scrape_page(
                &HTTP_CLIENT,
                &RUNTIME,
                web,
                url,
                &local_opts,
                fetch_limit,
                cancellation,
            );
        }
        return failed_scraped_page(url, label, "no MCP web scrape tool configured".into());
    };
    let backend_label = invocation.backend_label(&server);
    let target = match url::Url::parse(url) {
        Ok(parsed) => parsed,
        Err(error) => {
            return failed_scraped_page(url, &backend_label, format!("web.scrape url: {error}"));
        }
    };
    if !matches!(target.scheme(), "http" | "https") {
        return failed_scraped_page(
            url,
            &backend_label,
            format!(
                "web.scrape accepts http and https urls, not {}",
                target.scheme()
            ),
        );
    }
    let is_fc = invocation
        .target_tool()
        .to_ascii_lowercase()
        .contains("firecrawl");
    let mut inner = json!({ "url": url });
    if !options.formats.is_empty() {
        inner["formats"] = json!(options.formats);
    }
    let main_key = crate::web_search::pick_mcp_arg_key(
        &tools,
        &invocation,
        &["only_main_content", "onlyMainContent"],
        if is_fc {
            "onlyMainContent"
        } else {
            "only_main_content"
        },
    );
    inner[main_key] = json!(options.only_main_content);
    if !options.include_tags.is_empty() {
        let key = crate::web_search::pick_mcp_arg_key(
            &tools,
            &invocation,
            &["include_tags", "includeTags"],
            if is_fc { "includeTags" } else { "include_tags" },
        );
        inner[key] = json!(options.include_tags);
    }
    if !options.exclude_tags.is_empty() {
        let key = crate::web_search::pick_mcp_arg_key(
            &tools,
            &invocation,
            &["exclude_tags", "excludeTags"],
            if is_fc { "excludeTags" } else { "exclude_tags" },
        );
        inner[key] = json!(options.exclude_tags);
    }
    let (rpc_tool, args) = invocation.wrap_args(inner);
    match mcp.call(&server, rpc_tool, &args, cancellation, deadline) {
        Ok(val) => {
            let result = crate::web::parse_mcp_scrape_result(&val, &backend_label, url, options);
            if result.ok {
                scraped_page_from_result(result)
            } else {
                crate::web::ScrapedPage {
                    result,
                    archive_ext: None,
                    archive_body: None,
                    cut: false,
                }
            }
        }
        Err(err) => failed_scraped_page(url, &backend_label, err.to_string()),
    }
}

fn execute_web_map(
    web: &crate::config::Web,
    mcp: &Mcp,
    url: &str,
    options: &crate::web::WebMapOptions,
    fetch_limit: usize,
    cancellation: &Cancellation,
    deadline: Option<Instant>,
) -> crate::web::WebMapResult {
    let (prefer_hint, required, label) = match parse_web_backend(options.backend.as_deref()) {
        WebRoute::Local => {
            let mut local_opts = options.clone();
            local_opts.backend = Some("local".into());
            return crate::web::map_site(
                &HTTP_CLIENT,
                &RUNTIME,
                web,
                url,
                &local_opts,
                fetch_limit,
                cancellation,
            );
        }
        WebRoute::Auto => (None, false, "auto"),
        WebRoute::Mcp { label, prefer_hint } => (prefer_hint, true, label),
        WebRoute::Unknown(other) => {
            return crate::web::WebMapResult {
                ok: false,
                backend: other.clone(),
                url: url.to_owned(),
                error: Some(format!("unknown web.map backend `{other}`")),
                ..Default::default()
            };
        }
    };
    let found = find_mcp_tool(
        mcp,
        web.mcp_server.as_deref(),
        prefer_hint,
        crate::web_search::is_mcp_map_tool,
        cancellation,
        deadline,
    );
    let Some((server, invocation, tools)) = found else {
        if !required {
            let mut local_opts = options.clone();
            local_opts.backend = Some("local".into());
            return crate::web::map_site(
                &HTTP_CLIENT,
                &RUNTIME,
                web,
                url,
                &local_opts,
                fetch_limit,
                cancellation,
            );
        }
        return crate::web::WebMapResult {
            ok: false,
            backend: label.to_owned(),
            url: url.to_owned(),
            error: Some("no MCP web map tool configured".into()),
            ..Default::default()
        };
    };
    let backend_label = invocation.backend_label(&server);
    let target = match url::Url::parse(url) {
        Ok(parsed) => parsed,
        Err(error) => {
            return crate::web::WebMapResult {
                ok: false,
                backend: backend_label,
                url: url.to_owned(),
                error: Some(format!("web.map url: {error}")),
                ..Default::default()
            };
        }
    };
    if !matches!(target.scheme(), "http" | "https") {
        return crate::web::WebMapResult {
            ok: false,
            backend: backend_label,
            url: url.to_owned(),
            error: Some(format!(
                "web.map accepts http and https urls, not {}",
                target.scheme()
            )),
            ..Default::default()
        };
    }
    let is_fc = invocation
        .target_tool()
        .to_ascii_lowercase()
        .contains("firecrawl");
    let mut inner = json!({
        "url": url,
        "limit": options.limit,
    });
    if let Some(search) = options
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        inner["search"] = json!(search);
    }
    if !options.include_paths.is_empty() {
        let key = crate::web_search::pick_mcp_arg_key(
            &tools,
            &invocation,
            &["include_paths", "includePaths"],
            if is_fc {
                "includePaths"
            } else {
                "include_paths"
            },
        );
        inner[key] = json!(options.include_paths);
    }
    if !options.exclude_paths.is_empty() {
        let key = crate::web_search::pick_mcp_arg_key(
            &tools,
            &invocation,
            &["exclude_paths", "excludePaths"],
            if is_fc {
                "excludePaths"
            } else {
                "exclude_paths"
            },
        );
        inner[key] = json!(options.exclude_paths);
    }
    let (rpc_tool, args) = invocation.wrap_args(inner);
    match mcp.call(&server, rpc_tool, &args, cancellation, deadline) {
        Ok(val) => crate::web::parse_mcp_map_result(&val, &backend_label, url, options),
        Err(err) => crate::web::WebMapResult {
            ok: false,
            backend: backend_label,
            url: url.to_owned(),
            error: Some(err.to_string()),
            ..Default::default()
        },
    }
}

fn execute_web_crawl(
    web: &crate::config::Web,
    mcp: &Mcp,
    options: &crate::web::WebCrawlOptions,
    cancellation: &Cancellation,
    deadline: Option<Instant>,
) -> crate::web::WebCrawlResult {
    let raw_backend = options
        .backend
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let (label, prefer_hint) = match raw_backend.as_deref() {
        None | Some("auto") | Some("mcp") => ("mcp", None),
        Some("crw") => ("crw", Some("crw")),
        Some("firecrawl") => ("firecrawl", Some("firecrawl")),
        Some("local") => {
            return crate::web::WebCrawlResult {
                ok: false,
                backend: "local".into(),
                url: options.url.clone(),
                job_id: options.job_id.clone(),
                error: Some("web.crawl requires an MCP backend (CRW/Firecrawl)".into()),
                ..Default::default()
            };
        }
        Some(other) => {
            return crate::web::WebCrawlResult {
                ok: false,
                backend: other.to_owned(),
                url: options.url.clone(),
                job_id: options.job_id.clone(),
                error: Some(format!("unknown web.crawl backend `{other}`")),
                ..Default::default()
            };
        }
    };

    if let Some(job_id) = options
        .job_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Some((server, invocation, tools)) = find_mcp_tool(
            mcp,
            web.mcp_server.as_deref(),
            prefer_hint,
            crate::web_search::is_mcp_crawl_status_tool,
            cancellation,
            deadline,
        ) else {
            return crate::web::WebCrawlResult {
                ok: false,
                backend: label.to_owned(),
                job_id: Some(job_id.to_owned()),
                error: Some("no MCP web crawl status tool configured".into()),
                ..Default::default()
            };
        };
        let backend_label = invocation.backend_label(&server);
        let is_fc = invocation
            .target_tool()
            .to_ascii_lowercase()
            .contains("firecrawl");
        let id_key = crate::web_search::pick_mcp_arg_key(
            &tools,
            &invocation,
            &["job_id", "jobId", "id"],
            if is_fc { "id" } else { "job_id" },
        );
        let (rpc_tool, args) = invocation.wrap_args(json!({ id_key: job_id }));
        return match mcp.call(&server, rpc_tool, &args, cancellation, deadline) {
            Ok(val) => crate::web::parse_mcp_crawl_result(&val, &backend_label, None, Some(job_id)),
            Err(err) => crate::web::WebCrawlResult {
                ok: false,
                backend: backend_label,
                job_id: Some(job_id.to_owned()),
                error: Some(err.to_string()),
                ..Default::default()
            },
        };
    }

    let Some(url) = options
        .url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return crate::web::WebCrawlResult {
            ok: false,
            backend: label.to_owned(),
            error: Some("web.crawl requires either url or job_id".into()),
            ..Default::default()
        };
    };
    let target = match url::Url::parse(url) {
        Ok(parsed) => parsed,
        Err(error) => {
            return crate::web::WebCrawlResult {
                ok: false,
                backend: label.to_owned(),
                url: Some(url.to_owned()),
                error: Some(format!("web.crawl url: {error}")),
                ..Default::default()
            };
        }
    };
    if !matches!(target.scheme(), "http" | "https") {
        return crate::web::WebCrawlResult {
            ok: false,
            backend: label.to_owned(),
            url: Some(url.to_owned()),
            error: Some(format!(
                "web.crawl accepts http and https urls, not {}",
                target.scheme()
            )),
            ..Default::default()
        };
    }

    let Some((server, invocation, tools)) = find_mcp_tool(
        mcp,
        web.mcp_server.as_deref(),
        prefer_hint,
        crate::web_search::is_mcp_crawl_tool,
        cancellation,
        deadline,
    ) else {
        return crate::web::WebCrawlResult {
            ok: false,
            backend: label.to_owned(),
            url: Some(url.to_owned()),
            error: Some("no MCP web crawl tool configured".into()),
            ..Default::default()
        };
    };
    let backend_label = invocation.backend_label(&server);
    let is_fc = invocation
        .target_tool()
        .to_ascii_lowercase()
        .contains("firecrawl");
    let mut inner = json!({ "url": url });
    if let Some(limit) = options.limit {
        inner["limit"] = json!(limit);
    }
    if let Some(depth) = options.max_depth {
        let key = crate::web_search::pick_mcp_arg_key(
            &tools,
            &invocation,
            &["max_depth", "maxDepth"],
            if is_fc { "maxDepth" } else { "max_depth" },
        );
        inner[key] = json!(depth);
    }
    if !options.include_paths.is_empty() {
        let key = crate::web_search::pick_mcp_arg_key(
            &tools,
            &invocation,
            &["include_paths", "includePaths"],
            if is_fc {
                "includePaths"
            } else {
                "include_paths"
            },
        );
        inner[key] = json!(options.include_paths);
    }
    if !options.exclude_paths.is_empty() {
        let key = crate::web_search::pick_mcp_arg_key(
            &tools,
            &invocation,
            &["exclude_paths", "excludePaths"],
            if is_fc {
                "excludePaths"
            } else {
                "exclude_paths"
            },
        );
        inner[key] = json!(options.exclude_paths);
    }
    let (rpc_tool, args) = invocation.wrap_args(inner);
    match mcp.call(&server, rpc_tool, &args, cancellation, deadline) {
        Ok(val) => crate::web::parse_mcp_crawl_result(&val, &backend_label, Some(url), None),
        Err(err) => crate::web::WebCrawlResult {
            ok: false,
            backend: backend_label,
            url: Some(url.to_owned()),
            error: Some(err.to_string()),
            ..Default::default()
        },
    }
}

fn praxis_backend_search(
    web: &crate::config::Web,
    backend: &str,
    query: &str,
    limit: usize,
    cancellation: &Cancellation,
) -> Result<(
    Vec<crate::web_search::WebSearchResult>,
    Vec<crate::web_search::WebCitation>,
)> {
    let backend_lc = backend.trim().to_ascii_lowercase();
    let default_endpoint = match backend_lc.as_str() {
        "serper" => Some("https://google.serper.dev/search"),
        "tavily" => Some("https://api.tavily.com/search"),
        "brave" => Some("https://api.search.brave.com/res/v1/web/search"),
        "github" => Some("https://api.github.com/search/repositories"),
        _ => None,
    };
    let endpoint = web
        .endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(default_endpoint)
        .ok_or_else(|| format!("web.search backend `{backend}` has no endpoint configured"))?;
    let mut target = url::Url::parse(endpoint).map_err(|e| format!("web.search endpoint: {e}"))?;
    if !matches!(target.scheme(), "http" | "https") {
        return Err("web.search endpoint must use http or https".into());
    }
    match backend_lc.as_str() {
        "brave" => {
            let count = limit.to_string();
            target
                .query_pairs_mut()
                .append_pair("q", query)
                .append_pair("count", &count);
        }
        "github" => {
            let per_page = limit.to_string();
            target
                .query_pairs_mut()
                .append_pair("q", query)
                .append_pair("per_page", &per_page);
        }
        _ => {}
    }
    let key = match web
        .api_key_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(var) => Some(
            std::env::var(var)
                .map_err(|_| format!("web.search credential env `{var}` is not set"))?,
        ),
        None => None,
    };
    let label = format!("praxis:{backend_lc}");
    let body = RUNTIME.block_on(async {
        let client = &*HTTP_CLIENT;
        let req = async {
            let builder = match backend_lc.as_str() {
                "brave" | "github" => client.get(target),
                "serper" => client.post(target).json(&json!({"q": query, "num": limit})),
                "tavily" => client.post(target).json(&json!({
                    "query": query,
                    "max_results": limit,
                    "api_key": key.as_deref().unwrap_or_default(),
                })),
                _ => client
                    .post(target)
                    .json(&json!({"query": query, "limit": limit})),
            };
            let mut builder = crate::web::apply_profile(builder, web, crate::web::API_ACCEPT);
            if backend_lc == "github" {
                builder = builder.header(reqwest::header::ACCEPT, "application/vnd.github+json");
            }
            if let Some(token) = key.as_deref() {
                match backend_lc.as_str() {
                    "serper" => builder = builder.header("X-API-KEY", token),
                    "brave" => builder = builder.header("X-Subscription-Token", token),
                    "tavily" => {}
                    _ => builder = builder.bearer_auth(token),
                }
            }
            let resp = builder.send().await?;
            let status = resp.status();
            let text = resp.text().await?;
            if !status.is_success() {
                let excerpt = crate::web::error_excerpt(&text, 240);
                return Err(if excerpt.is_empty() {
                    format!("web.search backend `{backend}` returned HTTP {status}")
                } else {
                    format!("web.search backend `{backend}` returned HTTP {status}: {excerpt}")
                }
                .into());
            }
            serde_json::from_str::<Value>(&text).map_err(|e| {
                format!("web.search backend `{backend}` returned invalid JSON: {e}").into()
            })
        };
        tokio::select! {
            res = req => res,
            () = cancellation.cancelled() => {
                Err::<Value, Box<dyn std::error::Error>>("turn cancelled".into())
            }
        }
    })?;
    Ok(crate::web_search::parse_search_results(
        &body, &label, query, limit,
    ))
}

struct PreparedWebSearch {
    session_id: Option<String>,
    turn_id: Option<String>,
    call_id: String,
    query: String,
    limit: usize,
    mode: crate::config::WebMode,
    prefer_hint: Option<String>,
}

enum WebSearchUpdate {
    Call(crate::web_search::WebSearchEvent),
    Done(crate::web_search::WebSearchEvent),
}

fn resolve_web_search_request(
    web_mode: crate::config::WebMode,
    query: &str,
    limit: usize,
    backend_override: Option<&str>,
    session_id: Option<String>,
    turn_id: Option<String>,
) -> std::result::Result<PreparedWebSearch, Box<crate::web_search::WebSearchEvent>> {
    let call_id = format!("ws-{}", uuid::Uuid::new_v4().simple());
    let trimmed = query.trim();
    if web_mode == crate::config::WebMode::Off {
        return Err(Box::new(crate::web_search::WebSearchEvent {
            session_id,
            turn_id,
            call_id,
            backend: "off".into(),
            query: trimmed.to_owned(),
            provider_executed: false,
            results: Vec::new(),
            citations: Vec::new(),
            error: Some("web search is disabled (web.mode = \"off\")".into()),
        }));
    }
    let (mode, prefer_hint) = match backend_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mcp") | Some("magpie") => (crate::config::WebMode::Mcp, None),
        Some("crw") => (crate::config::WebMode::Mcp, Some("crw".to_owned())),
        Some("firecrawl") => (crate::config::WebMode::Mcp, Some("firecrawl".to_owned())),
        Some("praxis") => (crate::config::WebMode::Praxis, None),
        Some("hosted") => (crate::config::WebMode::Hosted, None),
        Some("off") => (crate::config::WebMode::Off, None),
        Some("auto") | None => (web_mode, None),
        Some(other) => {
            return Err(Box::new(crate::web_search::WebSearchEvent {
                session_id,
                turn_id,
                call_id,
                backend: other.to_owned(),
                query: trimmed.to_owned(),
                provider_executed: false,
                results: Vec::new(),
                citations: Vec::new(),
                error: Some(format!("unknown web.search backend `{other}`")),
            }));
        }
    };
    if trimmed.is_empty() {
        return Err(Box::new(crate::web_search::WebSearchEvent {
            session_id,
            turn_id,
            call_id,
            backend: "none".into(),
            query: String::new(),
            provider_executed: false,
            results: Vec::new(),
            citations: Vec::new(),
            error: Some("web.search query must not be empty".into()),
        }));
    }
    Ok(PreparedWebSearch {
        session_id,
        turn_id,
        call_id,
        query: trimmed.to_owned(),
        limit: limit.clamp(1, 20),
        mode,
        prefer_hint,
    })
}

fn prepare_web_search(
    history: &mut History,
    config: &SessionConfig,
    query: &str,
    limit: usize,
    backend_override: Option<&str>,
) -> std::result::Result<PreparedWebSearch, Box<crate::web_search::WebSearchEvent>> {
    let turn_id = Some(history.turn_id().to_owned());
    let session_id = Some(history.session.clone());
    let prepared = match resolve_web_search_request(
        config.web.mode,
        query,
        limit,
        backend_override,
        session_id,
        turn_id,
    ) {
        Ok(prepared) => prepared,
        Err(event) => {
            let _ = history.event("web_search_failed", &json!(event));
            return Err(event);
        }
    };
    let _ = history.event(
        "web_search_started",
        &json!({
            "session_id": prepared.session_id,
            "turn_id": prepared.turn_id,
            "call_id": prepared.call_id,
            "query": prepared.query,
            "provider_executed": false,
        }),
    );
    Ok(prepared)
}

fn execute_web_search(
    prepared: PreparedWebSearch,
    web: &crate::config::Web,
    mcp: &Mcp,
    cancellation: &Cancellation,
    deadline: Option<Instant>,
    tx: Option<mpsc::Sender<WebSearchUpdate>>,
) -> crate::web_search::WebSearchEvent {
    let PreparedWebSearch {
        session_id,
        turn_id,
        call_id,
        query,
        limit,
        mode,
        prefer_hint,
    } = prepared;
    let mcp_tool = if matches!(
        mode,
        crate::config::WebMode::Auto | crate::config::WebMode::Mcp
    ) {
        find_mcp_tool(
            mcp,
            web.mcp_server.as_deref(),
            prefer_hint.as_deref(),
            crate::web_search::is_mcp_search_tool,
            cancellation,
            deadline,
        )
    } else {
        None
    };
    let mcp_label = mcp_tool
        .as_ref()
        .map(|(server, inv, _)| (server.as_str(), inv.tool_label()));
    let mcp_pair = mcp_label.as_ref().map(|(s, t)| (*s, t.as_str()));
    let selected = crate::web_search::select_backend(
        mode,
        &crate::web_search::SearchCapability::Unknown,
        mcp_pair,
        web.backend.as_deref(),
    );
    let mut event = crate::web_search::WebSearchEvent {
        session_id,
        turn_id,
        call_id,
        backend: "none".into(),
        query: query.clone(),
        provider_executed: false,
        results: Vec::new(),
        citations: Vec::new(),
        error: None,
    };
    match selected {
        crate::web_search::SearchCapability::Mcp { server, tool } => {
            let invocation = mcp_tool
                .as_ref()
                .map(|(_, inv, _)| inv.clone())
                .unwrap_or(crate::web_search::McpToolInvocation::Direct { tool });
            event.backend = invocation.backend_label(&server);
            if let Some(tx) = &tx {
                let _ = tx.send(WebSearchUpdate::Call(event.clone()));
            }
            let (rpc_tool, args) = invocation.call_args(&query, limit);
            match mcp.call(&server, rpc_tool, &args, cancellation, deadline) {
                Ok(val) => {
                    if let Some(msg) = crate::web_search::mcp_error_message(
                        &val,
                        "MCP web search returned isError=true",
                    ) {
                        event.error = Some(msg);
                    } else {
                        let (results, citations) = crate::web_search::parse_search_results(
                            &val,
                            &event.backend,
                            &query,
                            limit,
                        );
                        event.results = results;
                        event.citations = citations;
                    }
                }
                Err(err) => event.error = Some(err.to_string()),
            }
        }
        crate::web_search::SearchCapability::PraxisBackend { backend } => {
            event.backend = format!("praxis:{backend}");
            if let Some(tx) = &tx {
                let _ = tx.send(WebSearchUpdate::Call(event.clone()));
            }
            match praxis_backend_search(web, &backend, &query, limit, cancellation) {
                Ok((results, citations)) => {
                    event.results = results;
                    event.citations = citations;
                }
                Err(err) => event.error = Some(err.to_string()),
            }
        }
        crate::web_search::SearchCapability::Unknown => {
            event.backend = "hosted".into();
            event.error = Some(
                "hosted web search executes inside compatible Provider responses, not via local runtime"
                    .into(),
            );
        }
        crate::web_search::SearchCapability::Unsupported { reason } => {
            event.error = Some(reason);
        }
        crate::web_search::SearchCapability::Hosted { tool_name } => {
            event.backend = format!("hosted:{tool_name}");
            event.error = Some(
                "hosted web search executes inside compatible Provider responses, not via local runtime"
                    .into(),
            );
        }
    }
    if let Some(tx) = tx {
        let _ = tx.send(WebSearchUpdate::Done(event.clone()));
    }
    event
}

fn format_fetched_body(
    page: &crate::web::FetchedPage,
    raw: bool,
) -> Result<(&'static str, String)> {
    let html = page.content_type.contains("html");
    Ok(match (html, raw) {
        (true, false) => (
            "md",
            htmd::HtmlToMarkdown::builder()
                .skip_tags(vec!["script", "style"])
                .build()
                .convert(&page.body)?,
        ),
        (true, true) => ("html", page.body.clone()),
        (false, _) => ("txt", page.body.clone()),
    })
}

/// Archive the body of a fetched page. The caller sees its first
/// `result_bytes` bytes and reads the rest with `output.lines(outputId)`.
fn store(history: &History, fetched: Fetched, result_bytes: usize) -> Result<Value> {
    let page = fetched.page;
    let (extension, body) = format_fetched_body(&page, fetched.raw)?;
    let (output_id, _, ()) = history.archive(extension, |mut file| {
        file.write_all(body.as_bytes())?;
        Ok(())
    })?;
    let (slice, cut) = crate::web::truncate_utf8(&body, result_bytes);
    Ok(json!({
        "url": page.final_url,
        "status": page.status,
        "contentType": page.content_type,
        "text": slice,
        "outputId": output_id,
        "truncated": page.cut || cut,
    }))
}

fn finalize_scrape(
    history: Option<&History>,
    mut scraped: crate::web::ScrapedPage,
    budget: usize,
) -> Result<crate::web::WebScrapeResult> {
    if let (Some(history), Some(ext), Some(body)) = (
        history,
        scraped.archive_ext,
        scraped.archive_body.as_deref(),
    ) {
        let (output_id, _, ()) = history.archive(ext, |mut file| {
            file.write_all(body.as_bytes())?;
            Ok(())
        })?;
        scraped.result.output_id = Some(output_id);
    }
    let mut truncated = scraped.cut;
    if let Some(md) = scraped.result.markdown.as_deref() {
        let (slice, cut) = crate::web::truncate_utf8(md, budget);
        if cut {
            scraped.result.markdown = Some(slice.to_owned());
            truncated = true;
        }
    }
    if let Some(html) = scraped.result.html.as_deref() {
        let (slice, cut) = crate::web::truncate_utf8(html, budget);
        if cut {
            scraped.result.html = Some(slice.to_owned());
            truncated = true;
        }
    }
    scraped.result.truncated = truncated;
    Ok(scraped.result)
}

fn store_scrape(
    history: &History,
    scraped: crate::web::ScrapedPage,
    budget: usize,
) -> Result<Value> {
    Ok(serde_json::to_value(finalize_scrape(
        Some(history),
        scraped,
        budget,
    )?)?)
}

fn finalize_crawl(
    history: Option<&History>,
    mut crawl: crate::web::WebCrawlResult,
    budget: usize,
) -> Result<crate::web::WebCrawlResult> {
    if crawl.ok {
        if let Some(history) = history {
            let full = serde_json::to_string(&crawl)?;
            if !crawl.pages.is_empty() || full.len() > budget {
                let (output_id, _, ()) = history.archive("json", |mut file| {
                    file.write_all(full.as_bytes())?;
                    Ok(())
                })?;
                crawl.output_id = Some(output_id);
            }
        }
        let mut truncated = crawl.truncated;
        for page in &mut crawl.pages {
            if let Some(md) = page.markdown.as_deref() {
                let (slice, cut) = crate::web::truncate_utf8(md, budget);
                if cut {
                    page.markdown = Some(slice.to_owned());
                    page.truncated = true;
                    truncated = true;
                }
            }
            if let Some(html) = page.html.as_deref() {
                let (slice, cut) = crate::web::truncate_utf8(html, budget);
                if cut {
                    page.html = Some(slice.to_owned());
                    page.truncated = true;
                    truncated = true;
                }
            }
        }
        crawl.truncated = truncated;
    }
    Ok(crawl)
}

fn store_crawl(
    history: &History,
    crawl: crate::web::WebCrawlResult,
    budget: usize,
) -> Result<Value> {
    Ok(serde_json::to_value(finalize_crawl(
        Some(history),
        crawl,
        budget,
    )?)?)
}

pub(crate) struct WebExecCtx<'a> {
    pub web: &'a crate::config::Web,
    pub mcp: &'a Mcp,
    pub result_bytes: usize,
    pub history: Option<&'a History>,
    pub cancellation: &'a Cancellation,
    pub deadline: Option<Instant>,
}

pub(crate) fn run_web_search(
    ctx: &WebExecCtx<'_>,
    query: &str,
    limit: usize,
    backend_override: Option<&str>,
    session_id: Option<String>,
) -> crate::rpc::types::WebSearchRpcResult {
    let event = match resolve_web_search_request(
        ctx.web.mode,
        query,
        limit,
        backend_override,
        session_id,
        None,
    ) {
        Ok(prepared) => execute_web_search(
            prepared,
            ctx.web,
            ctx.mcp,
            ctx.cancellation,
            ctx.deadline,
            None,
        ),
        Err(event) => *event,
    };
    crate::rpc::types::WebSearchRpcResult {
        ok: event.error.is_none(),
        backend: event.backend,
        query: event.query,
        call_id: event.call_id,
        results: event.results,
        citations: event.citations,
        provider_executed: event.provider_executed,
        error: event.error,
        session_id: event.session_id,
    }
}

pub(crate) fn run_web_fetch(
    ctx: &WebExecCtx<'_>,
    url: &str,
    raw: bool,
) -> Result<crate::rpc::types::WebFetchResult> {
    let fetched = match fetch(
        ctx.web,
        url,
        raw,
        ctx.result_bytes * FETCH_FACTOR,
        ctx.cancellation,
    ) {
        Ok(fetched) => fetched,
        Err(err) => {
            return Ok(crate::rpc::types::WebFetchResult {
                ok: false,
                url: url.to_owned(),
                status: None,
                content_type: None,
                text: None,
                output_id: None,
                truncated: false,
                error: Some(err.to_string()),
            });
        }
    };
    let page = fetched.page;
    let (extension, body) = format_fetched_body(&page, fetched.raw)?;
    let output_id = if let Some(history) = ctx.history {
        let (id, _, ()) = history.archive(extension, |mut file| {
            file.write_all(body.as_bytes())?;
            Ok(())
        })?;
        Some(id)
    } else {
        None
    };
    let (slice, cut) = crate::web::truncate_utf8(&body, ctx.result_bytes);
    let ok = page.status < 400;
    let error = if ok {
        None
    } else {
        let excerpt = crate::web::error_excerpt(&body, 240);
        Some(if excerpt.is_empty() {
            format!("web.fetch HTTP {}", page.status)
        } else {
            format!("web.fetch HTTP {}: {excerpt}", page.status)
        })
    };
    Ok(crate::rpc::types::WebFetchResult {
        ok,
        url: page.final_url,
        status: Some(page.status),
        content_type: Some(page.content_type),
        text: Some(slice.to_owned()),
        output_id,
        truncated: page.cut || cut,
        error,
    })
}

pub(crate) fn run_web_scrape(
    ctx: &WebExecCtx<'_>,
    url: &str,
    options: &crate::web::WebScrapeOptions,
) -> Result<crate::web::WebScrapeResult> {
    let scraped = execute_web_scrape(
        ctx.web,
        ctx.mcp,
        url,
        options,
        ctx.result_bytes * FETCH_FACTOR,
        ctx.cancellation,
        ctx.deadline,
    );
    let budget = options.max_length.unwrap_or(ctx.result_bytes);
    finalize_scrape(ctx.history, scraped, budget)
}

pub(crate) fn run_web_map(
    ctx: &WebExecCtx<'_>,
    url: &str,
    options: &crate::web::WebMapOptions,
) -> crate::web::WebMapResult {
    execute_web_map(
        ctx.web,
        ctx.mcp,
        url,
        options,
        ctx.result_bytes * FETCH_FACTOR,
        ctx.cancellation,
        ctx.deadline,
    )
}

pub(crate) fn run_web_crawl(
    ctx: &WebExecCtx<'_>,
    options: &crate::web::WebCrawlOptions,
) -> Result<crate::web::WebCrawlResult> {
    let crawl = execute_web_crawl(ctx.web, ctx.mcp, options, ctx.cancellation, ctx.deadline);
    finalize_crawl(ctx.history, crawl, ctx.result_bytes)
}
fn stored_session(history: &History) -> Result<SessionConfig> {
    Ok(serde_json::from_str(&history.stored_config()?)?)
}

fn self_control(
    history: &mut History,
    catalog: &ModelCatalog,
    control: &str,
    name: Option<String>,
    effort: Option<String>,
    through: Option<i64>,
    seq: Option<i64>,
) -> Result<Value> {
    let op = parse_peer_control(control, name, effort, through, seq)?;
    let mut stored = stored_session(history)?;
    let report = match op {
        ControlOp::SetModel(name) => {
            crate::agent::select_model_config(&mut stored, catalog, &name)?
        }
        ControlOp::SetEffort(level) => crate::agent::select_effort_config(&mut stored, &level)?,
        _ => {
            return Err(host::failure(
                "invalid",
                "self.control supports only set_model and set_effort",
            ));
        }
    };
    history.update_config(&stored)?;
    Ok(json!({"report": report}))
}

fn set_plan_mode(history: &mut History, mode: &str) -> Result<Value> {
    let mode = Mode::parse(mode)?;
    if mode != Mode::Plan {
        return Err(host::failure(
            "denied",
            "leaving plan mode is not allowed; use plan.propose",
        ));
    }
    if history.mode()? != Mode::Plan {
        let turn = history.turn_id().to_owned();
        history.set_mode(&turn, Mode::Plan)?;
    }
    Ok(json!("mode plan"))
}

fn stop_auto(history: &mut History) -> Result<Value> {
    if history.auto_state()?.is_none() {
        return Err(host::failure("invalid", "auto mode is not active"));
    }
    history.event_in(
        "auto",
        "auto_stopped",
        &json!({"reason": "stopped by model"}),
    )?;
    Ok(json!("auto stopped"))
}

#[allow(clippy::too_many_arguments)]
fn start_auto(
    history: &mut History,
    goal: Option<String>,
    check: Option<String>,
    turns: Option<u32>,
    time: Option<String>,
    cost: Option<f64>,
    overnight: bool,
    confirm: Option<&Confirm>,
    gone: &dyn Fn() -> bool,
) -> Result<Value> {
    let Some(confirm) = confirm else {
        return Err(host::failure(
            "denied",
            "auto.start needs the daemon; this turn runs in the foreground",
        ));
    };
    let explicit_check = check.and_then(|text| {
        let trimmed = text.trim();
        (!trimmed.is_empty()).then_some(text)
    });
    let current_goal = history.goal_state()?;
    let mut persist_goal = None;
    let goal = if let Some(text) = goal {
        if text.trim().is_empty() {
            return Err(host::failure("invalid", "auto.start goal cannot be empty"));
        }
        let check = explicit_check.or_else(|| current_goal.as_ref().and_then(|g| g.check.clone()));
        persist_goal = Some((text.clone(), check.clone()));
        history::GoalState {
            seq: 0,
            text,
            check,
            done: false,
            summary: None,
        }
    } else {
        let mut goal = current_goal
            .ok_or_else(|| host::failure("invalid", "auto mode requires an active goal"))?;
        if let Some(check) = explicit_check {
            persist_goal = Some((goal.text.clone(), Some(check.clone())));
            goal.check = Some(check);
        }
        goal
    };
    let (turns, time_ms, cost) = crate::parse_auto_budget(turns, time.as_deref(), cost)
        .map_err(|error| host::failure("invalid", error.to_string()))?;
    let stored = stored_session(history)?;
    let (mut payload, report, _, _) = crate::agent::prepare_start_auto(
        Some(goal.clone()),
        history.auto_state()?,
        &stored,
        turns,
        time_ms,
        cost,
        false,
        overnight,
    )
    .map_err(|error| host::failure("invalid", error.to_string()))?;
    let summary = format!("auto: {}", goal.text);
    let mut detail = format!("goal: {}\n{report}", goal.text);
    if let Some(command) = crate::agent::goal_check(&goal, &stored) {
        detail.push_str(&format!("\ncheck: {command}"));
    }
    if !confirm("auto", summary, Vec::new(), detail, gone)? {
        return Err(host::failure(
            "declined",
            "the user declined to start auto mode",
        ));
    }
    if let Some((text, check)) = persist_goal {
        let mut payload = json!({"text": text});
        if let Some(check) = check {
            payload["check"] = json!(check);
        }
        history.event("goal_set", &payload)?;
    }
    if history.auto_state()?.is_none() {
        payload["started_at"] = json!(crate::schedule::now_millis());
    }
    history.event_in("auto", "auto_started", &payload)?;
    daemon_call::<_, EmptyResult>(
        &history.state,
        "session/arm_auto",
        SessionIdParams {
            session_id: history.session.clone(),
            workspace: None,
            config: None,
            origin: None,
        },
    )?;
    Ok(json!(report))
}

struct ConfirmUndo<'a> {
    confirm: &'a Confirm,
    gone: &'a dyn Fn() -> bool,
}

impl undo::Approver for ConfirmUndo<'_> {
    fn confirm(&mut self, paths: &[String], preview: &str) -> Result<bool> {
        (self.confirm)(
            "undo",
            preview.lines().next().unwrap_or("undo").to_owned(),
            paths.to_vec(),
            preview.to_owned(),
            self.gone,
        )
    }
}

fn revert_changes(
    history: &mut History,
    confirm: Option<&Confirm>,
    gone: &dyn Fn() -> bool,
) -> Result<Value> {
    let Some(confirm) = confirm else {
        return Err(host::failure(
            "denied",
            "session.revert needs the daemon; this turn runs in the foreground",
        ));
    };
    let mut approver = ConfirmUndo { confirm, gone };
    let text = undo::undo(history, &mut approver)?;
    Ok(json!(text))
}

fn enqueue_turn(history: &History, hosted: bool, op: TurnOp) -> Result<Value> {
    if !hosted {
        return Err(host::failure(
            "denied",
            "session.refine and session.distill need the daemon; this turn runs in the foreground",
        ));
    }
    if matches!(&op, TurnOp::Distill { goal, .. } if goal.trim().is_empty()) {
        return Err(host::failure("invalid", "distill needs a goal"));
    }
    let kind = op.kind();
    daemon_call::<_, EmptyResult>(
        &history.state,
        "session/enqueue",
        SessionEnqueueParams {
            session_id: history.session.clone(),
            op,
        },
    )?;
    Ok(json!(format!("queued {kind}")))
}

fn rename_session(history: &History, name: &str) -> Result<Value> {
    history::rename_session(&history.state, &history.session, name)?;
    Ok(json!(name))
}

fn reload_session(history: &mut History, skills: &mut Skills) -> Result<Value> {
    let mut stored = stored_session(history)?;
    let config = crate::agent::load_reload_config(history, &stored)?;
    let report = crate::agent::reload_history(history, &mut stored, &config)?;
    *skills = Skills::from_config(&config);
    Ok(json!(report))
}

/// Run one `agent.*` request. Waiting and event streams run on their own
/// thread so this turn can keep accepting host requests.
fn serve_agent(
    stream: UnixStream,
    req: Request,
    history: &mut History,
    delegation: Option<&Delegation>,
    cancellation: &crate::cancel::Cancellation,
    hosted: bool,
    agents: &Arc<LocalAgents>,
) -> Result<()> {
    match req {
        Request::AgentSpawn {
            prompt,
            name,
            model,
            effort,
            profile,
            detach,
            notify,
            worktree,
            group,
        } => {
            if hosted {
                let result = daemon_call::<_, AgentSpawnResult>(
                    &history.state,
                    "agent/spawn",
                    AgentSpawnParams {
                        session_id: history.session.clone(),
                        turn_id: history.turn_id().to_owned(),
                        prompt,
                        name,
                        model,
                        effort,
                        mode: None,
                        profile,
                        detach: Some(detach),
                        notify,
                        worktree: Some(worktree),
                        group,
                    },
                )
                .map(|res| json!({"session_id": res.session_id}));
                host::respond(stream, result);
            } else if profile.is_some() {
                host::respond(
                    stream,
                    Err(host::failure(
                        "denied",
                        "ACP child agents require a running daemon",
                    )),
                );
            } else if let Some(parent) = delegation {
                let cancel = cancellation.clone();
                let result = agents.spawn(
                    history, parent, &cancel, &prompt, name, model, effort, detach, worktree, group,
                );
                host::respond(stream, result);
            } else {
                host::respond(
                    stream,
                    Err(host::failure("denied", "nested delegation is not allowed")),
                );
            }
        }
        Request::AgentReuse {
            target,
            prompt,
            compact,
            instructions,
            notify,
        } => {
            if !hosted {
                host::respond(
                    stream,
                    Err(host::failure("invalid", "agent.reuse requires a daemon")),
                );
            } else {
                let result = daemon_call::<_, AgentSpawnResult>(
                    &history.state,
                    "agent/reuse",
                    crate::rpc::types::AgentReuseParams {
                        session_id: history.session.clone(),
                        target,
                        prompt,
                        compact,
                        instructions,
                        notify,
                    },
                )
                .map(|res| json!(res));
                host::respond(stream, result);
            }
        }
        Request::AgentList => {
            let result = if hosted {
                daemon_call::<_, AgentListResult>(
                    &history.state,
                    "agent/list",
                    AgentCallerParams {
                        session_id: history.session.clone(),
                    },
                )
                .map(|res| json!(res.agents))
            } else {
                agents.list(&history.state, &history.session)
            };
            host::respond(stream, result);
        }
        Request::AgentStatus { session_id } => {
            let result = if hosted {
                daemon_call::<_, AgentStatusResult>(
                    &history.state,
                    "agent/status",
                    AgentTargetParams {
                        session_id: history.session.clone(),
                        target: session_id,
                    },
                )
                .map(|res| res.agent)
            } else {
                agents.status(&history.state, &session_id)
            };
            host::respond(stream, result);
        }
        Request::AgentSend {
            turn_id: Some(_), ..
        }
        | Request::AgentCancel {
            turn_id: Some(_), ..
        } if !hosted => {
            host::respond(
                stream,
                Err(host::failure("invalid", "not available without a daemon")),
            );
        }
        Request::AgentSend {
            session_id,
            turn_id,
            text,
            how,
            notify,
        } => {
            if !hosted && session_id == "parent" {
                host::respond(stream, retain_for_owner(history, &text, &how));
            } else if hosted {
                let result = daemon_call::<_, AgentSendResult>(
                    &history.state,
                    "agent/send",
                    AgentSendParams {
                        turn_id,
                        session_id: history.session.clone(),
                        target: session_id,
                        text,
                        how,
                        notify,
                    },
                )
                .map(|res| json!(res));
                host::respond(stream, result);
            } else {
                let result =
                    agents.send(&history.state, &session_id, &text, &how, &history.session);
                host::respond(stream, result);
            }
        }
        Request::AgentCancel {
            session_id,
            turn_id,
        } => {
            let result = if hosted {
                daemon_call::<_, EmptyResult>(
                    &history.state,
                    "agent/cancel",
                    crate::rpc::types::AgentCancelParams {
                        turn_id,
                        session_id: history.session.clone(),
                        target: session_id,
                    },
                )
                .map(|_| json!({}))
            } else {
                agents.cancel(&session_id)
            };
            host::respond(stream, result);
        }
        Request::AgentWait {
            session_ids,
            any,
            timeout,
        } => {
            if session_ids.is_empty() {
                host::respond(
                    stream,
                    Err(host::failure("invalid", "agent.wait needs a session id")),
                );
                return Ok(());
            }
            if hosted {
                let state = history.state.clone();
                let caller = history.session.clone();
                let cancel = history.cancellation().clone();
                spawn_with_span(move || {
                    stream_daemon_wait(&state, &caller, &session_ids, any, timeout, cancel, stream);
                });
            } else {
                let state = history.state.clone();
                let agents = Arc::clone(agents);
                let cancel = history.cancellation().clone();
                spawn_with_span(move || {
                    stream_local_wait(&agents, &state, &session_ids, any, timeout, cancel, stream);
                });
            }
        }
        Request::AgentEvents { session_id, after } => {
            if hosted {
                let state = history.state.clone();
                let caller = history.session.clone();
                let cancel = history.cancellation().clone();
                spawn_with_span(move || {
                    stream_daemon_events(
                        &state,
                        &caller,
                        "agent/events",
                        "agent/events/unwatch",
                        &session_id,
                        after,
                        cancel,
                        stream,
                    );
                });
            } else {
                let state = history.state.clone();
                let agents = Arc::clone(agents);
                let cancel = history.cancellation().clone();
                spawn_with_span(move || {
                    stream_local_events(&agents, &state, &session_id, after, cancel, stream);
                });
            }
        }
        _ => host::respond(
            stream,
            Err(host::failure("invalid", "not an agent request")),
        ),
    }
    Ok(())
}

fn serve_handoff(stream: UnixStream, req: Request, history: &History, hosted: bool) -> Result<()> {
    let result = if hosted {
        match req {
            Request::HandoffCreate {
                through_seq,
                before,
                after,
                files,
                format,
                note,
            } => daemon_call::<_, crate::rpc::types::HandoffResult>(
                &history.state,
                "session/handoff",
                crate::rpc::types::SessionHandoffParams {
                    session_id: history.session.clone(),
                    through_seq,
                    before,
                    after,
                    files,
                    format,
                    note,
                    origin: None,
                },
            )
            .and_then(|res| Ok(serde_json::to_value(res)?)),
            Request::HandoffRead {
                handoff_id,
                session_id,
            } => daemon_call::<_, crate::rpc::types::HandoffResult>(
                &history.state,
                "session/handoffRead",
                crate::rpc::types::SessionHandoffReadParams {
                    handoff_id,
                    session_id,
                    origin: None,
                },
            )
            .and_then(|res| Ok(serde_json::to_value(res)?)),
            _ => Err(host::failure("invalid", "not a handoff request")),
        }
    } else {
        Err(host::failure(
            "denied",
            "handoff needs the daemon; this turn runs in the foreground",
        ))
    };
    host::respond(stream, result);
    Ok(())
}

fn serve_schedule(stream: UnixStream, req: Request, history: &History, hosted: bool) -> Result<()> {
    if !hosted {
        host::respond(
            stream,
            Err(host::failure("denied", "schedule requires a daemon")),
        );
        return Ok(());
    }
    let result = match req {
        Request::ScheduleAdd {
            prompt,
            at,
            every,
            cron,
            session,
        } => {
            let specs = [
                at.map(|spec| (ScheduleKind::At, spec)),
                every.map(|spec| (ScheduleKind::Every, spec)),
                cron.map(|spec| (ScheduleKind::Cron, spec)),
            ];
            let mut chosen = specs.into_iter().flatten();
            let parsed = match (chosen.next(), chosen.next()) {
                (Some((kind, spec)), None) => Ok((kind, spec)),
                _ => Err(host::failure(
                    "invalid",
                    "schedule.add requires exactly one of at, every, or cron",
                )),
            };
            parsed.and_then(|(kind, spec)| {
                let target = session.unwrap_or_else(|| history.session.clone());
                daemon_call::<_, ScheduleInfo>(
                    &history.state,
                    "schedule/add",
                    ScheduleAddParams {
                        session_id: target,
                        prompt,
                        kind,
                        spec,
                        caller: Some(history.session.clone()),
                        origin: None,
                    },
                )
                .and_then(|info| Ok(serde_json::to_value(info)?))
            })
        }
        Request::ScheduleRuns {
            schedule_id,
            before,
            limit,
        } => daemon_call::<_, ScheduleRunsResult>(
            &history.state,
            "schedule/runs",
            ScheduleRunsParams {
                schedule_id: Some(schedule_id),
                caller: Some(history.session.clone()),
                before,
                limit,
                ..Default::default()
            },
        )
        .and_then(|res| Ok(serde_json::to_value(res)?)),
        Request::ScheduleList => daemon_call::<_, ScheduleListResult>(
            &history.state,
            "schedule/list",
            ScheduleListParams {
                session_id: None,
                caller: Some(history.session.clone()),
                origin: None,
            },
        )
        .and_then(|res| Ok(serde_json::to_value(res.schedules)?)),
        Request::ScheduleRemove { id } => daemon_call::<_, EmptyResult>(
            &history.state,
            "schedule/remove",
            ScheduleRemoveParams {
                id,
                caller: Some(history.session.clone()),
                origin: None,
            },
        )
        .map(|_| json!({})),
        _ => Err(host::failure("invalid", "not a schedule request")),
    };
    host::respond(stream, result);
    Ok(())
}

fn serve_jobs(stream: UnixStream, req: Request, history: &History, hosted: bool) -> Result<()> {
    if !hosted {
        host::respond(
            stream,
            Err(host::failure("denied", "jobs requires a daemon")),
        );
        return Ok(());
    }
    let result = match req {
        Request::JobsStart {
            command,
            name,
            wake,
        } => daemon_call::<_, crate::rpc::types::JobInfo>(
            &history.state,
            "jobs/start",
            crate::rpc::types::JobsStartParams {
                session_id: history.session.clone(),
                turn_id: history.turn_id().to_owned(),
                command,
                name,
                wake,
                caller: Some(history.session.clone()),
                origin: None,
            },
        )
        .and_then(|info| Ok(serde_json::to_value(info)?)),
        Request::JobsList { session, state } => {
            daemon_call::<_, crate::rpc::types::JobsListResult>(
                &history.state,
                "jobs/list",
                crate::rpc::types::JobsListParams {
                    session_id: session,
                    state,
                    caller: Some(history.session.clone()),
                    origin: None,
                },
            )
            .and_then(|res| Ok(serde_json::to_value(res.jobs)?))
        }
        Request::JobsGet { id, session } => daemon_call::<_, crate::rpc::types::JobInfo>(
            &history.state,
            "jobs/get",
            crate::rpc::types::JobsGetParams {
                job_id: id,
                session_id: session,
                caller: Some(history.session.clone()),
                origin: None,
            },
        )
        .and_then(|info| Ok(serde_json::to_value(info)?)),
        Request::JobsRead {
            id,
            offset,
            limit,
            tail_bytes,
        } => daemon_call::<_, crate::rpc::types::JobsReadResult>(
            &history.state,
            "jobs/read",
            crate::rpc::types::JobsReadParams {
                job_id: id,
                offset,
                limit,
                tail_bytes,
                caller: Some(history.session.clone()),
                origin: None,
            },
        )
        .and_then(|res| Ok(serde_json::to_value(res)?)),
        Request::JobsStop { id } => daemon_call::<_, crate::rpc::types::JobInfo>(
            &history.state,
            "jobs/stop",
            crate::rpc::types::JobsStopParams {
                job_id: id,
                stopped_by: Some(format!("model:{}", history.session)),
                caller: Some(history.session.clone()),
                origin: None,
            },
        )
        .and_then(|info| Ok(serde_json::to_value(info)?)),
        _ => Err(host::failure("invalid", "not a jobs request")),
    };
    host::respond(stream, result);
    Ok(())
}

fn serve_ports(stream: UnixStream, req: Request, history: &History, hosted: bool) -> Result<()> {
    if !hosted {
        host::respond(
            stream,
            Err(host::failure("denied", "ports requires a daemon")),
        );
        return Ok(());
    }
    let workspace = history.workspace.to_string_lossy().into_owned();
    let result = match req {
        Request::PortsForward { port, label } => daemon_call::<_, Value>(
            &history.state,
            "ports/forward",
            json!({
                "port": port,
                "label": label,
                "session_id": history.session,
                "workspace": workspace,
            }),
        ),
        Request::PortsList => daemon_call::<_, Value>(
            &history.state,
            "ports/list",
            json!({
                "session_id": history.session,
            }),
        ),
        Request::PortsClose { id } => {
            daemon_call::<_, Value>(&history.state, "ports/close", json!({ "id": id }))
        }
        _ => Err(host::failure("invalid", "not a ports request")),
    };
    host::respond(stream, result);
    Ok(())
}

fn memory_workspace(scope: Option<&str>, workspace: &str) -> Option<String> {
    if scope.is_some_and(|s| s.trim().eq_ignore_ascii_case("global")) {
        None
    } else {
        Some(workspace.to_owned())
    }
}

fn serve_memory(stream: UnixStream, req: Request, history: &History, hosted: bool) -> Result<()> {
    if !hosted {
        host::respond(
            stream,
            Err(host::failure("denied", "memory requires a daemon")),
        );
        return Ok(());
    }
    let workspace = history.workspace.to_string_lossy().into_owned();
    let result = match req {
        Request::MemoryList {
            scope,
            kind,
            query,
            limit,
        } => daemon_call::<_, Value>(
            &history.state,
            "memory/list",
            json!({
                "scope": scope,
                "workspace": memory_workspace(scope.as_deref(), &workspace),
                "kind": kind,
                "query": query,
                "limit": limit,
            }),
        ),
        Request::MemorySearch {
            query,
            scope,
            kind,
            limit,
        } => daemon_call::<_, Value>(
            &history.state,
            "memory/search",
            json!({
                "query": query,
                "scope": scope,
                "workspace": memory_workspace(scope.as_deref(), &workspace),
                "kind": kind,
                "limit": limit,
            }),
        ),
        Request::MemoryCreate {
            scope,
            kind,
            title,
            content,
            tags,
            importance,
            pinned,
            auto_inject,
        } => daemon_call::<_, Value>(
            &history.state,
            "memory/create",
            json!({
                "scope": scope,
                "workspace": memory_workspace(Some(&scope), &workspace),
                "kind": kind,
                "title": title,
                "content": content,
                "tags": tags,
                "importance": importance,
                "pinned": pinned,
                "auto_inject": auto_inject,
                "source_session_id": history.session,
            }),
        ),
        Request::MemoryUpdate {
            id,
            title,
            content,
            kind,
            tags,
            importance,
            pinned,
            auto_inject,
        } => daemon_call::<_, Value>(
            &history.state,
            "memory/update",
            json!({
                "id": id,
                "workspace": workspace,
                "kind": kind,
                "title": title,
                "content": content,
                "tags": tags,
                "importance": importance,
                "pinned": pinned,
                "auto_inject": auto_inject,
            }),
        ),
        Request::MemoryDelete { id } => daemon_call::<_, Value>(
            &history.state,
            "memory/delete",
            json!({
                "id": id,
                "workspace": workspace,
            }),
        ),
        _ => Err(host::failure("invalid", "not a memory request")),
    };
    host::respond(stream, result);
    Ok(())
}

const MAX_ARTIFACT_BYTES: usize = 32 * 1024 * 1024;
const MAX_ARTIFACT_READ_BYTES: u64 = 64 * 1024;

fn sanitize_artifact_name(raw: Option<&str>, fallback_ext: &str) -> String {
    let cleaned = raw
        .and_then(|value| std::path::Path::new(value.trim()).file_name())
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != "." && *name != "..");
    match cleaned {
        Some(name) => name.to_owned(),
        None => format!("artifact.{fallback_ext}"),
    }
}

fn infer_artifact_mime(name: Option<&str>, bytes: &[u8], explicit: Option<&str>) -> String {
    if let Some(mime) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return mime.to_owned();
    }
    if let Some(ext) = name
        .and_then(|n| std::path::Path::new(n).extension())
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
    {
        match ext.as_str() {
            "md" | "markdown" => return "text/markdown".into(),
            "csv" => return "text/csv".into(),
            "png" => return "image/png".into(),
            "jpg" | "jpeg" => return "image/jpeg".into(),
            "gif" => return "image/gif".into(),
            "webp" => return "image/webp".into(),
            "json" => return "application/json".into(),
            "txt" | "log" => return "text/plain".into(),
            _ => {}
        }
    }
    if let Ok(format) = image::guess_format(bytes) {
        return format.to_mime_type().to_owned();
    }
    "application/octet-stream".into()
}

fn artifact_extension(mime: &str, name: Option<&str>) -> &'static str {
    match mime.to_ascii_lowercase().as_str() {
        "text/markdown" => "md",
        "text/csv" => "csv",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "audio/mpeg" => "mp3",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/ogg" => "ogg",
        "audio/mp4" => "m4a",
        "application/json" => "json",
        "text/plain" => "txt",
        _ => match name
            .and_then(|n| std::path::Path::new(n).extension())
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("md" | "markdown") => "md",
            Some("csv") => "csv",
            Some("png") => "png",
            Some("jpg" | "jpeg") => "jpg",
            Some("gif") => "gif",
            Some("webp") => "webp",
            Some("json") => "json",
            Some("txt" | "log") => "txt",
            _ => "bin",
        },
    }
}

fn artifact_info_from_row(row: crate::history::ArtifactRow) -> crate::rpc::types::ArtifactInfo {
    crate::rpc::types::ArtifactInfo {
        id: row.id,
        session_id: row.session_id,
        turn_id: row.turn_id,
        name: row.name,
        mime: row.mime,
        size: row.size,
        sha256: row.sha256,
        created_at: row.created_at,
    }
}

pub(crate) fn store_artifact_bytes(
    history: &mut History,
    data_b64: &str,
    raw_name: Option<&str>,
    explicit_mime: Option<&str>,
) -> Result<crate::rpc::types::ArtifactInfo> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let trimmed = data_b64.trim();
    let padding = trimmed
        .as_bytes()
        .iter()
        .rev()
        .take(2)
        .take_while(|&&b| b == b'=')
        .count();
    let estimated_bytes = (trimmed.len() / 4)
        .saturating_mul(3)
        .saturating_sub(padding);
    if estimated_bytes > MAX_ARTIFACT_BYTES {
        return Err(host::failure(
            "invalid",
            format!("artifacts file exceeds {MAX_ARTIFACT_BYTES} bytes limit"),
        ));
    }
    let bytes = STANDARD.decode(trimmed).map_err(|err| {
        host::failure(
            "invalid",
            format!("artifacts data is invalid base64: {err}"),
        )
    })?;
    if bytes.len() > MAX_ARTIFACT_BYTES {
        return Err(host::failure(
            "invalid",
            format!("artifacts file exceeds {MAX_ARTIFACT_BYTES} bytes limit"),
        ));
    }
    let mime = infer_artifact_mime(raw_name, &bytes, explicit_mime);
    let ext = artifact_extension(&mime, raw_name);
    let name = sanitize_artifact_name(raw_name, ext);
    let row = history.archive_artifact(ext, &name, &mime, &bytes)?;
    let info = artifact_info_from_row(row);
    history.event("artifact_added", &serde_json::to_value(&info)?)?;
    Ok(info)
}

fn publish_result(
    history: &mut History,
    title: &str,
    text: Option<&str>,
    files: Vec<host::PublishFileInput>,
    data: Option<Value>,
) -> Result<Value> {
    let title = title.trim();
    if title.is_empty() {
        return Err(host::failure("invalid", "publish title must not be empty"));
    }
    let mut artifacts = Vec::with_capacity(files.len());
    for file in files {
        let info = match (file.reference, file.data) {
            (Some(reference), None) => {
                let row =
                    crate::history::get_artifact(&history.state, &history.session, &reference)?
                        .ok_or_else(|| {
                            host::failure("not_found", format!("unknown artifact {reference}"))
                        })?;
                artifact_info_from_row(row)
            }
            (None, Some(data)) => {
                store_artifact_bytes(history, &data, file.name.as_deref(), file.mime.as_deref())?
            }
            _ => {
                return Err(host::failure(
                    "invalid",
                    "publish file entry must supply exactly one of ref or data",
                ));
            }
        };
        artifacts.push(info);
    }
    let id = crate::history::new_job_id();
    let created_at = crate::schedule::now_millis();
    let turn_id = history.turn_id().to_owned();
    let text = text.unwrap_or_default().to_owned();
    let files_json = serde_json::to_string(&artifacts)?;
    crate::history::insert_published_result(
        &history.state,
        &crate::history::PublishedResultRow {
            id: &id,
            session_id: &history.session,
            turn_id: &turn_id,
            title,
            text: &text,
            files_json: &files_json,
            created_at,
        },
    )?;
    let mut payload = json!({
        "id": id,
        "session_id": history.session,
        "turn_id": turn_id,
        "title": title,
        "text": text,
        "artifacts": artifacts,
        "created_at": created_at,
    });
    if let Some(data) = data {
        payload["data"] = data;
    }
    history.event("result_published", &payload)?;
    Ok(payload)
}

fn validate_ask_questions(questions: &Value) -> std::result::Result<(), String> {
    let Some(list) = questions.as_array() else {
        return Err("user.ask needs a list of questions".into());
    };
    if list.is_empty() {
        return Err("user.ask needs a list of questions".into());
    }
    for q in list {
        if q["type"].as_str() == Some("form") {
            let Some(fields) = q["fields"].as_array() else {
                return Err("invalid form question: fields must be a non-empty list".into());
            };
            if fields.is_empty() {
                return Err("invalid form question: fields must be a non-empty list".into());
            }
            let mut seen = std::collections::HashSet::new();
            for field in fields {
                let name = field["name"].as_str().map(str::trim).unwrap_or("");
                if name.is_empty() || !seen.insert(name) {
                    return Err(format!("invalid form field name '{name}'"));
                }
                let kind = field["type"].as_str().unwrap_or("text");
                if !matches!(kind, "text" | "number" | "select") {
                    return Err(format!("invalid form field type '{kind}'"));
                }
                if kind == "select" && field["options"].as_array().is_none_or(Vec::is_empty) {
                    return Err(format!("invalid form select field '{name}': needs options"));
                }
            }
        }
    }
    Ok(())
}

fn emit_ui_table(
    history: &mut History,
    title: Option<&str>,
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
) -> Result<Value> {
    if columns.is_empty() {
        return Err(host::failure(
            "invalid",
            "ui table requires at least one column",
        ));
    }
    let payload = json!({
        "id": crate::history::new_job_id(),
        "session_id": history.session,
        "turn_id": history.turn_id(),
        "title": title.map(str::trim).filter(|s| !s.is_empty()),
        "columns": columns,
        "rows": rows,
        "execution_id": history.current_execution(),
        "created_at": crate::schedule::now_millis(),
    });
    history.event("ui_table", &payload)?;
    Ok(payload)
}

fn upsert_ui_panel(
    history: &mut History,
    id: Option<&str>,
    key: Option<&str>,
    title: Option<&str>,
    body: Option<&str>,
    actions: Option<Vec<crate::rpc::types::UiAction>>,
) -> Result<Value> {
    if let Some(actions) = &actions {
        let mut seen = std::collections::HashSet::new();
        for action in actions {
            if action.name.trim().is_empty() || !seen.insert(action.name.trim()) {
                return Err(host::failure(
                    "invalid",
                    "ui panel action names must be non-empty and unique",
                ));
            }
            if let Some(kind) = action.kind.as_deref()
                && !matches!(kind, "view" | "answer" | "action")
            {
                return Err(host::failure(
                    "invalid",
                    "ui panel action kind must be view, answer or action",
                ));
            }
        }
    }
    let (panel_id, prev) = match id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(existing) => {
            let prev = crate::history::latest_panel(&history.state, &history.session, existing)?
                .ok_or_else(|| host::failure("not_found", format!("unknown panel {existing}")))?;
            (existing.to_owned(), Some(prev))
        }
        None => (crate::history::new_job_id(), None),
    };
    let final_title = title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            prev.as_ref()
                .and_then(|p| p["title"].as_str().map(str::to_owned))
        })
        .ok_or_else(|| host::failure("invalid", "ui panel requires a non-empty title"))?;
    let final_body = body
        .map(str::to_owned)
        .or_else(|| {
            prev.as_ref()
                .and_then(|p| p["body"].as_str().map(str::to_owned))
        })
        .unwrap_or_default();
    let final_key = key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            prev.as_ref()
                .and_then(|p| p["key"].as_str().map(str::to_owned))
        });
    let final_actions = match actions {
        Some(actions) => serde_json::to_value(actions)?,
        None => prev
            .as_ref()
            .and_then(|p| p.get("actions").cloned())
            .unwrap_or_else(|| json!([])),
    };
    let revision = prev
        .as_ref()
        .and_then(|p| p["revision"].as_u64())
        .unwrap_or(0)
        + 1;
    let payload = json!({
        "id": panel_id,
        "session_id": history.session,
        "turn_id": history.turn_id(),
        "key": final_key,
        "title": final_title,
        "body": final_body,
        "actions": final_actions,
        "revision": revision,
        "updated_at": crate::schedule::now_millis(),
    });
    history.event("ui_panel", &payload)?;
    Ok(payload)
}

fn serve_artifacts(
    stream: UnixStream,
    req: Request,
    history: &History,
    hosted: bool,
) -> Result<()> {
    let result = if hosted {
        match req {
            Request::ArtifactsList { session, turn_id } => {
                let target = session.unwrap_or_else(|| history.session.clone());
                daemon_call::<_, crate::rpc::types::ArtifactsListResult>(
                    &history.state,
                    "artifacts/list",
                    crate::rpc::types::ArtifactsListParams {
                        session_id: target,
                        turn_id,
                        caller: Some(history.session.clone()),
                        origin: None,
                    },
                )
                .and_then(|res| Ok(serde_json::to_value(res.artifacts)?))
            }
            Request::ArtifactsGet { reference, session } => {
                daemon_call::<_, crate::rpc::types::ArtifactInfo>(
                    &history.state,
                    "artifacts/get",
                    crate::rpc::types::ArtifactsGetParams {
                        session_id: session,
                        reference,
                        caller: Some(history.session.clone()),
                        origin: None,
                    },
                )
                .and_then(|res| Ok(serde_json::to_value(res)?))
            }
            Request::ArtifactsRead {
                reference,
                session,
                offset,
                limit,
            } => daemon_call::<_, crate::rpc::types::ArtifactReadResult>(
                &history.state,
                "artifacts/read",
                crate::rpc::types::ArtifactsReadParams {
                    session_id: session,
                    reference,
                    offset,
                    limit,
                    caller: Some(history.session.clone()),
                    origin: None,
                },
            )
            .and_then(|res| Ok(serde_json::to_value(res)?)),
            _ => Err(host::failure("invalid", "not an artifacts request")),
        }
    } else {
        match req {
            Request::ArtifactsList { session, turn_id } => {
                if let Some(target) = session.as_deref()
                    && target != history.session
                {
                    Err(host::failure(
                        "denied",
                        "cross-session artifacts require a daemon",
                    ))
                } else {
                    let rows = crate::history::list_artifacts(
                        &history.state,
                        &history.session,
                        turn_id.as_deref(),
                    )?;
                    let infos: Vec<_> = rows.into_iter().map(artifact_info_from_row).collect();
                    Ok(serde_json::to_value(infos)?)
                }
            }
            Request::ArtifactsGet { reference, session } => {
                if let Some(target) = session.as_deref()
                    && target != history.session
                {
                    Err(host::failure(
                        "denied",
                        "cross-session artifacts require a daemon",
                    ))
                } else {
                    let row =
                        crate::history::get_artifact(&history.state, &history.session, &reference)?
                            .ok_or_else(|| {
                                host::failure("not_found", format!("unknown artifact {reference}"))
                            })?;
                    Ok(serde_json::to_value(artifact_info_from_row(row))?)
                }
            }
            Request::ArtifactsRead {
                reference,
                session,
                offset,
                limit,
            } => {
                use base64::{Engine, engine::general_purpose::STANDARD};
                use std::io::{Read, Seek, SeekFrom};
                if let Some(target) = session.as_deref()
                    && target != history.session
                {
                    Err(host::failure(
                        "denied",
                        "cross-session artifacts require a daemon",
                    ))
                } else {
                    let requested = limit.unwrap_or(MAX_ARTIFACT_READ_BYTES);
                    if requested == 0 {
                        Err(host::failure(
                            "invalid",
                            "artifacts.read limit must be positive",
                        ))
                    } else {
                        let capped = requested > MAX_ARTIFACT_READ_BYTES;
                        let max_bytes = requested.min(MAX_ARTIFACT_READ_BYTES);
                        let row = crate::history::get_artifact(
                            &history.state,
                            &history.session,
                            &reference,
                        )?
                        .ok_or_else(|| {
                            host::failure("not_found", format!("unknown artifact {reference}"))
                        })?;
                        let mut file = File::open(history.state.join(&row.path))?;
                        let size = file.metadata()?.len();
                        let start = offset.min(size);
                        file.seek(SeekFrom::Start(start))?;
                        let mut bytes = Vec::new();
                        (&mut file).take(max_bytes).read_to_end(&mut bytes)?;
                        let next_offset = start + bytes.len() as u64;
                        Ok(serde_json::to_value(
                            crate::rpc::types::ArtifactReadResult {
                                id: row.id,
                                session_id: row.session_id,
                                name: row.name,
                                mime: row.mime,
                                size,
                                sha256: row.sha256,
                                data: STANDARD.encode(&bytes),
                                next_offset,
                                eof: next_offset >= size,
                                capped,
                            },
                        )?)
                    }
                }
            }
            _ => Err(host::failure("invalid", "not an artifacts request")),
        }
    };
    host::respond(stream, result);
    Ok(())
}

/// Run one `session.*` request. Events stream on their own thread.
fn serve_session(
    stream: UnixStream,
    req: Request,
    history: &History,
    hosted: bool,
    agents: &Arc<LocalAgents>,
) -> Result<()> {
    if !hosted {
        return serve_local_session(stream, req, history, agents);
    }
    match req {
        Request::SessionList => {
            let result = daemon_call::<_, SessionPeersResult>(
                &history.state,
                "session/peers",
                AgentCallerParams {
                    session_id: history.session.clone(),
                },
            )
            .map(|res| json!(res.sessions));
            host::respond(stream, result);
        }
        Request::SessionHistory {
            diff,
            view,
            session,
            after,
            before,
            limit,
            calls,
            failed,
            turn_id,
            full,
        } => {
            let result = daemon_call::<_, Vec<Value>>(
                &history.state,
                "session/peerHistory",
                crate::rpc::types::PeerHistoryParams {
                    diff,
                    view,
                    session_id: history.session.clone(),
                    target: session,
                    after,
                    before,
                    limit,
                    calls,
                    failed,
                    turn_id,
                    full,
                    origin: None,
                },
            );
            host::respond(stream, result.map(|rows| json!(rows)));
        }
        Request::SessionCallOutput(params) => {
            let result =
                history::check_bot_target(&history.state, &history.session, &params.session_id)
                    .and_then(|_| daemon_call(&history.state, "session/callOutput", params));
            host::respond(stream, result);
        }
        Request::SessionStatus { session } => {
            let result = daemon_call::<_, SessionPeerStatusResult>(
                &history.state,
                "session/peerStatus",
                AgentTargetParams {
                    session_id: history.session.clone(),
                    target: session,
                },
            )
            .map(|res| res.session);
            host::respond(stream, result);
        }
        Request::SessionSend {
            session,
            turn_id,
            text,
            how,
            notify,
            ..
        } => {
            let result = daemon_call::<_, AgentSendResult>(
                &history.state,
                "session/send",
                AgentSendParams {
                    turn_id,
                    session_id: history.session.clone(),
                    target: session,
                    text,
                    how,
                    notify,
                },
            )
            .map(|res| json!(res));
            host::respond(stream, result);
        }
        Request::SessionInbox { session, operation } => {
            let result = daemon_call::<_, crate::rpc::types::SessionPendingResult>(
                &history.state,
                "session/inbox",
                crate::rpc::types::SenderInboxParams {
                    session_id: history.session.clone(),
                    target: session,
                    operation,
                },
            );
            host::respond(stream, result.map(|res| json!(res)));
        }
        Request::SessionDelivery {
            session,
            seq,
            cancel,
        } => {
            let result = if cancel {
                daemon_call::<_, AgentSendResult>(
                    &history.state,
                    "session/cancelDelivery",
                    crate::rpc::types::CancelDeliveryParams {
                        session_id: history.session.clone(),
                        target: session,
                        seq,
                    },
                )
            } else {
                history::check_bot_target(&history.state, &history.session, &session).and_then(
                    |_| {
                        daemon_call::<_, AgentSendResult>(
                            &history.state,
                            "inbox/delivery",
                            crate::rpc::types::InboxDismissParams {
                                session_id: session,
                                seq,
                                workspace: None,
                                origin: None,
                            },
                        )
                    },
                )
            };
            host::respond(stream, result.map(|res| json!(res)));
        }
        Request::SessionCancel { session, turn_id } => {
            let result = daemon_call::<_, EmptyResult>(
                &history.state,
                "session/peerCancel",
                crate::rpc::types::AgentCancelParams {
                    turn_id,
                    session_id: history.session.clone(),
                    target: session,
                },
            )
            .map(|_| json!({}));
            host::respond(stream, result);
        }
        Request::SessionControl {
            session,
            control,
            name,
            effort,
            through,
            seq,
        } => {
            let result = parse_peer_control(&control, name, effort, through, seq).and_then(|op| {
                daemon_call::<_, ControlApplyResult>(
                    &history.state,
                    "session/peerControl",
                    SessionPeerControlParams {
                        session_id: history.session.clone(),
                        target: session,
                        control: op,
                    },
                )
                .map(|res| json!({"report": res.report}))
            });
            host::respond(stream, result);
        }
        Request::SessionWatch {
            session,
            on,
            wake,
            once,
            source_id,
            prompt,
            inject,
        } => {
            let result = daemon_call::<_, SessionWatchResult>(
                &history.state,
                "session/watch",
                SessionWatchParams {
                    session_id: history.session.clone(),
                    target: session,
                    on,
                    wake: Some(wake),
                    once: Some(once),
                    source_id,
                    prompt,
                    inject,
                },
            )
            .map(|res| json!({"watch_id": res.watch_id}));
            host::respond(stream, result);
        }
        Request::SessionUnwatch { session, watch } => {
            let result = daemon_call::<_, EmptyResult>(
                &history.state,
                "session/unwatch",
                SessionUnwatchParams {
                    session_id: history.session.clone(),
                    watch,
                    target: session,
                    origin: None,
                },
            )
            .map(|_| json!({}));
            host::respond(stream, result);
        }
        Request::SessionWatches => {
            let result = daemon_call::<_, SessionWatchesResult>(
                &history.state,
                "session/watches",
                SessionWatchesParams {
                    session_id: history.session.clone(),
                    origin: None,
                },
            )
            .map(|res| json!({"watches": res.watches}));
            host::respond(stream, result);
        }
        Request::SessionEvents { session, after } => {
            let state = history.state.clone();
            let caller = history.session.clone();
            let cancel = history.cancellation().clone();
            spawn_with_span(move || {
                stream_daemon_events(
                    &state,
                    &caller,
                    "session/events",
                    "session/events/unwatch",
                    &session,
                    after,
                    cancel,
                    stream,
                );
            });
        }
        Request::SessionAsk {
            session,
            text,
            timeout,
        } => {
            let state = history.state.clone();
            let caller = history.session.clone();
            let cancel = history.cancellation().clone();
            spawn_with_span(move || {
                stream_daemon_ask(&state, &caller, &session, &text, timeout, cancel, stream);
            });
        }
        Request::SessionReply { question_id, text } => {
            let result = daemon_call::<_, EmptyResult>(
                &history.state,
                "session/questionReply",
                SessionQuestionReplyParams {
                    session_id: history.session.clone(),
                    question_id,
                    text,
                },
            )
            .map(|_| json!({}));
            host::respond(stream, result);
        }
        Request::GroupGet { name } => {
            let result = daemon_call::<_, GroupGetResult>(
                &history.state,
                "group/get",
                GroupNameParams {
                    name,
                    session_id: history.session.clone(),
                    origin: None,
                },
            )
            .map(|res| json!({"name": res.name, "creator": res.creator}));
            host::respond(stream, result);
        }
        Request::GroupAdd { name, session } => {
            let result = daemon_call::<_, EmptyResult>(
                &history.state,
                "group/add",
                GroupAddParams {
                    name,
                    session,
                    session_id: history.session.clone(),
                    origin: None,
                },
            )
            .map(|_| json!({}));
            host::respond(stream, result);
        }
        Request::GroupMembers { name } => {
            let result = daemon_call::<_, GroupMembersResult>(
                &history.state,
                "group/members",
                GroupNameParams {
                    name,
                    session_id: history.session.clone(),
                    origin: None,
                },
            )
            .map(|res| json!(res.members));
            host::respond(stream, result);
        }
        Request::GroupSend {
            name,
            to,
            text,
            how,
            notify,
        } => {
            let result = daemon_call::<_, GroupSendResult>(
                &history.state,
                "group/send",
                GroupSendParams {
                    name,
                    to,
                    text,
                    how,
                    notify,
                    session_id: history.session.clone(),
                    origin: None,
                },
            )
            .map(|res| {
                json!({
                    "sent": res.sent.into_iter().map(|item| {
                        let mut row = json!({"session_id": item.session_id, "seq": item.seq});
                        if item.duplicate == Some(true) {
                            row["duplicate"] = json!(true);
                        }
                        row
                    }).collect::<Vec<_>>()
                })
            });
            host::respond(stream, result);
        }
        Request::GroupWait { name, any, timeout } => {
            let state = history.state.clone();
            let caller = history.session.clone();
            let cancel = history.cancellation().clone();
            spawn_with_span(move || {
                stream_daemon_group_wait(&state, &caller, &name, any, timeout, cancel, stream);
            });
        }
        Request::Sleep { duration } if duration > MAX_SLEEP_MS => host::respond(
            stream,
            Err(host::failure("invalid", "sleep is limited to 12 hours")),
        ),
        Request::Sleep { duration } => {
            let state = history.state.clone();
            let caller = history.session.clone();
            // Messages since the last model request are still undelivered and wake it at once.
            let after = history.seen();
            let cancel = history.cancellation().clone();
            spawn_with_span(move || {
                stream_daemon_sleep(&state, &caller, after, duration, cancel, stream);
            });
        }
        Request::GroupCancel { name } => {
            let result = daemon_call::<_, GroupCancelResult>(
                &history.state,
                "group/cancel",
                GroupNameParams {
                    name,
                    session_id: history.session.clone(),
                    origin: None,
                },
            )
            .map(|res| json!({"cancelled": res.cancelled}));
            host::respond(stream, result);
        }
        _ => host::respond(
            stream,
            Err(host::failure("invalid", "not a session request")),
        ),
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn peer_history(
    state: &std::path::Path,
    session: &str,
    after: Option<i64>,
    before: Option<i64>,
    limit: i64,
    calls: bool,
    failed: Option<bool>,
    turn: Option<&str>,
    full: bool,
) -> Result<Vec<Value>> {
    let db = history::open_state(state)?;
    let events = history::peer_events(&db, session, after, before, limit, calls, failed, turn)?;
    events
        .into_iter()
        .map(|event| {
            let mut payload = event.payload;
            if !full && event.kind == "execution_finished" {
                let raw = history::output_text(&payload);
                let result = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
                let output = result["output"].as_str().unwrap_or(&raw);
                let exit = payload["exit_code"].as_i64().or_else(|| result["exitCode"].as_i64());
                let timed_out = payload["timed_out"] == true || result["timedOut"] == true;
                let error = payload["error"].as_str().or_else(|| result["error"].as_str());
                let mut chars = output.chars();
                let preview = chars.by_ref().take(512).collect::<String>();
                let mut output_id = None;
                if let Some(id) = result["outputId"].as_str()
                    && history::artifact_path(&db, state, session, id)?.is_some_and(|p| p.is_file())
                {
                    output_id = Some(id);
                }
                payload = json!({
                    "tool": payload["tool"],
                    "command": payload["command"],
                    "exit_code": exit,
                    "error": error.map(|s| s.chars().take(512).collect::<String>()),
                    "timed_out": timed_out,
                    "failed": timed_out || error.is_some() || payload["unknown"] == true || exit.is_some_and(|n| n != 0),
                    "duration_ms": payload["duration_ms"],
                    "output": preview,
                    "truncated": chars.next().is_some() || result["truncated"] == true,
                    "outputId": output_id,
                });
            }
            Ok(json!({"session_id": session, "seq": event.seq, "kind": event.kind, "turn_id": event.turn,
               "at": event.at, "payload": payload}))
        })
        .collect()
}

fn serve_local_session(
    stream: UnixStream,
    req: Request,
    history: &History,
    agents: &Arc<LocalAgents>,
) -> Result<()> {
    match req {
        Request::SessionSend { tracked: true, .. }
        | Request::SessionSend {
            turn_id: Some(_), ..
        }
        | Request::SessionCancel {
            turn_id: Some(_), ..
        }
        | Request::SessionInbox { .. }
        | Request::SessionDelivery { .. } => host::respond(
            stream,
            Err(host::failure("invalid", "not available without a daemon")),
        ),
        Request::SessionSend {
            session, text, how, ..
        } if session == "parent" => {
            host::respond(stream, retain_for_owner(history, &text, &how));
        }
        Request::SessionList => {
            host::respond(stream, agents.list(&history.state, &history.session))
        }
        Request::SessionHistory {
            diff,
            view,
            session,
            after,
            before,
            limit,
            calls,
            failed,
            turn_id,
            full,
        } => {
            let result = (|| {
                if session != history.session {
                    agents.status(&history.state, &session)?;
                }
                if let Some(range) = diff {
                    return Ok(vec![crate::undo::peer_diff(
                        &history.state,
                        &session,
                        &range,
                    )?]);
                }
                if view.as_deref() == Some("worktree") {
                    return Ok(vec![crate::worktree::details(&history.state, &session)?]);
                }
                if let Some(view) = view {
                    let db = history::open_state(&history.state)?;
                    return history::recap::read(&db, &session, &view, before, limit);
                }
                peer_history(
                    &history.state,
                    &session,
                    after,
                    before,
                    limit,
                    calls,
                    failed,
                    turn_id.as_deref(),
                    full,
                )
            })();
            host::respond(stream, result.map(|rows| json!(rows)));
        }
        Request::SessionCallOutput(params) => {
            let result = agents
                .status(&history.state, &params.session_id)
                .and_then(|_| call_output(&history.state, params))
                .map(|page| json!(page));
            host::respond(stream, result);
        }
        Request::SessionStatus { session } => {
            let result = agents.status(&history.state, &session).and_then(|mut row| {
                if row["status"] == "running" {
                    let db = history::open_state(&history.state)?;
                    let mut events = crate::history::peer_events(
                        &db, &session, None, None, 1, false, None, None,
                    )?;
                    if let Some(event) = events.pop() {
                        let mut progress = json!({"phase": event.kind});
                        if event.kind == "execution_started" {
                            progress["tool"] = event.payload["tool"].clone();
                            progress["command"] = event.payload["command"].clone();
                        }
                        row["progress"] = progress;
                    }
                }
                Ok(row)
            });
            host::respond(stream, result);
        }
        Request::SessionSend {
            session, text, how, ..
        } => host::respond(
            stream,
            agents.send(&history.state, &session, &text, &how, &history.session),
        ),
        Request::SessionCancel { session, .. } => host::respond(stream, agents.cancel(&session)),
        Request::SessionEvents { session, after } => {
            let state = history.state.clone();
            let agents = Arc::clone(agents);
            let cancel = history.cancellation().clone();
            spawn_with_span(move || {
                stream_local_events(&agents, &state, &session, after, cancel, stream);
            });
        }
        Request::SessionAsk { .. }
        | Request::SessionReply { .. }
        | Request::GroupGet { .. }
        | Request::GroupAdd { .. }
        | Request::GroupMembers { .. }
        | Request::GroupSend { .. }
        | Request::GroupWait { .. }
        | Request::GroupCancel { .. }
        | Request::Sleep { .. } => host::respond(
            stream,
            Err(host::failure("invalid", "not available without a daemon")),
        ),
        Request::SessionWatch { .. }
        | Request::SessionUnwatch { .. }
        | Request::SessionWatches
        | Request::SessionControl { .. } => host::respond(
            stream,
            Err(host::failure("invalid", "not available without a daemon")),
        ),
        _ => host::respond(
            stream,
            Err(host::failure("invalid", "not a session request")),
        ),
    }
    Ok(())
}

fn parse_peer_control(
    control: &str,
    name: Option<String>,
    effort: Option<String>,
    through: Option<i64>,
    seq: Option<i64>,
) -> Result<ControlOp> {
    match control {
        "set_model" => Ok(ControlOp::SetModel(
            name.filter(|s| !s.is_empty())
                .ok_or("set_model needs a name")?,
        )),
        "set_effort" => Ok(ControlOp::SetEffort(
            effort
                .filter(|s| !s.is_empty())
                .ok_or("set_effort needs an effort")?,
        )),
        "fold" => Ok(ControlOp::Fold { through }),
        "unfold" => Ok(ControlOp::Unfold {}),
        "pin" => Ok(ControlOp::Pin(seq.ok_or("pin needs a seq")?)),
        "unpin" => Ok(ControlOp::Unpin(seq.ok_or("unpin needs a seq")?)),
        "set_permissions" => Err(host::failure(
            "denied",
            "the model cannot change the sandbox",
        )),
        _ => Err("control must be set_model, set_effort, fold, unfold, pin or unpin".into()),
    }
}

/// Foreground has no daemon to start the owner's next turn. Steer and queue
/// stay in the inbox; redirect would have to cancel the turn that is running.
fn retain_for_owner(history: &History, text: &str, how: &str) -> Result<Value> {
    if text.trim().is_empty() {
        return Err(host::failure("invalid", "agent.send needs text"));
    }
    let kind = match how {
        "steer" => "inbox_steered",
        "queue" | "inject" => "inbox_queued",
        "redirect" => {
            return Err(host::failure("invalid", "not available without a daemon"));
        }
        _ => {
            return Err(host::failure(
                "invalid",
                "how must be queue, steer, redirect or inject",
            ));
        }
    };
    let parent = history::identity(&history.state, &history.session)?
        .and_then(|(parent, _)| parent)
        .ok_or("this session has no owner")?;
    let mut payload = json!({"text": text, "target_turn": "inbox", "from": history.session});
    if how == "inject" {
        payload["how"] = json!("inject");
    }
    let event = history::publish(&history.state, &parent, "inbox", kind, &payload, |_| {})?;
    Ok(json!({"seq": event.seq}))
}

fn rpc_failure(err: RpcClientError) -> Box<dyn std::error::Error> {
    if let RpcClientError::Call(obj) = &err {
        let code = obj
            .data()
            .and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok())
            .and_then(|val| val["code"].as_str().map(str::to_owned));
        let static_code = match code.as_deref() {
            Some("not_found") => Some("not_found"),
            Some("busy") => Some("busy"),
            Some("already_resolved") => Some("already_resolved"),
            Some("denied") => Some("denied"),
            Some("limit") => Some("limit"),
            Some("invalid") => Some("invalid"),
            Some("failed") => Some("failed"),
            _ => None,
        };
        if let Some(code) = static_code {
            return host::failure(code, obj.message());
        }
        return obj.message().to_owned().into();
    }
    err.to_string().into()
}

async fn connect_host_rpc(state: &Path) -> Result<RpcClient> {
    let sock = daemon::socket_path(state);
    RpcClient::connect_unix(&sock, "praxis-host", env!("CARGO_PKG_VERSION"), None)
        .await
        .map_err(|_| "no daemon is listening on this state directory".into())
}

fn daemon_call<P, R>(state: &Path, method: &str, params: P) -> Result<R>
where
    P: Serialize + Send,
    R: DeserializeOwned,
{
    RUNTIME.block_on(async {
        let client = connect_host_rpc(state).await?;
        client.request(method, params).await.map_err(rpc_failure)
    })
}

fn peer_closed(stream: &UnixStream) -> bool {
    let mut pfd = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: 0,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
    rc > 0 && (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
}

fn ask_value(
    result: std::result::Result<Option<Value>, String>,
    declined: &'static str,
) -> Result<Value> {
    result?.ok_or_else(|| host::failure("declined", declined))
}

fn spawn_ask(
    ask: Option<&Ask>,
    stream: UnixStream,
    questions: Value,
    cancellation: Cancellation,
    ended: &Arc<AtomicBool>,
    denied: &str,
    on_done: impl FnOnce(UnixStream, std::result::Result<Option<Value>, String>) + Send + 'static,
) {
    let Some(ask) = ask else {
        host::respond(stream, Err(host::failure("denied", denied)));
        return;
    };
    let ask = Arc::clone(ask);
    let ended = Arc::clone(ended);
    spawn_with_span(move || {
        let gone =
            || ended.load(Ordering::Acquire) || cancellation.is_cancelled() || peer_closed(&stream);
        let result = ask(questions, &gone).map_err(|error| error.to_string());
        on_done(stream, result);
    });
}

async fn next_sub_item<T: DeserializeOwned>(
    sub: &mut jsonrpsee::core::client::Subscription<T>,
    cancel: &Cancellation,
    stream: &UnixStream,
) -> Option<std::result::Result<T, serde_json::Error>> {
    loop {
        if cancel.is_cancelled() || peer_closed(stream) {
            return None;
        }
        tokio::select! {
            item = sub.next() => return item,
            () = cancel.cancelled() => return None,
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}

fn stream_daemon_wait(
    state: &Path,
    caller: &str,
    ids: &[String],
    any: bool,
    timeout: Option<u64>,
    cancel: Cancellation,
    stream: UnixStream,
) {
    RUNTIME.block_on(async {
        let client = match connect_host_rpc(state).await {
            Ok(client) => client,
            Err(error) => {
                host::respond(stream, Err(error));
                return;
            }
        };
        let mut sub = match client
            .subscribe::<_, AgentWaitNotification>(
                "agent/wait",
                AgentWaitParams {
                    session_id: caller.to_owned(),
                    session_ids: ids.to_vec(),
                    any: Some(any),
                    timeout,
                },
                "agent/wait/unwait",
            )
            .await
        {
            Ok(sub) => sub,
            Err(error) => {
                host::respond(stream, Err(rpc_failure(error)));
                return;
            }
        };
        while let Some(item) = next_sub_item(&mut sub, &cancel, &stream).await {
            match item {
                Ok(AgentWaitNotification::Event { event }) => {
                    let Ok(mut out) = stream.try_clone() else {
                        return;
                    };
                    if writeln!(out, "{}", json!({"event": event})).is_err() {
                        return;
                    }
                }
                Ok(AgentWaitNotification::Done {
                    finished,
                    timed_out,
                }) => {
                    host::respond(
                        stream,
                        Ok(json!({"finished": finished, "timed_out": timed_out})),
                    );
                    return;
                }
                Err(error) => {
                    host::respond(stream, Err(error.into()));
                    return;
                }
            }
        }
    });
}

fn stream_daemon_ask(
    state: &Path,
    caller: &str,
    session: &str,
    text: &str,
    timeout: Option<u64>,
    cancel: Cancellation,
    stream: UnixStream,
) {
    RUNTIME.block_on(async {
        let client = match connect_host_rpc(state).await {
            Ok(client) => client,
            Err(error) => {
                host::respond(stream, Err(error));
                return;
            }
        };
        let mut sub = match client
            .subscribe::<_, SessionAskNotification>(
                "session/ask",
                SessionAskParams {
                    session_id: caller.to_owned(),
                    target: session.to_owned(),
                    text: text.to_owned(),
                    timeout,
                },
                "session/ask/unwait",
            )
            .await
        {
            Ok(sub) => sub,
            Err(error) => {
                host::respond(stream, Err(rpc_failure(error)));
                return;
            }
        };
        match next_sub_item(&mut sub, &cancel, &stream).await {
            Some(Ok(SessionAskNotification::Done { text, timed_out })) => {
                host::respond(stream, Ok(json!({"text": text, "timed_out": timed_out})));
            }
            Some(Err(error)) => host::respond(stream, Err(error.into())),
            None if cancel.is_cancelled() || peer_closed(&stream) => {}
            None => host::respond(
                stream,
                Err(host::failure(
                    "failed",
                    "session.ask ended without an answer",
                )),
            ),
        }
    });
}

const MAX_SLEEP_MS: u64 = 12 * 60 * 60 * 1000;

/// Rest until `duration` milliseconds pass or a message reaches this session.
/// Nothing is sent to the model meanwhile.
fn stream_daemon_sleep(
    state: &Path,
    caller: &str,
    after: i64,
    duration: u64,
    cancel: Cancellation,
    stream: UnixStream,
) {
    RUNTIME.block_on(async {
        let client = match connect_host_rpc(state).await {
            Ok(client) => client,
            Err(error) => {
                host::respond(stream, Err(error));
                return;
            }
        };
        let mut sub = match client
            .subscribe::<_, SessionNotification>(
                "session/events",
                PeerEventsParams {
                    session_id: caller.to_owned(),
                    target: caller.to_owned(),
                    after: Some(after),
                },
                "session/events/unwatch",
            )
            .await
        {
            Ok(sub) => sub,
            Err(error) => {
                host::respond(stream, Err(rpc_failure(error)));
                return;
            }
        };
        let started = Instant::now();
        let woken = tokio::time::timeout(Duration::from_millis(duration), async {
            loop {
                match next_sub_item(&mut sub, &cancel, &stream).await {
                    Some(Ok(SessionNotification::Event { kind, .. }))
                        if matches!(
                            kind.as_str(),
                            "inbox_queued" | "inbox_steered" | "inbox_redirected"
                        ) =>
                    {
                        return Some(Ok(()));
                    }
                    Some(Ok(_)) => {}
                    Some(Err(error)) => return Some(Err(error)),
                    None => return None,
                }
            }
        })
        .await;
        let elapsed = started.elapsed().as_secs_f64();
        match woken {
            Ok(Some(Ok(()))) => {
                host::respond(stream, Ok(json!({"elapsed": elapsed, "woken": true})))
            }
            Ok(Some(Err(error))) => host::respond(stream, Err(error.into())),
            Ok(None) if cancel.is_cancelled() || peer_closed(&stream) => {}
            Ok(None) => host::respond(
                stream,
                Err(host::failure("failed", "sleep lost its event stream")),
            ),
            Err(_) => host::respond(stream, Ok(json!({"elapsed": elapsed, "woken": false}))),
        }
    });
}

fn stream_daemon_group_wait(
    state: &Path,
    caller: &str,
    name: &str,
    any: bool,
    timeout: Option<u64>,
    cancel: Cancellation,
    stream: UnixStream,
) {
    RUNTIME.block_on(async {
        let client = match connect_host_rpc(state).await {
            Ok(client) => client,
            Err(error) => {
                host::respond(stream, Err(error));
                return;
            }
        };
        let mut sub = match client
            .subscribe::<_, GroupWaitNotification>(
                "group/wait",
                GroupWaitParams {
                    name: name.to_owned(),
                    any: Some(any),
                    timeout,
                    session_id: caller.to_owned(),
                    origin: None,
                },
                "group/wait/unwait",
            )
            .await
        {
            Ok(sub) => sub,
            Err(error) => {
                host::respond(stream, Err(rpc_failure(error)));
                return;
            }
        };
        match next_sub_item(&mut sub, &cancel, &stream).await {
            Some(Ok(GroupWaitNotification::Done {
                sessions,
                timed_out,
            })) => {
                host::respond(
                    stream,
                    Ok(json!({"sessions": sessions, "timed_out": timed_out})),
                );
            }
            Some(Err(error)) => host::respond(stream, Err(error.into())),
            None if cancel.is_cancelled() || peer_closed(&stream) => {}
            None => host::respond(
                stream,
                Err(host::failure("failed", "group.wait ended without a result")),
            ),
        }
    });
}

fn stream_local_wait(
    agents: &LocalAgents,
    state: &Path,
    ids: &[String],
    any: bool,
    timeout: Option<u64>,
    cancel: Cancellation,
    mut stream: UnixStream,
) {
    for id in ids {
        if let Err(error) = agents.status(state, id) {
            host::respond(stream, Err(error));
            return;
        }
    }
    let deadline = timeout.map(|ms| Instant::now() + Duration::from_millis(ms));
    let mut reported = HashSet::new();
    loop {
        if cancel.is_cancelled() || peer_closed(&stream) {
            return;
        }
        let mut finished = Vec::new();
        for id in ids {
            let watched = match history::turn_watch(state, id) {
                Ok(watched) => watched,
                Err(error) => {
                    host::respond(stream, Err(error));
                    return;
                }
            };
            if let TurnWatch::Finished(event) = watched {
                if reported.insert(id.clone())
                    && writeln!(
                        stream,
                        "{}",
                        json!({"event": crate::daemon::event_frame(&event)})
                    )
                    .is_err()
                {
                    return;
                }
                let mut row = history::end_row(id, &event);
                if let Ok(Some(data)) = history::latest_report_data(state, id, &event.turn) {
                    row["data"] = data;
                }
                finished.push(row);
            }
        }
        let ready = if any {
            !finished.is_empty()
        } else {
            finished.len() == ids.len()
        };
        let timed_out = deadline.is_some_and(|deadline| Instant::now() >= deadline);
        if ready || timed_out {
            host::respond(
                stream,
                Ok(json!({"finished": finished, "timed_out": timed_out && !ready})),
            );
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[allow(clippy::too_many_arguments)]
fn stream_daemon_events(
    state: &Path,
    caller: &str,
    method: &str,
    unsub: &str,
    target: &str,
    after: i64,
    cancel: Cancellation,
    mut stream: UnixStream,
) {
    RUNTIME.block_on(async {
        let client = match connect_host_rpc(state).await {
            Ok(client) => client,
            Err(error) => {
                host::respond(stream, Err(error));
                return;
            }
        };
        let mut sub = match client
            .subscribe::<_, SessionNotification>(
                method,
                PeerEventsParams {
                    session_id: caller.to_owned(),
                    target: target.to_owned(),
                    after: Some(after),
                },
                unsub,
            )
            .await
        {
            Ok(sub) => sub,
            Err(error) => {
                host::respond(stream, Err(rpc_failure(error)));
                return;
            }
        };
        while let Some(item) = next_sub_item(&mut sub, &cancel, &stream).await {
            match item {
                Ok(SessionNotification::Event {
                    seq,
                    cursor,
                    turn_id,
                    kind,
                    payload,
                    ..
                }) => {
                    let frame = json!({
                        "type": "event",
                        "seq": seq,
                        "cursor": cursor,
                        "turn_id": turn_id,
                        "kind": kind,
                        "payload": payload,
                    });
                    if writeln!(stream, "{}", json!({"event": frame})).is_err() {
                        return;
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    host::respond(stream, Err(error.into()));
                    return;
                }
            }
        }
    });
}

fn stream_local_events(
    agents: &LocalAgents,
    state: &Path,
    id: &str,
    mut after: i64,
    cancel: Cancellation,
    mut stream: UnixStream,
) {
    if let Err(error) = agents.status(state, id) {
        host::respond(stream, Err(error));
        return;
    }
    loop {
        if cancel.is_cancelled() || peer_closed(&stream) {
            return;
        }
        let events = match history::read(state, id, after) {
            Ok(events) => events,
            Err(error) => {
                host::respond(stream, Err(error));
                return;
            }
        };
        for event in events {
            after = event.seq;
            if writeln!(
                stream,
                "{}",
                json!({"event": crate::daemon::event_frame(&event)})
            )
            .is_err()
            {
                return;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Read the requests of the connections that have finished sending. A
/// connection that has not closed its write side yet stays pending, so a
/// silent client never blocks the caller.
fn take_requests(
    pending: &mut Vec<(UnixStream, Vec<u8>)>,
    token: &str,
) -> Result<Vec<(UnixStream, Request)>> {
    let mut ready = Vec::new();
    for (mut stream, mut bytes) in std::mem::take(pending) {
        stream.set_nonblocking(true)?;
        match stream.read_to_end(&mut bytes) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => pending.push((stream, bytes)),
            Ok(_) => {
                let Ok((key, raw)) = serde_json::from_slice::<(String, Value)>(&bytes) else {
                    tracing::warn!(bytes = bytes.len(), "dropping malformed host IPC frame");
                    continue;
                };
                if key != token {
                    tracing::warn!("dropping host IPC frame with mismatched call token");
                    continue;
                }
                stream.set_nonblocking(false)?;
                match serde_json::from_value::<Request>(raw) {
                    Ok(req) => ready.push((stream, req)),
                    Err(error) => {
                        tracing::warn!(error = %error, "invalid host IPC request");
                        host::respond(stream, Err(format!("invalid host request: {error}").into()));
                    }
                }
            }
            Err(error) => {
                tracing::warn!(error = %error, "host IPC stream read failed");
            }
        }
    }
    Ok(ready)
}

pub(crate) fn call_output(state: &Path, params: CallOutputParams) -> Result<OutputPage> {
    let limit = params.limit.unwrap_or(50);
    if limit == 0 {
        return Err("limit must be positive".into());
    }
    let mut file = File::open(history::call_artifact(
        state,
        &params.session_id,
        params.seq,
    )?)?;
    let offset = if params.tail {
        tail_offset(&mut file, limit)?
    } else {
        params.offset
    };
    output_lines(file, offset, params.contains, Some(limit), false)
}

/// Locate the last lines without loading the whole archive. A final newline
/// terminates the last line rather than starting an extra empty one.
fn tail_offset(file: &mut File, mut lines: usize) -> Result<u64> {
    let mut buf = [0; 8192];
    let end = file.metadata()?.len();
    let mut pos = end.saturating_sub(1);
    while pos > 0 {
        let len = pos.min(buf.len() as u64) as usize;
        pos -= len as u64;
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut buf[..len])?;
        for i in (0..len).rev() {
            if buf[i] == b'\n' {
                lines -= 1;
                if lines == 0 {
                    return Ok(pos + i as u64 + 1);
                }
            }
        }
    }
    Ok(0)
}

/// A last line without a newline is returned only once its writer has ended.
fn output_lines(
    mut file: File,
    offset: u64,
    contains: Option<String>,
    limit: Option<usize>,
    writing: bool,
) -> Result<OutputPage> {
    file.seek(SeekFrom::Start(offset))?;
    let mut reader = BufReader::new(file);
    let mut lines = Vec::new();
    let mut bytes = Vec::new();
    let mut total_bytes = 0usize;
    let mut next = offset;
    let mut held = false;
    while limit.map_or(
        lines.len() < MAX_UNLIMITED_LINES && total_bytes < MAX_UNLIMITED_BYTES,
        |n| lines.len() < n,
    ) {
        bytes.clear();
        if reader.read_until(b'\n', &mut bytes)? == 0 {
            break;
        }
        if writing && !bytes.ends_with(b"\n") {
            held = true;
            break;
        }
        next += bytes.len() as u64;
        let line = String::from_utf8_lossy(&bytes);
        if contains.as_ref().is_none_or(|s| line.contains(s)) {
            let text = line.trim_end_matches(['\n', '\r']).to_owned();
            total_bytes = total_bytes.saturating_add(text.len());
            lines.push(text);
        }
    }
    Ok(OutputPage {
        lines,
        next_offset: next,
        eof: held || reader.fill_buf()?.is_empty(),
    })
}
/// Remove the execution directories under `root` whose process ended
/// without removing them, as a killed daemon does. Only directories of this
/// user are touched.
pub(crate) fn remove_stale_dirs(root: &Path) {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let uid = unsafe { libc::geteuid() };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix("prx-"))
            .and_then(|rest| rest.split_once('-'))
            .and_then(|(pid, _)| pid.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        let Ok(meta) = entry.path().symlink_metadata() else {
            continue;
        };
        // kill(pid, 0) fails with ESRCH only when no such process exists.
        if meta.is_dir()
            && meta.uid() == uid
            && unsafe { libc::kill(pid, 0) } == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{exit_code, output_lines, remove_stale_dirs};
    use serde_json::json;

    #[test]
    fn progress_is_cumulative_and_skips_unchanged_or_partial_text() {
        let mut log = std::io::Cursor::new(Vec::new());
        let mut previous = String::new();
        let mut snapshot = |chunk: &[u8]| {
            log.get_mut().extend_from_slice(chunk);
            super::progress_snapshot(&mut log, &mut previous, 5)
                .unwrap()
                .map(str::to_owned)
        };
        assert_eq!(snapshot(b"a").as_deref(), Some("a"));
        assert_eq!(snapshot(b""), None);
        assert_eq!(snapshot(b"\xe4\xb8"), None);
        assert_eq!(snapshot(b"\xadbc").as_deref(), Some("中bc"));
        assert_eq!(snapshot(b"\xf0\x9f\x98"), None);
        assert_eq!(snapshot(b"\x80").as_deref(), Some("c😀"));
        assert_eq!(snapshot(b"de").as_deref(), Some("de"));
        assert_eq!(snapshot(b"0123456789").as_deref(), Some("56789"));
        assert_eq!(snapshot(b"56789"), None);
        assert_eq!(snapshot(b"\xffxy").as_deref(), Some("�xy"));
    }

    #[test]
    fn only_unbounded_shell_calls_get_the_default_deadline() {
        use super::execution_timeout_ms;
        assert_eq!(execution_timeout_ms(None, None, false), Some(600_000));
        assert_eq!(execution_timeout_ms(None, None, true), None);
        assert_eq!(
            execution_timeout_ms(None, Some(900_000), false),
            Some(900_000)
        );
        assert_eq!(
            execution_timeout_ms(Some(900_000), None, false),
            Some(900_000)
        );
    }

    #[test]
    fn execution_directories_of_an_ended_process_are_removed() {
        let root = tempfile::tempdir().unwrap();
        // No process has the largest pid.
        let ended = root.path().join(format!("prx-{}-ended", i32::MAX));
        let live = root.path().join(format!("prx-{}-live", std::process::id()));
        std::fs::create_dir(&ended).unwrap();
        std::fs::create_dir(&live).unwrap();
        remove_stale_dirs(root.path());
        assert!(!ended.exists());
        assert!(live.exists());
    }

    use std::{
        fs::File,
        io::{Seek, SeekFrom, Write},
        os::unix::process::ExitStatusExt,
        process::ExitStatus,
    };

    fn lines(
        content: &str,
        offset: u64,
        contains: Option<&str>,
        limit: Option<usize>,
    ) -> serde_json::Value {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(content.as_bytes()).unwrap();
        let file: File = file;
        json!(output_lines(file, offset, contains.map(Into::into), limit, false).unwrap())
    }

    #[test]
    fn output_cursor_advances_past_unmatched_lines_and_stops_after_the_limit() {
        let log = "a\nxb\nc\nxd\n";
        assert_eq!(
            lines(log, 0, Some("x"), None),
            json!({"lines":["xb","xd"],"nextOffset":10,"eof":true})
        );
        // Unmatched lines before the first hit are scanned and skipped.
        assert_eq!(
            lines(log, 0, Some("x"), Some(1)),
            json!({"lines":["xb"],"nextOffset":5,"eof":false})
        );
        assert_eq!(
            lines(log, 5, Some("x"), Some(1)),
            json!({"lines":["xd"],"nextOffset":10,"eof":true})
        );
        // Nothing matches: the cursor still reaches the end.
        assert_eq!(
            lines(log, 0, Some("zzz"), None),
            json!({"lines":[],"nextOffset":10,"eof":true})
        );
    }

    #[test]
    fn unfinished_tail_is_returned_only_after_its_writer_ends() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"a\nb").unwrap();
        let held = output_lines(file.try_clone().unwrap(), 0, None, None, true).unwrap();
        assert_eq!(
            json!(held),
            json!({"lines":["a"],"nextOffset":2,"eof":true})
        );
        let done = output_lines(file, 2, None, None, false).unwrap();
        assert_eq!(
            json!(done),
            json!({"lines":["b"],"nextOffset":3,"eof":true})
        );
    }

    #[test]
    fn exit_code_maps_exit_and_signal() {
        assert_eq!(exit_code(ExitStatus::from_raw(7 << 8)), 7);
        assert_eq!(
            exit_code(ExitStatus::from_raw(libc::SIGTERM)),
            128 + libc::SIGTERM
        );
    }

    #[test]
    fn python_bool_exit_codes_are_numeric_not_true_or_false() {
        let dir = tempfile::tempdir().unwrap();
        let exec_dir = dir.path().join("exec");
        let rep_true = dir.path().join("r1");
        let rep_false = dir.path().join("r2");
        let run_true = exec_dir.join("r1");
        let run_false = exec_dir.join("r2");
        for d in [&exec_dir, &rep_true, &rep_false, &run_true, &run_false] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(run_true.join("input"), "import sys\nsys.exit(True)\n").unwrap();
        std::fs::write(run_false.join("input"), "import sys\nsys.exit(False)\n").unwrap();

        let mut child = std::process::Command::new("python3")
            .args(["-u", "-c", super::PYTHON])
            .env(
                "PRAXIS_PYTHON",
                concat!(env!("CARGO_MANIFEST_DIR"), "/src/python"),
            )
            .env("PRAXIS_EXEC_DIR", &exec_dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            writeln!(stdin, "{} h t", rep_true.display()).unwrap();
            writeln!(stdin, "{} h t", rep_false.display()).unwrap();
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(rep_true.join("status"))
                .unwrap()
                .lines()
                .next(),
            Some("1")
        );
        assert_eq!(
            std::fs::read_to_string(rep_false.join("status"))
                .unwrap()
                .lines()
                .next(),
            Some("0")
        );
    }

    #[test]
    fn read_stderr_from_reads_only_new_tail_bytes() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"old error\n").unwrap();
        let offset = file.seek(SeekFrom::End(0)).unwrap();
        assert_eq!(super::read_stderr_from(&mut file, offset), "");

        file.write_all(b"sandbox failed\n").unwrap();
        assert_eq!(super::read_stderr_from(&mut file, offset), "sandbox failed");

        let offset = file.seek(SeekFrom::End(0)).unwrap();
        let long = format!("{}END", "x".repeat(5000));
        file.write_all(long.as_bytes()).unwrap();
        let got = super::read_stderr_from(&mut file, offset);
        assert!(got.starts_with("[truncated]\n"));
        assert!(got.ends_with("END"));
        assert!(got.len() < 5000);
    }

    #[test]
    fn python_and_bash_kernels_inject_and_clear_praxis_web_url() {
        let dir = tempfile::tempdir().unwrap();
        let exec_dir = dir.path().join("exec");
        for (name, runner, flag, code_with_url, code_without_url) in [
            (
                "python",
                "python3",
                "-u",
                "import os\nwith open('out1', 'w') as f: f.write(os.environ.get('PRAXIS_WEB_URL', 'NONE'))\n",
                "import os\nwith open('out2', 'w') as f: f.write(os.environ.get('PRAXIS_WEB_URL', 'NONE'))\n",
            ),
            (
                "bash",
                "bash",
                "-c",
                "printf '%s' \"${PRAXIS_WEB_URL:-NONE}\" > out1\n",
                "printf '%s' \"${PRAXIS_WEB_URL:-NONE}\" > out2\n",
            ),
        ] {
            let work = dir.path().join(format!("work-{name}"));
            let rep1 = dir.path().join(format!("r1-{name}"));
            let rep2 = dir.path().join(format!("r2-{name}"));
            let run1 = exec_dir.join(format!("r1-{name}"));
            let run2 = exec_dir.join(format!("r2-{name}"));
            for d in [&work, &exec_dir, &rep1, &rep2, &run1, &run2] {
                std::fs::create_dir_all(d).unwrap();
            }
            std::fs::write(run1.join("input"), code_with_url).unwrap();
            std::fs::write(run1.join("web_url"), "http://127.0.0.1:4123").unwrap();
            std::fs::write(run2.join("input"), code_without_url).unwrap();

            let script = if name == "python" {
                super::PYTHON
            } else {
                super::BASH
            };
            let mut cmd = std::process::Command::new(runner);
            if name == "python" {
                cmd.args([flag, "-c", script]);
            } else {
                cmd.args(["-c", script]);
            }
            let mut child = cmd
                .current_dir(&work)
                .env(
                    "PRAXIS_PYTHON",
                    concat!(env!("CARGO_MANIFEST_DIR"), "/src/python"),
                )
                .env("PRAXIS_EXEC_DIR", &exec_dir)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            {
                let mut stdin = child.stdin.take().unwrap();
                writeln!(stdin, "{} h t", rep1.display()).unwrap();
                writeln!(stdin, "{} h t", rep2.display()).unwrap();
            }
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{name} stderr: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                std::fs::read_to_string(work.join("out1")).unwrap(),
                "http://127.0.0.1:4123"
            );
            assert_eq!(std::fs::read_to_string(work.join("out2")).unwrap(), "NONE");
        }
    }
}
