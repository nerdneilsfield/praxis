use crate::{
    Result, cancel::ProcessGroup, config::Execution, history::History, runtime::call_error,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::unix::process::{CommandExt, ExitStatusExt},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Mutex,
};

const DEFAULT_READ_BYTES: usize = 8192;
const MAX_READ_BYTES: usize = 64 * 1024;

pub(crate) struct Registry {
    state: Mutex<State>,
}

struct State {
    tasks: HashMap<String, Task>,
}

struct Task {
    child: Option<Child>,
    group: Option<ProcessGroup>,
    output_id: String,
    log: PathBuf,
    exit_code: Option<i64>,
}

impl Registry {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(State {
                tasks: HashMap::new(),
            }),
        }
    }

    pub(crate) fn start(
        &self,
        history: &History,
        options: &Execution,
        key_env: &str,
        args: &[Value],
    ) -> Result<Value> {
        let Some(script) = args.first().and_then(Value::as_str) else {
            return call_error("process.start requires a command string");
        };
        let output_id: String = history
            .db
            .query_row("SELECT hex(randomblob(16))", [], |row| row.get(0))?;
        let relative = format!("artifacts/{output_id}.log");
        let log = history.state.join(&relative);
        fs::create_dir_all(log.parent().ok_or("artifact path without parent")?)?;
        let stdout = File::create(&log)?;
        let stderr = stdout.try_clone()?;
        let mut command = Command::new(&options.shell);
        if !key_env.is_empty() {
            command.env_remove(key_env);
        }
        let mut child = command
            .process_group(0)
            .arg("-c")
            .arg(script)
            .current_dir(&history.workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .spawn()?;
        let group = match ProcessGroup::new(history.cancellation(), child.id() as i32) {
            Ok(group) => group,
            Err(error) => {
                child.wait()?;
                return Err(error);
            }
        };
        if let Err(error) = history
            .cancellation()
            .while_running(|| history.register(&output_id, &relative, 0))
        {
            group.stop(&mut child)?;
            return Err(error);
        }
        let mut state = self.state.lock().unwrap();
        state.tasks.insert(
            output_id.clone(),
            Task {
                child: Some(child),
                group: Some(group),
                output_id: output_id.clone(),
                log,
                exit_code: None,
            },
        );
        Ok(json!({"taskId": output_id, "outputId": output_id}))
    }

    pub(crate) fn read(&self, history: &History, args: &[Value]) -> Result<Value> {
        let task_id = task_id(args)?;
        let options = args.get(1).and_then(Value::as_object);
        let offset = options
            .and_then(|options| options.get("offset"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let limit = options
            .and_then(|options| options.get("limit"))
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_READ_BYTES as u64);
        if limit == 0 {
            return call_error("process.read limit must be positive");
        }
        let limit = usize::try_from(limit.min(MAX_READ_BYTES as u64))?;
        let mut state = self.state.lock().unwrap();
        let Some(task) = state.tasks.get_mut(task_id) else {
            return call_error(format!("unknown process task {task_id}"));
        };
        task.observe_exit()?;
        let mut file = File::open(&task.log)?;
        let size = file.metadata()?.len();
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        (&mut file).take(limit as u64).read_to_end(&mut bytes)?;
        let next_offset = offset + bytes.len() as u64;
        let exit_code = task.exit_code;
        let result = json!({
            "text": String::from_utf8_lossy(&bytes),
            "nextOffset": next_offset,
            "eof": next_offset >= size,
            "exitCode": exit_code,
            "running": exit_code.is_none()
        });
        history.update_artifact_size(&task.output_id, size)?;
        Ok(result)
    }

    pub(crate) fn stop(&self, history: &History, args: &[Value]) -> Result<Value> {
        let task_id = task_id(args)?;
        let mut state = self.state.lock().unwrap();
        let Some(task) = state.tasks.get_mut(task_id) else {
            return call_error(format!("unknown process task {task_id}"));
        };
        task.finish(None)?;
        let size = fs::metadata(&task.log)?.len();
        history.update_artifact_size(&task.output_id, size)?;
        Ok(json!({
            "taskId": task.output_id,
            "outputId": task.output_id,
            "exitCode": task.exit_code.unwrap_or(-1)
        }))
    }

    pub(crate) fn cleanup(&self) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let mut first_error = None;
        for task in state.tasks.values_mut() {
            if let Err(error) = task.finish(None)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

impl Task {
    fn observe_exit(&mut self) -> Result<()> {
        let observed = match (&self.child, &self.group) {
            (Some(child), Some(group)) => group.observe_exit(child)?,
            _ => None,
        };
        if self.exit_code.is_none()
            && let Some(exit_code) = observed
        {
            self.finish(Some(exit_code))?;
        }
        Ok(())
    }

    fn finish(&mut self, observed: Option<i64>) -> Result<()> {
        let (Some(mut child), Some(group)) = (self.child.take(), self.group.take()) else {
            return Ok(());
        };
        let status = group.stop(&mut child)?;
        self.exit_code = Some(
            observed
                .or_else(|| status.code().map(i64::from))
                .unwrap_or_else(|| status.signal().map_or(-1, |signal| 128 + i64::from(signal))),
        );
        Ok(())
    }
}

fn task_id(args: &[Value]) -> Result<&str> {
    let Some(id) = args
        .first()
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return call_error("process task id must be a non-empty string");
    };
    Ok(id)
}
