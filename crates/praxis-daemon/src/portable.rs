//! Portable session export, preview, and safe import into a fresh session identity.
//!
//! Exports only user-readable history and explicitly requested reachable attachments.
//! Never exports credentials, config paths, original permissions, pending decisions or
//! questions, pending inbox commands, watches, schedules, or running jobs/processes.

use crate::{
    Result,
    config::{Config, project_root},
    history,
    images::ImageRef,
    rpc::types::{
        ExportExcludedCounts, SessionExportParams, SessionExportResult, SessionImportPreviewResult,
        SessionImportResult,
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{OptionalExtension, params};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, IgnoredAny, MapAccess, Visitor},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt,
    fs::{self, File, OpenOptions},
    io::{BufReader, BufWriter, Write},
    marker::PhantomData,
    path::{Path, PathBuf},
};

pub const BUNDLE_FORMAT: &str = "praxis-session-export";
pub const BUNDLE_VERSION: u32 = 1;
const SENSITIVE_CONTENT_WARNING: &str =
    "导出内容可能包含业务敏感文本，请确认范围和目标工作区；不会自动发往外部。";

const EXPORTABLE_EVENT_KINDS: &[&str] = &[
    "turn_started",
    "turn_finished",
    "turn_failed",
    "turn_cancelled",
    "user_message",
    "model_output",
    "tool_images",
    "execution_started",
    "execution_finished",
    "context_fold",
    "context_compact",
    "goal_set",
    "goal_done",
    "goal_cleared",
    "todo_updated",
    "message_pinned",
    "message_unpinned",
    "artifact_added",
    "result_published",
    "agent_report",
    "session_notice",
    "ui_table",
    "ui_panel",
];

#[derive(Debug, Clone, Serialize)]
struct PortableBundle {
    format: String,
    version: u32,
    exported_at: i64,
    source_session_id: String,
    source_workspace: String,
    include_artifacts: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    through_turn: Option<String>,
    through_seq: i64,
    events: Vec<PortableEvent>,
    #[serde(default)]
    images: Vec<PortableImage>,
    #[serde(default)]
    artifacts: Vec<PortableArtifact>,
    #[serde(default)]
    excluded: ExportExcludedCounts,
    #[serde(default)]
    sensitive_content_warning: String,
}

struct PortableBundleDoc<I, A> {
    format: String,
    version: u32,
    source_session_id: String,
    source_workspace: String,
    events: Vec<PortableEvent>,
    images: Vec<I>,
    artifacts: Vec<A>,
    excluded: ExportExcludedCounts,
    sensitive_content_warning: String,
    unknown_fields_ignored: Vec<String>,
}

