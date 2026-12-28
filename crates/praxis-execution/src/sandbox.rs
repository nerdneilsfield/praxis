//! `praxis sandbox`: restrict this process, then run a program in it. The
//! session's interpreters and background processes start through it, so the
//! restriction is in place before the program runs and every child inherits
//! it. Linux uses Landlock for file writes and seccomp for the network; macOS
//! hands the program to `sandbox-exec` with a Seatbelt profile.

use crate::Result;
use praxis_config::config::{Approval, Sandbox, SandboxMode};
use std::{
    env,
    ffi::{OsStr, OsString},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(clap::Args)]
pub struct Args {
    #[arg(long, value_enum, default_value = "workspace-write")]
    mode: SandboxMode,
    /// Allow network access
    #[arg(long)]
    network: bool,
    /// Allow connections to local Unix sockets as well.
    #[arg(long, requires = "network")]
    unix_sockets: bool,
    /// Allow GPU / accelerator access
    #[arg(long)]
    gpu: bool,
    /// Another directory the program may write
    #[arg(long = "writable", value_name = "PATH")]
    writable: Vec<PathBuf>,
    /// The program and its arguments
    #[arg(last = true, required = true)]
    command: Vec<OsString>,
}

/// Restrict this process as `args` says and replace it with the program.
/// Returns only when that fails.
pub fn run(args: Args) -> Result<()> {
    tracing::debug!(
        mode = %args.mode.as_str(),
        network = args.network,
        gpu = args.gpu,
        "applying sandbox"
    );
    let mut command = Command::new(&args.command[0]);
    command.args(&args.command[1..]);
    if args.mode != SandboxMode::Off {
        let mut roots = vec![PathBuf::from("/tmp")];
        roots.extend(env::var_os("TMPDIR").map(PathBuf::from));
        if args.mode == SandboxMode::WorkspaceWrite {
            roots.push(env::current_dir()?);
        }
        roots.extend(args.writable);
        // Seatbelt matches resolved paths, and /tmp is a link on macOS.
        let roots: Vec<PathBuf> = roots
            .iter()
            .filter_map(|root| match root.canonicalize() {
                Ok(canonical) => Some(canonical),
                Err(error) => {
                    tracing::warn!(
                        path = %root.display(),
                        error = %error,
                        "skipping non-canonicalizable writable root"
                    );
                    None
                }
            })
            .collect();
        command = restrict(command, &roots, args.network, args.unix_sockets, args.gpu)
            .inspect_err(|error| {
                tracing::error!(
                    mode = %args.mode.as_str(),
                    error = %error,
                    "sandbox setup failed"
                );
            })?;
    }
    let error = command.exec();
    tracing::error!(
        program = %args.command[0].to_string_lossy(),
        error = %error,
        "sandboxed exec failed"
    );
    Err(format!("{}: {error}", args.command[0].to_string_lossy()).into())
}

#[cfg(target_os = "linux")]
fn gpu_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/dev") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("nvidia") {
                paths.push(entry.path());
            }
        }
    }
    for fixed in ["/dev/dri", "/dev/kfd", "/dev/shm", "/dev/dma_heap"] {
        let path = PathBuf::from(fixed);
        if path.exists() {
            paths.push(path);
        }
    }
    paths
}

#[cfg(target_os = "linux")]
fn restrict(
    command: Command,
    roots: &[PathBuf],
    network: bool,
    unix_sockets: bool,
    gpu: bool,
) -> Result<Command> {
    use landlock::{
        ABI, AccessFs, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetError, RulesetStatus,
        path_beneath_rules,
    };
    // Only writes are handled, so reads stay open everywhere. ABI 3 adds
    // truncate; the device ioctl right of ABI 5 would also stop terminals.
    let abi = ABI::V3;
    let mut created = Ruleset::default()
        .handle_access(AccessFs::from_write(abi))?
        .create()?
        .add_rules(path_beneath_rules(roots, AccessFs::from_write(abi)))?
        .add_rules(path_beneath_rules(["/dev/null"], AccessFs::from_write(abi)))?;
    if gpu {
        let gpu_rules = path_beneath_rules(gpu_paths(), AccessFs::from_write(abi))
            .filter_map(std::result::Result::ok)
            .map(Ok::<_, RulesetError>);
        created = created.add_rules(gpu_rules)?;
    }
    let status = created.restrict_self()?;
    if status.ruleset == RulesetStatus::NotEnforced {
        return Err("this kernel does not enforce Landlock, so the sandbox cannot start; set [sandbox] mode = \"off\" in config.toml to run programs without it".into());
    }
    if !unix_sockets {
        deny_sockets(network)?;
    }
    Ok(command)
}

