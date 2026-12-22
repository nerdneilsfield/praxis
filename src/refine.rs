use crate::Result;
#[cfg(feature = "local")]
use crate::cancel::Cancellation;
#[cfg(feature = "local")]
use serde_json::Value;
#[cfg(feature = "local")]
use std::{
    fs,
    io::{self, ErrorKind},
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
};

#[cfg(feature = "local")]
/// A file the model asked for, with the full text it wants on disk.
pub(crate) struct Patch {
    pub path: String,
    pub content: String,
}

#[cfg(feature = "local")]
pub(crate) enum Outcome {
    Applied,
    Rejected,
    Unchanged,
}

/// Decides, one file at a time, whether a shown diff may be written, and
/// whether a program may leave the sandbox.
pub trait Approver {
    fn confirm(&mut self, path: &str, diff: &str) -> Result<bool>;

    /// Whether one program may run once outside the sandbox. Where nobody
    /// can be asked, it may not.
    fn escalate(&mut self, _python: bool, _code: &str, _justification: &str) -> Result<bool> {
        Ok(false)
    }
}

/// Outcome of parsing a batch confirmation line (`[y/N/a(all)/q(quit)]`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BatchAnswer {
    Yes,
    No,
    All,
    Quit,
}

/// Parse one line of input for a batch confirmation prompt. Control characters
/// (including `\r`) always reject the prompt.
pub fn parse_batch_answer(line: &str) -> BatchAnswer {
    let line = line.strip_suffix('\n').unwrap_or(line);
    if line.chars().any(char::is_control) {
        return BatchAnswer::No;
    }
    let line = line.trim();
    if line.eq_ignore_ascii_case("y") || line.eq_ignore_ascii_case("yes") {
        BatchAnswer::Yes
    } else if line.eq_ignore_ascii_case("a") || line.eq_ignore_ascii_case("all") {
        BatchAnswer::All
    } else if line.eq_ignore_ascii_case("q") || line.eq_ignore_ascii_case("quit") {
        BatchAnswer::Quit
    } else {
        BatchAnswer::No
    }
}

/// Only a literal yes on its own line accepts a diff. Anything else, including
/// a line that carries control characters, leaves the file untouched.
pub fn accept_answer(line: &str) -> bool {
    matches!(parse_batch_answer(line), BatchAnswer::Yes)
}

#[cfg(feature = "local")]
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
#[cfg(feature = "local")]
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
/// traversal, no AGENTS.md, and nothing that is a symbolic link or special file.
#[cfg(feature = "local")]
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

/// A regular file, or a name that does not exist.
#[cfg(feature = "local")]
pub(crate) fn plain(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("refine refused {}: symlink", path.display()).into())
        }
        Ok(meta) if !meta.is_file() => {
            Err(format!("refine refused {}: not a regular file", path.display()).into())
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display()).into()),
    }
}

#[cfg(feature = "local")]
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
#[cfg(feature = "local")]
pub(crate) fn apply(
    root: &Path,
    dir: &Path,
    patch: &Patch,
    approver: &mut impl Approver,
    cancellation: &Cancellation,
) -> Result<Outcome> {
    apply_one(
        || target(root, dir, &patch.path),
        patch,
        approver,
        cancellation,
        false,
    )
}

