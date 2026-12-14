use crate::{
    Result,
    agent::{Delegation, Execute},
    cancel::ProcessGroup,
    config::Execution,
    history::{History, text_of},
    host::{self, Action, Request},
    mcp::Mcp,
    skills::Skills,
};
use serde_json::{Value, json};
use std::{
    env,
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::{
        net::UnixListener,
        process::{CommandExt, ExitStatusExt},
    },
    process::{Command, ExitStatus, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

pub(crate) fn call_error<T>(message: impl Into<String>) -> Result<T> {
    Err(message.into().into())
}

pub(crate) fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(-1)
}

#[derive(Default)]
pub(crate) struct Kernels {
    bash: Option<Kernel>,
    python: Option<Kernel>,
    excluded: Vec<String>,
    shell: String,
    patterns: Vec<String>,
}

struct Kernel {
    child: std::process::Child,
    group: Option<ProcessGroup>,
}

impl Drop for Kernel {
    fn drop(&mut self) {
        if let Some(group) = self.group.take() {
            let _ = group.stop(&mut self.child);
        }
    }
}

const BASH: &str = r#"
exec 3<&0 </dev/null
while IFS=' ' read -r _prx_dir PRAXIS_CALL_TOKEN <&3; do
    export PRAXIS_HOST="$_prx_dir/host" PRAXIS_CALL_TOKEN
    . "$_prx_dir/input" 3<&- >|"$_prx_dir/log" 2>&1
    _prx_rc=$?
    unset PRAXIS_HOST PRAXIS_CALL_TOKEN
    builtin printf '%s\n%s\n' "$_prx_rc" "$PWD" >"$_prx_dir/status"
done
"#;

const PYTHON: &str = r#"
import os, sys, traceback, ast, asyncio, inspect
control = os.fdopen(os.dup(0))
os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
null = os.dup(1)
ns = {"__name__": "__main__"}
loop = asyncio.new_event_loop()
asyncio.set_event_loop(loop)
for line in control:
    root, token = line.split()
    os.environ.update(PRAXIS_HOST=root+"/host", PRAXIS_CALL_TOKEN=token)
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
        status = exc.code if isinstance(exc.code, int) else int(exc.code is not None)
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
    with open(root+"/status","w") as f:
        print(status, os.getcwd(), sep=chr(10), file=f)
"#;

impl Kernel {
    fn start(
        python: bool,
        history: &History,
        options: &Execution,
        env_references: &[String],
    ) -> Result<Self> {
        let exe = env::current_exe()?;
        let mut paths = vec![exe.parent().unwrap().to_owned()];
        paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
        let mut command = if python {
            let mut cmd = Command::new("python3");
            cmd.args(["-u", "-c", PYTHON]);
            cmd
        } else {
            let mut cmd = Command::new(&options.shell);
            cmd.args(["-c", BASH]);
            cmd
        };
        options.filter_env(&mut command, env_references);
        let child = command
            .process_group(0)
            .env("PATH", env::join_paths(paths)?)
            .current_dir(&history.workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let group = ProcessGroup::new(&crate::cancel::Cancellation::new(), child.id() as i32)?;
        Ok(Self {
            child,
            group: Some(group),
        })
    }
}
impl Kernels {
    pub(crate) fn active(&self) -> &'static str {
        match (self.bash.is_some(), self.python.is_some()) {
            (true, true) => "bash, python",
            (true, false) => "bash",
            (false, true) => "python",
            (false, false) => "none",
        }
    }
    pub(crate) fn execute(
        &mut self,
        history: &mut History,
        program: &mut Execute,
        config: &crate::config::SessionConfig,
        mcp: &mut Mcp,
        skills: &Skills,
        delegation: Option<&Delegation>,
    ) -> Result<Value> {
        let options = &config.execution;
        let env_references = &config.env_references()[..];
        let started = Instant::now();
        let deadline = options
            .timeout_ms
            .into_iter()
            .chain(program.timeout_ms)
            .min()
            .and_then(|ms| started.checked_add(Duration::from_millis(ms)));
        let (cancel, deadline) = history.cancellation().follow_with_deadline(deadline);
        history.cancellation().check()?;
        let dir = tempfile::Builder::new().prefix("prx-").tempdir_in("/tmp")?;
        let socket = dir.path().join("host");
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let token = format!("{:032x}", rand::random::<u128>());
        let (output_id, path, ()) = history.archive("log", |_| Ok(()))?;
        std::fs::write(dir.path().join("input"), &program.command)?;
        std::os::unix::fs::symlink(path.canonicalize()?, dir.path().join("log"))?;
        if self.excluded != env_references
            || self.shell != options.shell
            || self.patterns != options.env_exclude
        {
            *self = Self {
                excluded: env_references.to_vec(),
                shell: options.shell.clone(),
                patterns: options.env_exclude.clone(),
                ..Default::default()
            };
        }
        let slot = if program.python {
            &mut self.python
        } else {
            &mut self.bash
        };
        let mut kernel = match slot.take() {
            Some(kernel)
                if !program.reset
                    && kernel
                        .group
                        .as_ref()
                        .unwrap()
                        .observe_exit(&kernel.child)?
                        .is_none() =>
            {
                kernel
            }
            _ => Kernel::start(program.python, history, options, env_references)?,
        };
        writeln!(
            kernel.child.stdin.as_mut().unwrap(),
            "{} {}",
            dir.path().display(),
            token
        )?;
        let status_path = dir.path().join("status");
        mcp.set_env_references(env_references);
        let servers = mcp.servers();
        let mcp = Mutex::new(mcp);
        let (status, timed_out, reset, cwd) = thread::scope(|scope| -> Result<_> {
            loop {
                if cancel.is_cancelled() {
                    cancel.cancel();
                    kernel.group.take().unwrap().stop(&mut kernel.child)?;
                    break Ok((130, true, true, None));
                }
                if let Ok(text) = std::fs::read_to_string(&status_path)
                    && let Some((code, cwd)) =
                        text.strip_suffix('\n').and_then(|v| v.split_once('\n'))
                    && let Ok(code) = code.parse::<i32>()
                {
                    break Ok((code, false, false, Some(cwd.to_owned())));
                }
                if let Some(code) = kernel.group.as_ref().unwrap().observe_exit(&kernel.child)? {
                    break Ok((code as i32, false, true, None));
                }
                let (stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(3));
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                };
                stream.set_nonblocking(false)?;
                let Ok((key, req)) = serde_json::from_reader::<_, (String, Request)>(&stream)
                else {
                    continue;
                };
                if key != token {
                    continue;
                }
                let cancellation = cancel.clone();
                match req.action {
                    Action::Delegate {
                        prompt,
                        model,
                        effort,
                    } => {
                        let Some(parent) = delegation else {
                            host::respond(stream, Err("nested delegation is not allowed".into()));
                            continue;
                        };
                        let child = parent.child(model, effort, &cancellation);
                        match child {
                            Ok(mut session) => {
                                let id = session.id().to_owned();
                                history
                                    .event("delegation_started", &json!({"childSessionId":id}))?;
                                program
                                    .operations
                                    .push(json!({"method":"agent.delegate","target":id}));
                                scope.spawn(move || {
                                    let result = session
                                        .run_child(&prompt)
                                        .map(|answer| json!({"childSessionId":id,"answer":answer}));
                                    host::respond(stream, result);
                                });
                            }
                            Err(e) => host::respond(stream, Err(e)),
                        }
                    }
                    Action::Mcp(host::Mcp::List) => host::respond(stream, Ok(servers.clone())),
                    Action::Mcp(action) => {
                        let mcp = &mcp;
                        scope.spawn(move || {
                            let mut client = mcp.lock().unwrap();
                            let result = match action {
                                host::Mcp::Tools { server } => {
                                    client.tools(&server, &cancellation, deadline)
                                }
                                host::Mcp::Call { server, tool, args } => serde_json::from_str(
                                    &args,
                                )
                                .map_err(Into::into)
                                .and_then(|args| {
                                    client.call(&server, &tool, &args, &cancellation, deadline)
                                }),
                                host::Mcp::List => unreachable!(),
                            };
                            host::respond(stream, result);
                        });
                    }
                    Action::Output(host::Output::Lines {
                        id,
                        offset,
                        contains,
                        limit,
                    }) => {
                        let path = history.artifact(&id).map_err(|e| e.to_string());
                        scope.spawn(move || {
                            host::respond(
                                stream,
                                path.map_err(Into::into).and_then(|path| {
                                    output_lines(File::open(path)?, offset, contains, limit)
                                }),
                            )
                        });
                    }
                    action => {
                        let result = (|| -> Result<Value> {
                            Ok(match action{
                        Action::History(host::History::Read{after,limit})=>Value::Array(history.events(after,limit)?.into_iter().map(|e|json!({"seq":e.seq,"kind":e.kind,"text":text_of(&e.kind,&e.payload)})).collect()),
                        Action::Skills{action:Some(host::Skill::Read{name})}=>skills.read(&name)?,
                        Action::Skills{..}=>skills.list(),
                        Action::Process(host::Process::Start{command})=>history.processes().start(history,options,env_references,&[json!(command)])?,
                        Action::Process(host::Process::Read{id,offset,limit})=>history.processes().read(history,&[json!(id),json!({"offset":offset,"limit":limit})])?,
                        Action::Process(host::Process::Stop{id})=>history.processes().stop(history,&[json!(id)])?,
                        Action::Session(host::Session::Context)=>program.context.clone(),
                        Action::Session(op)=>{
                            let through=match op {host::Session::Fold{through}=>through.unwrap_or(history.last_seq()).clamp(0,history.last_seq()),_=>0};
                            history.event("context_fold",&json!({"through":through}))?;
                            json!({"through":through})
                        }
                        _=>unreachable!(),
                    })
                        })();
                        host::respond(stream, result);
                    }
                }
            }
        })?;
        if !reset {
            *slot = Some(kernel);
        }
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        history.update_artifact_size(&output_id, size)?;
        if history.cancellation().is_cancelled() {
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
        Ok(
            json!({"exitCode":status,"cwd":cwd,"stateReset":reset,"outputId":output_id,"output":String::from_utf8_lossy(&bytes),"truncated":size>bytes.len() as u64}),
        )
    }
}
fn output_lines(
    mut file: File,
    offset: u64,
    contains: Option<String>,
    limit: Option<usize>,
) -> Result<Value> {
    file.seek(SeekFrom::Start(offset))?;
    let mut reader = BufReader::new(file);
    let mut lines = Vec::new();
    let mut bytes = Vec::new();
    while limit.is_none_or(|n| lines.len() < n) {
        bytes.clear();
        if reader.read_until(b'\n', &mut bytes)? == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&bytes);
        if contains.as_ref().is_none_or(|s| line.contains(s)) {
            lines.push(line.trim_end_matches(['\n', '\r']).to_owned());
        }
    }
    Ok(
        json!({"lines":lines,"nextOffset":reader.stream_position()?,"eof":reader.fill_buf()?.is_empty()}),
    )
}
#[cfg(test)]
mod tests {
    use super::exit_code;
    use std::{os::unix::process::ExitStatusExt, process::ExitStatus};

    #[test]
    fn exit_code_maps_exit_and_signal() {
        assert_eq!(exit_code(ExitStatus::from_raw(7 << 8)), 7);
        assert_eq!(
            exit_code(ExitStatus::from_raw(libc::SIGTERM)),
            128 + libc::SIGTERM
        );
    }
}
