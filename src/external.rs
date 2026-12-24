use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags, Row};
use serde_json::Value;
use walkdir::WalkDir;

use crate::Result;
use crate::rpc::types::{ExternalMessage, ExternalSession};

pub(crate) fn list(source: &str) -> Result<Vec<ExternalSession>> {
    let Some(root) = source_root(source)? else {
        return Ok(Vec::new());
    };
    let mut sessions: Vec<_> = match source {
        "codex" => codex_sessions(&root, None)?,
        "agy" => agy_sessions(&root, None)?,
        _ => unreachable!(),
    }
    .into_values()
    .map(|(session, _)| session)
    .collect();
    sessions.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(sessions)
}

pub(crate) fn read(source: &str, id: &str) -> Result<(ExternalSession, Vec<ExternalMessage>)> {
    let root =
        source_root(source)?.ok_or_else(|| format!("External source {source} is missing"))?;
    let mut sessions = match source {
        "codex" => codex_sessions(&root, Some(id))?,
        "agy" => agy_sessions(&root, Some(id))?,
        _ => unreachable!(),
    };
    let (session, path) = sessions
        .remove(id)
        .ok_or_else(|| format!("External session {source}/{id} was not found"))?;
    let path =
        path.ok_or_else(|| format!("External session {source}/{id} has no local transcript"))?;
    let messages = match source {
        "codex" => codex_messages(BufReader::new(File::open(path)?), session.updated_at)?,
        "agy" => agy_messages(&path, session.updated_at)?,
        _ => unreachable!(),
    };
    Ok((session, messages))
}

fn source_root(source: &str) -> Result<Option<PathBuf>> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path = match source {
        "codex" => std::env::var_os("CODEX_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join(".codex"))),
        "agy" => home.map(|home| home.join(".gemini/antigravity-cli")),
        _ => return Err(format!("Unknown external source: {source}").into()),
    };
    match path.map(|path| path.canonicalize()).transpose() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        result => Ok(result?),
    }
}

type Sessions = HashMap<String, (ExternalSession, Option<PathBuf>)>;

fn source_file(root: &Path, path: &Path) -> Option<PathBuf> {
    let path = root.join(path).canonicalize().ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
}

fn string_column(row: &Row<'_>, index: usize) -> rusqlite::Result<String> {
    Ok(row.get::<_, Option<String>>(index)?.unwrap_or_default())
}

fn session_title(title: &str, id: &str) -> String {
    let first = title.trim().lines().next().unwrap_or(id);
    first
        .chars()
        .take(180)
        .collect::<String>()
        .replace('\t', " ")
}

fn json_string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn seconds(timestamp: &str) -> Option<i64> {
    Some(DateTime::parse_from_rfc3339(timestamp).ok()?.timestamp())
}

fn message_time(timestamp: &str, fallback: i64) -> String {
    DateTime::parse_from_rfc3339(timestamp)
        .map(|time| time.to_rfc3339())
        .unwrap_or_else(|_| format_time(fallback, 0))
}

fn format_time(seconds: i64, nanos: u32) -> String {
    DateTime::<Utc>::from_timestamp(seconds, nanos)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339()
}

fn codex_child(source: &Value) -> bool {
    !source["subagent"].is_null()
        || source.as_str().is_some_and(|source| {
            source.starts_with("subagent")
                || serde_json::from_str::<Value>(source)
                    .is_ok_and(|value| !value["subagent"].is_null())
        })
}

