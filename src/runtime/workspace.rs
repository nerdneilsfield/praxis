use super::{CallError, Worker, call_error, command, exit_code};
use crate::Result;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Stdio,
    thread,
};

const DEFAULT_READ_LINES: usize = 400;
const MAX_READ_LINES: usize = 2_000;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_SEARCH_LIMIT: usize = 500;
const SEARCH_SCAN_BYTES: usize = 256 * 1024;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ReadOptions {
    offset: usize,
    limit: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct WriteOptions {
    expected: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Edit {
    old_text: String,
    new_text: String,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PatchOptions {
    expected: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SearchOptions {
    path: Option<String>,
    glob: Option<String>,
    limit: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct DiffOptions {
    path: Option<String>,
}

struct Capture {
    stdout: String,
    stderr: String,
    code: i32,
    truncated: bool,
}

fn options<T: Default + DeserializeOwned>(args: &[Value], index: usize, method: &str) -> Result<T> {
    let value = match args.get(index) {
        Some(Value::Null) | None => json!({}),
        Some(value) => value.clone(),
    };
    serde_json::from_value(value).map_err(|error| {
        Box::new(CallError(format!("{method} has invalid options: {error}")))
            as Box<dyn std::error::Error>
    })
}

fn required_string<'a>(args: &'a [Value], index: usize, method: &str) -> Result<&'a str> {
    args.get(index)
        .and_then(Value::as_str)
        .ok_or_else(|| CallError(format!("{method} requires a string argument")).into())
}

fn limit(value: Option<usize>, default: usize, maximum: usize, method: &str) -> Result<usize> {
    let value = value.unwrap_or(default);
    if value == 0 || value > maximum {
        return call_error(format!("{method} limit must be between 1 and {maximum}"));
    }
    Ok(value)
}

fn scoped_path(history: &crate::history::History, raw: &str) -> Result<PathBuf> {
    if raw.is_empty() {
        return call_error("path must not be empty");
    }
    let input = Path::new(raw);
    let candidate = if input.is_absolute() {
        input.to_path_buf()
    } else {
        history.workspace.join(input)
    };
    let resolved = match fs::canonicalize(&candidate) {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = candidate
                .parent()
                .ok_or_else(|| CallError(format!("path {raw:?} has no parent")))?;
            let name = candidate
                .file_name()
                .ok_or_else(|| CallError(format!("path {raw:?} has no file name")))?;
            let parent = fs::canonicalize(parent).map_err(|error| {
                CallError(format!(
                    "cannot access parent of {}: {error}",
                    candidate.display()
                ))
            })?;
            parent.join(name)
        }
        Err(error) => {
            return call_error(format!("cannot access {}: {error}", candidate.display()));
        }
    };
    if !resolved.starts_with(&history.workspace) {
        return call_error(format!("path {raw:?} is outside the workspace"));
    }
    Ok(resolved)
}

fn shown_path(history: &crate::history::History, path: &Path) -> Result<String> {
    let relative = path
        .strip_prefix(&history.workspace)
        .map_err(|_| CallError(format!("{} is outside the workspace", path.display())))?;
    if relative.as_os_str().is_empty() {
        return Ok(".".into());
    }
    relative
        .to_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| CallError(format!("{} is not UTF-8", relative.display())).into())
}

fn io_error(action: &str, path: &Path, error: std::io::Error) -> Box<dyn std::error::Error> {
    Box::new(CallError(format!("{action} {}: {error}", path.display())))
}

fn open_regular(path: &Path, raw: &str, method: &str, write: bool) -> Result<Option<File>> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(write)
        .custom_flags(libc::O_NONBLOCK);
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error("cannot open", path, error)),
    };
    let metadata = file
        .metadata()
        .map_err(|error| io_error("cannot inspect", path, error))?;
    if !metadata.file_type().is_file() {
        return call_error(format!("{method} requires a regular file: {raw}"));
    }
    if metadata.nlink() > 1 {
        return call_error(format!("{method} refuses hard-linked file: {raw}"));
    }
    Ok(Some(file))
}

