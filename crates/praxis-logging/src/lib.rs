//! Logging, redaction, rotation and log retrieval helpers.

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Mutex, Once, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tracing_appender::{
    non_blocking::WorkerGuard,
    rolling::{RollingFileAppender, Rotation},
};
use tracing_subscriber::{EnvFilter, Layer, fmt, layer::SubscriberExt, util::SubscriberInitExt};

/// How Praxis rotates log files, set by the user.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogRotation {
    #[default]
    Daily,
    Hourly,
    Never,
}

impl LogRotation {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Hourly => "hourly",
            Self::Never => "never",
        }
    }
}

/// How Praxis emits diagnostic logs, set by the user.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Log {
    /// Minimum level for the log file (`off`, `error`, `warn`, `info`, `debug`,
    /// `trace`) or an `EnvFilter` directive.
    pub file_level: String,
    /// Minimum level for `stderr`; `None` lets the run mode pick (`warn` for
    /// daemon/proxy/acp, `off` for TUI and CLI commands).
    pub stderr_level: Option<String>,
    /// Minimum level for `stdout` (defaults to `off`).
    pub stdout_level: String,
    /// Optional path to write rotated logs to (supports `~` and env vars).
    /// Defaults to `<state_dir>/logs/praxis.log`.
    pub file: Option<PathBuf>,
    /// How log files rotate (`daily`, `hourly`, `never`).
    pub rotation: LogRotation,
    /// Number of rotated log files to keep (`0` disables pruning).
    pub max_files: usize,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            file_level: "warn".into(),
            stderr_level: None,
            stdout_level: "off".into(),
            file: None,
            rotation: LogRotation::Daily,
            max_files: 7,
        }
    }
}

/// Environment overrides that take precedence over the `[log]` section.
#[derive(Clone, Debug, Default)]
pub struct LogEnv {
    pub file_level: Option<String>,
    pub log: Option<String>,
    pub rust_log: Option<String>,
    pub file: Option<String>,
    pub stderr: Option<String>,
    pub stdout: Option<String>,
}

impl LogEnv {
    /// The process environment's log overrides.
    pub fn from_process() -> Self {
        Self {
            file_level: non_empty_env("PRAXIS_LOG_FILE_LEVEL"),
            log: non_empty_env("PRAXIS_LOG"),
            rust_log: non_empty_env("RUST_LOG"),
            file: non_empty_env("PRAXIS_LOG_FILE"),
            stderr: non_empty_env("PRAXIS_LOG_STDERR"),
            stdout: non_empty_env("PRAXIS_LOG_STDOUT"),
        }
    }
}

/// How the configured log sources are reported.
#[derive(Clone, Copy, Debug)]
pub struct LogSources<'a> {
    pub file_level: &'a str,
    pub stderr_level: &'a str,
    pub stdout_level: &'a str,
    pub file: &'a str,
}

/// The log parameters resolved once from the file and the environment.
#[derive(Clone, Debug)]
pub struct ResolvedLog {
    pub file_level: String,
    pub file_level_source: String,
    pub stderr_level: Option<String>,
    pub stderr_level_source: String,
    pub stderr_configured: bool,
    pub stdout_level: String,
    pub stdout_level_source: String,
    pub file: Option<PathBuf>,
    pub file_source: String,
    pub rotation: LogRotation,
    pub max_files: usize,
}

#[derive(Clone, Debug)]
pub struct ActiveLogConfig {
    pub file: Option<PathBuf>,
    pub file_level: String,
    pub stderr_level: String,
    pub stdout_level: String,
    pub rotation: LogRotation,
    pub max_files: usize,
}

#[derive(Clone, Debug)]
pub struct LogFileEntry {
    pub path: PathBuf,
    pub bytes: u64,
    pub modified: SystemTime,
}

static ACTIVE_CONFIG: OnceLock<ActiveLogConfig> = OnceLock::new();
static FILE_GUARD: Mutex<Option<WorkerGuard>> = Mutex::new(None);
static PANIC_HOOK_ONCE: Once = Once::new();
const TAIL_CHUNK_BYTES: usize = 64 * 1024;
const MAX_PENDING_CONT_LINES: usize = 256;
const MAX_PENDING_CONT_BYTES: usize = 256 * 1024;
static LOG_COUNTS: [AtomicU64; 5] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

pub fn active_config() -> Option<&'static ActiveLogConfig> {
    ACTIVE_CONFIG.get()
}

/// Counts of `praxis` log events since process start: `[error, warn, info, debug, trace]`.
pub fn level_counts() -> [u64; 5] {
    [
        LOG_COUNTS[0].load(Ordering::Relaxed),
        LOG_COUNTS[1].load(Ordering::Relaxed),
        LOG_COUNTS[2].load(Ordering::Relaxed),
        LOG_COUNTS[3].load(Ordering::Relaxed),
        LOG_COUNTS[4].load(Ordering::Relaxed),
    ]
}

struct CounterLayer;

impl<S: tracing::Subscriber> Layer<S> for CounterLayer {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let meta = event.metadata();
        if !meta.target().starts_with("praxis") {
            return;
        }
        let idx = match *meta.level() {
            tracing::Level::ERROR => 0,
            tracing::Level::WARN => 1,
            tracing::Level::INFO => 2,
            tracing::Level::DEBUG => 3,
            tracing::Level::TRACE => 4,
        };
        LOG_COUNTS[idx].fetch_add(1, Ordering::Relaxed);
    }
}

/// Flush and drop the background log writer guard before process exit.
pub fn shutdown() {
    let guard = FILE_GUARD.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(guard);
}

/// Install an idempotent panic hook that records panics via `tracing::error!` before chaining.
pub fn install_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                *s
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.as_str()
            } else {
                "non-string panic payload"
            };
            let location = info
                .location()
                .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
                .unwrap_or_else(|| "unknown".to_owned());
            tracing::error!(location = %location, payload = %payload, "panic");
            prev(info);
        }));
    });
}

const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "key",
    "api_key",
    "apikey",
    "token",
    "access_token",
    "secret",
    "password",
    "auth",
];

fn is_secret_delim(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'&' | b'#' | b'"' | b'\'' | b')' | b']' | b'}' | b'>' | b'`' | b',' | b';'
        )
}

fn match_sensitive_query_param(rest: &[u8]) -> Option<usize> {
    for &name in SENSITIVE_QUERY_KEYS {
        let len = name.len();
        if rest.len() > len
            && rest[..len].eq_ignore_ascii_case(name.as_bytes())
            && rest[len] == b'='
        {
            return Some(len + 1);
        }
    }
    None
}

/// Redact sensitive URL query values and `Bearer` tokens from log text.
pub fn redact_secrets(input: &str) -> Cow<'_, str> {
    if !input.contains('=') && !contains_icase(input, "bearer") {
        return Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out: Option<String> = None;
    let mut last = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if (b == b'?' || b == b'&')
            && let Some(key_eq_len) = match_sensitive_query_param(&bytes[i + 1..])
        {
            let val_start = i + 1 + key_eq_len;
            let mut val_end = val_start;
            while val_end < bytes.len() && !is_secret_delim(bytes[val_end]) {
                val_end += 1;
            }
            if val_end > val_start {
                let buf = out.get_or_insert_with(|| String::with_capacity(input.len()));
                buf.push_str(&input[last..val_start]);
                buf.push_str("[REDACTED]");
                last = val_end;
            }
            i = val_end;
            continue;
        }
        if (b == b'b' || b == b'B')
            && (i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_'))
            && bytes.len().saturating_sub(i) > 7
            && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer")
            && matches!(bytes[i + 6], b' ' | b'\t')
        {
            let mut tok_start = i + 7;
            while tok_start < bytes.len() && matches!(bytes[tok_start], b' ' | b'\t') {
                tok_start += 1;
            }
            let mut tok_end = tok_start;
            while tok_end < bytes.len() && !is_secret_delim(bytes[tok_end]) {
                tok_end += 1;
            }
            if tok_end > tok_start {
                let buf = out.get_or_insert_with(|| String::with_capacity(input.len()));
                buf.push_str(&input[last..tok_start]);
                buf.push_str("[REDACTED]");
                last = tok_end;
            }
            i = tok_end;
            continue;
        }
        i += 1;
    }

    match out {
        Some(mut buf) => {
            buf.push_str(&input[last..]);
            Cow::Owned(buf)
        }
        None => Cow::Borrowed(input),
    }
}