/// Fail `socket` for Unix sockets always, and for every other family unless
/// the network is allowed. A Unix socket could reach the daemon, which would
/// let the program answer its own escalation, or another local service that
/// starts processes outside the sandbox. `socketpair` stays: it reaches no
/// one, and the host channel uses it. io_uring could open sockets on its own.
#[cfg(target_os = "linux")]
fn deny_sockets(network: bool) -> Result<()> {
    use seccompiler::{
        BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
        SeccompRule,
    };
    let socket = if network {
        vec![SeccompRule::new(vec![SeccompCondition::new(
            0,
            SeccompCmpArgLen::Dword,
            SeccompCmpOp::Eq,
            libc::AF_UNIX as u64,
        )?])?]
    } else {
        Vec::new()
    };
    let rules = [
        (libc::SYS_socket, socket),
        (libc::SYS_io_uring_setup, Vec::new()),
        (libc::SYS_io_uring_enter, Vec::new()),
        (libc::SYS_io_uring_register, Vec::new()),
    ];
    let filter = SeccompFilter::new(
        rules.into_iter().collect(),
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EPERM as u32),
        env::consts::ARCH.try_into()?,
    )?;
    let program: BpfProgram = filter.try_into()?;
    seccompiler::apply_filter(&program)?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn restrict(
    command: Command,
    roots: &[PathBuf],
    network: bool,
    unix_sockets: bool,
    gpu: bool,
) -> Result<Command> {
    const BASE: &str = include_str!("sandbox/seatbelt_base_policy.sbpl");
    const NETWORK: &str = include_str!("sandbox/seatbelt_network_policy.sbpl");
    let mut policy = format!("{BASE}\n(allow file-read*)\n");
    let mut seatbelt = Command::new("/usr/bin/sandbox-exec");
    for (index, root) in roots.iter().enumerate() {
        policy.push_str(&format!(
            "(allow file-write* (subpath (param \"WRITABLE_ROOT_{index}\")))\n"
        ));
        let mut define = OsString::from(format!("-DWRITABLE_ROOT_{index}="));
        define.push(root);
        seatbelt.arg(define);
    }
    if gpu {
        policy.push_str(
            "(allow iokit-open\n\
               (iokit-registry-entry-class \"AGXAccelerator\")\n\
               (iokit-registry-entry-class \"IOAccelerator\")\n\
               (iokit-registry-entry-class \"IOSurfaceRoot\"))\n\
             (allow iokit-get-properties)\n\
             (allow mach-lookup\n\
               (global-name \"com.apple.MTLCompilerService\")\n\
               (global-name \"com.apple.CARenderServer\"))\n",
        );
    }
    if network {
        policy.push_str("(allow network-outbound)\n(allow network-inbound)\n");
        policy.push_str(NETWORK);
        policy.push_str("(allow network-bind)\n");
        if !unix_sockets {
            policy.push_str("(deny network-outbound (remote unix-socket))\n");
        }
    }
    seatbelt
        .arg("-p")
        .arg(policy)
        .arg("--")
        .arg(command.get_program())
        .args(command.get_args());
    Ok(seatbelt)
}

fn allows_unix_sockets(policy: &Sandbox) -> bool {
    policy.mode == SandboxMode::WorkspaceWrite
        && policy.approval == Approval::Auto
        && policy.network
}

