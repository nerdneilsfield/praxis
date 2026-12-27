//! ACP text files use the current session sandbox.
use super::AcpPermissions;
use agent_client_protocol::v1::schema::{
    FileSystemCapabilities, ReadTextFileRequest, ReadTextFileResponse, WriteTextFileRequest,
    WriteTextFileResponse,
};
use praxis_config::config::SandboxMode;
use std::{
    ffi::{CString, OsStr},
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path, PathBuf},
    sync::Arc,
};

pub(super) struct FileService {
    workspace: PathBuf,
    permissions: AcpPermissions,
    active: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub capabilities: FileSystemCapabilities,
}

impl FileService {
    pub fn new(
        workspace: &Path,
        permissions: AcpPermissions,
        active: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        let enabled = permissions().is_some();
        let capabilities = FileSystemCapabilities::new()
            .read_text_file(enabled)
            .write_text_file(enabled);
        Self {
            workspace: workspace.to_owned(),
            permissions,
            active: Arc::new(active),
            capabilities,
        }
    }

    fn open(&self, session: &str, path: &Path, write: bool) -> io::Result<File> {
        let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
        if !(self.active)(session) {
            return Err(denied());
        }
        let mode = (self.permissions)().ok_or_else(denied)?.sandbox;
        let path = self.workspace.join(path);
        if mode == SandboxMode::Off {
            if write {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                return File::create(path);
            }
            return File::open(path);
        }
        if write && mode == SandboxMode::ReadOnly {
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
        let mut parent = File::open(&self.workspace)?;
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
        if write {
            file.set_len(0)?;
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
        let mut reader = BufReader::new(file);
        for _ in 0..start {
            if reader.skip_until(b'\n')? == 0 {
                break;
            }
        }
        let mut bounded = reader.take(crate::MAX_CLIENT_READ + 1);
        let mut buffer = Vec::new();
        if let Some(limit) = req.limit {
            for _ in 0..limit {
                if bounded.read_until(b'\n', &mut buffer)? == 0 {
                    break;
                }
            }
        } else {
            bounded.read_to_end(&mut buffer)?;
        }
        if bounded.limit() == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ACP text exceeds 6 MiB. Request fewer lines with line and limit.",
            ));
        }
        let text =
            String::from_utf8(buffer).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let text = if req.line.is_none() && req.limit.is_none() {
            text
        } else {
            let mut normalized = text.replace("\r\n", "\n");
            if normalized.ends_with('\n') {
                normalized.pop();
            }
            normalized
        };
        Ok(ReadTextFileResponse::new(text))
    }

    pub fn write(&self, req: WriteTextFileRequest) -> io::Result<WriteTextFileResponse> {
        let mut file = self.open(&req.session_id.0, &req.path, true)?;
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
    use praxis_config::config::Permissions;
    use std::{fs, os::unix::fs::symlink, sync::Mutex};

    #[test]
    fn text_files_require_current_session_and_live_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/file");
        let policy = Arc::new(Mutex::new(Some(Permissions::parse("read-only").unwrap())));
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
        assert!(write("active").is_err());
        *policy.lock().unwrap() = Some(Permissions::parse("full-access").unwrap());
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
        assert_eq!(
            service
                .read(ReadTextFileRequest::new("active", "./new/file"))
                .unwrap()
                .content,
            "one\r\n二\nthree"
        );
        fs::write(&path, vec![b'x'; crate::MAX_CLIENT_READ as usize + 1]).unwrap();
        assert!(
            service
                .read(ReadTextFileRequest::new("active", &path).limit(1u32))
                .is_err()
        );
        assert!(
            service
                .read(ReadTextFileRequest::new("active", &path))
                .is_err()
        );
        fs::write(&path, b"\xff\nselected\n\xff").unwrap();
        assert_eq!(read().unwrap().content, "selected");
        *policy.lock().unwrap() = None;
        assert!(read().is_err());
        let disabled = FileService::new(dir.path(), Arc::new(|| None), |_| true);
        assert!(!disabled.capabilities.read_text_file && !disabled.capabilities.write_text_file);
    }

    #[test]
    fn workspace_boundaries_apply_only_with_sandbox_enabled() {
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
            Arc::new(|| Some(Permissions::parse("auto").unwrap())),
            |_| true,
        );
        for path in [
            outside.clone(),
            root.join("../outside"),
            root.join("dir/outside"),
            root.join("link"),
            root.join("hard"),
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
        assert_eq!(fs::read_to_string(&outside).unwrap(), "original");
        let full = FileService::new(
            &root,
            Arc::new(|| Permissions::parse("full-access").ok()),
            |_| true,
        );
        full.write(WriteTextFileRequest::new("active", "link", "changed"))
            .unwrap();
        assert_eq!(
            full.read(ReadTextFileRequest::new("active", outside))
                .unwrap()
                .content,
            "changed"
        );
    }
}
