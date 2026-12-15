//! `praxis sandbox`: restrict this process, then run a program in it. The
//! session's interpreters and background processes start through it, so the
//! restriction is in place before the program runs and every child inherits
//! it. Linux uses Landlock for file writes and seccomp for the network; macOS
//! hands the program to `sandbox-exec` with a Seatbelt profile.

use crate::{
    Result,
    config::{Sandbox, SandboxMode},
};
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
            .filter_map(|root| root.canonicalize().ok())
            .collect();
        command = restrict(command, &roots, args.network)?;
    }
    let error = command.exec();
    Err(format!("{}: {error}", args.command[0].to_string_lossy()).into())
}

#[cfg(target_os = "linux")]
fn restrict(command: Command, roots: &[PathBuf], network: bool) -> Result<Command> {
    use landlock::{
        ABI, AccessFs, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus, path_beneath_rules,
    };
    // Only writes are handled, so reads stay open everywhere. ABI 3 adds
    // truncate; the device ioctl right of ABI 5 would also stop terminals.
    let abi = ABI::V3;
    let status = Ruleset::default()
        .handle_access(AccessFs::from_write(abi))?
        .create()?
        .add_rules(path_beneath_rules(roots, AccessFs::from_write(abi)))?
        .add_rules(path_beneath_rules(["/dev/null"], AccessFs::from_write(abi)))?
        .restrict_self()?;
    if status.ruleset == RulesetStatus::NotEnforced {
        return Err("this kernel does not enforce Landlock, so the sandbox cannot start; set [sandbox] mode = \"off\" in config.toml to run programs without it".into());
    }
    deny_sockets(network)?;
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
fn restrict(command: Command, roots: &[PathBuf], network: bool) -> Result<Command> {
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
    if network {
        policy.push_str("(allow network-outbound)\n(allow network-inbound)\n");
        policy.push_str(NETWORK);
        // A Unix socket could reach the daemon or another local service.
        policy.push_str("(deny network-outbound (remote unix-socket))\n");
    }
    seatbelt
        .arg("-p")
        .arg(policy)
        .arg("--")
        .arg(command.get_program())
        .args(command.get_args());
    Ok(seatbelt)
}

/// The command that runs `program` under `policy` in `workspace`.
/// `artifacts` is where the program's output files live; it stays writable
/// in every mode.
pub(crate) fn command(
    policy: &Sandbox,
    workspace: &Path,
    artifacts: &Path,
    program: impl AsRef<OsStr>,
) -> Result<Command> {
    if policy.mode == SandboxMode::Off {
        return Ok(Command::new(program));
    }
    let mut command = Command::new(launcher()?);
    command.args(["sandbox", "--mode", policy.mode.as_str()]);
    if policy.network {
        command.arg("--network");
    }
    command.arg("--writable").arg(artifacts);
    if policy.mode == SandboxMode::WorkspaceWrite {
        for root in &policy.writable_roots {
            command.arg("--writable").arg(root);
        }
        // A worktree keeps its objects and refs in the main repository, and
        // `git commit` has to write there.
        if let Ok(git) = Command::new("git")
            .arg("-C")
            .arg(workspace)
            .args(["rev-parse", "--git-common-dir"])
            .output()
            && git.status.success()
        {
            let dir = String::from_utf8_lossy(&git.stdout);
            command
                .arg("--writable")
                .arg(workspace.join(dir.trim_end()));
        }
    }
    command.arg("--").arg(program);
    Ok(command)
}

/// The `praxis` executable. A test harness that links this library is not
/// one; it uses the binary cargo built in a directory above it.
fn launcher() -> Result<PathBuf> {
    let exe = env::current_exe()?;
    if exe.file_stem() == Some(OsStr::new("praxis")) {
        return Ok(exe);
    }
    Ok(exe
        .ancestors()
        .skip(1)
        .map(|dir| dir.join("praxis"))
        .find(|path| path.is_file())
        .unwrap_or(exe))
}