pub(super) fn read(worker: &Worker, args: &[Value]) -> Result<Value> {
    worker.cancellation.check()?;
    let raw = required_string(args, 0, "fs.read")?;
    let options: ReadOptions = options(args, 1, "fs.read")?;
    let limit = limit(options.limit, DEFAULT_READ_LINES, MAX_READ_LINES, "fs.read")?;
    let path = scoped_path(worker.history, raw)?;
    let Some(file) = open_regular(&path, raw, "fs.read", false)? else {
        return call_error(format!("fs.read requires a file: {raw}"));
    };
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    for _ in 0..options.offset {
        line.clear();
        reader
            .read_line(&mut line)
            .map_err(|error| io_error("cannot read", &path, error))?;
        if line.is_empty() {
            break;
        }
    }
    let mut text = String::new();
    let mut lines = 0usize;
    let mut eof = false;
    let mut truncated = false;
    while lines < limit {
        if text.len() >= MAX_OUTPUT_BYTES {
            truncated = !reader
                .fill_buf()
                .map_err(|error| io_error("cannot read", &path, error))?
                .is_empty();
            break;
        }
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| io_error("cannot read", &path, error))?;
        if read == 0 {
            eof = true;
            break;
        }
        let room = MAX_OUTPUT_BYTES.saturating_sub(text.len());
        if line.len() > room {
            let mut end = room;
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            text.push_str(&line[..end]);
            lines += 1;
            truncated = true;
            break;
        }
        text.push_str(&line);
        lines += 1;
    }
    if !eof && !truncated {
        truncated = !reader
            .fill_buf()
            .map_err(|error| io_error("cannot read", &path, error))?
            .is_empty();
    }
    worker.cancellation.check()?;
    Ok(json!({
        "path": shown_path(worker.history, &path)?,
        "text": text,
        "offset": options.offset,
        "nextOffset": options.offset + lines,
        "eof": eof,
        "truncated": truncated
    }))
}

pub(super) fn write(worker: &Worker, args: &[Value]) -> Result<Value> {
    worker.cancellation.check()?;
    let raw = required_string(args, 0, "fs.write")?;
    let content = required_string(args, 1, "fs.write")?;
    let options: WriteOptions = options(args, 2, "fs.write")?;
    let path = scoped_path(worker.history, raw)?;
    worker.cancellation.while_running(|| {
        let current = open_regular(&path, raw, "fs.write", true)?;
        let created = current.is_none();
        let mut file = match current {
            Some(file) => file,
            None => OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(|error| io_error("cannot create", &path, error))?,
        };
        if !created {
            let mut current = String::new();
            file.read_to_string(&mut current)
                .map_err(|error| io_error("cannot read", &path, error))?;
            match &options.expected {
                Some(expected) if expected != &current => {
                    return call_error(format!(
                        "fs.write conflict: {raw} changed since it was read"
                    ));
                }
                None => {
                    return call_error(format!(
                        "fs.write requires expected content to replace existing {raw}"
                    ));
                }
                Some(_) => {}
            }
            file.seek(SeekFrom::Start(0))
                .map_err(|error| io_error("cannot seek", &path, error))?;
            let metadata = file
                .metadata()
                .map_err(|error| io_error("cannot inspect", &path, error))?;
            if !metadata.file_type().is_file() || metadata.nlink() > 1 {
                return call_error(format!("fs.write refuses changed file type: {raw}"));
            }
            file.set_len(0)
                .map_err(|error| io_error("cannot truncate", &path, error))?;
        } else if options.expected.is_some() {
            return call_error(format!(
                "fs.write expected content was given but {raw} does not exist"
            ));
        }
        file.write_all(content.as_bytes())
            .map_err(|error| io_error("cannot write", &path, error))?;
        Ok(json!({
            "path": shown_path(worker.history, &path)?,
            "created": created,
            "bytes": content.len()
        }))
    })
}