/// The command that runs `program` under `policy` in `workspace`.
/// `artifacts` is where the program's output files live; it stays writable
/// in every mode.
pub fn command(
    policy: &Sandbox,
    workspace: &Path,
    artifacts: &Path,
    program: impl AsRef<OsStr>,
) -> Result<Command> {
    tracing::debug!(
        mode = %policy.mode.as_str(),
        network = policy.network,
        gpu = policy.gpu,
        "preparing sandboxed command"
    );
    if policy.mode == SandboxMode::Off {
        return Ok(Command::new(program));
    }
    let mut command = Command::new(launcher()?);
    command.args(["sandbox", "--mode", policy.mode.as_str()]);
    if policy.network {
        command.arg("--network");
    }
    if allows_unix_sockets(policy) {
        command.arg("--unix-sockets");
    }
    if policy.gpu {
        command.arg("--gpu");
    }
    command.arg("--writable").arg(artifacts);
    if policy.mode == SandboxMode::WorkspaceWrite {
        for root in &policy.writable_roots {
            command.arg("--writable").arg(root);
        }
        // A worktree keeps its objects and refs in the main repository, and
        // `git commit` has to write there.
        if let Some(common) = linked_common_dir(workspace) {
            command.arg("--writable").arg(common);
        }
    }
    command.arg("--").arg(program);
    Ok(command)
}

/// The common directory of `workspace` when it is a linked worktree the
/// repository lists: its git directory lies under the common directory's
/// `worktrees/`, and the record there names this workspace's `.git`. The
/// files inside the workspace say where to look, and the model can write
/// them; a `.git` file of its own fails one of the two, so it cannot make
/// another directory writable.
fn probe_linked_common_dir(workspace: &Path) -> std::result::Result<Option<PathBuf>, ()> {
    use std::path::Component;
    if env::var_os("GIT_DIR").is_some() || env::var_os("GIT_WORK_TREE").is_some() {
        return Err(());
    }
    for dir in workspace.ancestors() {
        let dot_git = dir.join(".git");
        let meta = match std::fs::symlink_metadata(&dot_git) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(()),
        };
        if meta.is_dir() {
            return Ok(None);
        }
        if !meta.is_file() {
            return Err(());
        }
        let text = std::fs::read_to_string(&dot_git).map_err(|_| ())?;
        let target = text
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("gitdir:"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(())?;
        let git_dir = Path::new(target);
        let git_dir = if git_dir.is_absolute() {
            git_dir.to_owned()
        } else {
            dir.join(git_dir)
        }
        .canonicalize()
        .map_err(|_| ())?;
        let common_raw = std::fs::read_to_string(git_dir.join("commondir")).map_err(|_| ())?;
        let common_raw = common_raw.trim();
        if common_raw.is_empty() {
            return Err(());
        }
        let common = Path::new(common_raw);
        let common = if common.is_absolute() {
            common.to_owned()
        } else {
            git_dir.join(common)
        }
        .canonicalize()
        .map_err(|_| ())?;
        let mut inside = git_dir
            .strip_prefix(common.join("worktrees"))
            .map_err(|_| ())?
            .components();
        if !matches!(
            (inside.next(), inside.next()),
            (Some(Component::Normal(_)), None)
        ) {
            return Err(());
        }
        let listed = std::fs::read_to_string(git_dir.join("gitdir")).map_err(|_| ())?;
        let listed = Path::new(listed.trim()).canonicalize().map_err(|_| ())?;
        let expected = dot_git.canonicalize().map_err(|_| ())?;
        return Ok((listed == expected).then_some(common));
    }
    Ok(None)
}

