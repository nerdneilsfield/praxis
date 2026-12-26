//! ACP text files are relative to a pinned workspace directory, even for full access.
use super::AcpPermissions;
use agent_client_protocol::v1::schema::{
    FileSystemCapabilities, ReadTextFileRequest, ReadTextFileResponse, WriteTextFileRequest,
    WriteTextFileResponse,
};
use std::{
    ffi::{CString, OsStr},
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Component, Path, PathBuf},
    sync::Arc,
};

const MAX_BYTES: usize = 8 * 1024 * 1024;

pub(super) struct FileService {
    root: Option<File>,
    workspace: PathBuf,
    permissions: AcpPermissions,
    active: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub capabilities: FileSystemCapabilities,
}

fn access(permissions: &AcpPermissions) -> (bool, bool) {
    match permissions().as_ref().and_then(|p| p.preset()) {
        Some("full-access" | "auto") => (true, true),
        Some("read-only" | "low") => (true, false),
        _ => (false, false),
    }
}

impl FileService {
    pub fn new(
        workspace: &Path,
        permissions: AcpPermissions,
        active: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        let (read, write) = access(&permissions);
        let root = (read
            && workspace.is_absolute()
            && workspace.file_name().is_some()
            && !workspace.components().any(|c| c == Component::ParentDir))
        .then(|| {
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(workspace)
                .ok()
        })
        .flatten();
        let capabilities = FileSystemCapabilities::new()
            .read_text_file(root.is_some())
            .write_text_file(root.is_some() && write);
        Self {
            root,
            workspace: workspace.to_owned(),
            permissions,
            active: Arc::new(active),
            capabilities,
        }
    }

    fn open(&self, session: &str, path: &Path, write: bool) -> io::Result<File> {
        let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
        let root = self.root.as_ref().ok_or_else(denied)?;
        if !(self.active)(session) {
            return Err(denied());
        }
        let (read, writable) = access(&self.permissions);
        if !read || (write && !(self.capabilities.write_text_file && writable)) {
            return Err(denied());
        }
        let relative = path.strip_prefix(&self.workspace).map_err(|_| denied())?;
        if relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(denied());
        }
        let name = relative.file_name().ok_or_else(denied)?;
        let mut parent = root.try_clone()?;
        for component in relative.parent().unwrap().iter() {
            parent = open_child(&parent, component, libc::O_DIRECTORY, write)?;
        }
        let flags = if write {
            libc::O_WRONLY | libc::O_CREAT
        } else {
            libc::O_RDONLY
        };
        let file = open_child(&parent, name, flags, false)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(denied());
        }
        Ok(file)
    }

    pub fn read(&self, req: ReadTextFileRequest) -> io::Result<ReadTextFileResponse> {
        let start = req
            .line
            .unwrap_or(1)
            .checked_sub(1)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let file = self.open(&req.session_id.0, &req.path, false)?;
        let mut text = String::new();
        file.take(MAX_BYTES as u64 + 1).read_to_string(&mut text)?;
        if text.len() > MAX_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if req.line.is_some() || req.limit.is_some() {
            let mut selected = String::new();
            for (index, line) in text
                .lines()
                .skip(start as usize)
                .take(req.limit.unwrap_or(u32::MAX) as usize)
                .enumerate()
            {
                if index > 0 {
                    selected.push('\n');
                }
                selected.push_str(line);
            }
            text = selected;
        }
        Ok(ReadTextFileResponse::new(text))
    }

    pub fn write(&self, req: WriteTextFileRequest) -> io::Result<WriteTextFileResponse> {
        if req.content.len() > MAX_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut file = self.open(&req.session_id.0, &req.path, true)?;
        // Do not truncate until the opened inode has passed the hard-link check.
        file.set_len(0)?;
        file.write_all(req.content.as_bytes())?;
        Ok(WriteTextFileResponse::new())
    }
}

fn open_child(parent: &File, name: &OsStr, flags: libc::c_int, mkdir: bool) -> io::Result<File> {
    let name = CString::new(name.as_bytes())?;
    let dir = parent.as_raw_fd();
    let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOCTTY;
    // SAFETY: the directory and NUL-terminated single component live through both calls.
    let open = || unsafe { libc::openat(dir, name.as_ptr(), flags, 0o600 as libc::c_int) };
    let mut fd = open();
    if fd < 0 && mkdir && io::Error::last_os_error().kind() == io::ErrorKind::NotFound {
        if unsafe { libc::mkdirat(dir, name.as_ptr(), 0o700) } < 0 {
            return Err(io::Error::last_os_error());
        }
        fd = open();
    }
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a fresh descriptor owned by this File.
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Permissions;
    use std::{fs, os::unix::fs::symlink, sync::Mutex};

    #[test]
    fn text_files_require_current_session_and_live_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/file");
        let policy = Arc::new(Mutex::new(Some(Permissions::parse("auto").unwrap())));
        let current = policy.clone();
        let service = FileService::new(
            dir.path(),
            Arc::new(move || current.lock().unwrap().clone()),
            |id| id == "active",
        );
        assert!(service.capabilities.write_text_file);
        let write = |id: &str| {
            service.write(WriteTextFileRequest::new(
                id.to_owned(),
                &path,
                "one\r\n二\nthree",
            ))
        };
        assert!(write("wrong").is_err());
        assert!(!path.exists());
        write("active").unwrap();
        *policy.lock().unwrap() = Some(Permissions::parse("read-only").unwrap());
        assert!(write("active").is_err());
        let read = || {
            service.read(
                ReadTextFileRequest::new("active", &path)
                    .line(2u32)
                    .limit(1u32),
            )
        };
        assert_eq!(read().unwrap().content, "二");
        *policy.lock().unwrap() = None;
        assert!(read().is_err());
        let disabled = FileService::new(dir.path(), Arc::new(|| None), |_| true);
        assert!(!disabled.capabilities.read_text_file && !disabled.capabilities.write_text_file);
    }

    #[test]
    fn workspace_links_and_parent_traversal_cannot_read_or_truncate_outside_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir(&root).unwrap();
        let outside = dir.path().join("outside");
        fs::write(&outside, "original").unwrap();
        symlink(dir.path(), root.join("dir")).unwrap();
        symlink(&outside, root.join("link")).unwrap();
        fs::hard_link(&outside, root.join("hard")).unwrap();
        let service = FileService::new(
            &root,
            Arc::new(|| Some(Permissions::parse("full-access").unwrap())),
            |_| true,
        );
        for path in [
            outside.clone(),
            root.join("../outside"),
            root.join("dir/outside"),
            root.join("link"),
            root.join("hard"),
            PathBuf::from("relative"),
        ] {
            assert!(
                service
                    .read(ReadTextFileRequest::new("active", &path))
                    .is_err()
            );
            assert!(
                service
                    .write(WriteTextFileRequest::new("active", path, "changed"))
                    .is_err()
            );
        }
        assert_eq!(fs::read_to_string(outside).unwrap(), "original");
    }
}
