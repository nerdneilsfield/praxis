use super::{exit_code, remove_stale_dirs};
use std::{
    io::{Seek, SeekFrom, Write},
    os::unix::process::ExitStatusExt,
    process::ExitStatus,
};
#[test]
fn execution_directories_of_an_ended_process_are_removed() {
    let root = tempfile::tempdir().unwrap();
    // No process has the largest pid.
    let ended = root.path().join(format!("prx-{}-ended", i32::MAX));
    let live = root.path().join(format!("prx-{}-live", std::process::id()));
    std::fs::create_dir(&ended).unwrap();
    std::fs::create_dir(&live).unwrap();
    remove_stale_dirs(root.path());
    assert!(!ended.exists());
    assert!(live.exists());
}

#[test]
fn exit_code_maps_exit_and_signal() {
    assert_eq!(exit_code(ExitStatus::from_raw(7 << 8)), 7);
    assert_eq!(
        exit_code(ExitStatus::from_raw(libc::SIGTERM)),
        128 + libc::SIGTERM
    );
}

#[test]
fn python_bool_exit_codes_are_numeric_not_true_or_false() {
    let dir = tempfile::tempdir().unwrap();
    let exec_dir = dir.path().join("exec");
    let rep_true = dir.path().join("r1");
    let rep_false = dir.path().join("r2");
    let run_true = exec_dir.join("r1");
    let run_false = exec_dir.join("r2");
    for d in [&exec_dir, &rep_true, &rep_false, &run_true, &run_false] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(run_true.join("input"), "import sys\nsys.exit(True)\n").unwrap();
    std::fs::write(run_false.join("input"), "import sys\nsys.exit(False)\n").unwrap();

    let mut child = std::process::Command::new("python3")
        .args(["-u", "-c", super::kernel::PYTHON])
        .env(
            "PRAXIS_PYTHON",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../src/python"),
        )
        .env("PRAXIS_EXEC_DIR", &exec_dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{} h t", rep_true.display()).unwrap();
        writeln!(stdin, "{} h t", rep_false.display()).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(rep_true.join("status"))
            .unwrap()
            .lines()
            .next(),
        Some("1")
    );
    assert_eq!(
        std::fs::read_to_string(rep_false.join("status"))
            .unwrap()
            .lines()
            .next(),
        Some("0")
    );
}

#[test]
fn read_stderr_from_reads_only_new_tail_bytes() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"old error\n").unwrap();
    let offset = file.seek(SeekFrom::End(0)).unwrap();
    assert_eq!(super::kernel::read_stderr_from(&mut file, offset), "");

    file.write_all(b"sandbox failed\n").unwrap();
    assert_eq!(
        super::kernel::read_stderr_from(&mut file, offset),
        "sandbox failed"
    );

    let offset = file.seek(SeekFrom::End(0)).unwrap();
    let long = format!("{}END", "x".repeat(5000));
    file.write_all(long.as_bytes()).unwrap();
    let got = super::kernel::read_stderr_from(&mut file, offset);
    assert!(got.starts_with("[truncated]\n"));
    assert!(got.ends_with("END"));
    assert!(got.len() < 5000);
}

#[test]
fn python_and_bash_kernels_inject_and_clear_praxis_web_url() {
    let dir = tempfile::tempdir().unwrap();
    let exec_dir = dir.path().join("exec");
    for (name, runner, flag, code_with_url, code_without_url) in [
        (
            "python",
            "python3",
            "-u",
            "import os\nwith open('out1', 'w') as f: f.write(os.environ.get('PRAXIS_WEB_URL', 'NONE'))\n",
            "import os\nwith open('out2', 'w') as f: f.write(os.environ.get('PRAXIS_WEB_URL', 'NONE'))\n",
        ),
        (
            "bash",
            "bash",
            "-c",
            "printf '%s' \"${PRAXIS_WEB_URL:-NONE}\" > out1\n",
            "printf '%s' \"${PRAXIS_WEB_URL:-NONE}\" > out2\n",
        ),
    ] {
        let work = dir.path().join(format!("work-{name}"));
        let rep1 = dir.path().join(format!("r1-{name}"));
        let rep2 = dir.path().join(format!("r2-{name}"));
        let run1 = exec_dir.join(format!("r1-{name}"));
        let run2 = exec_dir.join(format!("r2-{name}"));
        for d in [&work, &exec_dir, &rep1, &rep2, &run1, &run2] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(run1.join("input"), code_with_url).unwrap();
        std::fs::write(run1.join("web_url"), "http://127.0.0.1:4123").unwrap();
        std::fs::write(run2.join("input"), code_without_url).unwrap();

        let script = if name == "python" {
            super::kernel::PYTHON
        } else {
            super::kernel::BASH
        };
        let mut cmd = std::process::Command::new(runner);
        if name == "python" {
            cmd.args([flag, "-c", script]);
        } else {
            cmd.args(["-c", script]);
        }
        let mut child = cmd
            .current_dir(&work)
            .env(
                "PRAXIS_PYTHON",
                concat!(env!("CARGO_MANIFEST_DIR"), "/../../src/python"),
            )
            .env("PRAXIS_EXEC_DIR", &exec_dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            writeln!(stdin, "{} h t", rep1.display()).unwrap();
            writeln!(stdin, "{} h t", rep2.display()).unwrap();
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{name} stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(work.join("out1")).unwrap(),
            "http://127.0.0.1:4123"
        );
        assert_eq!(std::fs::read_to_string(work.join("out2")).unwrap(), "NONE");
    }
}
