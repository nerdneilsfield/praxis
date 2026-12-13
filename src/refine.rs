use crate::{Result, cancel::Cancellation};
use serde_json::Value;
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

/// A file the model asked for, with the full text it wants on disk.
pub(crate) struct Patch {
    pub path: String,
    pub content: String,
}

pub(crate) enum Outcome {
    Applied,
    Rejected,
    Unchanged,
}

/// Decides, one file at a time, whether a shown diff may be written.
pub trait Approver {
    fn confirm(&mut self, path: &str, diff: &str) -> Result<bool>;
}

/// Only a literal yes on its own line accepts a diff. Anything else, including
/// a line that carries control characters, leaves the file untouched.
pub fn accept_answer(line: &str) -> bool {
    let line = line.strip_suffix('\n').unwrap_or(line);
    if line.chars().any(char::is_control) {
        return false;
    }
    let line = line.trim();
    line.eq_ignore_ascii_case("y") || line.eq_ignore_ascii_case("yes")
}

/// The text patch the model proposed, as a list of full file replacements.
pub(crate) fn parse(text: &str) -> Result<Vec<Patch>> {
    let body = text.trim();
    let body = match body.strip_prefix("```") {
        Some(rest) => rest
            .trim_end_matches("```")
            .trim_start_matches("json")
            .trim(),
        None => body,
    };
    let value: Value =
        serde_json::from_str(body).map_err(|e| format!("refine proposal is not JSON: {e}"))?;
    let files = value
        .get("files")
        .and_then(Value::as_array)
        .ok_or("refine proposal needs a files array")?;
    files
        .iter()
        .map(|file| {
            Ok(Patch {
                path: file
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or("every proposed file needs a string path")?
                    .to_owned(),
                content: file
                    .get("content")
                    .and_then(Value::as_str)
                    .ok_or("every proposed file needs a string content")?
                    .to_owned(),
            })
        })
        .collect()
}

/// Every component of the memory directory below the trusted root must be a
/// real directory, or not exist yet. A link anywhere on the way would let a
/// write leave the memory directory, so it is refused. The root itself is
/// taken as given: system aliases such as /var are not this check's concern.
pub(crate) fn guard(root: &Path, dir: &Path) -> Result<()> {
    let relative = dir.strip_prefix(root).map_err(|_| {
        format!(
            "refine refused {}: outside {}",
            dir.display(),
            root.display()
        )
    })?;
    let mut current = root.to_path_buf();
    for part in relative.components() {
        let Component::Normal(part) = part else {
            return Err(format!("refine refused {}: not a plain directory", dir.display()).into());
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!("refine refused {}: symlink", current.display()).into());
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(
                    format!("refine refused {}: not a directory", current.display()).into(),
                );
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", current.display()).into()),
        }
    }
    Ok(())
}

/// Resolve one proposed name inside the memory directory. Only a plain
/// Markdown file name of that directory is allowed: no directories, no
/// traversal, no AGENTS.md, and nothing that is a link or shares its inode.
pub(crate) fn target(root: &Path, dir: &Path, name: &str) -> Result<PathBuf> {
    let mut parts = Path::new(name).components();
    if !matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    ) || name.chars().any(char::is_control)
    {
        return Err(
            format!("refine refused '{name}': not a file name in the memory directory").into(),
        );
    }
    if !name.to_ascii_lowercase().ends_with(".md") {
        return Err(format!("refine refused '{name}': only Markdown files are memory").into());
    }
    if name.eq_ignore_ascii_case("AGENTS.md") {
        return Err(format!("refine refused '{name}': AGENTS.md is not memory").into());
    }
    guard(root, dir)?;
    let path = dir.join(name);
    plain(&path)?;
    Ok(path)
}

/// A regular file that nothing else links to, or a name that does not exist.
pub(crate) fn plain(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("refine refused {}: symlink", path.display()).into())
        }
        Ok(meta) if !meta.is_file() => {
            Err(format!("refine refused {}: not a regular file", path.display()).into())
        }
        Ok(meta) if meta.nlink() > 1 => {
            Err(format!("refine refused {}: hard link", path.display()).into())
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display()).into()),
    }
}

fn read(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{}: {e}", path.display()).into()),
    }
}

