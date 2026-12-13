use crate::{Result, config::Config, refine};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const BASE: &str = "You are Praxis, a coding agent. You work by running programs and observing their real results.\n\
The execute tool runs JavaScript with a praxis object: praxis.shell(command) runs a command in the project root and returns its exit code and an output id, praxis.output.lines(id, {contains, limit}) reads saved output, and praxis.history.read(after, limit) reads earlier events of this session.";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Document {
    pub scope: String,
    pub kind: String,
    pub path: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    pub base: String,
    pub tools: Vec<Value>,
    pub documents: Vec<Document>,
}

/// Read a stored snapshot body. A body without fields, such as the empty
/// snapshots written before M3, keeps the current base and tools and no
/// documents until the session is reloaded.
pub(crate) fn parse(body: &Value) -> Snapshot {
    let documents = body
        .get("documents")
        .and_then(Value::as_array)
        .map(|docs| {
            docs.iter()
                .filter_map(|doc| serde_json::from_value(doc.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    Snapshot {
        base: body
            .get("base")
            .and_then(Value::as_str)
            .unwrap_or(BASE)
            .to_owned(),
        tools: body
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(tools),
        documents,
    }
}

/// Assemble a snapshot from the entry files that exist right now.
pub(crate) fn assemble(config: &Config) -> Result<Snapshot> {
    let global = config
        .config_path
        .parent()
        .map(PathBuf::from)
        .unwrap_or_default();
    let project = config.workspace.join(&config.memory_dir);
    let documents = vec![
        document("global", "agents", &global, &global, "AGENTS.md")?,
        document(
            "global",
            "memory",
            &global,
            &global.join("memories"),
            "MEMORY.md",
        )?,
        document(
            "project",
            "agents",
            &config.workspace,
            &config.workspace,
            "AGENTS.md",
        )?,
        document(
            "project",
            "memory",
            &config.workspace,
            &project,
            "MEMORY.md",
        )?,
    ];
    Ok(Snapshot {
        base: BASE.to_owned(),
        tools: tools(),
        documents,
    })
}

/// Snapshot of a session started without a configuration to read entries from.
pub(crate) fn bare() -> Snapshot {
    Snapshot {
        base: BASE.to_owned(),
        tools: tools(),
        documents: Vec::new(),
    }
}

/// One entry file of a snapshot. The way to it and the file itself are
/// checked before it is opened, so a link below a trusted root is refused
/// instead of read into the prefix.
fn document(scope: &str, kind: &str, root: &Path, dir: &Path, name: &str) -> Result<Document> {
    refine::guard(root, dir)?;
    let path = dir.join(name);
    refine::plain(&path)?;
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", path.display()).into()),
    };
    Ok(Document {
        scope: scope.to_owned(),
        kind: kind.to_owned(),
        path: path.display().to_string(),
        text,
    })
}

fn tools() -> Vec<Value> {
    vec![json!({
        "type": "function",
        "name": "execute",
        "parameters": {
            "type": "object",
            "properties": {"code": {"type": "string"}},
            "required": ["code"],
            "additionalProperties": false
        }
    })]
}

impl Snapshot {
    pub(crate) fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("snapshot serializes")
    }

    pub(crate) fn instructions(&self) -> String {
        let mut out = self.base.clone();
        for doc in &self.documents {
            out.push_str("\n\n# ");
            out.push_str(&doc.scope);
            out.push(' ');
            out.push_str(&doc.kind);
            out.push_str(": ");
            out.push_str(&doc.path);
            out.push('\n');
            out.push_str(&doc.text);
        }
        out
    }

    pub(crate) fn tools(&self) -> Value {
        Value::Array(self.tools.clone())
    }
}

/// Directory of the memory entry of one scope in a snapshot. The snapshot
/// decides where a session writes, so a refine never follows a later change
/// of the configuration.
pub(crate) fn memory_dir(snapshot: &Snapshot, scope: &str) -> Result<PathBuf> {
    snapshot
        .documents
        .iter()
        .find(|doc| doc.scope == scope && doc.kind == "memory")
        .and_then(|doc| Path::new(&doc.path).parent().map(Path::to_path_buf))
        .ok_or_else(|| {
            format!("the current snapshot has no {scope} memory entry; run /reload").into()
        })
}

/// Line and estimated token counts of both memory entries, with a hint when
/// an entry passes a configured threshold. Nothing is truncated.
pub(crate) fn report(snapshot: &Snapshot, warn_lines: usize, warn_tokens: usize) -> String {
    let mut lines = Vec::new();
    for doc in snapshot.documents.iter().filter(|d| d.kind == "memory") {
        let count = doc.text.lines().count();
        let tokens = estimate_tokens(&doc.text);
        lines.push(format!(
            "{} memory {}: {count} lines, ~{tokens} tokens (estimated)",
            doc.scope, doc.path
        ));
        if let Some(hint) = warning(doc, warn_lines, warn_tokens) {
            lines.push(hint);
        }
    }
    lines.join("\n")
}

/// Advice to attach to a refine request when one entry is over a threshold.
pub(crate) fn warning(doc: &Document, warn_lines: usize, warn_tokens: usize) -> Option<String> {
    let count = doc.text.lines().count();
    let tokens = estimate_tokens(&doc.text);
    (count > warn_lines || tokens > warn_tokens).then(|| {
        format!(
            "warning: {} memory exceeds {warn_lines} lines or {warn_tokens} tokens; move details into topic files",
            doc.scope
        )
    })
}

fn estimate_tokens(text: &str) -> usize {
    let mut wide = 0usize;
    let mut rest = 0usize;
    for ch in text.chars() {
        if ('\u{3000}'..='\u{9fff}').contains(&ch) || ('\u{ac00}'..='\u{d7af}').contains(&ch) {
            wide += 1;
        } else {
            rest += 1;
        }
    }
    wide + rest.div_ceil(4)
}