#[cfg(feature = "local")]
fn apply_one(
    resolve: impl Fn() -> Result<PathBuf>,
    patch: &Patch,
    approver: &mut impl Approver,
    cancellation: &Cancellation,
    executable_shebang: bool,
) -> Result<Outcome> {
    loop {
        cancellation.check()?;
        let path = resolve()?;
        let shown = read(&path)?;
        if shown == patch.content {
            return Ok(Outcome::Unchanged);
        }
        if !approver.confirm(&patch.path, &diff(&shown, &patch.content))? {
            return Ok(Outcome::Rejected);
        }
        cancellation.check()?;
        let path = resolve()?;
        if read(&path)? != shown {
            continue;
        }
        let written = cancellation.while_running(|| {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let path = resolve()?;
            if read(&path)? != shown {
                return Ok(false);
            }
            // Replace the file whole, so an interrupted write leaves the old
            // text. The umask decides the mode of a new file and which
            // execute bits a script gains.
            let executable = executable_shebang && patch.content.starts_with("#!");
            let mut file = tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(if executable {
                    0o777
                } else {
                    0o666
                }))
                .tempfile_in(path.parent().ok_or("refine target has no parent")?)?;
            io::Write::write_all(&mut file, patch.content.as_bytes())?;
            if let Ok(existing) = fs::metadata(&path) {
                let created = file.as_file().metadata()?.permissions().mode();
                file.as_file().set_permissions(fs::Permissions::from_mode(
                    existing.permissions().mode() | (created & 0o111),
                ))?;
            }
            file.persist(&path).map_err(|error| error.error)?;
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
#[cfg(feature = "local")]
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

/// The line with control characters and bidi overrides written as escapes,
/// so that shown text cannot move the cursor or reorder what is on screen.
pub(crate) fn visible(line: &str) -> String {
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
#[cfg(feature = "local")]
pub(crate) fn instruction(root: &Path, scope: &str, dir: &Path) -> Result<String> {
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
    Ok(out)
}

/// Resolve one proposed relative file path for distill under `dir`. Allows
/// ordinary scripts and nested files such as `.agents/skills/<name>/SKILL.md`
/// or `<skill-name>/SKILL.md`, while refusing traversal, `.git`, `AGENTS.md`,
/// links and non-regular files.
#[cfg(feature = "local")]
fn distill_target(dir: &Path, relative: &str) -> Result<PathBuf> {
    if relative.is_empty() || relative.chars().any(char::is_control) {
        return Err(format!("distill refused '{relative}': invalid path").into());
    }
    let mut parts = Path::new(relative).components().peekable();
    if parts.peek().is_none() {
        return Err(format!("distill refused '{relative}': invalid path").into());
    }
    let mut last = None;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(format!("distill refused '{relative}': must be a relative path").into());
        };
        if name
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(".git"))
        {
            return Err(format!("distill refused '{relative}': .git is protected").into());
        }
        last = Some(name);
    }
    if last
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("AGENTS.md"))
    {
        return Err(format!("distill refused '{relative}': AGENTS.md is protected").into());
    }
    let path = dir.join(relative);
    if let Some(parent) = path.parent() {
        guard(dir, parent)?;
    }
    plain(&path)?;
    Ok(path)
}

/// Built-in distill prompt: asks the model to package reusable work from this
/// session into standalone workspace scripts / project Skills (`global == false`)
/// or global Skills (`global == true`) using the `files` JSON format.
#[cfg(feature = "local")]
pub(crate) fn distill_instruction(goal: &str, global: bool, dir: Option<&Path>) -> String {
    let goal = goal.trim();
    if !global {
        let goal_line = if goal.is_empty() {
            "Distill reusable work from this session into a standalone workspace script or Skill.\n"
                .to_owned()
        } else {
            format!("Distill reusable work from this session for this goal: {goal}\n")
        };
        return format!(
            "{goal_line}\
             Tools are disabled for this turn.\n\
             Reply with one JSON object and no other text:\n\
             {{\"files\":[{{\"path\":\"scripts/example.py\",\"content\":\"<the full file text>\"}}]}}\n\
             Prefer an ordinary standalone script in the workspace (with a shebang when executable, \
             clear inputs, outputs, usage and an example) that runs without Praxis or session history. \
             When a reusable workflow or invocation guide helps future sessions, also propose a project \
             Skill at .agents/skills/<name>/SKILL.md with YAML frontmatter (name and description), \
             inputs, outputs, invocation and example.\n\
             Every path must be relative to the workspace root. Absolute paths, '..', '.git' and \
             AGENTS.md are refused. The host shows every diff to the user and writes only accepted files.\n"
        );
    }
    let target_dir = dir
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "the global skills directory".to_owned());
    let goal_line = if goal.is_empty() {
        format!("Distill reusable work from this session into a global Skill under {target_dir}.\n")
    } else {
        format!(
            "Distill reusable work from this session into a global Skill under {target_dir} for this goal: {goal}\n"
        )
    };
    format!(
        "{goal_line}\
         Tools are disabled for this turn.\n\
         Reply with one JSON object and no other text:\n\
         {{\"files\":[{{\"path\":\"example-skill/SKILL.md\",\"content\":\"<the full file text>\"}}]}}\n\
         Propose a global Skill at <skill-name>/SKILL.md with YAML frontmatter (name and description), \
         inputs, outputs, invocation and example, plus any executable helper scripts in the same skill \
         directory such as <skill-name>/scripts/example.py (with a shebang when executable). \
         Do not prefix paths with '.agents/skills/'.\n\
         Every path must be relative to {target_dir}. Absolute paths, '..', '.git', AGENTS.md and \
         symlinks are refused. The host shows every diff to the user for confirmation before writing.\n"
    )
}