pub fn default_log_file(state_dir: &Path) -> PathBuf {
    state_dir.join("logs").join("praxis.log")
}

pub fn parse_filter(spec: &str) -> Result<EnvFilter> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("log level cannot be empty".into());
    }
    if !trimmed.contains('=') && !trimmed.contains(',') {
        let directive = match trimmed.to_ascii_lowercase().as_str() {
            "off" => "off",
            "error" => "error",
            "warn" => "warn",
            "info" => "warn,praxis=info",
            "debug" => "warn,praxis=debug",
            "trace" => "warn,praxis=trace",
            _ => {
                return Err(format!(
                    "invalid log level {spec:?}: expected off, error, warn, info, debug, trace, or an EnvFilter directive"
                )
                .into());
            }
        };
        return Ok(EnvFilter::try_new(directive)?);
    }
    Ok(EnvFilter::try_new(trimmed)?)
}

pub fn validate_filter(spec: &str) -> Result<()> {
    parse_filter(spec).map(|_| ())
}

fn parse_optional_filter(spec: &str) -> Result<Option<EnvFilter>> {
    let filter = parse_filter(spec)?;
    if spec.trim().eq_ignore_ascii_case("off") {
        Ok(None)
    } else {
        Ok(Some(filter))
    }
}

fn parse_level_rank(level: &str) -> Option<u8> {
    match level.trim().to_ascii_lowercase().as_str() {
        "off" => None,
        "error" => Some(0),
        "warn" => Some(1),
        "info" => Some(2),
        "debug" => Some(3),
        "trace" => Some(4),
        _ => Some(1),
    }
}

fn rank_to_str(rank: u8) -> &'static str {
    match rank {
        0 => "error",
        1 => "warn",
        2 => "info",
        3 => "debug",
        _ => "trace",
    }
}

fn record_target_rank(targets: &mut BTreeMap<String, u8>, target: &str, rank: u8) {
    targets
        .entry(target.to_owned())
        .and_modify(|prev| *prev = (*prev).max(rank))
        .or_insert(rank);
}

fn counter_directive_for(levels: [&str; 3]) -> Option<String> {
    let mut targets: BTreeMap<String, u8> = BTreeMap::new();
    for raw in levels {
        for part in raw.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("off") {
                continue;
            }
            if let Some((lhs, rhs)) = trimmed.split_once('=') {
                let target = lhs.split('[').next().unwrap_or("").trim();
                let level_part = rhs.split('[').next().unwrap_or(rhs).trim();
                if let Some(rank) = parse_level_rank(level_part) {
                    if target.is_empty() || target == "praxis" {
                        record_target_rank(&mut targets, "praxis", rank);
                    } else if target.starts_with("praxis::") {
                        record_target_rank(&mut targets, target, rank);
                    }
                }
            } else {
                let word = trimmed.split('[').next().unwrap_or(trimmed).trim();
                match word.to_ascii_lowercase().as_str() {
                    "off" => {}
                    "error" | "warn" | "info" | "debug" | "trace" => {
                        if let Some(rank) = parse_level_rank(word) {
                            record_target_rank(&mut targets, "praxis", rank);
                        }
                    }
                    _ => {
                        if word == "praxis" || word.starts_with("praxis::") {
                            record_target_rank(&mut targets, word, 4);
                        } else if trimmed.starts_with('[') {
                            record_target_rank(&mut targets, "praxis", 1);
                        }
                    }
                }
            }
        }
    }
    if targets.is_empty() {
        return None;
    }
    let base_rank = targets.get("praxis").copied();
    let mut directive = String::from("off");
    if let Some(rank) = base_rank {
        directive.push_str(",praxis=");
        directive.push_str(rank_to_str(rank));
    }
    for (target, rank) in &targets {
        if target == "praxis" {
            continue;
        }
        if base_rank.is_some_and(|base| *rank <= base) {
            continue;
        }
        directive.push(',');
        directive.push_str(target);
        directive.push('=');
        directive.push_str(rank_to_str(*rank));
    }
    Some(directive)
}

fn counter_filter_for(levels: [&str; 3]) -> Option<EnvFilter> {
    let directive = counter_directive_for(levels)?;
    EnvFilter::try_new(&directive).ok()
}

pub fn expand_log_path(raw: &str) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("log file path cannot be empty".into());
    }
    let expanded =
        shellexpand::full(trimmed).map_err(|error| format!("log file path error: {error}"))?;
    let path = expanded.trim();
    if path.is_empty() {
        return Err("log file path cannot be empty".into());
    }
    Ok(PathBuf::from(path))
}

pub fn resolve_file_level_from<'a>(
    praxis_file_level: Option<&str>,
    praxis_log: Option<&str>,
    rust_log: Option<&str>,
    config_level: &str,
    config_source: &'a str,
) -> (String, &'a str) {
    for (value, source) in [
        (praxis_file_level, "PRAXIS_LOG_FILE_LEVEL"),
        (praxis_log, "PRAXIS_LOG"),
        (rust_log, "RUST_LOG"),
    ] {
        if let Some(level) = value.map(str::trim).filter(|s| !s.is_empty()) {
            return (level.to_owned(), source);
        }
    }
    (config_level.trim().to_owned(), config_source)
}

pub fn resolve_stream_level_from<'a>(
    env_val: Option<&str>,
    env_name: &'a str,
    config_level: Option<&str>,
    config_source: &'a str,
    default_level: &str,
) -> (String, &'a str) {
    if let Some(level) = env_val.map(str::trim).filter(|s| !s.is_empty()) {
        return (level.to_owned(), env_name);
    }
    if let Some(level) = config_level {
        return (level.trim().to_owned(), config_source);
    }
    (default_level.to_owned(), "default")
}

pub fn resolve_file_from<'a>(
    praxis_log_file: Option<&str>,
    config_file: Option<&Path>,
    config_source: &'a str,
) -> Result<(Option<PathBuf>, &'a str)> {
    if let Some(raw) = praxis_log_file.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok((Some(expand_log_path(raw)?), "PRAXIS_LOG_FILE"));
    }
    if let Some(path) = config_file {
        let raw = path.to_str().ok_or("non UTF-8 log.file")?;
        return Ok((Some(expand_log_path(raw)?), config_source));
    }
    Ok((None, "default"))
}