fn codex_sessions(root: &Path, wanted: Option<&str>) -> Result<Sessions> {
    let mut sessions = Sessions::new();
    if let Some(index) = source_file(root, Path::new("state_5.sqlite")) {
        let db = open_db(&index)?;
        let mut query = db.prepare(
            "SELECT id, title, cwd, updated_at, source, rollout_path FROM threads
             WHERE id IS NOT NULL AND (?1 IS NULL OR id = ?1)",
        )?;
        let mut rows = query.query([wanted])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let title = string_column(row, 1)?;
            let source = Value::String(string_column(row, 4)?);
            let path = source_file(root, Path::new(&string_column(row, 5)?));
            let session = ExternalSession {
                source: "codex".into(),
                title: session_title(&title, &id),
                workspace: string_column(row, 2)?,
                updated_at: row.get::<_, Option<i64>>(3)?.unwrap_or_default(),
                child: codex_child(&source),
                available: path.is_some(),
                id: id.clone(),
            };
            sessions.insert(id, (session, path));
        }
    }
    if wanted.is_some_and(|id| sessions.get(id).is_some_and(|(_, path)| path.is_some())) {
        return Ok(sessions);
    }

    // Inspect only the metadata line of rollouts the SQLite index could not resolve.
    let indexed: HashSet<_> = sessions
        .values()
        .filter_map(|(_, path)| path.clone())
        .collect();
    let mut discovered = HashSet::new();
    for dir in ["sessions", "archived_sessions"] {
        for entry in WalkDir::new(root.join(dir))
            .into_iter()
            .filter_map(|entry| entry.ok())
        {
            if !entry.file_type().is_file()
                || entry.path().extension() != Some(OsStr::new("jsonl"))
                || indexed.contains(entry.path())
            {
                continue;
            }
            let Some(path) = source_file(root, entry.path()) else {
                continue;
            };
            let Some(meta) = codex_rollout_meta(&path) else {
                continue;
            };
            let id = json_string(&meta, "id");
            if id.is_empty() || wanted.is_some_and(|wanted| id != wanted) {
                continue;
            }
            let (session, existing) = sessions.entry(id.to_owned()).or_insert_with(|| {
                let modified = path.metadata().and_then(|meta| meta.modified()).ok();
                let updated_at = modified
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|time| time.as_secs() as i64)
                    .or_else(|| seconds(json_string(&meta, "timestamp")))
                    .unwrap_or_default();
                discovered.insert(id.to_owned());
                (
                    ExternalSession {
                        source: "codex".into(),
                        id: id.to_owned(),
                        title: id.to_owned(),
                        workspace: json_string(&meta, "cwd").to_owned(),
                        updated_at,
                        child: codex_child(&meta["source"]),
                        available: true,
                    },
                    None,
                )
            });
            if existing.is_none() {
                session.available = true;
                *existing = Some(path);
            }
            if wanted.is_some() {
                break;
            }
        }
        if wanted.is_some_and(|id| sessions.get(id).is_some_and(|(_, path)| path.is_some())) {
            break;
        }
    }
    if !discovered.is_empty()
        && let Some(index) = source_file(root, Path::new("session_index.jsonl"))
    {
        for line in BufReader::new(File::open(index)?).lines() {
            let Ok(entry) = serde_json::from_str::<Value>(&line?) else {
                continue;
            };
            let id = json_string(&entry, "id");
            if discovered.contains(id)
                && let Some((session, _)) = sessions.get_mut(id)
            {
                session.title = session_title(json_string(&entry, "thread_name"), id);
                if let Some(updated) = seconds(json_string(&entry, "updated_at")) {
                    session.updated_at = updated;
                }
            }
        }
    }
    Ok(sessions)
}