pub(super) fn patch(worker: &Worker, args: &[Value]) -> Result<Value> {
    worker.cancellation.check()?;
    let raw = required_string(args, 0, "fs.patch")?;
    let value = args
        .get(1)
        .ok_or_else(|| CallError("fs.patch requires an edits array".into()))?;
    let edits: Vec<Edit> = serde_json::from_value(value.clone()).map_err(|error| {
        Box::new(CallError(format!("fs.patch has invalid edits: {error}")))
            as Box<dyn std::error::Error>
    })?;
    if edits.is_empty() {
        return call_error("fs.patch requires at least one edit");
    }
    let options: PatchOptions = options(args, 2, "fs.patch")?;
    let path = scoped_path(worker.history, raw)?;
    worker.cancellation.while_running(|| {
        let Some(mut file) = open_regular(&path, raw, "fs.patch", true)? else {
            return call_error(format!("fs.patch requires an existing file: {raw}"));
        };
        let mut original = String::new();
        file.read_to_string(&mut original)
            .map_err(|error| io_error("cannot read", &path, error))?;
        if options
            .expected
            .as_ref()
            .is_some_and(|expected| expected != &original)
        {
            return call_error(format!(
                "fs.patch conflict: {raw} changed since it was read"
            ));
        }
        let mut ranges = Vec::with_capacity(edits.len());
        for edit in &edits {
            if edit.old_text.is_empty() {
                return call_error("fs.patch oldText must not be empty");
            }
            let starts = occurrence_starts(&original, &edit.old_text);
            if starts.len() != 1 {
                return call_error(format!(
                    "fs.patch requires oldText to occur exactly once in {raw}; found {}",
                    starts.len()
                ));
            }
            let start = starts[0];
            ranges.push((start, start + edit.old_text.len(), edit.new_text.as_str()));
        }
        ranges.sort_unstable_by_key(|range| range.0);
        for pair in ranges.windows(2) {
            if pair[1].0 < pair[0].1 {
                return call_error("fs.patch edits overlap");
            }
        }
        let mut patched = original.clone();
        for (start, end, replacement) in ranges.iter().rev() {
            patched.replace_range(*start..*end, replacement);
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|error| io_error("cannot seek", &path, error))?;
        let mut current = String::new();
        file.read_to_string(&mut current)
            .map_err(|error| io_error("cannot read", &path, error))?;
        if current != original {
            return call_error(format!("fs.patch conflict: {raw} changed while patching"));
        }
        let metadata = file
            .metadata()
            .map_err(|error| io_error("cannot inspect", &path, error))?;
        if !metadata.file_type().is_file() || metadata.nlink() > 1 {
            return call_error(format!("fs.patch refuses changed file type: {raw}"));
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|error| io_error("cannot seek", &path, error))?;
        file.set_len(0)
            .map_err(|error| io_error("cannot truncate", &path, error))?;
        file.write_all(patched.as_bytes())
            .map_err(|error| io_error("cannot write", &path, error))?;
        Ok(json!({
            "path": shown_path(worker.history, &path)?,
            "edits": edits.len(),
            "bytes": patched.len()
        }))
    })
}

fn occurrence_starts(text: &str, needle: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut offset = 0;
    while let Some(found) = text[offset..].find(needle) {
        let start = offset + found;
        starts.push(start);
        let Some(ch) = text[start..].chars().next() else {
            break;
        };
        offset = start + ch.len_utf8();
    }
    starts
}

fn search_options(
    worker: &Worker,
    args: &[Value],
    method: &str,
) -> Result<(PathBuf, SearchOptions, usize)> {
    let options: SearchOptions = options(args, 1, method)?;
    let path = scoped_path(worker.history, options.path.as_deref().unwrap_or("."))?;
    let limit = limit(options.limit, 100, MAX_SEARCH_LIMIT, method)?;
    Ok((path, options, limit))
}

