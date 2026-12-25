//! `praxis sandbox` on this machine: Landlock and seccomp on Linux, Seatbelt
//! on macOS.

use std::{
    net::TcpListener,
    os::unix::net::UnixListener,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// A directory that is neither temporary nor the workspace.
fn outside() -> PathBuf {
    let base = if cfg!(target_os = "linux") {
        Path::new("/dev/shm")
    } else {
        Path::new(env!("CARGO_TARGET_TMPDIR"))
    };
    base.join(format!("praxis-sandbox-{}", std::process::id()))
}

fn sandbox(workspace: &Path, args: &[&str], program: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_praxis"))
        .arg("sandbox")
        .args(args)
        .args(["--", "python3", "-c", program])
        .current_dir(workspace)
        .output()
        .unwrap()
}

#[test]
fn writes_stay_in_the_workspace_and_no_socket_connects() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = outside();
    let write = format!(
        "open('inside', 'w').write('x')\nopen({:?}, 'w').write('x')",
        outside.display()
    );
    let run = sandbox(workspace.path(), &[], &write);
    assert!(!run.status.success());
    assert!(String::from_utf8_lossy(&run.stderr).contains("PermissionError"));
    assert!(workspace.path().join("inside").exists());
    assert!(!outside.exists());

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let unix = workspace.path().join("unix.sock");
    let _unix = UnixListener::bind(&unix).unwrap();
    let connect = |call: &str| {
        format!(
            "import socket\ntry:\n    {call}\nexcept OSError:\n    print('denied')\nelse:\n    print('connected')"
        )
    };
    let tcp = connect(&format!(
        "socket.create_connection(('127.0.0.1', {port}), timeout=5)"
    ));
    let unix = connect(&format!("socket.socket(socket.AF_UNIX).connect({unix:?})"));
    for program in [&tcp, &unix] {
        let run = sandbox(workspace.path(), &[], program);
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            "denied\n",
            "{program}"
        );
    }
    let run = sandbox(workspace.path(), &["--network"], &tcp);
    assert_eq!(String::from_utf8_lossy(&run.stdout), "connected\n");
    let run = sandbox(
        workspace.path(),
        &["--network", "--unix-sockets"],
        &format!(
            "{unix}\nserver = socket.socket()\nserver.bind(('127.0.0.1', 0))\nserver.listen()"
        ),
    );
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout), "connected\n");
}

#[test]
fn writable_and_gpu_flags_allow_extra_writes_and_run_cleanly() {
    let workspace = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let target = extra.path().join("written.txt");
    let write = format!("open({:?}, 'w').write('ok')\nprint('ok')", target.display());
    let extra_arg = extra.path().to_string_lossy().into_owned();
    let run = sandbox(workspace.path(), &["--writable", &extra_arg], &write);
    assert!(
        run.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "ok");

    let gpu_script = if cfg!(target_os = "linux") {
        format!(
            "open('/dev/shm/praxis-gpu-test-{}', 'w').write('ok')\nprint('gpu-ok')",
            std::process::id()
        )
    } else {
        "print('gpu-ok')".to_owned()
    };
    let run = sandbox(workspace.path(), &["--gpu"], &gpu_script);
    if cfg!(target_os = "linux") {
        let _ = std::fs::remove_file(format!("/dev/shm/praxis-gpu-test-{}", std::process::id()));
    }
    assert!(
        run.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout), "gpu-ok\n");
}