/// Resolve the distill root `dir` under `root`. Allows `dir` itself (such as
/// `~/.config/praxis/skills` -> `~/.agents/skills`) to be a symlink to an
/// existing directory by canonicalizing `dir`, while refusing `..` traversal,
/// `.git`, and symlinks in intermediate directories between `root` and `dir`.
#[cfg(feature = "local")]
fn resolve_distill_root(root: &Path, dir: &Path) -> Result<PathBuf> {
    let relative = dir.strip_prefix(root).map_err(|_| {
        format!(
            "refine refused {}: outside {}",
            dir.display(),
            root.display()
        )
    })?;
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return Err(format!("refine refused {}: not a plain directory", dir.display()).into());
        };
        if name
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(".git"))
        {
            return Err(format!("distill refused {}: .git is protected", dir.display()).into());
        }
    }
    if let Some(parent) = dir.parent()
        && parent.starts_with(root)
        && parent != dir
    {
        guard(root, parent)?;
    }
    match fs::symlink_metadata(dir) {
        Ok(_) => {
            let meta =
                fs::metadata(dir).map_err(|e| format!("refine refused {}: {e}", dir.display()))?;
            if !meta.is_dir() {
                return Err(format!("refine refused {}: not a directory", dir.display()).into());
            }
            fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()).into())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(dir.to_path_buf()),
        Err(e) => Err(format!("{}: {e}", dir.display()).into()),
    }
}

/// Validate, preview and write a distill `files` JSON proposal under `dir`
/// (with `root` checked as the trusted ancestor of `dir`).
#[cfg(feature = "local")]
pub(crate) fn apply_distill_in(
    root: &Path,
    dir: &Path,
    text: &str,
    approver: &mut impl Approver,
    cancellation: &Cancellation,
) -> Result<String> {
    cancellation.check()?;
    let base = resolve_distill_root(root, dir)?;
    let patches = parse(text)?;
    for patch in &patches {
        distill_target(&base, &patch.path)?;
    }
    let mut applied = Vec::new();
    let mut rejected = Vec::new();
    for patch in &patches {
        let outcome = apply_one(
            || {
                let base = resolve_distill_root(root, dir)?;
                distill_target(&base, &patch.path)
            },
            patch,
            approver,
            cancellation,
            true,
        )?;
        cancellation.check()?;
        match outcome {
            Outcome::Applied => applied.push(patch.path.clone()),
            Outcome::Rejected => rejected.push(patch.path.clone()),
            Outcome::Unchanged => {}
        }
    }
    let mut report = format!("distill in {}", dir.display());
    for name in &applied {
        report.push_str(&format!("\napplied {name}"));
    }
    for name in &rejected {
        report.push_str(&format!("\nrejected {name}"));
    }
    if report.lines().count() == 1 {
        report.push_str("\nnothing to write");
    }
    Ok(report)
}