/// Resolve the log levels and output target once, with the environment
/// taking precedence over the `[log]` section. Callers validate the returned
/// filters and report the source they came from.
impl Log {
    pub fn resolve(&self, env: &LogEnv, sources: LogSources<'_>) -> Result<ResolvedLog> {
        let (file_level, file_level_source) = resolve_file_level_from(
            env.file_level.as_deref(),
            env.log.as_deref(),
            env.rust_log.as_deref(),
            &self.file_level,
            sources.file_level,
        );
        let (stderr_level, stderr_level_source, stderr_configured) = match env
            .stderr
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(level) => (Some(level.to_owned()), "PRAXIS_LOG_STDERR".to_owned(), true),
            None => match self.stderr_level.as_deref() {
                Some(level) => (
                    Some(level.trim().to_owned()),
                    sources.stderr_level.to_owned(),
                    true,
                ),
                None => (None, "default".to_owned(), false),
            },
        };
        let (stdout_level, stdout_level_source) = resolve_stream_level_from(
            env.stdout.as_deref(),
            "PRAXIS_LOG_STDOUT",
            Some(&self.stdout_level),
            sources.stdout_level,
            "off",
        );
        let (file, file_source) =
            resolve_file_from(env.file.as_deref(), self.file.as_deref(), sources.file)?;
        Ok(ResolvedLog {
            file_level,
            file_level_source: file_level_source.to_owned(),
            stderr_level,
            stderr_level_source,
            stderr_configured,
            stdout_level,
            stdout_level_source: stdout_level_source.to_owned(),
            file,
            file_source: file_source.to_owned(),
            rotation: self.rotation,
            max_files: self.max_files,
        })
    }
}

/// Bridge output stays outside the tracing pipeline; keep one backup when the
/// file grows past the cap, so a restart does not append forever.
pub const MAX_BRIDGE_LOG_BYTES: u64 = 16 * 1024 * 1024;

pub fn rotate_bridge_log(log_path: &Path) {
    let Ok(meta) = fs::metadata(log_path) else {
        return;
    };
    if meta.len() < MAX_BRIDGE_LOG_BYTES {
        return;
    }
    let mut backup = log_path.as_os_str().to_os_string();
    backup.push(".1");
    if let Err(error) = fs::rename(log_path, &backup) {
        tracing::warn!(
            path = %log_path.display(),
            error = %error,
            "failed to rotate oversized bridge log"
        );
    } else {
        tracing::info!(
            path = %log_path.display(),
            bytes = meta.len(),
            "rotated oversized bridge log"
        );
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name).ok().filter(|s| !s.trim().is_empty())
}

fn log_name_parts(base_path: &Path) -> Option<(&str, &str, Option<&str>)> {
    let file_name = base_path.file_name()?.to_str()?;
    if file_name.is_empty() {
        return None;
    }
    let (prefix, suffix) = match (
        base_path.file_stem().and_then(|s| s.to_str()),
        base_path.extension().and_then(|s| s.to_str()),
    ) {
        (Some(stem), Some(ext)) if !stem.is_empty() && !ext.is_empty() => (stem, Some(ext)),
        _ => (file_name, None),
    };
    Some((file_name, prefix, suffix))
}

#[cfg(unix)]
fn set_unix_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

pub(crate) fn build_file_appender(
    path: &Path,
    rotation: LogRotation,
    max_files: usize,
) -> Result<RollingFileAppender> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    #[cfg(unix)]
    let dir_missing = !dir.exists();
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    if dir_missing {
        set_unix_mode(dir, 0o700);
    }
    let (file_name, prefix, suffix) =
        log_name_parts(path).ok_or_else(|| format!("invalid log file name {}", path.display()))?;
    let mut builder = RollingFileAppender::builder();
    match rotation {
        LogRotation::Never => {
            builder = builder.rotation(Rotation::NEVER).filename_prefix(file_name);
        }
        LogRotation::Daily | LogRotation::Hourly => {
            let rot = match rotation {
                LogRotation::Daily => Rotation::DAILY,
                LogRotation::Hourly => Rotation::HOURLY,
                LogRotation::Never => unreachable!(),
            };
            builder = builder.rotation(rot).filename_prefix(prefix);
            if let Some(ext) = suffix {
                builder = builder.filename_suffix(ext);
            }
            if max_files > 0 {
                builder = builder.max_log_files(max_files);
            }
        }
    }
    let appender = builder.build(dir)?;
    #[cfg(unix)]
    for entry in list_log_files(path, rotation) {
        set_unix_mode(&entry.path, 0o600);
    }
    Ok(appender)
}

struct PidTimer(u32);

impl fmt::time::FormatTime for PidTimer {
    fn format_time(&self, w: &mut fmt::format::Writer<'_>) -> std::fmt::Result {
        fmt::time::SystemTime.format_time(w)?;
        write!(w, " [pid={}]", self.0)
    }
}

pub fn init(log: &Log, default_file: Option<PathBuf>, default_stderr_level: &str) -> Result<()> {
    init_inner(log, default_file, default_stderr_level, true)
}

pub fn init_no_stdout(
    log: &Log,
    default_file: Option<PathBuf>,
    default_stderr_level: &str,
) -> Result<()> {
    init_inner(log, default_file, default_stderr_level, false)
}

fn init_inner(
    log: &Log,
    default_file: Option<PathBuf>,
    default_stderr_level: &str,
    allow_stdout: bool,
) -> Result<()> {
    let env = LogEnv::from_process();
    let resolved = log.resolve(
        &env,
        LogSources {
            file_level: "config",
            stderr_level: "config",
            stdout_level: "config",
            file: "config",
        },
    )?;
    let file_level = resolved.file_level;
    let file_filter = parse_optional_filter(&file_level)?;

    let stderr_level = resolved
        .stderr_level
        .unwrap_or_else(|| default_stderr_level.to_owned());
    let stderr_filter = parse_optional_filter(&stderr_level)?;

    let (stdout_level, stdout_filter) = if allow_stdout {
        let filter = parse_optional_filter(&resolved.stdout_level)?;
        (resolved.stdout_level, filter)
    } else {
        ("off".to_owned(), None)
    };
    let explicit_file = resolved.file;
    let pid = std::process::id();

    let (appender_and_path, active_file) = match (&file_filter, explicit_file, default_file) {
        (Some(_), Some(path), _) => {
            let appender = build_file_appender(&path, log.rotation, log.max_files)
                .map_err(|error| format!("log file {}: {error}", path.display()))?;
            (Some(appender), Some(path))
        }
        (Some(_), None, Some(path)) => {
            match build_file_appender(&path, log.rotation, log.max_files) {
                Ok(appender) => (Some(appender), Some(path)),
                Err(err) => {
                    if stderr_filter.is_some() {
                        eprintln!("praxis: failed to open log file {}: {err}", path.display());
                    }
                    (None, None)
                }
            }
        }
        (None, explicit, default) => (None, explicit.or(default)),
        (Some(_), None, None) => (None, None),
    };
    let (file_layer, pending_guard) = match (file_filter, appender_and_path) {
        (Some(filter), Some(appender)) => {
            let (writer, guard) = tracing_appender::non_blocking(appender);
            (
                Some(
                    fmt::layer()
                        .with_ansi(false)
                        .with_target(true)
                        .with_timer(PidTimer(pid))
                        .compact()
                        .with_writer(writer)
                        .with_filter(filter),
                ),
                Some(guard),
            )
        }
        _ => (None, None),
    };

    let stderr_layer = stderr_filter.map(|filter| {
        fmt::layer()
            .with_ansi(false)
            .with_target(true)
            .compact()
            .with_writer(io::stderr)
            .with_filter(filter)
    });
    let stdout_layer = stdout_filter.map(|filter| {
        fmt::layer()
            .with_ansi(false)
            .with_target(true)
            .compact()
            .with_writer(io::stdout)
            .with_filter(filter)
    });
    let counter_layer = counter_filter_for([&file_level, &stderr_level, &stdout_level])
        .map(|filter| CounterLayer.with_filter(filter));

    let _ = ACTIVE_CONFIG.set(ActiveLogConfig {
        file: active_file,
        file_level,
        stderr_level,
        stdout_level,
        rotation: log.rotation,
        max_files: log.max_files,
    });

    if file_layer.is_none() && stderr_layer.is_none() && stdout_layer.is_none() {
        return Ok(());
    }
    if tracing_subscriber::registry()
        .with(counter_layer)
        .with(file_layer)
        .with(stderr_layer)
        .with(stdout_layer)
        .try_init()
        .is_ok()
    {
        *FILE_GUARD.lock().unwrap_or_else(|e| e.into_inner()) = pending_guard;
    }
    Ok(())
}