fn codex_rollout_meta(path: &Path) -> Option<Value> {
    let mut line = String::new();
    BufReader::new(File::open(path).ok()?)
        .read_line(&mut line)
        .ok()?;
    let record: Value = serde_json::from_str(&line).ok()?;
    (record["type"] == "session_meta").then(|| record["payload"].clone())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CodexRecord {
    Response,
    LegacyEvent,
    Completed,
}

fn codex_ignored_line(line: &str) -> bool {
    let Some(fields) = line.strip_prefix('{') else {
        return false;
    };
    let fields = if let Some(timestamp) = fields.strip_prefix(r#""timestamp":""#) {
        let Some((_, fields)) = timestamp.split_once('"') else {
            return false;
        };
        let Some(fields) = fields.strip_prefix(',') else {
            return false;
        };
        fields
    } else {
        fields
    };

    // Match the compact rollout envelope, never the text inside a payload.
    if let Some(payload) = fields.strip_prefix(r#""type":"response_item","payload":{"type":""#) {
        return payload.split_once('"').is_some_and(|(kind, rest)| {
            matches!(
                kind,
                "function_call_output" | "custom_tool_call_output" | "reasoning"
            ) && rest.starts_with([',', '}'])
        });
    }
    fields.starts_with(r#""type":"compacted","payload":"#)
        || fields.starts_with(r#""type":"token_usage_record","payload":"#)
}

fn codex_messages(mut reader: impl BufRead, fallback: i64) -> Result<Vec<ExternalMessage>> {
    let mut turns: Vec<Vec<ExternalMessage>> = Vec::new();
    let mut turn = Vec::new();
    let mut completed = HashSet::new();
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if codex_ignored_line(&line) {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let payload = &record["payload"];
        let kind = json_string(payload, "type");
        let (rank, role, text) = match json_string(&record, "type") {
            "event_msg" => match kind {
                "task_started" | "task_complete" | "turn_started" | "turn_completed"
                | "thread_rolled_back" => {
                    completed.clear();
                    if !turn.is_empty() {
                        turns.push(finish_codex_turn(std::mem::take(&mut turn)));
                    }
                    if kind == "thread_rolled_back" {
                        let count = payload["num_turns"].as_u64().unwrap_or_default();
                        let count = usize::try_from(count).unwrap_or(usize::MAX);
                        turns.truncate(turns.len().saturating_sub(count));
                    }
                    continue;
                }
                "item_completed" => {
                    let item = &payload["item"];
                    let role = match json_string(item, "type") {
                        "UserMessage" => "user",
                        "AgentMessage" => "assistant",
                        _ => continue,
                    };
                    let text = codex_content(item, false);
                    let id = json_string(item, "id");
                    if !text.trim().is_empty() && !id.is_empty() && !completed.insert(id.to_owned())
                    {
                        continue;
                    }
                    (CodexRecord::Completed, role, text)
                }
                "user_message" => (
                    CodexRecord::LegacyEvent,
                    "user",
                    json_string(payload, "message").to_owned(),
                ),
                "agent_message" => (
                    CodexRecord::LegacyEvent,
                    "assistant",
                    json_string(payload, "message").to_owned(),
                ),
                _ => continue,
            },
            "response_item" if kind == "message" => {
                let role = json_string(payload, "role");
                if !matches!(role, "user" | "assistant") {
                    continue;
                }
                (
                    CodexRecord::Response,
                    role,
                    codex_content(payload, role == "user"),
                )
            }
            _ => continue,
        };
        if !text.trim().is_empty() {
            turn.push((
                rank,
                ExternalMessage {
                    role: role.into(),
                    text,
                    at: message_time(json_string(&record, "timestamp"), fallback),
                },
            ));
        }
    }
    turns.push(finish_codex_turn(turn));
    Ok(turns.into_iter().flatten().collect())
}

fn finish_codex_turn(turn: Vec<(CodexRecord, ExternalMessage)>) -> Vec<ExternalMessage> {
    // A response logged for the model can also carry injected user context.
    // Prefer the highest-level representation available per role within each turn.
    let preferred = |role: &str| {
        turn.iter()
            .filter(|(_, message)| message.role == role)
            .map(|(rank, _)| *rank)
            .max()
    };
    let user = preferred("user");
    let assistant = preferred("assistant");
    turn.into_iter()
        .filter_map(|(rank, message)| {
            let best = if message.role == "user" {
                user
            } else {
                assistant
            };
            (Some(rank) == best).then_some(message)
        })
        .collect()
}

fn codex_content(message: &Value, filter_context: bool) -> String {
    message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| {
            matches!(
                json_string(part, "type"),
                "text" | "Text" | "input_text" | "output_text"
            )
        })
        .filter_map(|part| part["text"].as_str())
        .filter(|text| !filter_context || !codex_injected(text))
        .collect::<Vec<_>>()
        .join("\n")
}

fn codex_injected(text: &str) -> bool {
    let text = text.trim_start();
    [
        "# AGENTS.md instructions",
        "<INSTRUCTIONS>",
        "<environment_context>",
        "<user_instructions>",
        "<developer_instructions>",
        "<subagent_notification>",
        "<collaboration_mode>",
        "<permissions instructions>",
        "<skill>",
        "<system-reminder>",
    ]
    .iter()
    .any(|prefix| text.starts_with(prefix))
}

fn agy_sessions(root: &Path, wanted: Option<&str>) -> Result<Sessions> {
    let mut sessions = Sessions::new();
    let Some(index) = source_file(root, Path::new("conversation_summaries.db")) else {
        return Ok(sessions);
    };
    let db = open_db(&index)?;
    let mut query = db.prepare(
        "SELECT conversation_id, title, workspace_uris, unixepoch(last_modified_time),
                nesting_depth, parent_conversation_id
         FROM conversation_summaries
         WHERE conversation_id IS NOT NULL AND (?1 IS NULL OR conversation_id = ?1)",
    )?;
    let mut rows = query.query([wanted])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let path = (Path::new(&id).file_name() == Some(OsStr::new(&id)))
            .then(|| source_file(root, &Path::new("conversations").join(format!("{id}.db"))))
            .flatten();
        let session = ExternalSession {
            source: "agy".into(),
            title: session_title(&string_column(row, 1)?, &id),
            workspace: agy_workspace(&string_column(row, 2)?),
            updated_at: row.get::<_, Option<i64>>(3)?.unwrap_or_default(),
            child: row.get::<_, Option<i64>>(4)?.unwrap_or_default() > 0
                || !string_column(row, 5)?.is_empty(),
            available: path.is_some(),
            id: id.clone(),
        };
        sessions.insert(id, (session, path));
    }
    Ok(sessions)
}

fn agy_workspace(uris: &str) -> String {
    let uris = serde_json::from_str::<Vec<String>>(uris).unwrap_or_default();
    let Some(uri) = uris.first() else {
        return String::new();
    };
    url::Url::parse(uri)
        .ok()
        .and_then(|url| url.to_file_path().ok())
        .map_or_else(|| uri.clone(), |path| path.to_string_lossy().into_owned())
}

fn agy_messages(path: &Path, fallback: i64) -> Result<Vec<ExternalMessage>> {
    let db = open_db(path)?;
    let mut query = db.prepare(
        "SELECT step_type, metadata, step_payload, idx FROM steps
         WHERE step_type = 14 AND step_payload IS NOT NULL
         UNION ALL
         SELECT step_type, metadata, step_payload, idx FROM steps
         WHERE step_type = 15 AND step_payload IS NOT NULL
         ORDER BY idx",
    )?;
    let mut rows = query.query([])?;
    let mut messages = Vec::new();
    while let Some(row) = rows.next()? {
        let step: i64 = row.get(0)?;
        let payload = row.get_ref(2)?.as_blob()?;
        let Some((role, text)) = agy_text(step, payload) else {
            continue;
        };
        let at = row
            .get_ref(1)?
            .as_blob()
            .ok()
            .and_then(agy_time)
            .unwrap_or_else(|| format_time(fallback, 0));
        messages.push(ExternalMessage {
            role: role.into(),
            text: text.into(),
            at,
        });
    }
    Ok(messages)
}

fn agy_text(step: i64, payload: &[u8]) -> Option<(&'static str, &str)> {
    let (role, text) = match step {
        14 => {
            let user = proto_bytes(payload, 19)?;
            let text = proto_bytes(user, 2)
                .filter(|text| !text.is_empty())
                .or_else(|| proto_bytes(proto_bytes(user, 3)?, 1))?;
            ("user", text)
        }
        15 => ("assistant", proto_bytes(proto_bytes(payload, 20)?, 1)?),
        _ => return None,
    };
    let text = std::str::from_utf8(text).ok()?;
    (!text.trim().is_empty()).then_some((role, text))
}

fn agy_time(metadata: &[u8]) -> Option<String> {
    let timestamp = proto_bytes(metadata, 1)?;
    let seconds = proto_field(timestamp, 1, 0)?.0 as i64;
    let nanos = proto_field(timestamp, 2, 0).map_or(0, |(nanos, _)| nanos);
    let time = DateTime::<Utc>::from_timestamp(seconds, u32::try_from(nanos).ok()?)?;
    Some(time.to_rfc3339())
}

fn proto_bytes(bytes: &[u8], field: u64) -> Option<&[u8]> {
    proto_field(bytes, field, 2).map(|(_, bytes)| bytes)
}

// Decode only the scalar and length-delimited fields needed by the reader.
fn proto_field(mut bytes: &[u8], field: u64, wire: u64) -> Option<(u64, &[u8])> {
    while !bytes.is_empty() {
        let tag = proto_varint(&mut bytes)?;
        let kind = tag & 7;
        let (number, value) = match kind {
            0 => (proto_varint(&mut bytes)?, &[][..]),
            1 => (0, proto_take(&mut bytes, 8)?),
            2 => {
                let length = usize::try_from(proto_varint(&mut bytes)?).ok()?;
                (0, proto_take(&mut bytes, length)?)
            }
            5 => (0, proto_take(&mut bytes, 4)?),
            _ => return None,
        };
        if tag >> 3 == field && kind == wire {
            return Some((number, value));
        }
    }
    None
}

fn proto_varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 128 {
            return Some(value);
        }
    }
    None
}