/// Show one file until the user accepts it against the text that is on disk
/// at that moment. A file that changed after it was shown is shown again and
/// asked again, so a concurrent edit is never overwritten silently. The
/// boundary is checked again after every answer, so a directory replaced by a
/// link while the diff was on screen cannot receive the write. A missing
/// directory is created only now, after the user accepted.
pub(crate) fn apply(
    root: &Path,
    dir: &Path,
    patch: &Patch,
    approver: &mut impl Approver,
    cancellation: &Cancellation,
) -> Result<Outcome> {
    loop {
        cancellation.check()?;
        let path = target(root, dir, &patch.path)?;
        let shown = read(&path)?;
        if shown == patch.content {
            return Ok(Outcome::Unchanged);
        }
        if !approver.confirm(&patch.path, &diff(&shown, &patch.content))? {
            return Ok(Outcome::Rejected);
        }
        cancellation.check()?;
        let path = target(root, dir, &patch.path)?;
        if read(&path)? != shown {
            continue;
        }
        let written = cancellation.while_running(|| {
            fs::create_dir_all(dir)?;
            let path = target(root, dir, &patch.path)?;
            if read(&path)? != shown {
                return Ok(false);
            }
            fs::write(&path, &patch.content)?;
            Ok(true)
        })?;
        if !written {
            continue;
        }
        return Ok(Outcome::Applied);
    }
}

/// The lines that differ between two texts, with every control character
/// escaped so that displayed content cannot imitate the confirmation prompt.
/// Lines are split on the newline itself, so a text that only differs in its
/// final newline still shows a changed line.
pub(crate) fn diff(old: &str, new: &str) -> String {
    let old: Vec<&str> = old.split('\n').collect();
    let new: Vec<&str> = new.split('\n').collect();
    let mut head = 0;
    while head < old.len() && head < new.len() && old[head] == new[head] {
        head += 1;
    }
    let mut tail = 0;
    while tail < old.len() - head
        && tail < new.len() - head
        && old[old.len() - 1 - tail] == new[new.len() - 1 - tail]
    {
        tail += 1;
    }
    let mut out = String::new();
    for line in &old[..head] {
        out.push_str(&format!("  {}\n", visible(line)));
    }
    for line in &old[head..old.len() - tail] {
        out.push_str(&format!("- {}\n", visible(line)));
    }
    for line in &new[head..new.len() - tail] {
        out.push_str(&format!("+ {}\n", visible(line)));
    }
    for line in &old[old.len() - tail..] {
        out.push_str(&format!("  {}\n", visible(line)));
    }
    out
}

fn visible(line: &str) -> String {
    let mut out = String::new();
    for ch in line.chars() {
        if ch.is_control()
            || ('\u{202a}'..='\u{202e}').contains(&ch)
            || ('\u{2066}'..='\u{2069}').contains(&ch)
        {
            out.push_str(&format!("\\u{{{:x}}}", ch as u32));
        } else {
            out.push(ch);
        }
    }
    out
}

/// The built-in refine request: the scope, the rules of the proposal and the
/// current text of the entry file. The directory is not listed; a missing
/// entry file counts as empty. The entry is checked right before it is read,
/// so a link below the memory directory is refused instead of read into the
/// request.
pub(crate) fn instruction(
    root: &Path,
    scope: &str,
    dir: &Path,
    hint: Option<String>,
) -> Result<String> {
    let entry = target(root, dir, "MEMORY.md")?;
    let mut out = format!(
        "Refine the {scope} memory of this session. Tools are disabled for this turn.\n\
         Reply with one JSON object and no other text:\n\
         {{\"files\":[{{\"path\":\"MEMORY.md\",\"content\":\"<the full new text>\"}}]}}\n\
         Every path is a file name inside {}: the entry MEMORY.md or a topic .md file beside it. \
         Subdirectories, other file types and AGENTS.md are refused. The host shows every diff \
         to the user and writes only the files the user accepts.\n",
        dir.display()
    );
    out.push_str(&format!("\n# MEMORY.md\n{}\n", read(&entry)?));
    if let Some(hint) = hint {
        out.push_str(&format!("\n{hint}\n"));
    }
    Ok(out)
}