impl<'de, I, A> Deserialize<'de> for PortableBundleDoc<I, A>
where
    I: Deserialize<'de>,
    A: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct BundleVisitor<I, A>(PhantomData<(I, A)>);

        impl<'de, I, A> Visitor<'de> for BundleVisitor<I, A>
        where
            I: Deserialize<'de>,
            A: Deserialize<'de>,
        {
            type Value = PortableBundleDoc<I, A>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M>(self, mut map: M) -> std::result::Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut format: Option<String> = None;
                let mut version: Option<u32> = None;
                let mut exported_at: Option<i64> = None;
                let mut source_session_id: Option<String> = None;
                let mut source_workspace: Option<String> = None;
                let mut include_artifacts: Option<bool> = None;
                let mut through_turn: Option<Option<String>> = None;
                let mut through_seq: Option<i64> = None;
                let mut events: Option<Vec<PortableEvent>> = None;
                let mut images: Option<Vec<I>> = None;
                let mut artifacts: Option<Vec<A>> = None;
                let mut excluded: Option<ExportExcludedCounts> = None;
                let mut sensitive_content_warning: Option<String> = None;
                let mut unknown_fields_ignored = Vec::new();

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "format" => {
                            if format.is_some() {
                                return Err(de::Error::duplicate_field("format"));
                            }
                            format = Some(map.next_value()?);
                        }
                        "version" => {
                            if version.is_some() {
                                return Err(de::Error::duplicate_field("version"));
                            }
                            version = Some(map.next_value()?);
                        }
                        "exported_at" => {
                            if exported_at.is_some() {
                                return Err(de::Error::duplicate_field("exported_at"));
                            }
                            exported_at = Some(map.next_value()?);
                        }
                        "source_session_id" => {
                            if source_session_id.is_some() {
                                return Err(de::Error::duplicate_field("source_session_id"));
                            }
                            source_session_id = Some(map.next_value()?);
                        }
                        "source_workspace" => {
                            if source_workspace.is_some() {
                                return Err(de::Error::duplicate_field("source_workspace"));
                            }
                            source_workspace = Some(map.next_value()?);
                        }
                        "include_artifacts" => {
                            if include_artifacts.is_some() {
                                return Err(de::Error::duplicate_field("include_artifacts"));
                            }
                            include_artifacts = Some(map.next_value()?);
                        }
                        "through_turn" => {
                            if through_turn.is_some() {
                                return Err(de::Error::duplicate_field("through_turn"));
                            }
                            through_turn = Some(map.next_value()?);
                        }
                        "through_seq" => {
                            if through_seq.is_some() {
                                return Err(de::Error::duplicate_field("through_seq"));
                            }
                            through_seq = Some(map.next_value()?);
                        }
                        "events" => {
                            if events.is_some() {
                                return Err(de::Error::duplicate_field("events"));
                            }
                            events = Some(map.next_value()?);
                        }
                        "images" => {
                            if images.is_some() {
                                return Err(de::Error::duplicate_field("images"));
                            }
                            images = Some(map.next_value()?);
                        }
                        "artifacts" => {
                            if artifacts.is_some() {
                                return Err(de::Error::duplicate_field("artifacts"));
                            }
                            artifacts = Some(map.next_value()?);
                        }
                        "excluded" => {
                            if excluded.is_some() {
                                return Err(de::Error::duplicate_field("excluded"));
                            }
                            excluded = Some(map.next_value()?);
                        }
                        "sensitive_content_warning" => {
                            if sensitive_content_warning.is_some() {
                                return Err(de::Error::duplicate_field(
                                    "sensitive_content_warning",
                                ));
                            }
                            sensitive_content_warning = Some(map.next_value()?);
                        }
                        _ => {
                            let _: IgnoredAny = map.next_value()?;
                            unknown_fields_ignored.push(key);
                        }
                    }
                }

                let _ = exported_at.ok_or_else(|| de::Error::missing_field("exported_at"))?;
                let _ = include_artifacts
                    .ok_or_else(|| de::Error::missing_field("include_artifacts"))?;
                let _ = through_seq.ok_or_else(|| de::Error::missing_field("through_seq"))?;
                let _ = through_turn;

                Ok(PortableBundleDoc {
                    format: format.ok_or_else(|| de::Error::missing_field("format"))?,
                    version: version.ok_or_else(|| de::Error::missing_field("version"))?,
                    source_session_id: source_session_id
                        .ok_or_else(|| de::Error::missing_field("source_session_id"))?,
                    source_workspace: source_workspace
                        .ok_or_else(|| de::Error::missing_field("source_workspace"))?,
                    events: events.ok_or_else(|| de::Error::missing_field("events"))?,
                    images: images.unwrap_or_default(),
                    artifacts: artifacts.unwrap_or_default(),
                    excluded: excluded.unwrap_or_default(),
                    sensitive_content_warning: sensitive_content_warning.unwrap_or_default(),
                    unknown_fields_ignored,
                })
            }
        }

        deserializer.deserialize_map(BundleVisitor(PhantomData))
    }
}