fn extract_log_stamp<'a>(name: &'a str, prefix: &str, suffix: Option<&str>) -> Option<&'a str> {
    let rest = name.strip_prefix(prefix)?;
    let middle = match suffix {
        Some(ext) => rest.strip_suffix(ext).and_then(|s| s.strip_suffix('.')),
        None => Some(rest),
    };
    let stamp = middle.and_then(|s| s.strip_prefix('.'))?;
    if !stamp.is_empty()
        && stamp.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        && stamp.bytes().any(|b| b.is_ascii_digit())
    {
        Some(stamp)
    } else {
        None
    }
}

fn parse_log_stamp_time(stamp: &str) -> Option<SystemTime> {
    let mut parts = stamp.split('-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let hour: u32 = match parts.next() {
        Some(h) => h.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    let dt = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, 0, 0)?;
    Some(DateTime::<Utc>::from_naive_utc_and_offset(dt, Utc).into())
}

pub fn list_log_files(base_path: &Path, rotation: LogRotation) -> Vec<LogFileEntry> {
    if rotation == LogRotation::Never {
        return match fs::metadata(base_path) {
            Ok(meta) if meta.is_file() => vec![LogFileEntry {
                path: base_path.to_path_buf(),
                bytes: meta.len(),
                modified: meta.modified().unwrap_or(UNIX_EPOCH),
            }],
            _ => Vec::new(),
        };
    }
    let Some((file_name, prefix, suffix)) = log_name_parts(base_path) else {
        return Vec::new();
    };
    let dir = base_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut matched: Vec<(SystemTime, LogFileEntry)> = Vec::new();
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        let stamp_time = if name == file_name {
            None
        } else if let Some(stamp) = extract_log_stamp(name, prefix, suffix) {
            Some(parse_log_stamp_time(stamp))
        } else {
            continue;
        };
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            let sort_time = stamp_time.flatten().unwrap_or(modified);
            matched.push((
                sort_time,
                LogFileEntry {
                    path: entry.path(),
                    bytes: meta.len(),
                    modified,
                },
            ));
        }
    }
    matched.sort_by(|(ta, a), (tb, b)| {
        ta.cmp(tb)
            .then_with(|| a.modified.cmp(&b.modified))
            .then_with(|| a.path.file_name().cmp(&b.path.file_name()))
    });
    matched.into_iter().map(|(_, entry)| entry).collect()
}

pub fn parse_min_level(spec: &str) -> Result<u8> {
    match spec.trim().to_ascii_lowercase().as_str() {
        "error" | "err" => Ok(0),
        "warn" | "warning" => Ok(1),
        "info" => Ok(2),
        "debug" => Ok(3),
        "trace" => Ok(4),
        _ => Err(format!(
            "invalid log level {spec:?}: expected error, warn, info, debug, or trace"
        )
        .into()),
    }
}

#[derive(Clone, Copy, Debug)]
struct LineHeader<'a> {
    ts_ms: Option<i64>,
    level: u8,
    target: Option<&'a str>,
}

fn strip_pid_tag(s: &str) -> &str {
    if let Some(after_pid) = s.strip_prefix("[pid=")
        && let Some(end) = after_pid.find(']')
        && !after_pid[..end].is_empty()
        && after_pid[..end].bytes().all(|b| b.is_ascii_digit())
    {
        after_pid[end + 1..].trim_start()
    } else {
        s
    }
}

fn skip_spans(mut s: &str) -> &str {
    loop {
        let bytes = s.as_bytes();
        let mut i = 0;
        let mut depth = 0usize;
        let mut in_quote = false;
        let mut escaped = false;
        let mut saw_brace = false;
        let mut consumed = None;

        while i < bytes.len() {
            let b = bytes[i];
            if depth == 0 {
                if b.is_ascii_whitespace() {
                    break;
                }
                if b == b'{' {
                    depth = 1;
                    saw_brace = true;
                } else if b == b':'
                    && saw_brace
                    && bytes.get(i + 1).is_some_and(|n| n.is_ascii_whitespace())
                {
                    consumed = Some(i + 1);
                    break;
                }
            } else if in_quote {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_quote = false;
                }
            } else {
                match b {
                    b'"' => in_quote = true,
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    _ => {}
                }
            }
            i += 1;
        }

        match consumed {
            Some(end) => s = s[end..].trim_start(),
            None => return s,
        }
    }
}

fn parse_line_header(line: &str) -> Option<LineHeader<'_>> {
    let ts_end = line.find(|c: char| c.is_ascii_whitespace())?;
    let ts = &line[..ts_end];
    if ts.len() < 10 || !ts.bytes().take(4).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let after_ts = strip_pid_tag(line[ts_end..].trim_start());
    let lvl_end = after_ts
        .find(|c: char| c.is_ascii_whitespace())
        .unwrap_or(after_ts.len());
    let level = match &after_ts[..lvl_end] {
        "ERROR" => 0,
        "WARN" => 1,
        "INFO" => 2,
        "DEBUG" => 3,
        "TRACE" => 4,
        _ => return None,
    };
    let rest = skip_spans(strip_pid_tag(after_ts[lvl_end..].trim_start()));
    let target = rest
        .find(": ")
        .filter(|&colon| !rest[..colon].contains(char::is_whitespace))
        .map(|colon| &rest[..colon]);
    let ts_ms = DateTime::parse_from_rfc3339(ts)
        .ok()
        .map(|dt| dt.timestamp_millis());
    Some(LineHeader {
        ts_ms,
        level,
        target,
    })
}

fn line_level(line: &str) -> Option<u8> {
    parse_line_header(line).map(|h| h.level)
}

fn contains_icase(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        haystack
            .as_bytes()
            .windows(nb.len())
            .any(|w| w.eq_ignore_ascii_case(nb))
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

/// Parse a time bound for `--since` / `--until`:
/// relative duration (`10m`, `2h`, `1d`), RFC 3339 (`2026-12-20T12:00:00Z`),
/// local datetime (`2026-12-20 20:00:00`, `2026-12-20T20:00`, `2026-12-20`),
/// or today's local time (`20:00:00`, `20:00`).
pub fn parse_time_bound(spec: &str) -> Result<i64> {
    parse_time_bound_at(spec, Utc::now().timestamp_millis())
}

fn parse_time_bound_at(spec: &str, now_ms: i64) -> Result<i64> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("time filter cannot be empty".into());
    }
    if let Ok(dur) = humantime::parse_duration(trimmed) {
        let delta = i64::try_from(dur.as_millis())?;
        return Ok(now_ms.saturating_sub(delta));
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.timestamp_millis());
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt)
            && let Some(local) = Local.from_local_datetime(&naive).earliest()
        {
            return Ok(local.timestamp_millis());
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        && let Some(naive) = date.and_hms_opt(0, 0, 0)
        && let Some(local) = Local.from_local_datetime(&naive).earliest()
    {
        return Ok(local.timestamp_millis());
    }
    for fmt in ["%H:%M:%S", "%H:%M"] {
        if let Ok(time) = NaiveTime::parse_from_str(trimmed, fmt) {
            let today = DateTime::from_timestamp_millis(now_ms)
                .map(|dt| dt.with_timezone(&Local).date_naive())
                .unwrap_or_else(|| Local::now().date_naive());
            let naive = today.and_time(time);
            if let Some(local) = Local.from_local_datetime(&naive).earliest() {
                return Ok(local.timestamp_millis());
            }
        }
    }
    Err(format!(
        "invalid time {spec:?}: expected duration like `10m`/`2h`, RFC 3339, `YYYY-MM-DD HH:MM:SS`, or `HH:MM`"
    )
    .into())
}

