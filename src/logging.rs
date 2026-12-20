use crate::{
    Result,
    config::{Log, LogRotation},
};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tracing_appender::{
    non_blocking::WorkerGuard,
    rolling::{RollingFileAppender, Rotation},
};
use tracing_subscriber::{EnvFilter, Layer, fmt, layer::SubscriberExt, util::SubscriberInitExt};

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
const TAIL_CHUNK_BYTES: usize = 64 * 1024;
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

fn counter_filter_for(levels: [&str; 3]) -> Option<EnvFilter> {
    let mut max_rank: Option<u8> = None;
    for raw in levels {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("off") {
            continue;
        }
        let rank = if trimmed.contains('=') || trimmed.contains(',') {
            4
        } else {
            match trimmed.to_ascii_lowercase().as_str() {
                "error" => 0,
                "warn" => 1,
                "info" => 2,
                "debug" => 3,
                _ => 4,
            }
        };
        max_rank = Some(max_rank.map_or(rank, |prev| prev.max(rank)));
    }
    let directive = match max_rank? {
        0 => "off,praxis=error",
        1 => "off,praxis=warn",
        2 => "off,praxis=info",
        3 => "off,praxis=debug",
        _ => "off,praxis=trace",
    };
    EnvFilter::try_new(directive).ok()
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

pub(crate) fn build_file_appender(
    path: &Path,
    rotation: LogRotation,
    max_files: usize,
) -> Result<RollingFileAppender> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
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
    Ok(builder.build(dir)?)
}

pub fn init(log: &Log, default_file: Option<PathBuf>, default_stderr_level: &str) -> Result<()> {
    let praxis_file_level = non_empty_env("PRAXIS_LOG_FILE_LEVEL");
    let praxis_log = non_empty_env("PRAXIS_LOG");
    let rust_log = non_empty_env("RUST_LOG");
    let (file_level, _) = resolve_file_level_from(
        praxis_file_level.as_deref(),
        praxis_log.as_deref(),
        rust_log.as_deref(),
        &log.file_level,
        "config",
    );
    let file_filter = parse_optional_filter(&file_level)?;

    let praxis_stderr = non_empty_env("PRAXIS_LOG_STDERR");
    let (stderr_level, _) = resolve_stream_level_from(
        praxis_stderr.as_deref(),
        "PRAXIS_LOG_STDERR",
        log.stderr_level.as_deref(),
        "config",
        default_stderr_level,
    );
    let stderr_filter = parse_optional_filter(&stderr_level)?;

    let praxis_stdout = non_empty_env("PRAXIS_LOG_STDOUT");
    let (stdout_level, _) = resolve_stream_level_from(
        praxis_stdout.as_deref(),
        "PRAXIS_LOG_STDOUT",
        Some(&log.stdout_level),
        "config",
        "off",
    );
    let stdout_filter = parse_optional_filter(&stdout_level)?;

    let praxis_log_file = non_empty_env("PRAXIS_LOG_FILE");
    let (explicit_file, _) =
        resolve_file_from(praxis_log_file.as_deref(), log.file.as_deref(), "config")?;
    let active_file = explicit_file.clone().or_else(|| default_file.clone());

    let (file_layer, pending_guard) = match (file_filter, explicit_file, default_file) {
        (Some(filter), Some(path), _) => {
            let appender = build_file_appender(&path, log.rotation, log.max_files)
                .map_err(|error| format!("log file {}: {error}", path.display()))?;
            let (writer, guard) = tracing_appender::non_blocking(appender);
            (
                Some(
                    fmt::layer()
                        .with_ansi(false)
                        .with_target(true)
                        .compact()
                        .with_writer(writer)
                        .with_filter(filter),
                ),
                Some(guard),
            )
        }
        (Some(filter), None, Some(path)) => {
            match build_file_appender(&path, log.rotation, log.max_files) {
                Ok(appender) => {
                    let (writer, guard) = tracing_appender::non_blocking(appender);
                    (
                        Some(
                            fmt::layer()
                                .with_ansi(false)
                                .with_target(true)
                                .compact()
                                .with_writer(writer)
                                .with_filter(filter),
                        ),
                        Some(guard),
                    )
                }
                Err(_) => (None, None),
            }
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
    let mut matched = Vec::new();
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        let matches = if name == file_name {
            true
        } else if let Some(rest) = name.strip_prefix(prefix) {
            let middle = match suffix {
                Some(ext) => rest.strip_suffix(ext).and_then(|s| s.strip_suffix('.')),
                None => Some(rest),
            };
            middle
                .and_then(|s| s.strip_prefix('.'))
                .is_some_and(|stamp| {
                    !stamp.is_empty()
                        && stamp.bytes().all(|b| b.is_ascii_digit() || b == b'-')
                        && stamp.bytes().any(|b| b.is_ascii_digit())
                })
        } else {
            false
        };
        if !matches {
            continue;
        }
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            matched.push(LogFileEntry {
                path: entry.path(),
                bytes: meta.len(),
                modified: meta.modified().unwrap_or(UNIX_EPOCH),
            });
        }
    }
    matched.sort_by(|a, b| a.path.file_name().cmp(&b.path.file_name()));
    matched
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

fn line_level(line: &str) -> Option<u8> {
    let mut parts = line.split_whitespace();
    let ts = parts.next()?;
    if ts.len() < 10 || !ts.bytes().take(4).all(|b| b.is_ascii_digit()) {
        return None;
    }
    match parts.next()? {
        "ERROR" => Some(0),
        "WARN" => Some(1),
        "INFO" => Some(2),
        "DEBUG" => Some(3),
        "TRACE" => Some(4),
        _ => None,
    }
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

pub fn read_tail_lines(
    files: &[PathBuf],
    max_lines: usize,
    min_level: Option<u8>,
) -> Result<Vec<String>> {
    read_tail_lines_with_state(files, max_lines, min_level).map(|(lines, _, _)| lines)
}

fn strip_cr(line: &[u8], terminated_by_nl: bool) -> &[u8] {
    if terminated_by_nl {
        line.strip_suffix(b"\r").unwrap_or(line)
    } else {
        line
    }
}

fn read_file_tail_reverse(
    path: &Path,
    max_lines: usize,
    min_level: Option<u8>,
    need_keep: bool,
) -> Result<Option<(u64, bool, Vec<String>)>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("{}: {err}", path.display()).into()),
    };
    let need_keep = need_keep && min_level.is_some();
    let file_len = file
        .metadata()
        .map_err(|err| format!("{}: {err}", path.display()))?
        .len();
    if file_len == 0 || (max_lines == 0 && !need_keep) {
        return Ok(Some((file_len, false, Vec::new())));
    }

    let mut pos = file_len;
    let mut first_chunk = true;
    let mut cur_has_nl = true;
    let mut chunk = Vec::with_capacity(TAIL_CHUNK_BYTES);
    let mut carry = Vec::new();
    let mut rev_lines = Vec::new();
    let mut pending_cont = Vec::new();
    let mut latest_keep: Option<bool> = None;

    let mut process_line = |raw: &[u8], terminated_by_nl: bool| -> bool {
        let text = String::from_utf8_lossy(strip_cr(raw, terminated_by_nl));
        match min_level {
            Some(lvl) => {
                if let Some(level) = line_level(&text) {
                    if latest_keep.is_none() {
                        latest_keep = Some(level <= lvl);
                    }
                    if max_lines > 0 {
                        if level <= lvl {
                            rev_lines.append(&mut pending_cont);
                            rev_lines.push(text.into_owned());
                        } else {
                            pending_cont.clear();
                        }
                    }
                } else if max_lines > 0 {
                    pending_cont.push(text.into_owned());
                }
            }
            None => {
                if max_lines > 0 {
                    rev_lines.push(text.into_owned());
                }
            }
        }
        let lines_done = max_lines == 0 || rev_lines.len() >= max_lines;
        let keep_done = !need_keep || latest_keep.is_some();
        lines_done && keep_done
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

    rev_lines.reverse();
    Ok(Some((file_len, latest_keep.unwrap_or(false), rev_lines)))
}

