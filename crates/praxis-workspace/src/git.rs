//! Git as the workspace uses it: listing paths without running a program of
//! the repository, and bounded output.
use crate::{Result, snapshot::parent_is_safe};
use std::{
    collections::{BTreeSet, HashSet},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

const MAX_GIT_OUTPUT: usize = 64 * 1024 * 1024;

pub(crate) struct RepositoryPaths {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) ignored: BTreeSet<PathBuf>,
}

pub(crate) fn repository_paths(
    root: &Path,
    safe_dirs: &mut HashSet<PathBuf>,
) -> Result<Option<RepositoryPaths>> {
    let Some(normal) = git_paths(
        root,
        &[
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
    )?
    else {
        return Ok(None);
    };
    let hidden = git_paths(
        root,
        &[
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
            "--",
            ".",
        ],
    )?
    .ok_or("Git ignored-path listing disappeared")?;
    // --exclude-standard already filters untracked files. A tracked file
    // matching an ignore rule still belongs to the snapshot.
    let mut ignored: BTreeSet<PathBuf> = hidden.into_iter().collect();
    let mut paths = BTreeSet::new();
    for path in normal {
        if parent_is_safe(root, &path, safe_dirs)? {
            paths.insert(path);
        } else {
            ignored.insert(path);
        }
    }
    Ok(Some(RepositoryPaths {
        paths: paths.into_iter().collect(),
        ignored,
    }))
}

pub(crate) fn git_paths(root: &Path, args: &[&str]) -> Result<Option<Vec<PathBuf>>> {
    let Some(output) = git(root, args, None)? else {
        return Ok(None);
    };
    if !output.status.success() {
        return Ok(None);
    }
    if output.truncated {
        return Err(format!("undo file list exceeds {MAX_GIT_OUTPUT} bytes").into());
    }
    Ok(Some(
        output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
            .collect(),
    ))
}

pub(crate) fn ignored_paths<'a>(
    root: &Path,
    paths: impl Iterator<Item = &'a str>,
) -> Result<BTreeSet<PathBuf>> {
    let input = paths
        .flat_map(|path| [path.as_bytes(), &[0]].concat())
        .collect::<Vec<_>>();
    if input.is_empty() {
        return Ok(BTreeSet::new());
    }
    let Some(output) = git(
        root,
        &[
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "check-ignore",
            "-z",
            "--stdin",
        ],
        Some(&input),
    )?
    else {
        return Ok(BTreeSet::new());
    };
    if output.status.code() == Some(1) {
        return Ok(BTreeSet::new());
    }
    if output.status.code() == Some(128)
        && String::from_utf8_lossy(&output.stderr).contains("not a git repository")
    {
        return Ok(BTreeSet::new());
    }
    if !output.status.success() || output.truncated {
        return Err(format!(
            "cannot check ignored paths: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
        .collect())
}

pub(crate) struct GitOutput {
    pub(crate) status: std::process::ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) truncated: bool,
}

pub(crate) fn git(root: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Option<GitOutput>> {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // Read while writing: git answers check-ignore input as it goes, so a
    // full stdout pipe would otherwise block both sides.
    let stdout = child.stdout.take().ok_or("git stdout unavailable")?;
    let stderr = child.stderr.take().ok_or("git stderr unavailable")?;
    let stdout = thread::spawn(move || read_limited(stdout, MAX_GIT_OUTPUT));
    let stderr = thread::spawn(move || read_limited(stderr, MAX_GIT_OUTPUT));
    if let Some(input) = input {
        let mut stdin = child.stdin.take().ok_or("git stdin unavailable")?;
        // git may exit before reading, for instance outside a repository. Its
        // exit status and stderr report that.
        match stdin.write_all(input) {
            Err(error) if error.kind() != io::ErrorKind::BrokenPipe => return Err(error.into()),
            _ => {}
        }
    }
    let status = child.wait()?;
    let (stdout, a) = stdout.join().map_err(|_| "git stdout reader failed")??;
    let (stderr, b) = stderr.join().map_err(|_| "git stderr reader failed")??;
    Ok(Some(GitOutput {
        status,
        stdout,
        stderr,
        truncated: a || b,
    }))
}

fn read_limited(mut reader: impl Read, limit: usize) -> io::Result<(Vec<u8>, bool)> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut truncated = false;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let room = limit.saturating_sub(data.len());
        let copied = room.min(read);
        data.extend_from_slice(&buffer[..copied]);
        truncated |= copied < read;
    }
    Ok((data, truncated))
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path, process::Command};

    #[test]
    fn check_ignore_handles_output_larger_than_a_pipe() {
        let root = tempfile::tempdir().unwrap();
        assert!(
            Command::new("git")
                .arg("init")
                .arg("-q")
                .current_dir(root.path())
                .status()
                .unwrap()
                .success()
        );
        fs::write(root.path().join(".gitignore"), "*.txt\n").unwrap();
        let paths: Vec<String> = (0..4000)
            .map(|i| format!("a_directory_name_long_enough_to_fill_pipes/file_{i:05}.txt"))
            .collect();
        let ignored = super::ignored_paths(root.path(), paths.iter().map(String::as_str)).unwrap();
        assert_eq!(ignored.len(), paths.len());
        assert!(ignored.contains(Path::new(&paths[0])));
    }
}