/// Validate, preview and write a distill `files` JSON proposal under `root`.
/// Every path is validated before any diff is shown; missing parent directories
/// are created only after acceptance, and files starting with `#!` are marked
/// executable.
#[cfg(feature = "local")]
#[allow(dead_code)]
pub(crate) fn apply_distill(
    root: &Path,
    text: &str,
    approver: &mut impl Approver,
    cancellation: &Cancellation,
) -> Result<String> {
    apply_distill_in(root, root, text, approver, cancellation)
}

#[cfg(all(test, feature = "local"))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct FixedApprover {
        accept: bool,
        seen: Vec<(String, String)>,
    }

    impl Approver for FixedApprover {
        fn confirm(&mut self, path: &str, diff: &str) -> Result<bool> {
            self.seen.push((path.to_owned(), diff.to_owned()));
            Ok(self.accept)
        }
    }

    #[test]
    fn distill_instruction_includes_goal_and_json_contract() {
        let prompt = distill_instruction("export stereo calibration check", false, None);
        assert!(prompt.contains("export stereo calibration check"));
        assert!(prompt.contains("\"files\""));
        assert!(prompt.contains(".agents/skills/<name>/SKILL.md"));

        let global_dir = Path::new("/tmp/praxis-cfg/skills");
        let global_prompt = distill_instruction("release checklist", true, Some(global_dir));
        assert!(global_prompt.contains("release checklist"));
        assert!(global_prompt.contains("/tmp/praxis-cfg/skills"));
        assert!(global_prompt.contains("<skill-name>/SKILL.md"));
        assert!(global_prompt.contains("Do not prefix paths with '.agents/skills/'"));
    }

    #[test]
    fn apply_distill_in_global_skills_is_discovered_and_rejects_traversal_and_symlinks()
    -> Result<()> {
        let cfg_dir = tempfile::tempdir()?;
        let skills_dir = cfg_dir.path().join("skills");
        let proposal = serde_json::json!({
            "files": [
                {
                    "path": "global-deploy/SKILL.md",
                    "content": "---\nname: global-deploy\ndescription: Global deploy helper\n---\n\nRun `scripts/deploy.sh`.\n"
                },
                {
                    "path": "global-deploy/scripts/deploy.sh",
                    "content": "#!/bin/sh\necho deploy\n"
                }
            ]
        })
        .to_string();

        let mut approver = FixedApprover {
            accept: true,
            seen: Vec::new(),
        };
        let report = apply_distill_in(
            cfg_dir.path(),
            &skills_dir,
            &proposal,
            &mut approver,
            &Cancellation::new(),
        )?;
        assert!(
            report.contains("applied global-deploy/SKILL.md"),
            "{report}"
        );
        assert!(
            report.contains("applied global-deploy/scripts/deploy.sh"),
            "{report}"
        );

        let script = skills_dir.join("global-deploy/scripts/deploy.sh");
        assert_ne!(fs::metadata(&script)?.permissions().mode() & 0o111, 0);

        let workspace = tempfile::tempdir()?;
        let state_dir = tempfile::tempdir()?;
        let config_path = cfg_dir.path().join("config.toml");
        fs::write(&config_path, "")?;
        let mut config = crate::config::Config::load(crate::config::Options {
            workspace: Some(workspace.path().to_path_buf()),
            config: Some(config_path),
            state_dir: Some(state_dir.path().to_path_buf()),
            ..Default::default()
        })?;
        config.project_trusted = false;
        let listed = crate::skills::Skills::from_config(&config).list();
        assert!(
            listed
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["name"] == "global-deploy" && item["scope"] == "global"),
            "{listed}"
        );

        let outside = tempfile::tempdir()?;
        symlink(outside.path(), skills_dir.join("linked-skill"))?;
        for bad in [
            "../escape/SKILL.md",
            "/tmp/abs/SKILL.md",
            ".git/config",
            "AGENTS.md",
            "linked-skill/SKILL.md",
        ] {
            let bad_proposal = serde_json::json!({
                "files": [{"path": bad, "content": "x"}]
            })
            .to_string();
            let mut check = FixedApprover {
                accept: true,
                seen: Vec::new(),
            };
            let err = apply_distill_in(
                cfg_dir.path(),
                &skills_dir,
                &bad_proposal,
                &mut check,
                &Cancellation::new(),
            )
            .unwrap_err();
            assert!(
                check.seen.is_empty(),
                "path {bad} should be refused before confirmation ({err})"
            );
        }

        let symlinked_cfg = tempfile::tempdir()?;
        symlink(outside.path(), symlinked_cfg.path().join("skills"))?;
        let ok_proposal = serde_json::json!({
            "files": [{"path": "s/SKILL.md", "content": "---\nname: s\ndescription: d\n---\n"}]
        })
        .to_string();
        let mut check = FixedApprover {
            accept: true,
            seen: Vec::new(),
        };
        let report = apply_distill_in(
            symlinked_cfg.path(),
            &symlinked_cfg.path().join("skills"),
            &ok_proposal,
            &mut check,
            &Cancellation::new(),
        )?;
        assert!(report.contains("applied s/SKILL.md"), "{report}");
        assert_eq!(check.seen.len(), 1);
        assert!(outside.path().join("s/SKILL.md").is_file());

        // Traversal and nested symlinks inside a symlinked skills root remain refused.
        symlink(outside.path(), outside.path().join("nested-link"))?;
        for bad in [
            "../escape/SKILL.md",
            ".git/config",
            "AGENTS.md",
            "nested-link/SKILL.md",
        ] {
            let bad_proposal = serde_json::json!({
                "files": [{"path": bad, "content": "x"}]
            })
            .to_string();
            let mut check = FixedApprover {
                accept: true,
                seen: Vec::new(),
            };
            assert!(
                apply_distill_in(
                    symlinked_cfg.path(),
                    &symlinked_cfg.path().join("skills"),
                    &bad_proposal,
                    &mut check,
                    &Cancellation::new(),
                )
                .is_err(),
                "{bad} should be refused"
            );
            assert!(check.seen.is_empty(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn apply_distill_writes_script_and_skill_and_respects_rejection() -> Result<()> {
        let root = tempfile::tempdir()?;
        let proposal = serde_json::json!({
            "files": [
                {
                    "path": "scripts/cal_check.sh",
                    "content": "#!/bin/sh\necho ok\n"
                },
                {
                    "path": ".agents/skills/cal-check/SKILL.md",
                    "content": "---\nname: cal-check\ndescription: Run calibration check\n---\n\nRun `./scripts/cal_check.sh`.\n"
                }
            ]
        })
        .to_string();

        let mut reject = FixedApprover {
            accept: false,
            seen: Vec::new(),
        };
        let cancel = Cancellation::new();
        let report = apply_distill(root.path(), &proposal, &mut reject, &cancel)?;
        assert!(report.contains("rejected scripts/cal_check.sh"), "{report}");
        assert!(
            report.contains("rejected .agents/skills/cal-check/SKILL.md"),
            "{report}"
        );
        assert!(!root.path().join("scripts").exists());
        assert!(!root.path().join(".agents").exists());
        assert_eq!(reject.seen.len(), 2);

        let mut accept = FixedApprover {
            accept: true,
            seen: Vec::new(),
        };
        let report = apply_distill(root.path(), &proposal, &mut accept, &cancel)?;
        assert!(report.contains("applied scripts/cal_check.sh"), "{report}");
        assert!(
            report.contains("applied .agents/skills/cal-check/SKILL.md"),
            "{report}"
        );
        let script = root.path().join("scripts/cal_check.sh");
        assert_eq!(fs::read_to_string(&script)?, "#!/bin/sh\necho ok\n");
        assert_ne!(fs::metadata(&script)?.permissions().mode() & 0o111, 0);
        let skill = root.path().join(".agents/skills/cal-check/SKILL.md");
        assert!(fs::read_to_string(&skill)?.contains("name: cal-check"));
        assert_eq!(fs::metadata(&skill)?.permissions().mode() & 0o111, 0);
        Ok(())
    }

    #[test]
    fn apply_distill_refuses_unsafe_paths_and_cancelled_turns() -> Result<()> {
        let root = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        symlink(outside.path(), root.path().join("linked"))?;

        for bad in [
            "../escape.sh",
            "/tmp/abs.sh",
            ".git/hooks/pre-commit",
            ".GIT/hooks/post-checkout",
            "AGENTS.md",
            "sub/agents.md",
            "linked/out.sh",
        ] {
            let proposal = serde_json::json!({
                "files": [{"path": bad, "content": "x"}]
            })
            .to_string();
            let mut approver = FixedApprover {
                accept: true,
                seen: Vec::new(),
            };
            let err = apply_distill(root.path(), &proposal, &mut approver, &Cancellation::new())
                .unwrap_err();
            assert!(
                approver.seen.is_empty(),
                "path {bad} should be refused before confirmation ({err})"
            );
        }

        let cancel = Cancellation::new();
        assert!(cancel.cancel());
        let proposal = serde_json::json!({
            "files": [{"path": "scripts/ok.sh", "content": "#!/bin/sh\n"}]
        })
        .to_string();
        let mut approver = FixedApprover {
            accept: true,
            seen: Vec::new(),
        };
        let err = apply_distill(root.path(), &proposal, &mut approver, &cancel).unwrap_err();
        assert!(err.to_string().contains("cancelled"), "{err}");
        assert!(!root.path().join("scripts/ok.sh").exists());
        Ok(())
    }

    #[test]
    fn proposals_may_be_fenced_and_names_stay_inside_the_memory_directory() -> Result<()> {
        let body = r#"{"files":[{"path":"MEMORY.md","content":"a\n```\nb"}]}"#;
        for text in [
            body.to_owned(),
            format!("```json\n{body}\n```"),
            format!("```\n{body}\n```"),
        ] {
            let patches = parse(&text)?;
            assert_eq!(patches.len(), 1, "{text}");
            assert_eq!(patches[0].content, "a\n```\nb");
        }
        assert!(parse(r#"{"files":[{"path":"MEMORY.md"}]}"#).is_err());
        assert!(parse("here is the patch").is_err());

        let root = tempfile::tempdir()?;
        let dir = root.path().join("memories");
        for bad in ["agents.md", "Agents.MD", "../x.md", "sub/x.md", "x.txt", ""] {
            assert!(target(root.path(), &dir, bad).is_err(), "{bad}");
        }
        assert_eq!(target(root.path(), &dir, "topic.MD")?, dir.join("topic.MD"));

        fs::create_dir_all(&dir)?;
        let shared = root.path().join("shared.md");
        fs::write(&shared, "shared")?;
        fs::hard_link(&shared, dir.join("topic.MD"))?;
        assert_eq!(target(root.path(), &dir, "topic.MD")?, dir.join("topic.MD"));
        Ok(())
    }

    #[test]
    fn parse_batch_answer_handles_yes_no_all_quit_and_control_chars() {
        assert_eq!(parse_batch_answer("y\n"), BatchAnswer::Yes);
        assert_eq!(parse_batch_answer("YES"), BatchAnswer::Yes);
        assert_eq!(parse_batch_answer("a\n"), BatchAnswer::All);
        assert_eq!(parse_batch_answer("ALL"), BatchAnswer::All);
        assert_eq!(parse_batch_answer("q\n"), BatchAnswer::Quit);
        assert_eq!(parse_batch_answer("Quit"), BatchAnswer::Quit);
        assert_eq!(parse_batch_answer("n\n"), BatchAnswer::No);
        assert_eq!(parse_batch_answer(""), BatchAnswer::No);
        assert_eq!(parse_batch_answer("a\r\n"), BatchAnswer::No);
        assert_eq!(parse_batch_answer("y\u{1b}[1A"), BatchAnswer::No);
    }
}