pub fn read_tail_lines_with_state(
    files: &[PathBuf],
    max_lines: usize,
    min_level: Option<u8>,
) -> Result<(Vec<String>, u64, bool)> {
    let Some(latest) = files.last() else {
        return Ok((Vec::new(), 0, false));
    };
    if max_lines == 0 {
        if let Some(lvl) = min_level {
            let Some((offset, latest_keep, _)) =
                read_file_tail_reverse(latest, 0, Some(lvl), true)?
            else {
                return Ok((Vec::new(), 0, false));
            };
            return Ok((Vec::new(), offset, latest_keep));
        }
        let meta = match fs::metadata(latest) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), 0, false)),
            Err(err) => return Err(format!("{}: {err}", latest.display()).into()),
        };
        return Ok((Vec::new(), meta.len(), false));
    }
    let mut chunks = Vec::new();
    let mut total = 0usize;
    let mut latest_offset = 0u64;
    let mut latest_keep = false;
    for (idx, path) in files.iter().rev().enumerate() {
        let remaining = max_lines.saturating_sub(total);
        let Some((len, keep, filtered)) =
            read_file_tail_reverse(path, remaining, min_level, idx == 0)?
        else {
            continue;
        };
        if idx == 0 {
            latest_offset = len;
            latest_keep = keep;
        }
        total += filtered.len();
        chunks.push(filtered);
        if total >= max_lines {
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
    Ok((combined, latest_offset, latest_keep))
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
        build_file_appender, filter_lines_by_level, filter_lines_by_level_stateful, list_log_files,
        parse_filter, read_tail_lines, read_tail_lines_with_state, resolve_file_level_from,
        resolve_stream_level_from,
    };
    use crate::config::LogRotation;
    use std::{fs, io::Write};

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
}