fn linked_common_dir(workspace: &Path) -> Option<PathBuf> {
    use std::path::Component;
    if let Ok(found) = probe_linked_common_dir(workspace) {
        return found;
    }
    let output = Command::new("git")
        .current_dir(workspace)
        .args([
            "rev-parse",
            "--git-common-dir",
            "--absolute-git-dir",
            "--show-toplevel",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let existing = |path: &str| {
        let path = Path::new(path);
        let path = if path.is_absolute() {
            path.to_owned()
        } else {
            workspace.join(path)
        };
        path.canonicalize().ok()
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines();
    let common = existing(lines.next()?)?;
    let dir = existing(lines.next()?)?;
    let git_file = existing(lines.next()?)?.join(".git");
    let mut inside = dir
        .strip_prefix(common.join("worktrees"))
        .ok()?
        .components();
    if !matches!(
        (inside.next(), inside.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return None;
    }
    let listed = std::fs::read_to_string(dir.join("gitdir")).ok()?;
    (Path::new(listed.trim()).canonicalize().ok()? == git_file.canonicalize().ok()?)
        .then_some(common)
}

/// The `praxis` (or `praxis-local`) executable. A test harness that links this
/// library is not one; it uses the binary cargo built in a directory above it.
pub fn launcher() -> Result<PathBuf> {
    let exe = env::current_exe()?;
    if matches!(
        exe.file_stem().and_then(OsStr::to_str),
        Some("praxis" | "praxis-local")
    ) {
        return Ok(exe);
    }
    Ok(exe
        .ancestors()
        .skip(1)
        .map(|dir| dir.join("praxis"))
        .find(|path| path.is_file())
        .unwrap_or(exe))
}

#[cfg(test)]
mod tests {
    use super::command;
    use praxis_config::config::{Sandbox, SandboxMode};
    use std::{fs, path::Path, path::PathBuf, process::Command};

    fn git(dir: &Path, args: &[&str]) {
        assert!(
            Command::new("git")
                .current_dir(dir)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    /// A repository with one commit and a linked worktree at `root/wt`.
    fn repository(root: &Path) -> PathBuf {
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(
            &repo,
            &[
                "-c",
                "user.name=a",
                "-c",
                "user.email=a@b",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "i",
            ],
        );
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "wt",
                root.join("wt").to_str().unwrap(),
                "HEAD",
            ],
        );
        repo
    }

    /// The directories besides the output archive that the program may
    /// write.
    fn writable(workspace: &Path) -> Vec<PathBuf> {
        let policy = Sandbox {
            mode: SandboxMode::WorkspaceWrite,
            ..Sandbox::default()
        };
        let program = command(&policy, workspace, Path::new("/nowhere"), "true").unwrap();
        let mut roots = Vec::new();
        let mut args = program.get_args().peekable();
        while let Some(arg) = args.next() {
            if arg == "--writable" {
                roots.push(PathBuf::from(args.next().unwrap()));
            }
        }
        roots
    }

    #[test]
    fn only_a_worktree_the_repository_lists_makes_its_common_dir_writable() {
        let root = tempfile::tempdir().unwrap();
        let repo = repository(root.path());
        let common = repo.join(".git").canonicalize().unwrap();
        assert!(
            writable(&root.path().join("wt")).contains(&common),
            "a worktree writes its commits to the repository"
        );

        // A `.git` file of the workspace's own cannot point at the
        // repository: neither through a git directory beside it, nor through
        // the worktree the repository lists.
        for (name, gitdir) in [
            ("beside", "./fake".to_owned()),
            ("listed", common.join("worktrees/wt").display().to_string()),
        ] {
            let workspace = root.path().join(name);
            fs::create_dir_all(workspace.join("fake/objects")).unwrap();
            fs::create_dir_all(workspace.join("fake/refs")).unwrap();
            fs::write(workspace.join("fake/HEAD"), "ref: refs/heads/x\n").unwrap();
            fs::write(
                workspace.join("fake/commondir"),
                common.display().to_string(),
            )
            .unwrap();
            fs::write(workspace.join(".git"), format!("gitdir: {gitdir}\n")).unwrap();
            assert!(
                !writable(&workspace).contains(&common),
                "{name} made the repository writable"
            );
        }
    }

    #[test]
    fn command_forwards_network_gpu_and_writable_roots() {
        let policy = Sandbox {
            mode: SandboxMode::WorkspaceWrite,
            network: true,
            gpu: true,
            writable_roots: vec![PathBuf::from("/tmp/extra-a"), PathBuf::from("/tmp/extra-b")],
            ..Sandbox::default()
        };
        let program = command(&policy, Path::new("/tmp"), Path::new("/tmp/art"), "true").unwrap();
        let args: Vec<String> = program
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"--network".to_owned()), "{args:?}");
        assert!(args.contains(&"--gpu".to_owned()), "{args:?}");
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--writable", "/tmp/extra-a"]),
            "{args:?}"
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--writable", "/tmp/extra-b"]),
            "{args:?}"
        );
    }
}