pub(super) fn search_text(worker: &Worker, args: &[Value]) -> Result<Value> {
    let query = required_string(args, 0, "search.text")?;
    if query.is_empty() {
        return call_error("search.text query must not be empty");
    }
    let (root, options, limit) = search_options(worker, args, "search.text")?;
    let mut command = vec![
        "--no-config".into(),
        "--json".into(),
        "--fixed-strings".into(),
        "--no-heading".into(),
        "--color=never".into(),
    ];
    if let Some(glob) = &options.glob {
        if glob.is_empty() {
            return call_error("search.text glob must not be empty");
        }
        command.push("--glob".into());
        command.push(glob.clone());
    }
    command.push("--".into());
    command.push(query.into());
    command.push(
        root.to_str()
            .ok_or_else(|| CallError("search path is not UTF-8".into()))?
            .into(),
    );
    let capture = capture(worker, "rg", &command, SEARCH_SCAN_BYTES)?;
    if capture.code != 0 && capture.code != 1 {
        return call_error(format!("search.text failed: {}", capture.stderr.trim()));
    }
    let mut matches = Vec::new();
    let mut truncated = capture.truncated;
    for line in capture.stdout.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if event["type"] != "match" {
            continue;
        }
        if matches.len() == limit {
            truncated = true;
            break;
        }
        let Some(path) = event["data"]["path"]["text"].as_str() else {
            continue;
        };
        let Some(line_number) = event["data"]["line_number"].as_u64() else {
            continue;
        };
        let mut text = event["data"]["lines"]["text"]
            .as_str()
            .unwrap_or_default()
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        if text.len() > 400 {
            text = text.chars().take(400).collect();
            truncated = true;
        }
        let column = event["data"]["submatches"][0]["start"]
            .as_u64()
            .unwrap_or(0)
            + 1;
        let path = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            worker.history.workspace.join(path)
        };
        matches.push(json!({
            "path": shown_path(worker.history, &path)?,
            "line": line_number,
            "column": column,
            "text": text
        }));
    }
    Ok(json!({"matches": matches, "truncated": truncated}))
}

pub(super) fn search_files(worker: &Worker, args: &[Value]) -> Result<Value> {
    let pattern = required_string(args, 0, "search.files")?;
    if pattern.is_empty() {
        return call_error("search.files pattern must not be empty");
    }
    let (root, _, limit) = search_options(worker, args, "search.files")?;
    let command = vec![
        "--no-config".into(),
        "--files".into(),
        "--null".into(),
        "--glob".into(),
        pattern.into(),
        "--".into(),
        root.to_str()
            .ok_or_else(|| CallError("search path is not UTF-8".into()))?
            .into(),
    ];
    let capture = capture(worker, "rg", &command, SEARCH_SCAN_BYTES)?;
    if capture.code != 0 && capture.code != 1 {
        return call_error(format!("search.files failed: {}", capture.stderr.trim()));
    }
    let mut paths: Vec<&str> = capture.stdout.split('\0').collect();
    if capture.truncated && !capture.stdout.ends_with('\0') {
        paths.pop();
    }
    let mut files = Vec::new();
    let mut truncated = capture.truncated;
    for path in paths.into_iter().filter(|path| !path.is_empty()) {
        if files.len() == limit {
            truncated = true;
            break;
        }
        let path = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            worker.history.workspace.join(path)
        };
        files.push(shown_path(worker.history, &path)?);
    }
    Ok(json!({"files": files, "truncated": truncated}))
}

pub(super) fn git_status(worker: &Worker) -> Result<Value> {
    git_root(worker)?;
    let capture = capture(
        worker,
        "git",
        &[
            "--no-pager".into(),
            "-c".into(),
            "core.quotePath=false".into(),
            "-c".into(),
            "color.ui=false".into(),
            "status".into(),
            "--short".into(),
            "--branch".into(),
            "--untracked-files=all".into(),
        ],
        MAX_OUTPUT_BYTES,
    )?;
    if capture.code != 0 {
        return call_error(format!("git.status failed: {}", capture.stderr.trim()));
    }
    Ok(json!({"text": capture.stdout, "truncated": capture.truncated}))
}