fn proto_take<'a>(bytes: &mut &'a [u8], length: usize) -> Option<&'a [u8]> {
    let (value, rest) = bytes.split_at_checked(length)?;
    *bytes = rest;
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_skips_only_known_compact_rollout_prefixes() {
        for line in [
            r#"{"timestamp":"2026-12-24T10:00:00Z","type":"response_item","payload":{"type":"function_call_output","output":"result"}}"#,
            r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","output":"result"}}"#,
            r#"{"type":"response_item","payload":{"type":"reasoning"}}"#,
            r#"{"type":"compacted","payload":{}}"#,
            r#"{"type":"token_usage_record","payload":{}}"#,
        ] {
            assert!(codex_ignored_line(line), "{line}");
        }
        for line in [
            r#"{"type": "response_item","payload":{"type":"function_call_output"}}"#,
            r#"{"payload":{"type":"function_call_output"},"type":"response_item"}"#,
            r#"{"type":"response_item","payload":{"output":"result","type":"function_call_output"}}"#,
            r#"{"type":"response_item","payload":{"type":"unknown"}}"#,
        ] {
            assert!(!codex_ignored_line(line), "{line}");
        }
    }

    #[test]
    fn codex_prefers_visible_events_and_keeps_repeated_messages_across_turns() {
        let mut records = Vec::new();
        for _ in 0..2 {
            records.extend([
                json!({"type":"event_msg","payload":{"type":"task_started"}}),
                json!({"type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"内部指令"}]}}),
                json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>内部上下文"}]}}),
                json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"你好"}]}}),
                json!({"type":"event_msg","payload":{"type":"user_message","message":"你好"}}),
                json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","id":"u","content":[{"type":"text","text":"你好"},{"type":"image","text":"隐藏"}]}}}),
                json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","id":"a","content":[{"type":"Text","text":"收到"}]}}}),
                json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","id":"a","content":[{"type":"Text","text":"收到"}]}}}),
                json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"收到"}]}}),
                json!({"type":"event_msg","payload":{"type":"task_complete"}}),
            ]);
        }
        let input = records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let messages = codex_messages(input.as_bytes(), 1).unwrap();
        let visible: Vec<_> = messages
            .iter()
            .map(|message| (message.role.as_str(), message.text.as_str()))
            .collect();
        assert_eq!(
            visible,
            [
                ("user", "你好"),
                ("assistant", "收到"),
                ("user", "你好"),
                ("assistant", "收到")
            ]
        );
        assert_eq!(messages[0].at, "1970-01-01T00:00:01+00:00");
    }

    #[test]
    fn codex_legacy_response_and_rollback() {
        let input = br#"
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<subagent_notification>hidden"},{"type":"input_text","text":"hello"}]}}
{"type":"response_item","payload":{"type":"function_call_output","output":"hidden"}}
{"type":"event_msg","payload":{"type":"agent_message","message":"reply"}}
{"type":"event_msg","payload":{"type":"task_complete"}}
{"type":"event_msg","payload":{"type":"task_started"}}
{"type":"event_msg","payload":{"type":"user_message","message":"discarded"}}
{"type":"event_msg","payload":{"type":"task_complete"}}
{"type":"compacted","payload":{}}
{"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}}
{"timestamp":"2026-12-24T10:00:00Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"new reply mentions \"type\":\"function_call_output\""}]}}
"#;
        let messages = codex_messages(&input[..], 0).unwrap();
        let visible: Vec<_> = messages
            .iter()
            .map(|message| message.text.as_str())
            .collect();
        assert_eq!(
            visible,
            [
                "hello",
                "reply",
                r#"new reply mentions "type":"function_call_output""#
            ]
        );
        assert_eq!(messages[2].at, "2026-12-24T10:00:00+00:00");
    }

    #[test]
    fn codex_combines_missing_index_rows_and_unindexed_rollouts() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let db = Connection::open(root.join("state_5.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE threads (id TEXT, title TEXT, cwd TEXT, updated_at INTEGER, source TEXT, rollout_path TEXT);
             INSERT INTO threads VALUES ('missing', NULL, NULL, NULL, '{\"subagent\":{}}', 'missing.jsonl');",
        ).unwrap();
        std::fs::create_dir(root.join("sessions")).unwrap();
        std::fs::write(
            root.join("sessions/rollout-standalone.jsonl"),
            r#"{"type":"session_meta","payload":{"id":"standalone","cwd":"/example","source":"cli"}}"#,
        ).unwrap();
        std::fs::write(
            root.join("session_index.jsonl"),
            r#"{"id":"standalone","thread_name":"样例","updated_at":"1970-01-01T00:00:03Z"}"#,
        )
        .unwrap();

        let sessions = codex_sessions(&root, None).unwrap();
        assert_eq!(sessions.len(), 2);
        assert!(sessions["missing"].0.child);
        assert!(!sessions["missing"].0.available);
        assert_eq!(sessions["missing"].0.title, "missing");
        assert!(sessions["standalone"].0.available);
        assert_eq!(sessions["standalone"].0.title, "样例");
        assert_eq!(sessions["standalone"].0.updated_at, 3);
        assert!(
            codex_sessions(&root, Some("../unknown"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn agy_reads_visible_steps_in_order_with_bounded_fields() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("conversation.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);
             INSERT INTO steps VALUES
               (9, 15, NULL, x'A201040A026F6B'),
               (3, 14, x'0A0408071001', x'9A01081206E4BDA0E5A5BD'),
               (6, 14, NULL, x'9A01061A040A026869'),
               (4, 14, NULL, x'9A017F'),
               (2, 34, NULL, x'9A01081206E4BDA0E5A5BD');",
        ).unwrap();
        let messages = agy_messages(&path, 20).unwrap();
        let visible: Vec<_> = messages
            .iter()
            .map(|message| (message.role.as_str(), message.text.as_str()))
            .collect();
        assert_eq!(
            visible,
            [("user", "你好"), ("user", "hi"), ("assistant", "ok")]
        );
        assert_eq!(messages[0].at, "1970-01-01T00:00:07.000000001+00:00");
        assert_eq!(messages[2].at, "1970-01-01T00:00:20+00:00");
        assert!(proto_varint(&mut &[0xff; 10][..]).is_none());
    }

    #[test]
    fn agy_resolves_sessions_from_the_summary_index() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let db = Connection::open(root.join("conversation_summaries.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT, title TEXT, workspace_uris TEXT,
                last_modified_time TEXT, nesting_depth INTEGER, parent_conversation_id TEXT
             );
             INSERT INTO conversation_summaries VALUES
               ('one', '样例', '[\"file:///tmp/a%20b\"]', '1970-01-01 00:00:03.100+00:00', 0, ''),
               ('two', NULL, NULL, NULL, NULL, 'one');",
        )
        .unwrap();
        std::fs::create_dir(root.join("conversations")).unwrap();
        File::create(root.join("conversations/one.db")).unwrap();
        File::create(root.join("conversations/orphan.db")).unwrap();
        let sessions = agy_sessions(&root, None).unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions["one"].0.workspace, "/tmp/a b");
        assert_eq!(sessions["one"].0.updated_at, 3);
        assert!(sessions["one"].0.available);
        assert!(sessions["two"].0.child);
        assert!(!sessions["two"].0.available);
        assert!(agy_sessions(&root, Some("orphan")).unwrap().is_empty());
    }
}
