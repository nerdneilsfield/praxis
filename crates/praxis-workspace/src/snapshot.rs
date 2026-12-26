//! The versions of a workspace's files, as a turn's snapshot records them.
use crate::{
    Result,
    git::{RepositoryPaths, repository_paths},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    env, fs,
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_FILES: usize = 4096;
const MAX_WORKSPACE_BYTES: usize = 64 * 1024 * 1024;

/// A file's mode and bytes: what every snapshot and restore compares.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Version {
    pub mode: u32,
    pub data: Vec<u8>,
}

/// Files of one workspace scan: the versions kept, and the paths left out.
#[derive(Default)]
pub struct Scan {
    pub included: BTreeMap<String, Version>,
    pub excluded: BTreeSet<PathBuf>,
}

impl Scan {
    pub fn excludes(&self, path: &str) -> bool {
        !self.included.contains_key(path)
            && Path::new(path)
                .ancestors()
                .any(|p| self.excluded.contains(p))
    }
}

pub(crate) fn validate_relative(path: &str) -> Result<()> {
    if path.is_empty() || path.contains(['\0', '\n', '\r']) {
        return Err("undo path is invalid".into());
    }
    let path = Path::new(path);
    if path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        || path.components().any(|part| part.as_os_str() == ".git")
    {
        return Err("undo path is outside the allowed workspace files".into());
    }
    Ok(())
}

pub fn inspect(root: &Path, relative: &Path) -> Result<Option<Version>> {
    validate_relative(relative.to_str().ok_or("undo path is not UTF-8")?)?;
    let mut current = root.to_path_buf();
    let parts: Vec<_> = relative.components().collect();
    for part in &parts[..parts.len().saturating_sub(1)] {
        let Component::Normal(name) = part else {
            return Err("unsafe undo path".into());
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => {
                return Err(format!("undo parent {} is not a directory", current.display()).into());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    current.push(
        parts
            .last()
            .and_then(|part| part.as_os_str().to_str())
            .ok_or("undo file name is not UTF-8")?,
    );
    read_version(&current)
}

fn read_version(path: &Path) -> Result<Option<Version>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let kind = metadata.file_type();
    if kind.is_symlink() {
        return Err(format!("undo refuses symbolic link {}", path.display()).into());
    }
    if !kind.is_file() {
        return Err(format!("undo refuses special file {}", path.display()).into());
    }
    if metadata.len() > MAX_FILE_BYTES as u64 {
        return Err(format!(
            "undo refuses file over {MAX_FILE_BYTES} bytes: {}",
            path.display()
        )
        .into());
    }
    read_checked(path, &metadata).map(Some)
}

fn read_checked(path: &Path, metadata: &fs::Metadata) -> Result<Version> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let opened = file.metadata()?;
    if !opened.file_type().is_file()
        || opened.dev() != metadata.dev()
        || opened.ino() != metadata.ino()
        || opened.len() > MAX_FILE_BYTES as u64
    {
        return Err(format!("undo file changed while it was checked: {}", path.display()).into());
    }
    let mut data = Vec::with_capacity(opened.len() as usize);
    (&mut file)
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > MAX_FILE_BYTES || opened.len() as usize != data.len() {
        return Err(format!("undo file changed while it was read: {}", path.display()).into());
    }
    Ok(Version {
        mode: opened.mode() & 0o7777,
        data,
    })
}

pub fn scan(root: &Path, state: &Path) -> Result<Scan> {
    let home = env::var_os("HOME")
        .and_then(|home| fs::canonicalize(home).ok())
        .filter(|home| home == root);
    if home.is_some() || root == Path::new("/") {
        return Err(
            "undo snapshots are disabled when the workspace is the home directory or root".into(),
        );
    }
    let state = state.strip_prefix(root).ok().map(Path::to_path_buf);
    let mut safe_dirs = HashSet::new();
    let RepositoryPaths { paths, ignored } = match repository_paths(root, &mut safe_dirs)? {
        Some(paths) => paths,
        None => walk_paths(root, state.as_deref(), &mut safe_dirs)?,
    };
    let mut scan = Scan::default();
    let mut total = 0usize;
    for relative in paths {
        let Some(relative) = relative.to_str() else {
            continue;
        };
        if validate_relative(relative).is_err()
            || state
                .as_ref()
                .is_some_and(|state| Path::new(relative).starts_with(state))
        {
            continue;
        }
        let rel_path = Path::new(relative);
        let path = root.join(rel_path);
        let metadata = if parent_is_safe(root, rel_path, &mut safe_dirs)? {
            match fs::symlink_metadata(&path) {
                Ok(metadata) => Some(metadata),
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            }
        } else {
            None
        };
        if scan.included.len() + scan.excluded.len() == MAX_FILES {
            return Err(format!("undo snapshot has more than {MAX_FILES} files").into());
        }
        let Some(metadata) = metadata else {
            scan.excluded.insert(relative.into());
            continue;
        };
        if !metadata.file_type().is_file() || metadata.len() > MAX_FILE_BYTES as u64 {
            scan.excluded.insert(relative.into());
            continue;
        }
        // A file the user cannot read is left out like any other unsupported file.
        let version = match read_checked(&path, &metadata) {
            Ok(version) => version,
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|error| error.kind() == io::ErrorKind::PermissionDenied) =>
            {
                scan.excluded.insert(relative.into());
                continue;
            }
            Err(error) => return Err(error),
        };
        total = total.saturating_add(version.data.len());
        if total > MAX_WORKSPACE_BYTES {
            return Err(format!(
                "undo snapshot exceeds the {MAX_WORKSPACE_BYTES}-byte workspace limit"
            )
            .into());
        }
        scan.included.insert(relative.to_owned(), version);
    }
    scan.excluded.extend(ignored);
    Ok(scan)
}