pub(super) fn git_diff(worker: &Worker, args: &[Value]) -> Result<Value> {
    git_root(worker)?;
    let options: DiffOptions = options(args, 0, "git.diff")?;
    let mut command = vec![
        "--no-pager".into(),
        "-c".into(),
        "core.quotePath=false".into(),
        "-c".into(),
        "color.ui=false".into(),
        "diff".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
        "--no-color".into(),
        "--".into(),
    ];
    if let Some(path) = &options.path {
        let path = scoped_path(worker.history, path)?;
        command.push(
            path.to_str()
                .ok_or_else(|| CallError("git.diff path is not UTF-8".into()))?
                .into(),
        );
    }
    let capture = capture(worker, "git", &command, MAX_OUTPUT_BYTES)?;
    if capture.code != 0 {
        return call_error(format!("git.diff failed: {}", capture.stderr.trim()));
    }
    Ok(json!({"text": capture.stdout, "truncated": capture.truncated}))
}

fn git_root(worker: &Worker) -> Result<PathBuf> {
    let capture = capture(
        worker,
        "git",
        &["rev-parse".into(), "--show-toplevel".into()],
        4096,
    )?;
    if capture.code != 0 {
        return call_error(format!(
            "git repository unavailable: {}",
            capture.stderr.trim()
        ));
    }
    let root = fs::canonicalize(capture.stdout.trim()).map_err(|error| {
        Box::new(CallError(format!("cannot access git repository: {error}")))
            as Box<dyn std::error::Error>
    })?;
    if !root.starts_with(&worker.history.workspace) {
        return call_error("git repository is outside the workspace");
    }
    Ok(root)
}

fn capture(worker: &Worker, program: &str, args: &[String], limit: usize) -> Result<Capture> {
    worker.cancellation.check()?;
    let mut command = command(program, worker.options, worker.env_references);
    if program == "git" {
        command
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ATTR_NOSYSTEM", "1");
    }
    let mut child = command
        .args(args)
        .process_group(worker.group)
        .current_dir(&worker.history.workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            Box::new(CallError(format!("cannot start {program}: {error}")))
                as Box<dyn std::error::Error>
        })?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| CallError(format!("{program} stdout unavailable")))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| CallError(format!("{program} stderr unavailable")))?;
    let read_stdout = thread::spawn(move || read_limited(stdout, limit));
    let read_stderr = thread::spawn(move || read_limited(stderr, limit));
    let status = child.wait().map_err(|error| {
        Box::new(CallError(format!("cannot wait for {program}: {error}")))
            as Box<dyn std::error::Error>
    })?;
    let (stdout, stdout_truncated) = read_stdout
        .join()
        .map_err(|_| CallError(format!("{program} stdout reader failed")))?
        .map_err(|error| CallError(format!("cannot read {program} stdout: {error}")))?;
    let (stderr, stderr_truncated) = read_stderr
        .join()
        .map_err(|_| CallError(format!("{program} stderr reader failed")))?
        .map_err(|error| CallError(format!("cannot read {program} stderr: {error}")))?;
    worker.cancellation.check()?;
    Ok(Capture {
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        code: exit_code(status),
        truncated: stdout_truncated || stderr_truncated,
    })
}

fn read_limited(mut reader: impl Read, limit: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let mut kept = Vec::with_capacity(limit.min(8192));
    let mut buffer = [0u8; 8192];
    let mut truncated = false;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let room = limit.saturating_sub(kept.len());
        let copied = room.min(read);
        kept.extend_from_slice(&buffer[..copied]);
        if copied < read {
            truncated = true;
        }
    }
    Ok((kept, truncated))
}