#[derive(Clone, Debug, Default)]
pub struct LogFilter {
    pub min_level: Option<u8>,
    pub target: Option<String>,
    pub grep: Vec<String>,
    pub exclude: Vec<String>,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
}

impl LogFilter {
    pub fn build(
        level: Option<&str>,
        target: Option<&str>,
        grep: &[String],
        exclude: &[String],
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<Self> {
        let min_level = level.map(parse_min_level).transpose()?;
        let target = target
            .map(|t| t.trim().to_lowercase())
            .filter(|t| !t.is_empty());
        let grep: Vec<String> = grep
            .iter()
            .map(|g| g.trim().to_lowercase())
            .filter(|g| !g.is_empty())
            .collect();
        let exclude: Vec<String> = exclude
            .iter()
            .map(|e| e.trim().to_lowercase())
            .filter(|e| !e.is_empty())
            .collect();
        let since_ms = since.map(parse_time_bound).transpose()?;
        let until_ms = until.map(parse_time_bound).transpose()?;
        if let (Some(s), Some(u)) = (since_ms, until_ms)
            && s > u
        {
            return Err("invalid time range: --since is after --until".into());
        }
        Ok(Self {
            min_level,
            target,
            grep,
            exclude,
            since_ms,
            until_ms,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.min_level.is_none()
            && self.target.is_none()
            && self.grep.is_empty()
            && self.exclude.is_empty()
            && self.since_ms.is_none()
            && self.until_ms.is_none()
    }

    fn requires_header(&self) -> bool {
        self.min_level.is_some()
            || self.target.is_some()
            || self.since_ms.is_some()
            || self.until_ms.is_some()
    }

    fn matches_header(&self, h: &LineHeader<'_>) -> bool {
        if let Some(lvl) = self.min_level
            && h.level > lvl
        {
            return false;
        }
        if let Some(ref target) = self.target
            && !h.target.is_some_and(|t| contains_icase(t, target))
        {
            return false;
        }
        if let Some(since) = self.since_ms
            && !h.ts_ms.is_some_and(|ts| ts >= since)
        {
            return false;
        }
        if let Some(until) = self.until_ms
            && !h.ts_ms.is_some_and(|ts| ts <= until)
        {
            return false;
        }
        true
    }

    fn matches_text_single(&self, line: &str) -> bool {
        self.grep.iter().all(|needle| contains_icase(line, needle))
            && !self
                .exclude
                .iter()
                .any(|needle| contains_icase(line, needle))
    }

    fn matches_record(&self, header_line: &str, h: &LineHeader<'_>, cont: &[String]) -> bool {
        if !self.matches_header(h) {
            return false;
        }
        if !self.grep.is_empty()
            && !self.grep.iter().all(|needle| {
                contains_icase(header_line, needle)
                    || cont.iter().any(|c| contains_icase(c, needle))
            })
        {
            return false;
        }
        if !self.exclude.is_empty()
            && self.exclude.iter().any(|needle| {
                contains_icase(header_line, needle)
                    || cont.iter().any(|c| contains_icase(c, needle))
            })
        {
            return false;
        }
        true
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FollowFilterState {
    pub seen_header: bool,
    pub header_ok: bool,
    pub record_keep: bool,
}

pub fn filter_lines_by_level(lines: &[String], min_level: u8) -> Vec<String> {
    let mut keep = false;
    filter_lines_by_level_stateful(lines, min_level, &mut keep)
}

pub fn filter_lines_by_level_stateful(
    lines: &[String],
    min_level: u8,
    keep: &mut bool,
) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(level) = line_level(line) {
            *keep = level <= min_level;
        }
        if *keep {
            out.push(line.clone());
        }
    }
    out
}

pub fn filter_lines_stateful(
    lines: &[String],
    filter: &LogFilter,
    state: &mut FollowFilterState,
) -> Vec<String> {
    if filter.is_empty() {
        return lines.to_vec();
    }
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(h) = parse_line_header(line) {
            state.seen_header = true;
            state.header_ok = filter.matches_header(&h);
            state.record_keep = state.header_ok && filter.matches_text_single(line);
            if state.record_keep {
                out.push(line.clone());
            }
        } else if state.seen_header {
            if state.record_keep {
                if filter.exclude.iter().any(|n| contains_icase(line, n)) {
                    continue;
                }
                out.push(line.clone());
            } else if state.header_ok && !filter.grep.is_empty() && filter.matches_text_single(line)
            {
                out.push(line.clone());
            }
        } else if !filter.requires_header() && filter.matches_text_single(line) {
            out.push(line.clone());
        }
    }
    out
}

pub fn read_tail_lines(
    files: &[PathBuf],
    max_lines: usize,
    min_level: Option<u8>,
) -> Result<Vec<String>> {
    read_tail_lines_with_state(files, max_lines, min_level).map(|(lines, _, _)| lines)
}

pub fn read_tail_lines_filtered(
    files: &[PathBuf],
    max_lines: usize,
    filter: &LogFilter,
) -> Result<Vec<String>> {
    read_tail_lines_filtered_with_state(files, max_lines, filter).map(|(lines, _, _)| lines)
}

fn strip_cr(line: &[u8], terminated_by_nl: bool) -> &[u8] {
    if terminated_by_nl {
        line.strip_suffix(b"\r").unwrap_or(line)
    } else {
        line
    }
}

struct TailReadChunk {
    len: u64,
    state: FollowFilterState,
    before_since: bool,
    lines: Vec<String>,
}

fn flush_pending_cont(
    pending_cont: &mut Vec<String>,
    pending_bytes: &mut usize,
    rev_lines: &mut Vec<String>,
    filter: &LogFilter,
    max_lines: usize,
) {
    if !pending_cont.is_empty() && !filter.requires_header() && max_lines > 0 {
        for line in pending_cont.drain(..) {
            if rev_lines.len() >= max_lines {
                break;
            }
            if filter.matches_text_single(&line) {
                rev_lines.push(line);
            }
        }
    }
    pending_cont.clear();
    *pending_bytes = 0;
}

fn read_file_tail_reverse(
    path: &Path,
    max_lines: usize,
    filter: &LogFilter,
    need_state: bool,
) -> Result<Option<TailReadChunk>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("{}: {err}", path.display()).into()),
    };
    let need_state = need_state && !filter.is_empty();
    let file_len = file
        .metadata()
        .map_err(|err| format!("{}: {err}", path.display()))?
        .len();
    if file_len == 0 || (max_lines == 0 && !need_state) {
        return Ok(Some(TailReadChunk {
            len: file_len,
            state: FollowFilterState::default(),
            before_since: false,
            lines: Vec::new(),
        }));
    }

    let mut pos = file_len;
    let mut first_chunk = true;
    let mut cur_has_nl = true;
    let mut chunk = Vec::with_capacity(TAIL_CHUNK_BYTES);
    let mut carry = Vec::new();
    let mut rev_lines = Vec::new();
    let mut pending_cont: Vec<String> = Vec::new();
    let mut pending_bytes: usize = 0;
    let mut latest_state: Option<FollowFilterState> = None;
    let mut before_since = false;

    let mut process_line = |raw: &[u8], terminated_by_nl: bool| -> bool {
        let text = String::from_utf8_lossy(strip_cr(raw, terminated_by_nl));
        if filter.is_empty() {
            if max_lines > 0 {
                rev_lines.push(text.into_owned());
            }
        } else if let Some(h) = parse_line_header(&text) {
            let header_ok = filter.matches_header(&h);
            let record_keep = filter.matches_record(&text, &h, &pending_cont);
            if latest_state.is_none() {
                latest_state = Some(FollowFilterState {
                    seen_header: true,
                    header_ok,
                    record_keep,
                });
            }
            if let Some(since) = filter.since_ms
                && h.ts_ms.is_some_and(|ts| ts < since)
            {
                pending_cont.clear();
                pending_bytes = 0;
                before_since = true;
                return true;
            }
            if max_lines > 0 {
                if record_keep {
                    rev_lines.append(&mut pending_cont);
                    pending_bytes = 0;
                    rev_lines.push(text.into_owned());
                } else {
                    pending_cont.clear();
                    pending_bytes = 0;
                }
            } else {
                pending_cont.clear();
                pending_bytes = 0;
            }
        } else if max_lines > 0 {
            let owned = text.into_owned();
            pending_bytes += owned.len();
            pending_cont.push(owned);
            if pending_cont.len() > MAX_PENDING_CONT_LINES || pending_bytes > MAX_PENDING_CONT_BYTES
            {
                flush_pending_cont(
                    &mut pending_cont,
                    &mut pending_bytes,
                    &mut rev_lines,
                    filter,
                    max_lines,
                );
                if latest_state.is_none() {
                    latest_state = Some(FollowFilterState::default());
                }
            }
        }
        let lines_done = max_lines == 0 || rev_lines.len() >= max_lines;
        let state_done = !need_state || latest_state.is_some();
        lines_done && state_done
    };

    'scan: while pos > 0 {
        let start = pos.saturating_sub(TAIL_CHUNK_BYTES as u64);
        let len = (pos - start) as usize;
        chunk.resize(len, 0);
        file.seek(SeekFrom::Start(start))
            .map_err(|err| format!("{}: {err}", path.display()))?;
        file.read_exact(&mut chunk)
            .map_err(|err| format!("{}: {err}", path.display()))?;
        if !carry.is_empty() {
            chunk.extend_from_slice(&carry);
            carry.clear();
        }
        if first_chunk {
            first_chunk = false;
            if chunk.last() == Some(&b'\n') {
                chunk.pop();
                cur_has_nl = true;
            } else {
                cur_has_nl = false;
            }
        }
        let mut end = chunk.len();
        while let Some(nl) = chunk[..end].iter().rposition(|&b| b == b'\n') {
            let done = process_line(&chunk[nl + 1..end], cur_has_nl);
            cur_has_nl = true;
            if done {
                break 'scan;
            }
            end = nl;
        }
        if start == 0 {
            let _ = process_line(&chunk[..end], cur_has_nl);
            break;
        }
        carry.extend_from_slice(&chunk[..end]);
        pos = start;
    }

    // Leading lines without any tracing header (e.g. daemon.stderr or bridge logs):
    // if only text filters (`grep`/`exclude`) are active, evaluate each line directly.
    flush_pending_cont(
        &mut pending_cont,
        &mut pending_bytes,
        &mut rev_lines,
        filter,
        max_lines,
    );

    rev_lines.reverse();
    Ok(Some(TailReadChunk {
        len: file_len,
        state: latest_state.unwrap_or_default(),
        before_since,
        lines: rev_lines,
    }))
}