pub(crate) fn parent_is_safe(
    root: &Path,
    relative: &Path,
    safe_dirs: &mut HashSet<PathBuf>,
) -> Result<bool> {
    let mut current = root.to_path_buf();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            break;
        }
        let Component::Normal(name) = part else {
            return Ok(false);
        };
        current.push(name);
        if safe_dirs.contains(&current) {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_dir() => {
                safe_dirs.insert(current.clone());
            }
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(true)
}

fn walk_paths(
    root: &Path,
    state: Option<&Path>,
    safe_dirs: &mut HashSet<PathBuf>,
) -> Result<RepositoryPaths> {
    let mut ignored = BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    let mut paths = Vec::new();
    while let Some(directory) = pending.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => continue,
            Err(error) => return Err(error.into()),
        };
        let mut entries: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
        entries.sort();
        for path in entries {
            let relative = path.strip_prefix(root)?;
            if state.is_some_and(|state| relative.starts_with(state))
                || relative.components().any(|part| part.as_os_str() == ".git")
            {
                continue;
            }
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if metadata.file_type().is_dir() {
                safe_dirs.insert(path.clone());
                if path.join(".git").exists()
                    && let Some(repo) = repository_paths(&path, safe_dirs)?
                {
                    paths.extend(repo.paths.into_iter().map(|p| relative.join(p)));
                    ignored.extend(repo.ignored.into_iter().map(|p| relative.join(p)));
                } else {
                    pending.push(path);
                }
            } else {
                paths.push(relative.to_path_buf());
                if paths.len() > MAX_FILES {
                    return Err(format!("undo snapshot has more than {MAX_FILES} files").into());
                }
            }
        }
    }
    Ok(RepositoryPaths { paths, ignored })
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    #[test]
    fn an_unreadable_file_is_left_out_of_the_snapshot() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("kept"), "a").unwrap();
        let locked = root.path().join("locked");
        fs::write(&locked, "b").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let scan = super::scan(root.path(), &root.path().join("state")).unwrap();
        assert!(scan.included.contains_key("kept"));
        assert!(scan.excluded.contains(Path::new("locked")));
    }

    #[test]
    fn hard_links_are_included_while_symlinks_remain_excluded() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.txt");
        let hard = root.path().join("hard.txt");
        let link = root.path().join("sym.txt");
        fs::write(&source, "shared").unwrap();
        fs::hard_link(&source, &hard).unwrap();
        std::os::unix::fs::symlink(&source, &link).unwrap();

        let scan = super::scan(root.path(), &root.path().join("state")).unwrap();
        assert!(scan.included.contains_key("source.txt"));
        assert!(scan.included.contains_key("hard.txt"));
        assert!(scan.excluded.contains(Path::new("sym.txt")));
        assert!(super::read_version(&hard).unwrap().is_some());
        assert!(super::read_version(&link).is_err());
    }
}