#[derive(Deserialize)]
struct PortablePreviewImage {
    sha256: String,
    #[serde(default)]
    name: Option<String>,
    included: bool,
    #[serde(default)]
    data_base64: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct PortablePreviewArtifact {
    id: String,
    #[serde(default)]
    name: Option<String>,
    included: bool,
    #[serde(default)]
    data_base64: Option<IgnoredAny>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PortableEvent {
    seq: i64,
    turn_id: String,
    kind: String,
    payload: Value,
    #[serde(default)]
    at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PortableImage {
    sha256: String,
    mime: String,
    width: u32,
    height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    included: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data_base64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PortableArtifact {
    id: String,
    size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_at: Option<i64>,
    extension: String,
    included: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data_base64: Option<String>,
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn image_ext(mime: &str) -> Result<&'static str> {
    match mime {
        "image/png" => Ok("png"),
        "image/jpeg" => Ok("jpg"),
        "image/gif" => Ok("gif"),
        "image/webp" => Ok("webp"),
        other => Err(format!("unsupported image mime in bundle: {other}").into()),
    }
}

fn safe_extension(path: &str) -> String {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("bin");
    if !ext.is_empty() && ext.len() <= 16 && ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        ext.to_ascii_lowercase()
    } else {
        "bin".to_owned()
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    crate::sha256_hex(bytes)
}

fn count_messages(events: &[PortableEvent]) -> usize {
    events
        .iter()
        .filter(|e| {
            e.kind == "user_message"
                || (e.kind == "model_output"
                    && e.payload
                        .as_array()
                        .is_some_and(|items| items.iter().any(|i| i["type"] == "message")))
        })
        .count()
}

fn strip_origin(payload: &mut Value) {
    if let Some(obj) = payload.as_object_mut() {
        obj.remove("origin");
    }
}

fn collect_event_images(events: &[PortableEvent]) -> BTreeMap<String, ImageRef> {
    let mut images = BTreeMap::new();
    for event in events {
        if !matches!(event.kind.as_str(), "user_message" | "tool_images") {
            continue;
        }
        let Some(items) = event.payload["images"].as_array() else {
            continue;
        };
        for item in items {
            if let Ok(img) = serde_json::from_value::<ImageRef>(item.clone()) {
                images.entry(img.sha256.clone()).or_insert(img);
            }
        }
    }
    images
}

fn collect_event_artifact_ids(events: &[PortableEvent]) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for event in events {
        match event.kind.as_str() {
            "artifact_added" => {
                if let Some(id) = event.payload["id"].as_str() {
                    ids.insert(id.to_owned());
                }
            }
            "execution_finished" => {
                if let Some(raw) = event.payload["output"].as_str()
                    && let Ok(parsed) = serde_json::from_str::<Value>(raw)
                    && let Some(id) = parsed["outputId"].as_str()
                {
                    ids.insert(id.to_owned());
                }
            }
            "result_published" => {
                if let Some(items) = event.payload["artifacts"].as_array() {
                    for item in items {
                        if let Some(id) = item["id"].as_str() {
                            ids.insert(id.to_owned());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    ids
}

fn resolve_through_seq(
    db: &rusqlite::Connection,
    session_id: &str,
    through_turn: Option<&str>,
) -> Result<i64> {
    let Some(turn) = through_turn else {
        return Ok(db.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id=?1",
            [session_id],
            |r| r.get(0),
        )?);
    };
    let end: Option<i64> = db
        .query_row(
            "SELECT COALESCE(MAX(seq) FILTER (WHERE kind IN ('turn_finished','turn_failed','turn_cancelled')), MAX(seq))
             FROM events WHERE session_id=?1 AND turn_id=?2",
            params![session_id, turn],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    end.ok_or_else(|| format!("unknown turn {turn}").into())
}

fn excluded_counts(db: &rusqlite::Connection, session_id: &str) -> Result<ExportExcludedCounts> {
    let mut opened = HashSet::new();
    let mut resolved = HashSet::new();
    let mut permissions = 0usize;
    let mut stmt = db.prepare(
        "SELECT kind, payload FROM events
         WHERE session_id=?1 AND kind IN ('decision_opened','decision_resolved','mode_changed','sandbox_changed')",
    )?;
    let rows = stmt.query_map([session_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (kind, raw) = row?;
        match kind.as_str() {
            "decision_opened" => {
                if let Ok(v) = serde_json::from_str::<Value>(&raw)
                    && let Some(id) = v["decision_id"].as_str()
                {
                    opened.insert(id.to_owned());
                }
            }
            "decision_resolved" => {
                if let Ok(v) = serde_json::from_str::<Value>(&raw)
                    && let Some(id) = v["decision_id"].as_str()
                {
                    resolved.insert(id.to_owned());
                }
            }
            "mode_changed" | "sandbox_changed" => permissions += 1,
            _ => {}
        }
    }
    let pending_decisions = opened.difference(&resolved).count();
    let active_jobs: i64 = db.query_row(
        "SELECT COUNT(*) FROM jobs WHERE session_id=?1 AND state IN ('starting','running')",
        [session_id],
        |r| r.get(0),
    )?;
    let watches: i64 = db.query_row(
        "SELECT COUNT(*) FROM watches WHERE holder=?1 OR target=?1",
        [session_id],
        |r| r.get(0),
    )?;
    let schedules: i64 = db.query_row(
        "SELECT COUNT(*) FROM schedules WHERE session_id=?1",
        [session_id],
        |r| r.get(0),
    )?;
    let pending_inbox: i64 = db.query_row(
        "SELECT COUNT(*) FROM events
         WHERE session_id=?1
           AND kind IN ('inbox_queued','inbox_steered','inbox_redirected')
           AND seq NOT IN (
             SELECT CAST(json_extract(payload,'$.source_seq') AS INTEGER)
             FROM events
             WHERE session_id=?1
               AND kind IN ('user_message','inbox_dismissed')
               AND json_extract(payload,'$.source_seq') IS NOT NULL
           )",
        [session_id],
        |r| r.get(0),
    )?;
    Ok(ExportExcludedCounts {
        pending_decisions,
        active_jobs: active_jobs.max(0) as usize,
        pending_inbox: pending_inbox.max(0) as usize,
        watches: watches.max(0) as usize,
        schedules: schedules.max(0) as usize,
        permissions,
    })
}

fn atomic_write_json(output: &Path, bundle: &PortableBundle) -> Result<()> {
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::new(&mut temp);
        serde_json::to_writer_pretty(&mut writer, bundle)?;
        writer.write_all(b"\n")?;
        writer.flush()?;
    }
    temp.as_file().sync_all()?;
    temp.persist(output).map_err(|e| e.error)?;
    Ok(())
}

fn read_bundle_doc<I, A>(source: &Path) -> Result<PortableBundleDoc<I, A>>
where
    I: for<'de> Deserialize<'de>,
    A: for<'de> Deserialize<'de>,
{
    let reader = BufReader::new(File::open(source)?);
    let bundle: PortableBundleDoc<I, A> = serde_json::from_reader(reader)
        .map_err(|e| format!("invalid portable bundle JSON: {e}"))?;
    if bundle.format != BUNDLE_FORMAT {
        return Err(format!("unsupported bundle format {}", bundle.format).into());
    }
    if bundle.version != BUNDLE_VERSION {
        return Err(format!("unsupported bundle version {}", bundle.version).into());
    }
    // Image references in history supply blob paths even in bundles without attachments.
    for image in collect_event_images(&bundle.events).values() {
        if !is_valid_sha256(&image.sha256) {
            return Err("invalid image reference in history".into());
        }
    }
    Ok(bundle)
}

/// Export readable history and optional reachable attachments without touching the source session.
pub(crate) fn export_session(
    state: &Path,
    params: &SessionExportParams,
) -> Result<SessionExportResult> {
    let db = history::open_state(state)?;
    let source_workspace: String = db
        .query_row(
            "SELECT workspace FROM sessions WHERE id=?1",
            [&params.session_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| format!("unknown session {}", params.session_id))?;
    let through_seq = resolve_through_seq(&db, &params.session_id, params.through_turn.as_deref())?;
    let mut stmt = db.prepare(
        "SELECT seq, turn_id, kind, payload, at FROM events
         WHERE session_id=?1 AND seq<=?2 ORDER BY seq ASC",
    )?;
    let mut finished_calls: HashMap<String, HashSet<String>> = HashMap::new();
    let mut parsed_events = Vec::new();
    let rows = stmt.query_map(params![&params.session_id, through_seq], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    for row in rows {
        let (seq, turn_id, kind, raw, at) = row?;
        if !EXPORTABLE_EVENT_KINDS.contains(&kind.as_str()) {
            continue;
        }
        let payload: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        if kind == "execution_finished"
            && let Some(call_id) = payload["call_id"].as_str()
        {
            finished_calls
                .entry(turn_id.clone())
                .or_default()
                .insert(call_id.to_owned());
        }
        parsed_events.push((seq, turn_id, kind, payload, at));
    }

    let mut events = Vec::new();
    let mut kept_seqs = HashSet::new();
    for (seq, turn_id, kind, mut payload, at) in parsed_events {
        if kind == "execution_started" {
            let Some(call_id) = payload["call_id"].as_str() else {
                continue;
            };
            if !finished_calls
                .get(&turn_id)
                .is_some_and(|calls| calls.contains(call_id))
            {
                continue;
            }
        }
        if matches!(kind.as_str(), "message_pinned" | "message_unpinned") {
            let Some(target_seq) = payload["source_seq"].as_i64() else {
                continue;
            };
            if !kept_seqs.contains(&target_seq) {
                continue;
            }
        }
        strip_origin(&mut payload);
        kept_seqs.insert(seq);
        events.push(PortableEvent {
            seq,
            turn_id,
            kind,
            payload,
            at,
        });
    }

    let image_refs = collect_event_images(&events);
    let mut images = Vec::new();
    let mut included_images = 0usize;
    let mut missing_images = Vec::new();
    for img in image_refs.into_values() {
        let mut data_base64 = None;
        let mut included = false;
        if params.include_artifacts
            && let Ok(bytes) = fs::read(crate::images::blob_path(state, &img))
        {
            data_base64 = Some(STANDARD.encode(&bytes));
            included = true;
            included_images += 1;
        } else {
            missing_images.push(img.name.clone().unwrap_or_else(|| img.sha256.clone()));
        }
        images.push(PortableImage {
            sha256: img.sha256,
            mime: img.mime,
            width: img.width,
            height: img.height,
            name: img.name,
            included,
            data_base64,
        });
    }

    let artifact_ids = collect_event_artifact_ids(&events);
    let mut artifacts = Vec::new();
    let mut included_artifacts = 0usize;
    let mut missing_artifacts = Vec::new();
    if !artifact_ids.is_empty() {
        let mut artifact_stmt = db.prepare(
            "SELECT id, path, size, name, mime, turn_id, sha256, created_at
             FROM artifacts WHERE session_id=?1 AND id=?2",
        )?;
        for id in artifact_ids {
            let row = artifact_stmt
                .query_row(params![&params.session_id, &id], |r| {
                    let size: i64 = r.get(2)?;
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        size.max(0) as u64,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, Option<i64>>(7)?,
                    ))
                })
                .optional()?;
            let Some((row_id, path, size, name, mime, turn_id, sha256, created_at)) = row else {
                continue;
            };
            let label = name.clone().unwrap_or_else(|| row_id.clone());
            let mut data_base64 = None;
            let mut included = false;
            if params.include_artifacts
                && let Ok(bytes) = fs::read(state.join(&path))
            {
                data_base64 = Some(STANDARD.encode(&bytes));
                included = true;
                included_artifacts += 1;
            } else {
                missing_artifacts.push(label);
            }
            artifacts.push(PortableArtifact {
                id: row_id,
                size,
                name,
                mime,
                turn_id,
                sha256,
                created_at,
                extension: safe_extension(&path),
                included,
                data_base64,
            });
        }
    }

    let excluded = excluded_counts(&db, &params.session_id)?;
    let message_count = count_messages(&events);
    let event_count = events.len();
    let bundle = PortableBundle {
        format: BUNDLE_FORMAT.to_owned(),
        version: BUNDLE_VERSION,
        exported_at: crate::schedule::now_millis(),
        source_session_id: params.session_id.clone(),
        source_workspace: source_workspace.clone(),
        include_artifacts: params.include_artifacts,
        through_turn: params.through_turn.clone(),
        through_seq,
        events,
        images,
        artifacts,
        excluded: excluded.clone(),
        sensitive_content_warning: SENSITIVE_CONTENT_WARNING.to_owned(),
    };
    let output_path = PathBuf::from(&params.output);
    atomic_write_json(&output_path, &bundle)?;

    Ok(SessionExportResult {
        output: output_path.display().to_string(),
        session_id: params.session_id.clone(),
        source_workspace,
        event_count,
        message_count,
        included_images,
        missing_images,
        included_artifacts,
        missing_artifacts,
        excluded,
        sensitive_content_warning: SENSITIVE_CONTENT_WARNING.to_owned(),
    })
}

/// Preview what importing `source` into `target_workspace` would create, with zero side effects.
pub(crate) fn preview_import(
    source: &Path,
    target_workspace: &Path,
) -> Result<SessionImportPreviewResult> {
    let bundle = read_bundle_doc::<PortablePreviewImage, PortablePreviewArtifact>(source)?;
    let unknown_fields_ignored = bundle.unknown_fields_ignored;
    let mut included_images = 0usize;
    let mut missing_images = Vec::new();
    for img in &bundle.images {
        if img.included && img.data_base64.is_some() {
            included_images += 1;
        } else {
            missing_images.push(img.name.clone().unwrap_or_else(|| img.sha256.clone()));
        }
    }
    let mut included_artifacts = 0usize;
    let mut missing_artifacts = Vec::new();
    for art in &bundle.artifacts {
        if art.included && art.data_base64.is_some() {
            included_artifacts += 1;
        } else {
            missing_artifacts.push(art.name.clone().unwrap_or_else(|| art.id.clone()));
        }
    }
    let target = target_workspace
        .canonicalize()
        .unwrap_or_else(|_| target_workspace.to_path_buf());
    let warning = if bundle.sensitive_content_warning.is_empty() {
        SENSITIVE_CONTENT_WARNING.to_owned()
    } else {
        bundle.sensitive_content_warning
    };
    Ok(SessionImportPreviewResult {
        format: bundle.format,
        version: bundle.version,
        source_session_id: bundle.source_session_id,
        source_workspace_available: Path::new(&bundle.source_workspace).exists(),
        source_workspace: bundle.source_workspace,
        target_workspace: target.display().to_string(),
        session_count: 1,
        event_count: bundle.events.len(),
        message_count: count_messages(&bundle.events),
        included_images,
        missing_images,
        included_artifacts,
        missing_artifacts,
        excluded: bundle.excluded,
        sensitive_content_warning: warning,
        unknown_fields_ignored,
    })
}

fn rewrite_event_payload(
    kind: &str,
    payload: &mut Value,
    artifact_map: &HashMap<String, String>,
    missing_artifact_ids: &HashSet<String>,
    kept: &HashSet<i64>,
    session_id: &str,
) -> bool {
    strip_origin(payload);
    if let Some(id) = payload.get_mut("session_id") {
        *id = json!(session_id);
    }
    match kind {
        "message_pinned" | "message_unpinned" => {
            let Some(old_seq) = payload["source_seq"].as_i64() else {
                return false;
            };
            return kept.contains(&old_seq);
        }
        "artifact_added" => {
            if let Some(old_id) = payload["id"].as_str().map(str::to_owned) {
                if let Some(new_id) = artifact_map.get(&old_id) {
                    payload["id"] = json!(new_id);
                } else if missing_artifact_ids.contains(&old_id) {
                    payload["missing"] = json!(true);
                }
            }
        }
        "execution_finished" => {
            if let Some(raw) = payload["output"].as_str()
                && let Ok(mut parsed) = serde_json::from_str::<Value>(raw)
                && let Some(old_id) = parsed["outputId"].as_str().map(str::to_owned)
            {
                if let Some(new_id) = artifact_map.get(&old_id) {
                    parsed["outputId"] = json!(new_id);
                    payload["output"] = json!(parsed.to_string());
                } else if missing_artifact_ids.contains(&old_id) {
                    parsed["missing"] = json!(true);
                    payload["output"] = json!(parsed.to_string());
                }
            }
        }
        "result_published" => {
            if let Some(items) = payload["artifacts"].as_array_mut() {
                for item in items {
                    if let Some(id) = item.get_mut("session_id") {
                        *id = json!(session_id);
                    }
                    if let Some(old_id) = item["id"].as_str().map(str::to_owned) {
                        if let Some(new_id) = artifact_map.get(&old_id) {
                            item["id"] = json!(new_id);
                        } else if missing_artifact_ids.contains(&old_id) {
                            item["missing"] = json!(true);
                        }
                    }
                }
            }
        }
        _ => {}
    }
    true
}

struct FileCleanup(Vec<PathBuf>);

impl FileCleanup {
    fn track(&mut self, path: PathBuf) {
        self.0.push(path);
    }

    fn disarm(&mut self) {
        self.0.clear();
    }
}

impl Drop for FileCleanup {
    fn drop(&mut self) {
        for path in self.0.drain(..) {
            let _ = fs::remove_file(path);
        }
    }
}

fn write_new_file(path: &Path, bytes: &[u8], cleanup: &mut FileCleanup) -> Result<bool> {
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => {
            cleanup.track(path.to_path_buf());
            file.write_all(bytes)?;
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(err.into()),
    }
}

struct ArtifactMeta {
    new_id: String,
    rel_path: String,
    size: i64,
    name: Option<String>,
    mime: Option<String>,
    turn_id: Option<String>,
    sha256: String,
    created_at: Option<i64>,
}

/// Import a portable bundle into `target_workspace` as a brand-new, inactive session.
/// Never starts turns, restarts jobs, answers questions, restores permissions, or modifies
/// any file inside `target_workspace`.
pub(crate) fn import_session(config: &Config, source: &Path) -> Result<SessionImportResult> {
    import_doc(config, read_bundle_doc(source)?, history::new_id(), None)
}

pub(crate) fn import_transcript(
    config: &Config,
    session_id: String,
    source: &crate::rpc::types::ExternalSession,
    messages: Vec<crate::rpc::types::ExternalMessage>,
    resume: bool,
) -> Result<SessionImportResult> {
    let mut events = Vec::new();
    let mut turn = 0;
    let mut messages = messages.into_iter().peekable();
    while let Some(m) = messages.next() {
        let user = m.role == "user";
        if user || turn == 0 {
            turn += 1;
        }
        let mut push = |kind: &str, payload: Value| {
            events.push(PortableEvent {
                seq: events.len() as i64 + 1,
                turn_id: format!("external-{turn}"),
                kind: kind.into(),
                payload,
                at: m.at.clone(),
            })
        };
        if user {
            push("user_message", json!({"role":"user","content":m.text}));
        } else {
            push(
                "model_output",
                json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":m.text}]}]),
            );
        }
        if messages.peek().is_none_or(|next| next.role == "user") {
            push("turn_finished", json!({"text":if user{""}else{&m.text}}));
        }
    }
    let doc = PortableBundleDoc {
        format: BUNDLE_FORMAT.into(),
        version: BUNDLE_VERSION,
        source_session_id: source.id.clone(),
        source_workspace: source.workspace.clone(),
        events,
        images: vec![],
        artifacts: vec![],
        excluded: Default::default(),
        sensitive_content_warning: String::new(),
        unknown_fields_ignored: vec![],
    };
    import_doc(
        config,
        doc,
        session_id,
        resume.then_some(source.source.as_str()),
    )
}

fn import_doc(
    config: &Config,
    doc: PortableBundleDoc<PortableImage, PortableArtifact>,
    session_id: String,
    profile: Option<&str>,
) -> Result<SessionImportResult> {
    let state = &config.state_dir;
    let target_workspace = &config.workspace;
    let canonical_ws = target_workspace
        .canonicalize()
        .map_err(|e| format!("target workspace {}: {e}", target_workspace.display()))?;
    if !canonical_ws.is_dir() {
        return Err(format!(
            "target workspace {} is not a directory",
            canonical_ws.display()
        )
        .into());
    }
    let ws_str = canonical_ws.to_str().ok_or("non UTF-8 workspace path")?;
    let project = project_root(&canonical_ws)?;
    let project_str = project.to_str().ok_or("non UTF-8 project path")?;

    let PortableBundleDoc {
        source_session_id,
        source_workspace,
        events,
        images,
        artifacts,
        excluded,
        unknown_fields_ignored,
        ..
    } = doc;

    fs::create_dir_all(state)?;
    let mut cleanup = FileCleanup(Vec::new());

    // Stream-validate and write embedded images one at a time so large payloads never pile up in RAM.
    let mut imported_images = 0usize;
    let mut missing_images = Vec::new();
    let mut blob_dir: Option<PathBuf> = None;
    for img in images {
        let Some(data_base64) = img.data_base64.filter(|_| img.included) else {
            missing_images.push(img.name.unwrap_or(img.sha256));
            continue;
        };
        if !is_valid_sha256(&img.sha256) {
            return Err(format!("invalid image sha256 in bundle: {}", img.sha256).into());
        }
        let ext = image_ext(&img.mime)?;
        let bytes = STANDARD
            .decode(data_base64)
            .map_err(|_| format!("invalid base64 for image {}", img.sha256))?;
        let actual = sha256_hex(&bytes);
        if actual != img.sha256 {
            return Err(format!("image sha256 mismatch for {}", img.sha256).into());
        }
        let dir = match &blob_dir {
            Some(dir) => dir,
            None => {
                let dir = state.join("blobs");
                fs::create_dir_all(&dir)?;
                blob_dir.insert(dir)
            }
        };
        let dest = dir.join(format!("{}.{ext}", img.sha256));
        write_new_file(&dest, &bytes, &mut cleanup)?;
        imported_images += 1;
    }

    // Stream-validate and write embedded artifacts with fresh ids so imports never collide.
    let mut imported_artifacts = 0usize;
    let mut missing_artifacts = Vec::new();
    let mut missing_artifact_ids = HashSet::new();
    let mut artifact_map = HashMap::new();
    let mut artifact_metas = Vec::new();
    let mut artifacts_dir: Option<PathBuf> = None;
    for art in artifacts {
        let Some(data_base64) = art.data_base64.filter(|_| art.included) else {
            missing_artifact_ids.insert(art.id.clone());
            missing_artifacts.push(art.name.unwrap_or(art.id));
            continue;
        };
        let bytes = STANDARD
            .decode(data_base64)
            .map_err(|_| format!("invalid base64 for artifact {}", art.id))?;
        let actual_sha = sha256_hex(&bytes);
        if let Some(expected) = art.sha256.as_deref()
            && (!is_valid_sha256(expected) || actual_sha != expected)
        {
            return Err(format!("artifact sha256 mismatch for {}", art.id).into());
        }
        let new_id = history::new_id();
        let ext = safe_extension(&format!("x.{}", art.extension));
        let rel_path = format!("artifacts/{new_id}.{ext}");
        let dir = match &artifacts_dir {
            Some(dir) => dir,
            None => {
                let dir = state.join("artifacts");
                fs::create_dir_all(&dir)?;
                artifacts_dir.insert(dir)
            }
        };
        let dest = dir.join(format!("{new_id}.{ext}"));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)?;
        cleanup.track(dest);
        file.write_all(&bytes)?;
        artifact_map.insert(art.id, new_id.clone());
        artifact_metas.push(ArtifactMeta {
            new_id,
            rel_path,
            size: bytes.len() as i64,
            name: art.name,
            mime: art.mime,
            turn_id: art.turn_id,
            sha256: actual_sha,
            created_at: art.created_at,
        });
    }

    let mut db = history::connect(&state.canonicalize()?)?;
    let snapshot_id = history::new_id();
    let config_json = serde_json::to_string(&config.session())?;
    let snapshot = crate::context::assemble(config)?.to_value().to_string();

    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO snapshots(id, session_id, body) VALUES (?1, ?2, ?3)",
        params![snapshot_id, session_id, snapshot],
    )?;
    tx.execute(
        "INSERT INTO sessions(id, workspace, project, config, snapshot_id, parent_session,name,manual_name)
         VALUES (?1, ?2, ?3, ?4, ?5, NULL,?6,0)",
        params![
            session_id,
            ws_str,
            project_str,
            config_json,
            snapshot_id,
            crate::nickname::allocate(&tx, None)?
        ],
    )?;

    if let Some(profile) = profile {
        tx.execute(
            "UPDATE sessions SET backend='acp',backend_profile=?2,acp_session_id=?3 WHERE id=?1",
            params![session_id, profile, source_session_id],
        )?;
    }
    // As in historical forks, keep gaps so folds and compaction still point at the same history.
    let mut kept = HashSet::new();
    let mut last_seq = 0;
    {
        let mut event_stmt = tx.prepare(
            "INSERT INTO events(session_id, seq, turn_id, kind, payload, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for mut event in events {
            if !EXPORTABLE_EVENT_KINDS.contains(&event.kind.as_str()) {
                continue;
            }
            if !rewrite_event_payload(
                &event.kind,
                &mut event.payload,
                &artifact_map,
                &missing_artifact_ids,
                &kept,
                &session_id,
            ) {
                continue;
            }
            if event.seq <= last_seq {
                return Err("portable events must have increasing sequence numbers".into());
            }
            last_seq = event.seq;
            let at = if event.at.is_empty() {
                chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
            } else {
                event.at
            };
            event_stmt.execute(params![
                session_id,
                event.seq,
                event.turn_id,
                event.kind,
                event.payload.to_string(),
                at
            ])?;
            history::search::index_event(
                &tx,
                tx.last_insert_rowid(),
                &event.kind,
                &event.turn_id,
                &event.payload,
            )?;
            kept.insert(event.seq);
        }
    }
    let event_count = kept.len();

    if !artifact_metas.is_empty() {
        let mut artifact_stmt = tx.prepare(
            "INSERT INTO artifacts(id, session_id, path, size, name, mime, turn_id, sha256, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for art in &artifact_metas {
            artifact_stmt.execute(params![
                art.new_id,
                session_id,
                art.rel_path,
                art.size,
                art.name,
                art.mime,
                art.turn_id,
                art.sha256,
                art.created_at,
            ])?;
            imported_artifacts += 1;
        }
    }

    tx.execute(
        "UPDATE sessions SET read_through=?2 WHERE id=?1",
        params![session_id, last_seq],
    )?;
    tx.commit()?;
    cleanup.disarm();

    Ok(SessionImportResult {
        session_id,
        source_session_id,
        source_workspace,
        target_workspace: ws_str.to_owned(),
        event_count,
        imported_images,
        missing_images,
        imported_artifacts,
        missing_artifacts,
        excluded,
        unknown_fields_ignored,
    })
}

#[cfg(test)]
pub(crate) fn test_import_config(state: &Path, ws: &Path) -> Result<Config> {
    let config = ws.join("config.toml");
    fs::write(&config, "")?;
    Config::load(crate::config::Options {
        state_dir: Some(state.to_owned()),
        workspace: Some(ws.to_owned()),
        config: Some(config),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_boundaries_keep_original_sequence_numbers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ws = dir.path().join("ws");
        let state = dir.path().join("state");
        fs::create_dir(&ws)?;
        let source = dir.path().join("bundle.json");
        let mut bundle = json!({
            "format": BUNDLE_FORMAT, "version": BUNDLE_VERSION, "exported_at":0,
            "source_session_id":"old", "source_workspace":"old", "include_artifacts":false,
            "through_seq":8, "events":[
                {"seq":1,"turn_id":"a","kind":"turn_started","payload":{}},
                {"seq":4,"turn_id":"a","kind":"turn_finished","payload":{}},
                {"seq":6,"turn_id":"b","kind":"context_fold","payload":{"through":4}},
                {"seq":7,"turn_id":"b","kind":"user_message","payload":{"content":"later"}}
            ]
        });
        fs::write(&source, serde_json::to_vec(&bundle)?)?;
        let cfg = test_import_config(&state, &ws)?;
        let imported = import_session(&cfg, &source)?;
        crate::agent::Session::resume(&cfg, &imported.session_id)?;
        let db = history::open_state(&state)?;
        db.execute("INSERT INTO events(session_id,seq,turn_id,kind,payload) VALUES (?1,8,'a','job_exited','{}')", [&imported.session_id])?;
        assert_eq!(
            resolve_through_seq(&db, &imported.session_id, Some("a"))?,
            4
        );
        assert_eq!(history::read(&state, &imported.session_id, 4)?[0].seq, 6);
        bundle["events"][3]["payload"]["images"] = json!([{
            "sha256":"../other","mime":"image/png","width":1,"height":1
        }]);
        fs::write(&source, serde_json::to_vec(&bundle)?)?;
        assert!(import_session(&cfg, &source).is_err());
        Ok(())
    }

    #[test]
    fn import_rejects_bad_version_and_sha256_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let state = dir.path().join("state");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&state).unwrap();

        let bad_ver = dir.path().join("bad_ver.json");
        fs::write(
            &bad_ver,
            serde_json::to_vec(&json!({
                "format": BUNDLE_FORMAT,
                "version": 99,
                "exported_at": 0,
                "source_session_id": "s1",
                "source_workspace": "/missing",
                "include_artifacts": true,
                "through_seq": 0,
                "events": [],
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(
            preview_import(&bad_ver, &ws)
                .unwrap_err()
                .to_string()
                .contains("unsupported bundle version")
        );

        let bad_sha = dir.path().join("bad_sha.json");
        fs::write(
            &bad_sha,
            serde_json::to_vec(&json!({
                "format": BUNDLE_FORMAT,
                "version": BUNDLE_VERSION,
                "exported_at": 0,
                "source_session_id": "s1",
                "source_workspace": "/missing",
                "include_artifacts": true,
                "through_seq": 0,
                "events": [],
                "images": [{
                    "sha256": "0".repeat(64),
                    "mime": "image/png",
                    "width": 1,
                    "height": 1,
                    "included": true,
                    "data_base64": STANDARD.encode(b"tampered"),
                }],
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(
            import_session(&test_import_config(&state, &ws).unwrap(), &bad_sha)
                .unwrap_err()
                .to_string()
                .contains("sha256 mismatch")
        );
    }
}