pub fn read_tail_lines_with_state(
    files: &[PathBuf],
    max_lines: usize,
    min_level: Option<u8>,
) -> Result<(Vec<String>, u64, bool)> {
    let filter = LogFilter {
        min_level,
        ..Default::default()
    };
    let (lines, offset, state) = read_tail_lines_filtered_with_state(files, max_lines, &filter)?;
    Ok((lines, offset, state.record_keep))
}

pub fn read_tail_lines_filtered_with_state(
    files: &[PathBuf],
    max_lines: usize,
    filter: &LogFilter,
) -> Result<(Vec<String>, u64, FollowFilterState)> {
    let Some(latest) = files.last() else {
        return Ok((Vec::new(), 0, FollowFilterState::default()));
    };
    if max_lines == 0 {
        if !filter.is_empty() {
            let Some(chunk) = read_file_tail_reverse(latest, 0, filter, true)? else {
                return Ok((Vec::new(), 0, FollowFilterState::default()));
            };
            return Ok((Vec::new(), chunk.len, chunk.state));
        }
        let meta = match fs::metadata(latest) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Ok((Vec::new(), 0, FollowFilterState::default()));
            }
            Err(err) => return Err(format!("{}: {err}", latest.display()).into()),
        };
        return Ok((Vec::new(), meta.len(), FollowFilterState::default()));
    }
    let mut chunks = Vec::new();
    let mut total = 0usize;
    let mut latest_offset = 0u64;
    let mut latest_state = FollowFilterState::default();
    for (idx, path) in files.iter().rev().enumerate() {
        let remaining = max_lines.saturating_sub(total);
        let Some(chunk) = read_file_tail_reverse(path, remaining, filter, idx == 0)? else {
            continue;
        };
        if idx == 0 {
            latest_offset = chunk.len;
            latest_state = chunk.state;
        }
        total += chunk.lines.len();
        chunks.push(chunk.lines);
        if total >= max_lines || chunk.before_since {
            break;
        }
    }
    let mut combined = Vec::with_capacity(total.min(max_lines));
    for chunk in chunks.into_iter().rev() {
        combined.extend(chunk);
    }
    if combined.len() > max_lines {
        let drop_n = combined.len() - max_lines;
        combined.drain(..drop_n);
    }
    Ok((combined, latest_offset, latest_state))
}

pub fn read_single_file_tail(
    path: &Path,
    max_lines: usize,
    min_level: Option<u8>,
) -> Result<Vec<String>> {
    read_tail_lines(
        std::slice::from_ref(&path.to_path_buf()),
        max_lines,
        min_level,
    )
}

pub fn resolve_target_files(
    state_dir: &Path,
    log_cfg: &Log,
    bridge: Option<&str>,
    stderr: bool,
) -> Result<(PathBuf, Vec<PathBuf>)> {
    if stderr {
        let path = state_dir.join("daemon.stderr");
        let files = path.is_file().then(|| path.clone()).into_iter().collect();
        return Ok((path, files));
    }
    if let Some(name) = bridge {
        if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err(format!("invalid bridge name {name:?}").into());
        }
        let path = state_dir.join(format!("bridge-{name}.log"));
        let files = path.is_file().then(|| path.clone()).into_iter().collect();
        return Ok((path, files));
    }
    let praxis_log_file = non_empty_env("PRAXIS_LOG_FILE");
    let (explicit_file, _) = resolve_file_from(
        praxis_log_file.as_deref(),
        log_cfg.file.as_deref(),
        "config",
    )?;
    let base = explicit_file.unwrap_or_else(|| default_log_file(state_dir));
    let paths: Vec<PathBuf> = list_log_files(&base, log_cfg.rotation)
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    let display = paths.last().cloned().unwrap_or(base);
    Ok((display, paths))
}

