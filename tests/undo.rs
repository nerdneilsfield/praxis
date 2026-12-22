use praxis::{
    Provider, ProviderResponse, Result, Session, UndoApprover,
    config::{Config, Options},
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

struct Fixture {
    replies: VecDeque<Value>,
}

impl Provider for Fixture {
    fn respond(&mut self, _request: Value) -> Result<ProviderResponse> {
        let output = self.replies.pop_front().ok_or("unexpected model request")?["output"]
            .as_array()
            .cloned()
            .ok_or("reply without output")?;
        Ok(output.into())
    }
}

fn call(code: &str) -> Value {
    json!({"output": [{
        "type": "function_call",
        "name": "shell",
        "call_id": "undo-call",
        "arguments": json!({"command": code}).to_string()
    }]})
}

fn reply(text: &str) -> Value {
    json!({"output": [{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}]
    }]})
}

struct Script {
    answers: VecDeque<bool>,
    seen: Vec<String>,
    touch: Option<(PathBuf, String)>,
}

impl Script {
    fn new(answers: &[bool]) -> Self {
        Self {
            answers: VecDeque::from(answers.to_vec()),
            seen: Vec::new(),
            touch: None,
        }
    }
}

impl UndoApprover for Script {
    fn confirm(&mut self, _paths: &[String], preview: &str) -> Result<bool> {
        self.seen.push(preview.to_owned());
        if let Some((path, content)) = self.touch.take() {
            fs::write(path, content)?;
        }
        Ok(self.answers.pop_front().unwrap_or(false))
    }
}

fn root(name: &str) -> Result<tempfile::TempDir> {
    Ok(tempfile::Builder::new()
        .prefix(&format!("praxis-{name}-"))
        .tempdir()?)
}

fn config(workspace: &Path, root: &Path) -> Result<Config> {
    let config = root.join("config.toml");
    fs::write(&config, "")?;
    Config::load(Options {
        workspace: Some(workspace.to_path_buf()),
        config: Some(config),
        state_dir: Some(root.join("state")),
        ..Default::default()
    })
}

fn git(workspace: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .args(args)
        .current_dir(workspace)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(())
}

#[test]
fn undo_works_in_a_non_git_workspace() -> Result<()> {
    let dir = root("undo-non-git")?;
    let root = dir.path();
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    fs::write(workspace.join("tracked.txt"), "base\n")?;
    let config = config(&workspace, root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "printf 'agent\\n' > tracked.txt; \
                 echo done",
            ),
            reply("done"),
        ]),
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, "change a file")?;
    for _ in 0..16 {
        model
            .replies
            .extend([call("cat tracked.txt"), reply("read")]);
        session.turn(&mut model, "read")?;
    }

    let result = session.undo(&mut Script::new(&[true]))?;
    assert!(result.contains("undid t1"), "{result}");
    assert_eq!(fs::read_to_string(workspace.join("tracked.txt"))?, "base\n");
    Ok(())
}

