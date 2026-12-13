use praxis::{
    Provider, Result, Session, UndoApprover,
    config::{Config, Options},
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    env, fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct Fixture {
    replies: VecDeque<Value>,
}

impl Provider for Fixture {
    fn respond(&mut self, _request: Value) -> Result<Vec<Value>> {
        Ok(
            self.replies.pop_front().ok_or("unexpected model request")?["output"]
                .as_array()
                .cloned()
                .ok_or("reply without output")?,
        )
    }
}

fn call(code: &str) -> Value {
    json!({"output": [{
        "type": "function_call",
        "name": "execute",
        "call_id": "undo-call",
        "arguments": json!({"code": code}).to_string()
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
    fn confirm(&mut self, preview: &str) -> Result<bool> {
        self.seen.push(preview.to_owned());
        if let Some((path, content)) = self.touch.take() {
            fs::write(path, content)?;
        }
        Ok(self.answers.pop_front().unwrap_or(false))
    }
}

fn root(name: &str) -> Result<PathBuf> {
    let base = if Path::new("/tmp").is_dir() {
        PathBuf::from("/tmp")
    } else {
        env::temp_dir()
    };
    let root = base.join(format!(
        "praxis-{name}-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    fs::create_dir_all(&root)?;
    Ok(root)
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
    let root = root("undo-non-git")?;
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    fs::write(workspace.join("tracked.txt"), "base\n")?;
    let config = config(&workspace, &root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "await praxis.fs.write('tracked.txt','agent\\n',{expected:'base\\n'});\
                 return 'done';",
            ),
            reply("done"),
        ]),
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, "change a file")?;

    let result = session.undo(&mut Script::new(&[true]))?;
    assert!(result.contains("undid t1"), "{result}");
    assert_eq!(fs::read_to_string(workspace.join("tracked.txt"))?, "base\n");
    Ok(())
}

#[test]
fn undo_restores_dirty_added_deleted_and_permissions_without_ignored_files() -> Result<()> {
    let root = root("undo-restore")?;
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
    let config = config(&workspace, &root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "await praxis.fs.write('modified.txt','agent\\n',{expected:'dirty\\n'});\
                 await praxis.fs.write('added.txt','new\\n');\
                 await praxis.shell(\"rm deleted.txt; chmod 600 modified.txt; \
                 rm shrink.txt; printf 'small now\\n' > large.txt; \
                 rm indexed; mkdir indexed; printf 'inside\\n' > indexed/file.txt; \
                 printf 'changed\\n' > ignored.txt; printf 'changed\\n' > hard.txt\");\
                 await praxis.fs.write('shrink.txt','x'.repeat(1048577));\
                 await praxis.fs.write('.gitignore','ignored.txt\\n',{expected:'ignored.txt\\nflip.txt\\n'});\
                 await praxis.fs.write('flip.txt','now visible\\n',{expected:'hidden\\n'});\
                 return 'done';",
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
    assert_eq!(paths, 4, "{snapshot_error:?}; changed={changed}");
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
    assert_eq!(fs::read_to_string(workspace.join("hard.txt"))?, "changed\n");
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
    let root = root("undo-ignored-directory")?;
    let workspace = root.join("work");
    let target = workspace.join("target");
    fs::create_dir_all(&target)?;
    git(&workspace, &["init", "-q"])?;
    fs::write(workspace.join(".gitignore"), "target/\n")?;
    fs::write(workspace.join("tracked.txt"), "base\n")?;
    for index in 0..=4096 {
        fs::write(target.join(format!("ignored-{index}.txt")), "")?;
    }
    let config = config(&workspace, &root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "await praxis.fs.write('tracked.txt','first\\n',{expected:'base\\n'});\
                 return 'first';",
            ),
            reply("first"),
            call(
                "await praxis.fs.write('.gitignore','',{expected:'target/\\n'});\
                 await praxis.fs.write('tracked.txt','second\\n',{expected:'base\\n'});\
                 return 'second';",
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
    let root = root("undo-conflict")?;
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    git(&workspace, &["init", "-q"])?;
    fs::write(workspace.join("protected.txt"), "base\n")?;
    let config = config(&workspace, &root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "await praxis.fs.write('protected.txt','agent\\n',{expected:'base\\n'});\
                 return 'done';",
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
    let root = root("undo-limit")?;
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    for index in 0..=4096 {
        fs::write(workspace.join(format!("file-{index}")), "")?;
    }
    let config = config(&workspace, &root)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call("return 'ok';"),
            reply("ok"),
            call(
                "await praxis.fs.write('tracked.txt','agent\\n',{expected:'base\\n'});\
                 return 'retried';",
            ),
            reply("retried"),
        ]),
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    assert_eq!(session.turn(&mut model, "run without undo evidence")?, "ok");
    let db = Connection::open(root.join("state/history.db"))?;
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
    let root = root("undo-abort")?;
    let workspace = root.join("work");
    fs::create_dir_all(&workspace)?;
    for index in 0..=4096 {
        fs::write(workspace.join(format!("file-{index}")), "")?;
    }
    let config = config(&workspace, &root)?;
    let mut model = Fixture {
        replies: VecDeque::from([call("return 'partial';")]),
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
            "await praxis.fs.write('tracked.txt','agent\\n',{expected:'base\\n'});\
             return 'retried';",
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

#[test]
fn a_v1_database_migrates_to_undo_schema_when_opened() -> Result<()> {
    let root = root("undo-migrate")?;
    let workspace = root.join("work");
    let state = root.join("state");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;
    let db = Connection::open(state.join("history.db"))?;
    db.execute_batch(include_str!("../migrations/001.sql"))?;
    drop(db);

    let config = config(&workspace, &root)?;
    let session = Session::create(&config)?;
    drop(session);
    let db = Connection::open(state.join("history.db"))?;
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?,
        2
    );
    db.query_row("SELECT COUNT(*) FROM workspace_turns", [], |row| {
        row.get::<_, i64>(0)
    })?;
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
    let mut child = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .arg("--workspace")
        .arg(workspace)
        .arg("--config")
        .arg(config)
        .arg("--state-dir")
        .arg(state)
        .arg("--session")
        .arg(session)
        .arg("undo")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("undo stdin unavailable")?
        .write_all(b"y\n")?;
    Ok(child.wait_with_output()?)
}

#[test]
fn daemon_undo_keeps_the_session_usable() -> Result<()> {
    let root = root("undo-daemon")?;
    let workspace = root.join("work");
    let state = root.join("state");
    fs::create_dir_all(&workspace)?;
    git(&workspace, &["init", "-q"])?;
    fs::write(workspace.join("a.txt"), "a0\n")?;
    fs::write(workspace.join("b.txt"), "b0\n")?;
    let config = config(&workspace, &root)?;
    let config_path = root.join("config.toml");
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "await praxis.fs.write('a.txt','a1\\n',{expected:'a0\\n'});\
                 return 'one';",
            ),
            reply("one"),
            call(
                "await praxis.fs.write('b.txt','b1\\n',{expected:'b0\\n'});\
                 return 'two';",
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
        .args(["daemon", "start"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let socket = state.join("daemon.sock");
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
