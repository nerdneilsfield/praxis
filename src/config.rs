use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Component, Path, PathBuf},
    process::Command,
};

#[derive(Default)]
pub struct Options {
    pub workspace: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub model: Option<String>,
    pub base_url: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Execution {
    pub bun: String,
    pub shell: String,
    pub timeout_ms: u64,
    pub result_bytes: usize,
}
impl Default for Execution {
    fn default() -> Self {
        Self {
            bun: "bun".into(),
            shell: "/bin/bash".into(),
            timeout_ms: 120000,
            result_bytes: 16384,
        }
    }
}

/// Model, credential variable and execution options fixed when a session is
/// created. The token itself is read from the environment on every run.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionConfig {
    pub model: SessionModel,
    pub execution: Execution,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct SessionModel {
    pub name: Option<String>,
    pub base_url: Option<String>,
    pub api_key_env: String,
}
impl Default for SessionModel {
    fn default() -> Self {
        Self {
            name: None,
            base_url: None,
            api_key_env: "PRAXIS_API_KEY".into(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Global {
    model: Model,
    execution: Execution,
    memory: Memory,
    workspaces: BTreeMap<PathBuf, Workspace>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Model {
    name: Option<String>,
    base_url: Option<String>,
    api_key_env: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Memory {
    warn_lines: Option<usize>,
    warn_tokens: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Workspace {
    memory_dir: PathBuf,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Project {
    memory: ProjectMemory,
    check: Option<CheckFile>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProjectMemory {
    dir: Option<PathBuf>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckFile {
    command: Vec<String>,
    on: Option<String>,
    repair_rounds: Option<u8>,
}

/// The project check of a workspace after validation.
pub struct Check {
    pub command: Vec<String>,
    pub on: Option<String>,
    pub repair_rounds: u8,
}

fn check_of(file: CheckFile, local: &str) -> Result<Check> {
    if file.command.is_empty() || file.command[0].is_empty() {
        return Err(format!("{local}: invalid check.command").into());
    }
    if file
        .on
        .as_deref()
        .is_some_and(|on| on != "workspace_changed")
    {
        return Err(format!("{local}: invalid check.on").into());
    }
    let repair_rounds = file.repair_rounds.unwrap_or(0);
    if repair_rounds > 1 {
        return Err(format!("{local}: invalid check.repair_rounds").into());
    }
    Ok(Check {
        command: file.command,
        on: file.on,
        repair_rounds,
    })
}

/// The check a workspace configures right now. It is read again at the start
/// of every turn, so an edit of the project file takes effect on the next
/// turn without restarting the session.
pub fn project_check(workspace: &Path) -> Result<Option<Check>> {
    let project = workspace.join(".praxis/project.toml");
    let p: Project = decode(&read(&project, true)?, &project)?;
    let local = project.display().to_string();
    p.check.map(|file| check_of(file, &local)).transpose()
}

pub struct Config {
    pub workspace: PathBuf,
    pub state_dir: PathBuf,
    pub config_path: PathBuf,
    /// Whether the global file was named by --config or PRAXIS_CONFIG. A
    /// default path that does not exist is not a configuration of its own,
    /// so a client must not pass it on as one.
    pub config_explicit: bool,
    pub memory_dir: PathBuf,
    pub warn_lines: usize,
    pub warn_tokens: usize,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub api_key_env: String,
    pub execution: Execution,
    fields: Vec<(String, String, String)>,
}

fn read(path: &Path, optional: bool) -> Result<toml::Table> {
    match fs::read_to_string(path) {
        Ok(data) => data
            .parse()
            .map_err(|e: toml::de::Error| format!("{}: {}", path.display(), e.message()).into()),
        Err(e) if optional && e.kind() == io::ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(e) => Err(format!("{}: {e}", path.display()).into()),
    }
}
fn decode<T: serde::de::DeserializeOwned>(table: &toml::Table, path: &Path) -> Result<T> {
    table
        .clone()
        .try_into()
        .map_err(|e: toml::de::Error| format!("{}: {e}", path.display()).into())
}

fn workspace() -> Result<PathBuf> {
    let cwd = env::current_dir()?;
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        && out.status.success()
    {
        return Ok(String::from_utf8(out.stdout)?.trim_end_matches('\n').into());
    }
    Ok(cwd)
}

fn resolve<T: From<String>>(
    cli: Option<T>,
    var: &str,
    file: Option<T>,
    path: &str,
) -> (Option<T>, String) {
    if cli.is_some() {
        (cli, "CLI".into())
    } else if let Ok(value) = env::var(var) {
        (Some(value.into()), var.into())
    } else if file.is_some() {
        (file, path.into())
    } else {
        (None, "default".into())
    }
}

impl Config {
    pub fn load(opts: Options) -> Result<Self> {
        let mut fields = Vec::new();
        let mut add = |key: &str, value: String, source: &str| {
            fields.push((key.to_owned(), value, source.to_owned()))
        };
        let home = || {
            env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or("HOME is not set")
        };
        let source = if opts.workspace.is_some() {
            "CLI"
        } else {
            "default"
        };
        let workspace = match opts.workspace {
            Some(p) => p,
            None => workspace()?,
        }
        .canonicalize()?;
        if !workspace.is_dir() {
            return Err("workspace must be a directory".into());
        }
        add("workspace", workspace.display().to_string(), source);
        let (config, source) = resolve(opts.config, "PRAXIS_CONFIG", None, "");
        let optional = config.is_none();
        let path = match config {
            Some(p) => p,
            None => home()?.join(".config/praxis/config.toml"),
        };
        // A relative path would mean a different file in every directory a
        // session is reopened from, so it is fixed to the directory it was
        // resolved in.
        let path = if path.is_relative() {
            env::current_dir()?.join(path)
        } else {
            path
        };
        let global = path.display().to_string();
        add("config", global.clone(), &source);
        let (state, source) = resolve(opts.state_dir, "PRAXIS_STATE_DIR", None, "");
        let state_dir = match state {
            Some(p) => p,
            None => home()?.join(".local/state/praxis"),
        };
        add("state_dir", state_dir.display().to_string(), &source);
        let table = read(&path, optional)?;
        let g: Global = decode(&table, &path)?;
        let origin = |section: &str, key: &str| {
            if table.get(section).and_then(|v| v.get(key)).is_some() {
                global.as_str()
            } else {
                "default"
            }
        };
        let (model, s) = resolve(opts.model, "PRAXIS_MODEL", g.model.name, &global);
        add("model.name", model.clone().unwrap_or_default(), &s);
        let (base_url, s) = resolve(opts.base_url, "PRAXIS_BASE_URL", g.model.base_url, &global);
        add("model.base_url", base_url.clone().unwrap_or_default(), &s);
        let api_key_env = g
            .model
            .api_key_env
            .unwrap_or_else(|| "PRAXIS_API_KEY".into());
        if api_key_env.contains(['=', '\0']) {
            return Err(format!("{global}: invalid model.api_key_env").into());
        }
        add(
            "model.api_key_env",
            api_key_env.clone(),
            origin("model", "api_key_env"),
        );
        let execution = g.execution;
        if execution.timeout_ms == 0
            || execution.result_bytes == 0
            || execution.bun.is_empty()
            || execution.shell.is_empty()
        {
            return Err(format!(
                "{global}: execution requires bun, shell and positive timeout_ms and result_bytes"
            )
            .into());
        }
        for (key, value) in serde_json::to_value(&execution)?.as_object().unwrap() {
            add(
                &format!("execution.{key}"),
                value
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| value.to_string()),
                origin("execution", key),
            )
        }
        let warn_lines = g.memory.warn_lines.unwrap_or(100);
        let warn_tokens = g.memory.warn_tokens.unwrap_or(1500);
        for (key, n) in [("warn_lines", warn_lines), ("warn_tokens", warn_tokens)] {
            if n == 0 {
                return Err(format!("{global}: memory.{key} must be positive").into());
            }
            add(
                &format!("memory.{key}"),
                n.to_string(),
                origin("memory", key),
            )
        }
        let project = workspace.join(".praxis/project.toml");
        let local = project.display().to_string();
        let p: Project = decode(&read(&project, true)?, &project)?;
        if g.workspaces.keys().any(|p| !p.is_absolute()) {
            return Err(format!("{global}: workspaces keys must be absolute").into());
        }
        let mapped = g.workspaces.get(&workspace).or_else(|| {
            g.workspaces.iter().find_map(|(path, settings)| {
                (path.canonicalize().ok().as_ref() == Some(&workspace)).then_some(settings)
            })
        });
        let (dir, source) = if let Some(w) = mapped {
            (w.memory_dir.clone(), global.as_str())
        } else if let Some(dir) = p.memory.dir {
            (dir, local.as_str())
        } else {
            (PathBuf::from(".praxis/memories"), "default")
        };
        if dir.as_os_str().is_empty()
            || dir.is_absolute()
            || dir.components().any(|c| c == Component::ParentDir)
        {
            return Err(format!("{source}: invalid memory.dir").into());
        }
        add("memory.dir", dir.display().to_string(), source);
        let rounds_set = p
            .check
            .as_ref()
            .is_some_and(|file| file.repair_rounds.is_some());
        let check = p.check.map(|file| check_of(file, &local)).transpose()?;
        add(
            "check.enabled",
            check.is_some().to_string(),
            if check.is_some() { &local } else { "default" },
        );
        if let Some(check) = &check {
            add(
                "check.command",
                serde_json::to_string(&check.command)?,
                &local,
            );
            add(
                "check.on",
                "workspace_changed".into(),
                if check.on.is_some() {
                    &local
                } else {
                    "default"
                },
            );
            add(
                "check.repair_rounds",
                check.repair_rounds.to_string(),
                if rounds_set { &local } else { "default" },
            );
        }
        Ok(Self {
            workspace,
            state_dir,
            config_path: path,
            config_explicit: !optional,
            memory_dir: dir,
            warn_lines,
            warn_tokens,
            model,
            base_url,
            api_key_env,
            execution,
            fields,
        })
    }
    pub fn session(&self) -> SessionConfig {
        SessionConfig {
            model: SessionModel {
                name: self.model.clone(),
                base_url: self.base_url.clone(),
                api_key_env: self.api_key_env.clone(),
            },
            execution: Execution {
                bun: self.execution.bun.clone(),
                shell: self.execution.shell.clone(),
                timeout_ms: self.execution.timeout_ms,
                result_bytes: self.execution.result_bytes,
            },
        }
    }
    pub fn show(&self, sources: bool) -> String {
        self.fields
            .iter()
            .map(|(key, value, source)| {
                if sources {
                    format!("{key} = {value} ({source})")
                } else {
                    format!("{key} = {value}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