#[test]
fn undo_restores_dirty_added_deleted_and_permissions_without_ignored_files() -> Result<()> {
    let dir = root("undo-restore")?;
    let root = dir.path();
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    git(&workspace, &["init", "-q"])?;
    fs::write(workspace.join(".gitignore"), "ignored.txt\nflip.txt\n")?;
    fs::write(workspace.join("modified.txt"), "dirty\n")?;
    fs::write(workspace.join("deleted.txt"), "gone\n")?;
    fs::write(workspace.join("ignored.txt"), "ignore\n")?;
    fs::write(workspace.join("flip.txt"), "hidden\n")?;
    fs::write(workspace.join("source.txt"), "linked\n")?;
    fs::hard_link(workspace.join("source.txt"), workspace.join("hard.txt"))?;
    fs::write(workspace.join("large.txt"), vec![b'x'; 1024 * 1024 + 1])?;
    fs::write(workspace.join("shrink.txt"), "small\n")?;
    fs::create_dir_all(workspace.join("indexed"))?;
    fs::write(workspace.join("indexed/file.txt"), "inside\n")?;
    git(&workspace, &["add", "indexed/file.txt"])?;
    fs::remove_dir_all(workspace.join("indexed"))?;
    fs::create_dir_all(root.join("outside"))?;
    fs::write(root.join("outside/file.txt"), "outside\n")?;
    std::os::unix::fs::symlink(root.join("outside"), workspace.join("indexed"))?;
    fs::set_permissions(
        workspace.join("modified.txt"),
        fs::Permissions::from_mode(0o640),
    )?;
    let config = config(&workspace, root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "printf 'agent\\n' > modified.txt; \
                 printf 'new\\n' > added.txt; \
                 rm deleted.txt; chmod 600 modified.txt; \
                 rm shrink.txt; printf 'small now\\n' > large.txt; \
                 rm indexed; mkdir indexed; printf 'inside\\n' > indexed/file.txt; \
                 printf 'changed\\n' > ignored.txt; printf 'changed\\n' > hard.txt; \
                 head -c 1048577 /dev/zero > shrink.txt;\
                 printf 'ignored.txt\\n' > .gitignore; \
                 printf 'now visible\\n' > flip.txt; \
                 echo done",
            ),
            reply("done"),
        ]),
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    assert_eq!(session.turn(&mut model, "change files")?, "done");

    let db = Connection::open(root.join("state/history.db"))?;
    let paths: i64 = db.query_row(
        "SELECT COUNT(DISTINCT path) FROM workspace_files WHERE session_id=?1",
        [&id],
        |row| row.get(0),
    )?;
    let snapshot_error: Option<String> = db
        .query_row(
            "SELECT payload FROM events WHERE session_id=?1 \
             AND kind='workspace_snapshot_unavailable' ORDER BY seq DESC LIMIT 1",
            [&id],
            |row| row.get(0),
        )
        .optional()?;
    let changed: String = db.query_row(
        "SELECT COALESCE(GROUP_CONCAT(DISTINCT path),'') FROM workspace_files WHERE session_id=?1",
        [&id],
        |row| row.get(0),
    )?;
    // Regular hard links (`hard.txt` & `source.txt`) are now included in undo snapshots.
    assert_eq!(paths, 6, "{snapshot_error:?}; changed={changed}");
    let ignored: i64 = db.query_row(
        "SELECT COUNT(*) FROM workspace_files WHERE session_id=?1 AND path='ignored.txt'",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(ignored, 0);
    let indexed: i64 = db.query_row(
        "SELECT COUNT(*) FROM workspace_files WHERE session_id=?1 AND path LIKE 'indexed/%'",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(indexed, 0);

    let mut rejected = Script::new(&[false]);
    let result = session.undo(&mut rejected)?;
    assert!(result.contains("cancelled"), "{result}");
    assert!(
        rejected.seen[0].contains("modified.txt"),
        "{}",
        rejected.seen[0]
    );
    assert!(
        rejected.seen[0].contains("added.txt"),
        "{}",
        rejected.seen[0]
    );
    assert!(
        rejected.seen[0].contains("deleted.txt"),
        "{}",
        rejected.seen[0]
    );
    assert_eq!(
        fs::read_to_string(workspace.join("modified.txt"))?,
        "agent\n"
    );

    let mut accepted = Script::new(&[true]);
    let result = session.undo(&mut accepted)?;
    assert!(result.contains("undid t1"), "{result}");
    assert_eq!(
        fs::read_to_string(workspace.join("modified.txt"))?,
        "dirty\n"
    );
    assert_eq!(
        fs::metadata(workspace.join("modified.txt"))?
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
    assert_eq!(fs::read_to_string(workspace.join("deleted.txt"))?, "gone\n");
    assert!(!workspace.join("added.txt").exists());
    assert_eq!(
        fs::read_to_string(workspace.join("ignored.txt"))?,
        "changed\n"
    );
    assert_eq!(fs::read_to_string(workspace.join("hard.txt"))?, "linked\n");
    assert_eq!(
        fs::read_to_string(workspace.join("large.txt"))?,
        "small now\n"
    );
    assert_eq!(
        fs::metadata(workspace.join("shrink.txt"))?.len(),
        1024 * 1024 + 1
    );
    assert_eq!(
        fs::read_to_string(workspace.join("flip.txt"))?,
        "now visible\n"
    );
    assert_eq!(
        fs::read_to_string(workspace.join("indexed/file.txt"))?,
        "inside\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("outside/file.txt"))?,
        "outside\n"
    );
    let remaining: i64 = db.query_row(
        "SELECT COUNT(*) FROM workspace_turns WHERE session_id=?1",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(remaining, 0);
    Ok(())
}

#[test]
fn ignored_directories_are_collapsed_and_prefix_protected() -> Result<()> {
    let dir = root("undo-ignored-directory")?;
    let root = dir.path();
    let workspace = root.join("work");
    let target = workspace.join("target");
    fs::create_dir_all(&target)?;
    git(&workspace, &["init", "-q"])?;
    fs::write(workspace.join(".gitignore"), "target/\n")?;
    fs::write(workspace.join("tracked.txt"), "base\n")?;
    for index in 0..=4096 {
        fs::write(target.join(format!("ignored-{index}.txt")), "")?;
    }
    let config = config(&workspace, root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "printf 'first\\n' > tracked.txt; \
                 echo first",
            ),
            reply("first"),
            call(
                "printf '' > .gitignore; \
                 printf 'second\\n' > tracked.txt; \
                 echo second",
            ),
            reply("second"),
        ]),
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    session.turn(&mut model, "ignore a large directory")?;

    let db = Connection::open(root.join("state/history.db"))?;
    let snapshots: i64 = db.query_row(
        "SELECT COUNT(*) FROM workspace_turns WHERE session_id=?1",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(snapshots, 1);
    let target_files: i64 = db.query_row(
        "SELECT COUNT(*) FROM workspace_files WHERE session_id=?1 AND path LIKE 'target/%'",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(target_files, 0);
    session.undo(&mut Script::new(&[true]))?;
    assert_eq!(fs::read_to_string(workspace.join("tracked.txt"))?, "base\n");

    for index in 0..4096 {
        fs::remove_file(target.join(format!("ignored-{index}.txt")))?;
    }
    session.turn(&mut model, "make the directory visible")?;
    let target_files: i64 = db.query_row(
        "SELECT COUNT(*) FROM workspace_files WHERE session_id=?1 AND path LIKE 'target/%'",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(target_files, 0);
    session.undo(&mut Script::new(&[true]))?;
    assert_eq!(fs::read_to_string(workspace.join("tracked.txt"))?, "base\n");
    assert_eq!(
        fs::read_to_string(workspace.join(".gitignore"))?,
        "target/\n"
    );
    assert!(target.join("ignored-4096.txt").exists());
    Ok(())
}

#[test]
fn undo_preflights_conflicts_and_rechecks_after_confirmation() -> Result<()> {
    let dir = root("undo-conflict")?;
    let root = dir.path();
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    git(&workspace, &["init", "-q"])?;
    fs::write(workspace.join("protected.txt"), "base\n")?;
    let config = config(&workspace, root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "printf 'agent\\n' > protected.txt; \
                 echo done",
            ),
            reply("done"),
        ]),
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, "change one file")?;

    fs::write(workspace.join("protected.txt"), "user\n")?;
    let mut blocked = Script::new(&[true]);
    let error = session.undo(&mut blocked).unwrap_err().to_string();
    assert!(error.contains("changed after"), "{error}");
    assert!(blocked.seen.is_empty());
    assert_eq!(
        fs::read_to_string(workspace.join("protected.txt"))?,
        "user\n"
    );

    fs::write(workspace.join("protected.txt"), "agent\n")?;
    let mut raced = Script::new(&[true]);
    raced.touch = Some((workspace.join("protected.txt"), "race\n".into()));
    let error = session.undo(&mut raced).unwrap_err().to_string();
    assert!(error.contains("after confirmation"), "{error}");
    assert_eq!(raced.seen.len(), 1);
    assert_eq!(
        fs::read_to_string(workspace.join("protected.txt"))?,
        "race\n"
    );

    let mut answer_only = Fixture {
        replies: VecDeque::from([reply("answer")]),
    };
    let mut chat = Session::create(&config)?;
    let chat_id = chat.id().to_owned();
    chat.turn(&mut answer_only, "just answer")?;
    let db = Connection::open(root.join("state/history.db"))?;
    let snapshots: i64 = db.query_row(
        "SELECT COUNT(*) FROM workspace_turns WHERE session_id=?1",
        [chat_id],
        |row| row.get(0),
    )?;
    assert_eq!(snapshots, 0);
    Ok(())
}

#[test]
fn snapshot_limits_do_not_fail_the_ordinary_turn() -> Result<()> {
    let dir = root("undo-limit")?;
    let root = dir.path();
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    for index in 0..=4096 {
        fs::write(workspace.join(format!("file-{index}")), "")?;
    }
    let config = config(&workspace, root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call("echo ok"),
            reply("ok"),
            call(
                "printf 'agent\\n' > tracked.txt; \
                 echo retried",
            ),
            reply("retried"),
        ]),
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    assert_eq!(session.turn(&mut model, "run without undo evidence")?, "ok");
    let db = Connection::open(root.join("state/history.db"))?;
    let preview = session.diff(&praxis::rpc::types::TurnRange {
        from_turn: "t1".into(),
        to_turn: None,
        path: None,
    })?;
    assert_eq!(preview["missing"], json!(["t1"]));
    assert_eq!(preview["files"], json!([]));
    let unavailable: String = db.query_row(
        "SELECT payload FROM events WHERE session_id=?1 \
         AND kind='workspace_snapshot_unavailable' ORDER BY seq DESC LIMIT 1",
        [&id],
        |row| row.get(0),
    )?;
    assert!(
        unavailable.contains("more than 4096 files"),
        "{unavailable}"
    );

    for index in 0..=4096 {
        fs::remove_file(workspace.join(format!("file-{index}")))?;
    }
    fs::write(workspace.join("tracked.txt"), "base\n")?;
    assert_eq!(session.turn(&mut model, "retry after finish")?, "retried");
    let snapshots: i64 = db.query_row(
        "SELECT COUNT(*) FROM workspace_turns WHERE session_id=?1",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(snapshots, 1);
    session.undo(&mut Script::new(&[true]))?;
    assert_eq!(fs::read_to_string(workspace.join("tracked.txt"))?, "base\n");
    Ok(())
}

#[test]
fn an_aborted_turn_reenables_snapshots_for_the_next_turn() -> Result<()> {
    let dir = root("undo-abort")?;
    let root = dir.path();
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    for index in 0..=4096 {
        fs::write(workspace.join(format!("file-{index}")), "")?;
    }
    let config = config(&workspace, root)?;
    let mut model = Fixture {
        replies: VecDeque::from([call("echo partial")]),
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    assert!(
        session
            .turn(&mut model, "abort after scan failure")
            .is_err()
    );

    for index in 0..=4096 {
        fs::remove_file(workspace.join(format!("file-{index}")))?;
    }
    fs::write(workspace.join("tracked.txt"), "base\n")?;
    model.replies.extend([
        call(
            "printf 'agent\\n' > tracked.txt; \
             echo retried",
        ),
        reply("retried"),
    ]);
    assert_eq!(session.turn(&mut model, "retry after abort")?, "retried");
    let db = Connection::open(root.join("state/history.db"))?;
    let snapshots: i64 = db.query_row(
        "SELECT COUNT(*) FROM workspace_turns WHERE session_id=?1",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(snapshots, 1);
    session.undo(&mut Script::new(&[true]))?;
    assert_eq!(fs::read_to_string(workspace.join("tracked.txt"))?, "base\n");
    Ok(())
}

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn cli_undo(workspace: &Path, config: &Path, state: &Path, session: &str) -> Result<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_praxis"))
        .arg("--workspace")
        .arg(workspace)
        .arg("--config")
        .arg(config)
        .arg("--state-dir")
        .arg(state)
        .args(["session", session, "revert", "--yes"])
        .stdin(Stdio::null())
        .output()?)
}

#[test]
fn daemon_undo_keeps_the_session_usable() -> Result<()> {
    let dir = root("undo-daemon")?;
    let root = dir.path();
    let workspace = root.join("work");
    let state = root.join("state");
    fs::create_dir_all(&workspace)?;
    git(&workspace, &["init", "-q"])?;
    fs::write(workspace.join("a.txt"), "a0\n")?;
    fs::write(workspace.join("b.txt"), "b0\n")?;
    let config = config(&workspace, root)?;
    let config_path = root.join("config.toml");
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "printf 'a1\\n' > a.txt; \
                 echo one",
            ),
            reply("one"),
            call(
                "printf 'b1\\n' > b.txt; \
                 echo two",
            ),
            reply("two"),
        ]),
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    session.turn(&mut model, "first")?;
    session.turn(&mut model, "second")?;
    drop(session);

    let mut child = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .arg("--workspace")
        .arg(&workspace)
        .arg("--config")
        .arg(&config_path)
        .arg("--state-dir")
        .arg(&state)
        .args(["daemon", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let socket = praxis::daemon::socket_path(&state);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !socket.exists() {
        if let Some(status) = child.try_wait()? {
            let output = child.wait_with_output()?;
            return Err(format!(
                "daemon exited with {status}: {}",
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        if Instant::now() >= deadline {
            return Err("daemon socket did not appear".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _daemon = Daemon(child);

    for expected in [("a1\n", "b0\n"), ("a0\n", "b0\n")] {
        let output = cli_undo(&workspace, &config_path, &state, &id)?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("undid t"),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(fs::read_to_string(workspace.join("a.txt"))?, expected.0);
        assert_eq!(fs::read_to_string(workspace.join("b.txt"))?, expected.1);
    }
    Ok(())
}

#[test]
fn undo_refuses_permission_and_file_type_changes_made_after_the_turn() -> Result<()> {
    let dir = root("undo-after-state")?;
    let root = dir.path();
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    fs::write(workspace.join("a.txt"), "base\n")?;
    let config = config(&workspace, root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call("printf 'agent\\n' > a.txt; printf 'new\\n' > b.txt; echo done"),
            reply("done"),
        ]),
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, "change files")?;

    let recorded = fs::metadata(workspace.join("a.txt"))?.permissions();
    fs::set_permissions(workspace.join("a.txt"), fs::Permissions::from_mode(0o600))?;
    let mut refused = Script::new(&[true]);
    let error = session.undo(&mut refused).unwrap_err().to_string();
    assert!(error.contains("a.txt changed after"), "{error}");
    assert!(refused.seen.is_empty());
    assert_eq!(fs::read_to_string(workspace.join("a.txt"))?, "agent\n");
    assert!(workspace.join("b.txt").is_file());
    fs::set_permissions(workspace.join("a.txt"), recorded)?;

    fs::remove_file(workspace.join("b.txt"))?;
    fs::create_dir(workspace.join("b.txt"))?;
    let mut refused = Script::new(&[true]);
    let error = session.undo(&mut refused).unwrap_err().to_string();
    assert!(error.contains("b.txt"), "{error}");
    assert_eq!(fs::read_to_string(workspace.join("a.txt"))?, "agent\n");
    assert!(workspace.join("b.txt").is_dir());

    fs::remove_dir(workspace.join("b.txt"))?;
    fs::write(workspace.join("b.txt"), "new\n")?;
    session.undo(&mut Script::new(&[true]))?;
    assert_eq!(fs::read_to_string(workspace.join("a.txt"))?, "base\n");
    assert!(!workspace.join("b.txt").exists());
    let error = session
        .undo(&mut Script::new(&[true]))
        .unwrap_err()
        .to_string();
    assert!(error.contains("no recorded workspace changes"), "{error}");
    Ok(())
}

#[test]
fn undo_restores_files_deleted_together_with_their_directory() -> Result<()> {
    let dir = root("undo-deleted-directory")?;
    let root = dir.path();
    let workspace = root.join("work");
    fs::create_dir_all(workspace.join("sub/deep"))?;
    fs::write(workspace.join("sub/deep/f.txt"), "kept\n")?;
    let config = config(&workspace, root)?;
    let mut model = Fixture {
        replies: VecDeque::from([call("rm -r sub; echo done"), reply("done")]),
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, "remove the tree")?;
    assert!(!workspace.join("sub").exists());
    session.undo(&mut Script::new(&[true]))?;
    assert_eq!(
        fs::read_to_string(workspace.join("sub/deep/f.txt"))?,
        "kept\n"
    );
    Ok(())
}

/// Run `praxis session ID revert` on a pseudo-terminal, send `answer` once it
/// asks, and return the exit status and everything it printed.
fn revert_on_terminal(
    workspace: &Path,
    root: &Path,
    id: &str,
    answer: &str,
) -> Result<(bool, String)> {
    use portable_pty::{CommandBuilder, PtySize, native_pty_system};
    use std::io::Read;
    let pair = native_pty_system().openpty(PtySize {
        rows: 24,
        cols: 200,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_praxis"));
    cmd.args(["--workspace"]);
    cmd.arg(workspace);
    cmd.arg("--config");
    cmd.arg(root.join("config.toml"));
    cmd.arg("--state-dir");
    cmd.arg(root.join("state"));
    cmd.args(["session", id, "revert"]);
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut screen = String::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !screen.contains("[y/N]") {
        let chunk = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| format!("no question: {screen}"))?;
        screen.push_str(&String::from_utf8_lossy(&chunk));
    }
    writer.write_all(answer.as_bytes())?;
    writer.flush()?;
    let status = child.wait()?;
    drop(writer);
    while let Ok(chunk) = rx.recv_timeout(Duration::from_millis(200)) {
        screen.push_str(&String::from_utf8_lossy(&chunk));
    }
    Ok((status.success(), screen))
}

#[test]
fn cli_revert_asks_on_a_terminal_and_never_accepts_without_one() -> Result<()> {
    // Keep the daemon socket under macOS SUN_LEN even with its long TMPDIR.
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    fs::write(workspace.join("a.txt"), "base\n")?;
    let config = config(&workspace, root)?;
    let mut model = Fixture {
        replies: VecDeque::from([call("printf 'agent\\n' > a.txt; echo done"), reply("done")]),
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    session.turn(&mut model, "change a file")?;
    drop(session);

    let revert = |input: &[u8], extra: &[&str]| -> Result<Output> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_praxis"))
            .arg("--workspace")
            .arg(&workspace)
            .arg("--config")
            .arg(root.join("config.toml"))
            .arg("--state-dir")
            .arg(root.join("state"))
            .args(["session", &id, "revert"])
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        drop(child.stdin.take().map(|mut stdin| stdin.write_all(input)));
        Ok(child.wait_with_output()?)
    };
    let unchanged = || -> Result<()> {
        assert_eq!(fs::read_to_string(workspace.join("a.txt"))?, "agent\n");
        Ok(())
    };
    // Standard input that is not a terminal is never an answer, even a yes.
    for input in [&b""[..], b"y\n", b"yes\n"] {
        let output = revert(input, &[])?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{input:?}");
        assert!(stderr.contains("a.txt"), "{stderr}");
        assert!(stderr.contains("refused revert"), "{stderr}");
        assert!(!stderr.contains("[y/N]"), "{stderr}");
        assert!(
            stdout.contains("no files were changed"),
            "{input:?}: {stdout}"
        );
        unchanged()?;
    }
    // On a terminal only a plain yes counts.
    for answer in ["\r", "n\r", "yes please\r", "y\x1b\r", "\x04"] {
        let (success, screen) = revert_on_terminal(&workspace, root, &id, answer)?;
        assert!(success, "{answer:?}: {screen}");
        assert!(screen.contains("a.txt"), "{screen}");
        assert!(
            screen.contains("no files were changed"),
            "{answer:?}: {screen}"
        );
        unchanged()?;
    }
    let (success, screen) = revert_on_terminal(&workspace, root, &id, " YES \r")?;
    assert!(success, "{screen}");
    assert_eq!(fs::read_to_string(workspace.join("a.txt"))?, "base\n");

    // `--yes` is the way a script accepts.
    let mut model = Fixture {
        replies: VecDeque::from([call("printf 'again\\n' > a.txt; echo done"), reply("done")]),
    };
    let mut session = Session::resume(&config, &id)?;
    session.turn(&mut model, "change it again")?;
    drop(session);
    let output = revert(b"", &["--yes"])?;
    assert!(output.status.success());
    assert_eq!(fs::read_to_string(workspace.join("a.txt"))?, "base\n");
    let output = revert(b"", &["--yes"])?;
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no recorded workspace changes"));
    // The revert started a daemon for this state directory.
    Command::new(env!("CARGO_BIN_EXE_praxis"))
        .arg("--state-dir")
        .arg(root.join("state"))
        .args(["daemon", "stop"])
        .output()?;
    Ok(())
}

#[test]
fn a_turn_that_changes_files_writes_one_workspace_changed_event() -> Result<()> {
    let dir = root("undo-changed-event")?;
    let root = dir.path();
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    fs::write(workspace.join("old.txt"), "one\ntwo\n")?;
    let config = config(&workspace, root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call("printf 'one\\nTWO\\n' > old.txt; printf 'new\\n' > new.txt"),
            reply("done"),
            call("true"),
            reply("nothing"),
        ]),
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    session.turn(&mut model, "edit and create")?;
    session.turn(&mut model, "change nothing")?;

    let db = Connection::open(root.join("state/history.db"))?;
    let mut statement =
        db.prepare("SELECT payload FROM events WHERE session_id=?1 AND kind='workspace_changed'")?;
    let payloads: Vec<Value> = statement
        .query_map([&id], |row| row.get::<_, String>(0))?
        .map(|text| Ok(serde_json::from_str(&text?)?))
        .collect::<Result<_>>()?;
    assert_eq!(payloads.len(), 1, "{payloads:?}");
    let files = payloads[0]["files"].as_array().unwrap();
    let file = |path: &str| files.iter().find(|file| file["path"] == path).unwrap();
    let edited = file("old.txt");
    assert_eq!(edited["status"], "modified");
    assert_eq!(
        (edited["added"].as_u64(), edited["removed"].as_u64()),
        (Some(1), Some(1))
    );
    let diff = edited["diff"].as_str().unwrap();
    assert!(
        diff.contains("--- a/old.txt") && diff.contains("-two") && diff.contains("+TWO"),
        "{diff}"
    );
    let created = file("new.txt");
    assert_eq!(created["status"], "added");
    assert!(created["diff"].as_str().unwrap().contains("+new"));
    Ok(())
}

#[test]
fn turn_diff_compares_endpoints_and_reports_external_edits() -> Result<()> {
    use praxis::rpc::types::TurnRange;
    let dir = root("turn-diff")?;
    let workspace = dir.path().join("work");
    fs::create_dir_all(&workspace)?;
    let path = workspace.join("file");
    fs::write(&path, "base\n")?;
    let config = config(&workspace, dir.path())?;
    let mut session = Session::create(&config)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call("echo extra >> file"),
            reply("added"),
            call("echo base > file"),
            reply("removed"),
            call("echo third >> file; echo new > untracked"),
            reply("third"),
        ]),
    };
    let range = |end: &str| TurnRange {
        from_turn: "t1".into(),
        to_turn: Some(end.into()),
        path: Some("file".into()),
    };
    session.turn(&mut model, "add")?;
    session.turn(&mut model, "remove")?;
    let clean = session.diff(&range("t2"))?;
    assert_eq!(clean["complete"], true, "{clean}");
    assert_eq!(clean["files"], json!([]));
    fs::write(&path, "manual\n")?;
    assert_eq!(
        session.diff(&range("t2"))?["conflicts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    session.turn(&mut model, "third")?;
    let diff = session.diff(&range("t3"))?;
    assert_eq!(diff["gaps"][0]["before_turn"], "t3");
    assert_eq!(diff["source"], "unknown");
    assert_eq!(diff["files"][0]["added"], 2);
    assert_eq!(diff["files"].as_array().unwrap().len(), 1);
    let mode = fs::metadata(&path)?.permissions().mode();
    let mut reject = Script::new(&[false]);
    session.undo(&mut reject)?;
    assert!(reject.seen[0].contains("untracked"));
    assert_eq!(fs::metadata(&path)?.permissions().mode(), mode);
    assert_eq!(fs::read_to_string(path)?, "manual\nthird\n");
    assert_eq!(fs::read_to_string(workspace.join("untracked"))?, "new\n");
    let latest = TurnRange {
        from_turn: "t3".into(),
        to_turn: None,
        path: None,
    };
    assert_eq!(session.diff(&latest)?["can_revert"], true);
    session.undo(&mut Script::new(&[true]))?;
    let forgotten = session.diff(&range("t3"))?;
    assert_eq!(forgotten["missing"], json!(["t3"]));
    assert_eq!(forgotten["summaries"][0]["path"], "file");
    assert_eq!(forgotten["files"], json!([]));
    Ok(())
}

#[test]
fn nested_git_snapshot_counts_tracked_source_but_not_ignored_outputs() -> Result<()> {
    let dir = root("nested-ignored")?;
    let workspace = dir.path().join("work");
    let repo = workspace.join("nested");
    fs::create_dir_all(&repo)?;
    git(&repo, &["init", "-q"])?;
    fs::write(repo.join(".gitignore"), "*.gen\nsrc.rs\n")?;
    fs::write(repo.join("src.rs"), "base\n")?;
    git(&repo, &["add", "-f", "src.rs"])?;
    for i in 0..4097 {
        fs::write(repo.join(format!("{i}.gen")), "")?;
    }
    let mut session = Session::create(&config(&workspace, dir.path())?)?;
    let mut model = Fixture {
        replies: VecDeque::from([call("echo edited > nested/src.rs"), reply("done")]),
    };
    session.turn(&mut model, "edit")?;
    let result = session.diff(&praxis::rpc::types::TurnRange {
        from_turn: "t1".into(),
        to_turn: None,
        path: None,
    })?;
    assert_eq!(result["files"][0]["path"], "nested/src.rs", "{result}");
    assert_eq!(result["can_revert"], true);
    session.undo(&mut Script::new(&[true]))?;
    assert_eq!(fs::read_to_string(repo.join("src.rs"))?, "base\n");
    Ok(())
}