#[cfg(test)]
mod tests {
    use super::{
        FollowFilterState, LogFilter, LogRotation, MAX_PENDING_CONT_LINES, build_file_appender,
        counter_directive_for, counter_filter_for, filter_lines_by_level,
        filter_lines_by_level_stateful, filter_lines_stateful, list_log_files, parse_filter,
        parse_line_header, parse_time_bound_at, read_tail_lines, read_tail_lines_filtered,
        read_tail_lines_with_state, redact_secrets, resolve_file_level_from,
        resolve_stream_level_from,
    };
    use chrono::DateTime;
    use std::{borrow::Cow, fs, io::Write, time::SystemTime};

    #[test]
    fn parse_filter_accepts_levels_and_directives() {
        for level in ["off", "ERROR", "Warn", "info", "DEBUG", "trace"] {
            parse_filter(level).expect(level);
        }
        parse_filter("praxis=debug,reqwest=info,warn").unwrap();
    }

    #[test]
    fn parse_filter_rejects_empty_and_unknown_words() {
        assert!(parse_filter("").is_err());
        assert!(parse_filter("   ").is_err());
        assert!(parse_filter("verbose").is_err());
    }

    #[test]
    fn resolve_file_level_follows_precedence() {
        assert_eq!(
            resolve_file_level_from(
                Some("trace"),
                Some("debug"),
                Some("warn"),
                "info",
                "config.toml"
            ),
            ("trace".into(), "PRAXIS_LOG_FILE_LEVEL")
        );
        assert_eq!(
            resolve_file_level_from(
                Some("  "),
                Some("debug"),
                Some("warn"),
                "info",
                "config.toml"
            ),
            ("debug".into(), "PRAXIS_LOG")
        );
        assert_eq!(
            resolve_file_level_from(None, Some(""), Some("warn"), "info", "config.toml"),
            ("warn".into(), "RUST_LOG")
        );
        assert_eq!(
            resolve_file_level_from(None, None, None, "error", "config.toml"),
            ("error".into(), "config.toml")
        );
    }

    #[test]
    fn resolve_stream_level_follows_precedence() {
        assert_eq!(
            resolve_stream_level_from(
                Some("debug"),
                "PRAXIS_LOG_STDERR",
                Some("info"),
                "config.toml",
                "warn"
            ),
            ("debug".into(), "PRAXIS_LOG_STDERR")
        );
        assert_eq!(
            resolve_stream_level_from(
                None,
                "PRAXIS_LOG_STDERR",
                Some("info"),
                "config.toml",
                "warn"
            ),
            ("info".into(), "config.toml")
        );
        assert_eq!(
            resolve_stream_level_from(None, "PRAXIS_LOG_STDERR", None, "default", "warn"),
            ("warn".into(), "default")
        );
    }

    #[test]
    fn rolling_appender_uses_expected_filenames() {
        let dir = tempfile::tempdir().unwrap();
        let never_path = dir.path().join("never").join("praxis.log");
        let mut appender = build_file_appender(&never_path, LogRotation::Never, 7).unwrap();
        writeln!(appender, "line-never").unwrap();
        assert!(never_path.is_file(), "expected {}", never_path.display());

        let daily_dir = dir.path().join("daily");
        let daily_path = daily_dir.join("praxis.log");
        let mut daily = build_file_appender(&daily_path, LogRotation::Daily, 3).unwrap();
        writeln!(daily, "line-daily").unwrap();
        let entries: Vec<String> = fs::read_dir(&daily_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert!(
            entries[0].starts_with("praxis.")
                && entries[0].ends_with(".log")
                && entries[0] != "praxis.log",
            "{entries:?}"
        );
    }

    #[test]
    fn list_filter_and_tail_read_across_rotated_files() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        fs::create_dir_all(&logs).unwrap();
        let f1 = logs.join("praxis.2026-12-16.log");
        let f2 = logs.join("praxis.2026-12-17.log");
        fs::write(
            logs.join("other.log"),
            "2026-12-17T00:00:00Z ERROR ignored\n",
        )
        .unwrap();
        fs::write(
            &f1,
            "2026-12-16T10:00:00Z  INFO praxis::daemon: old-1\n\
             2026-12-16T10:01:00Z  WARN praxis::daemon: old-2\n\
             continuation line\n",
        )
        .unwrap();
        fs::write(
            &f2,
            "2026-12-17T10:00:00Z DEBUG praxis::rpc: debug-1\n\
             2026-12-17T10:01:00Z ERROR praxis::daemon: err-1\n",
        )
        .unwrap();

        let base = logs.join("praxis.log");
        let found = list_log_files(&base, LogRotation::Daily);
        let names: Vec<_> = found
            .iter()
            .map(|e| e.path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            names,
            vec!["praxis.2026-12-16.log", "praxis.2026-12-17.log"]
        );

        let paths: Vec<_> = found.into_iter().map(|e| e.path).collect();
        let tail = read_tail_lines(&paths, 3, Some(1)).unwrap();
        assert_eq!(
            tail,
            vec![
                "2026-12-16T10:01:00Z  WARN praxis::daemon: old-2",
                "continuation line",
                "2026-12-17T10:01:00Z ERROR praxis::daemon: err-1",
            ]
        );

        let lines = vec![
            "2026-12-17T10:00:00Z  INFO praxis: skip".into(),
            "  detail-skipped".into(),
            "2026-12-17T10:00:01Z  WARN praxis: keep".into(),
            "  detail-kept".into(),
        ];
        assert_eq!(
            filter_lines_by_level(&lines, 1),
            vec!["2026-12-17T10:00:01Z  WARN praxis: keep", "  detail-kept"]
        );

        let mut keep = false;
        assert_eq!(
            filter_lines_by_level_stateful(&lines[..3], 1, &mut keep),
            vec!["2026-12-17T10:00:01Z  WARN praxis: keep"]
        );
        assert!(keep);
        assert_eq!(
            filter_lines_by_level_stateful(&lines[3..], 1, &mut keep),
            vec!["  detail-kept"]
        );

        let (tail_state, offset, final_keep) =
            read_tail_lines_with_state(&paths, 10, Some(0)).unwrap();
        assert_eq!(
            offset,
            fs::metadata(&f2).unwrap().len(),
            "offset must match latest file bytes"
        );
        assert!(final_keep);
        assert_eq!(
            tail_state,
            vec!["2026-12-17T10:01:00Z ERROR praxis::daemon: err-1"]
        );
    }

    #[test]
    fn filtered_log_reads_handle_grep_exclude_target_time_and_unstructured_files() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        fs::create_dir_all(&logs).unwrap();
        let f1 = logs.join("praxis.2026-12-19.log");
        let f2 = logs.join("praxis.2026-12-20.log");
        fs::write(
            &f1,
            "2026-12-19T09:00:00Z  INFO praxis::daemon: startup ok\n\
             2026-12-19T09:05:00Z ERROR praxis::rpc::server: request failed\n\
             \x20\x20caused by: Connection Timeout\n",
        )
        .unwrap();
        fs::write(
            &f2,
            "2026-12-20T10:00:00Z  WARN praxis::rpc::server: heartbeat slow\n\
             2026-12-20T10:05:00Z  WARN praxis::provider: retry timeout sess=s1\n\
             2026-12-20T10:10:00Z ERROR praxis::daemon: disk full sess=s2\n",
        )
        .unwrap();
        let paths = vec![f1, f2];

        // Grep matches continuation line and keeps the full multi-line record.
        let grep_cont = LogFilter::build(None, None, &["timeout".into()], &[], None, None).unwrap();
        let matched = read_tail_lines_filtered(&paths, 10, &grep_cont).unwrap();
        assert_eq!(
            matched,
            vec![
                "2026-12-19T09:05:00Z ERROR praxis::rpc::server: request failed",
                "  caused by: Connection Timeout",
                "2026-12-20T10:05:00Z  WARN praxis::provider: retry timeout sess=s1",
            ]
        );

        // Target + exclude + time window.
        let combo = LogFilter::build(
            Some("warn"),
            Some("rpc"),
            &[],
            &["heartbeat".into()],
            Some("2026-12-19T09:00:00Z"),
            Some("2026-12-20T10:06:00Z"),
        )
        .unwrap();
        let combo_lines = read_tail_lines_filtered(&paths, 10, &combo).unwrap();
        assert_eq!(
            combo_lines,
            vec![
                "2026-12-19T09:05:00Z ERROR praxis::rpc::server: request failed",
                "  caused by: Connection Timeout",
            ]
        );

        // Since > until is rejected.
        assert!(
            LogFilter::build(
                None,
                None,
                &[],
                &[],
                Some("2026-12-20T11:00:00Z"),
                Some("2026-12-20T10:00:00Z"),
            )
            .is_err()
        );

        // Relative duration parses cleanly.
        let now = DateTime::parse_from_rfc3339("2026-12-20T12:00:00Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(
            parse_time_bound_at("15m", now).unwrap(),
            now - 15 * 60 * 1000
        );

        // Unstructured log file (e.g. daemon.stderr / bridge log) supports grep + exclude.
        let stderr = dir.path().join("daemon.stderr");
        fs::write(&stderr, "boot ok\nWARN: slow ping\nERROR: fatal crash\n").unwrap();
        let plain_filter =
            LogFilter::build(None, None, &["error".into()], &["ping".into()], None, None).unwrap();
        assert_eq!(
            read_tail_lines_filtered(&[stderr], 10, &plain_filter).unwrap(),
            vec!["ERROR: fatal crash"]
        );

        // Stateful follow filtering preserves header state across chunks.
        let mut st = FollowFilterState::default();
        let flt = LogFilter::build(Some("warn"), Some("daemon"), &[], &[], None, None).unwrap();
        assert_eq!(
            filter_lines_stateful(
                &[
                    "2026-12-20T11:00:00Z  INFO praxis::daemon: skip".into(),
                    "2026-12-20T11:01:00Z  WARN praxis::daemon: keep-me".into(),
                ],
                &flt,
                &mut st,
            ),
            vec!["2026-12-20T11:01:00Z  WARN praxis::daemon: keep-me"]
        );
        assert_eq!(
            filter_lines_stateful(&["  continued detail".into()], &flt, &mut st),
            vec!["  continued detail"]
        );
    }

    #[test]
    fn read_file_tail_reverse_caps_headerless_pending_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bridge-test.log");
        let mut content = String::new();
        let total_lines = MAX_PENDING_CONT_LINES * 2 + 20;
        for i in 0..total_lines {
            if i % 100 == 0 {
                content.push_str(&format!("ERR match line {i}\n"));
            } else {
                content.push_str(&format!("noise line {i}\n"));
            }
        }
        fs::write(&path, content).unwrap();

        let filter = LogFilter::build(None, None, &["err match".into()], &[], None, None).unwrap();
        let matched = read_tail_lines_filtered(&[path], 3, &filter).unwrap();
        assert_eq!(
            matched,
            vec![
                "ERR match line 300",
                "ERR match line 400",
                "ERR match line 500"
            ]
        );
    }

    #[test]
    fn list_log_files_sorts_chronologically() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        fs::create_dir_all(&logs).unwrap();

        let plain = logs.join("praxis.log");
        let daily = logs.join("praxis.2026-12-21.log");
        let hourly = logs.join("praxis.2026-12-21-14.log");
        let next_day = logs.join("praxis.2026-12-22.log");

        fs::write(&plain, "old\n").unwrap();
        let old_time: SystemTime = DateTime::parse_from_rfc3339("2026-12-20T00:00:00Z")
            .unwrap()
            .into();
        fs::File::options()
            .write(true)
            .open(&plain)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        fs::write(&hourly, "hourly\n").unwrap();
        fs::write(&daily, "daily\n").unwrap();
        fs::write(&next_day, "next\n").unwrap();

        let found = list_log_files(&plain, LogRotation::Daily);
        let names: Vec<_> = found
            .iter()
            .map(|e| e.path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            names,
            vec![
                "praxis.log",
                "praxis.2026-12-21.log",
                "praxis.2026-12-21-14.log",
                "praxis.2026-12-22.log",
            ]
        );
    }

    #[test]
    fn counter_filter_for_avoids_trace_escalation() {
        assert_eq!(counter_directive_for(["off", "off", "off"]), None);
        assert!(counter_filter_for(["off", "off", "off"]).is_none());

        for (levels, expected) in [
            (["praxis=error", "off", "off"], "off,praxis=error"),
            (["praxis=error", "warn", "off"], "off,praxis=warn"),
            (["tokio=trace,praxis=warn", "off", "off"], "off,praxis=warn"),
            (
                ["praxis=warn,praxis::rpc=debug", "off", "off"],
                "off,praxis=warn,praxis::rpc=debug",
            ),
        ] {
            assert_eq!(counter_directive_for(levels).as_deref(), Some(expected));
            assert!(counter_filter_for(levels).is_some());
        }
    }

    #[test]
    fn redact_secrets_redacts_query_params_and_bearer_with_fast_path() {
        let clean = "normal log line sess=s1 status=200";
        assert!(matches!(redact_secrets(clean), Cow::Borrowed(_)));

        assert_eq!(
            redact_secrets("GET https://api.example.com/v1?key=abc123&x=1&API_KEY=xyz#frag"),
            "GET https://api.example.com/v1?key=[REDACTED]&x=1&API_KEY=[REDACTED]#frag"
        );
        assert_eq!(
            redact_secrets("Authorization: Bearer sk-secret-tok, bearer other_tok"),
            "Authorization: Bearer [REDACTED], bearer [REDACTED]"
        );
        assert_eq!(
            redact_secrets("?access_token=t1&password=p1&secret=s1&auth=a1&token=t2&apikey=k1"),
            "?access_token=[REDACTED]&password=[REDACTED]&secret=[REDACTED]&auth=[REDACTED]&token=[REDACTED]&apikey=[REDACTED]"
        );
    }

    #[test]
    fn parse_line_header_handles_spans_and_pid() {
        let h1 = parse_line_header(
            r#"2026-12-21T10:00:00Z [pid=4242]  WARN rpc{method="session: list"}: praxis::rpc: slow"#,
        )
        .unwrap();
        assert_eq!(h1.level, 1);
        assert_eq!(h1.target, Some("praxis::rpc"));

        let h2 = parse_line_header(
            r#"2026-12-21T10:00:00Z ERROR outer{a=1}:inner{b="x: y"}: praxis::daemon: boom"#,
        )
        .unwrap();
        assert_eq!(h2.level, 0);
        assert_eq!(h2.target, Some("praxis::daemon"));

        let h3 =
            parse_line_header("2026-12-21T10:00:00Z  INFO [pid=99] praxis::agent: ready").unwrap();
        assert_eq!(h3.level, 2);
        assert_eq!(h3.target, Some("praxis::agent"));
    }
}
