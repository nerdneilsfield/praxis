use crate::Result;
#[cfg(feature = "local")]
use crate::auth::{self, AuthProvider, AuthStore};
pub use crate::logging::{Log, LogRotation};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs, io,
    num::NonZeroU64,
    path::{Path, PathBuf},
    time::Duration,
};
#[cfg(feature = "local")]
use std::{
    collections::BTreeSet,
    path::Component,
    process::Command,
    sync::{Arc, LazyLock, Mutex},
    time::SystemTime,
};

pub const DEFAULT_CONTEXT_WINDOW: usize = 128_000;
pub const DEFAULT_RESERVE_OUTPUT_TOKENS: usize = 16_384;
/// The most output tokens a catalog model reserves; a value the user writes in `models.json` is kept.
pub const MAX_CATALOG_OUTPUT_TOKENS: usize = 128_000;

/// The output a catalog model reserves: its maximum output, but at most half the window
/// and at most [`MAX_CATALOG_OUTPUT_TOKENS`], so the input keeps at least half the window.
#[cfg(feature = "local")]
fn catalog_reserve(max_output: usize, context_window: usize) -> usize {
    max_output
        .min(context_window / 2)
        .min(MAX_CATALOG_OUTPUT_TOKENS)
}
pub const REASONING_EFFORTS: &[&str] = &[
    "none",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "persistent",
];
#[cfg(feature = "local")]
const BUILTIN_MODELS: &str = include_str!("builtin-models.json");
#[cfg(feature = "local")]
mod acp;
#[cfg(feature = "local")]
mod catalog;
#[cfg(feature = "local")]
pub use acp::{AcpLaunchSpec, AcpMcpServerSpec};
#[cfg(feature = "local")]
mod metadata;
#[cfg(feature = "local")]
pub use catalog::refresh_background as refresh_models_background;
#[cfg(feature = "local")]
pub use metadata::refresh_background as refresh_model_metadata_background;

/// Download the models.dev and LiteLLM data when the cache is missing or a
/// day old, so models added just now get their context windows and prices.
#[cfg(feature = "local")]
pub fn refresh_model_metadata_if_stale(state_dir: &Path) -> Result<()> {
    if metadata::stale(state_dir) {
        metadata::refresh(state_dir)?;
    }
    Ok(())
}

/// The global configuration file a daemon started with `--config` reads.
#[cfg(feature = "local")]
pub fn global_config_path(config: Option<&Path>) -> Result<PathBuf> {
    let (config, _) = resolve(config.map(Path::to_path_buf), "PRAXIS_CONFIG", None, "");
    resolved_config_path(config)
}

#[cfg(feature = "local")]
const GLOBAL_CONFIG: &str = include_str!("config/default-global.toml");
#[cfg(feature = "local")]
const GLOBAL_AGENTS: &str = include_str!("config/default-global-agents.md");
#[cfg(feature = "local")]
const PROJECT_CONFIG: &str = include_str!("config/default-project.toml");
#[cfg(feature = "local")]
const PROJECT_AGENTS: &str = include_str!("config/default-project-agents.md");

#[cfg(feature = "local")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InitFileStatus {
    Created,
    Updated(Vec<String>),
    Unchanged,
}

#[cfg(feature = "local")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InitFileReport {
    pub path: PathBuf,
    pub status: InitFileStatus,
}

#[cfg(feature = "local")]
#[derive(Clone, Debug, Eq, PartialEq)]
struct DetectedAcpProfile {
    id: &'static str,
    name: &'static str,
    command: String,
    args: Vec<&'static str>,
    env: Vec<(&'static str, String)>,
    inject_mcp: Option<bool>,
}

/// Write the global files that are not already there. Each entry is the path
/// and whether this call created it. An existing file is left as it is.
#[cfg(feature = "local")]
pub fn create_global_files(config: Option<&Path>) -> Result<Vec<(PathBuf, bool)>> {
    let config_path = global_config_path(config)?;
    let dir = config_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let agents = dir.join("AGENTS.md");
    let skills = dir.join("skills");
    Ok(vec![
        (
            config_path.clone(),
            create_new(&config_path, GLOBAL_CONFIG.as_bytes())?,
        ),
        (
            agents.clone(),
            create_new(&agents, GLOBAL_AGENTS.as_bytes())?,
        ),
        (skills.clone(), create_new_dir(&skills)?),
    ])
}

/// Initialize global config files (`praxis init --global [--update]`).
/// On creation, appends detected installed external ACP agent profiles.
/// When `update` is true, losslessly merges newly added default sections/keys
/// and newly detected ACP profiles into an existing `config.toml` while
/// preserving all user edits and comments.
#[cfg(feature = "local")]
pub fn init_global_files(config: Option<&Path>, update: bool) -> Result<Vec<InitFileReport>> {
    let config_path = global_config_path(config)?;
    let dir = config_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let agents = dir.join("AGENTS.md");
    let skills = dir.join("skills");
    let cfg_status = if !config_path.exists() {
        let detected = detect_installed_acp_profiles();
        let (initial, _) = append_missing_acp_profiles(GLOBAL_CONFIG, &detected)?;
        let _: Global = toml::from_str(&initial)?;
        if create_new(&config_path, initial.as_bytes())? {
            InitFileStatus::Created
        } else if update {
            update_toml_file::<Global>(&config_path, GLOBAL_CONFIG, &detected)?
        } else {
            InitFileStatus::Unchanged
        }
    } else if update {
        let detected = detect_installed_acp_profiles();
        update_toml_file::<Global>(&config_path, GLOBAL_CONFIG, &detected)?
    } else {
        InitFileStatus::Unchanged
    };

    let agents_status = if create_new(&agents, GLOBAL_AGENTS.as_bytes())? {
        InitFileStatus::Created
    } else {
        InitFileStatus::Unchanged
    };
    let skills_status = if create_new_dir(&skills)? {
        InitFileStatus::Created
    } else {
        InitFileStatus::Unchanged
    };
    Ok(vec![
        InitFileReport {
            path: config_path,
            status: cfg_status,
        },
        InitFileReport {
            path: agents,
            status: agents_status,
        },
        InitFileReport {
            path: skills,
            status: skills_status,
        },
    ])
}

/// Write the project files that are not already there. A git worktree uses
/// the main checkout, as `project_root` does.
#[cfg(feature = "local")]
pub fn create_project_files(workspace: &Path) -> Result<Vec<(PathBuf, bool)>> {
    let root = project_root(workspace)?;
    let praxis = root.join(".praxis");
    fs::create_dir_all(&praxis).map_err(|error| format!("{}: {error}", praxis.display()))?;
    let project = praxis.join("project.toml");
    let agents = root.join("AGENTS.md");
    Ok(vec![
        (
            project.clone(),
            create_new(&project, PROJECT_CONFIG.as_bytes())?,
        ),
        (
            agents.clone(),
            create_new(&agents, PROJECT_AGENTS.as_bytes())?,
        ),
    ])
}

/// Initialize project config files (`praxis init [--update]`).
/// When `update` is true, losslessly merges newly added default sections/keys
/// into an existing `.praxis/project.toml` while preserving user edits and comments.
#[cfg(feature = "local")]
pub fn init_project_files(workspace: &Path, update: bool) -> Result<Vec<InitFileReport>> {
    let root = project_root(workspace)?;
    let praxis = root.join(".praxis");
    fs::create_dir_all(&praxis).map_err(|error| format!("{}: {error}", praxis.display()))?;
    let project = praxis.join("project.toml");
    let agents = root.join("AGENTS.md");

    let proj_status = if !project.exists() {
        if create_new(&project, PROJECT_CONFIG.as_bytes())? {
            InitFileStatus::Created
        } else if update {
            update_toml_file::<Project>(&project, PROJECT_CONFIG, &[])?
        } else {
            InitFileStatus::Unchanged
        }
    } else if update {
        update_toml_file::<Project>(&project, PROJECT_CONFIG, &[])?
    } else {
        InitFileStatus::Unchanged
    };

    let agents_status = if create_new(&agents, PROJECT_AGENTS.as_bytes())? {
        InitFileStatus::Created
    } else {
        InitFileStatus::Unchanged
    };
    Ok(vec![
        InitFileReport {
            path: project,
            status: proj_status,
        },
        InitFileReport {
            path: agents,
            status: agents_status,
        },
    ])
}

#[cfg(feature = "local")]
fn update_toml_file<T: serde::de::DeserializeOwned>(
    path: &Path,
    template: &str,
    detected_acp: &[DetectedAcpProfile],
) -> Result<InitFileStatus> {
    let existing =
        fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let (merged, mut added) = merge_toml_template(&existing, template)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let (merged, added_acp) = append_missing_acp_profiles(&merged, detected_acp)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    added.extend(added_acp);
    if added.is_empty() {
        return Ok(InitFileStatus::Unchanged);
    }
    // Validate against the real config schema before touching disk.
    let _: T = toml::from_str(&merged).map_err(|error| {
        format!(
            "{}: merged config failed validation: {error}",
            path.display()
        )
    })?;
    write_atomic(path, merged.as_bytes())?;
    Ok(InitFileStatus::Updated(added))
}

#[cfg(feature = "local")]
#[derive(Debug)]
struct TemplateKey {
    name: String,
    block: String,
}

#[cfg(feature = "local")]
#[derive(Debug)]
struct TemplateSection {
    header: String,
    path: Vec<String>,
    raw_block: String,
    keys: Vec<TemplateKey>,
}

#[cfg(feature = "local")]
fn parse_table_header(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if !trimmed.starts_with('[') || trimmed.starts_with("[[") {
        return None;
    }
    let inner = trimmed.strip_prefix('[')?;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let mut end = None;
    for (idx, ch) in inner.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                ']' => {
                    end = Some(idx);
                    break;
                }
                _ => {}
            }
        }
    }
    let end = end?;
    let after = inner[end + 1..].trim();
    if !after.is_empty() && !after.starts_with('#') {
        return None;
    }
    let name = inner[..end].trim();
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(feature = "local")]
fn split_table_path(header: &str) -> Vec<String> {
    header
        .split('.')
        .map(|part| part.trim().trim_matches('"').trim_matches('\'').to_owned())
        .filter(|part| !part.is_empty())
        .collect()
}

#[cfg(feature = "local")]
fn parse_key_name(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
        return None;
    }
    let (lhs, _) = trimmed.split_once('=')?;
    let key = lhs.trim();
    if key.is_empty() || key.contains('.') {
        return None;
    }
    Some(key.trim_matches('"').trim_matches('\'').to_owned())
}

#[cfg(feature = "local")]
fn parse_template_sections(template: &str) -> Vec<TemplateSection> {
    type SectionBuilder = (String, Vec<String>, Vec<String>, Vec<TemplateKey>);
    let mut sections = Vec::new();
    let mut current: Option<SectionBuilder> = None;
    let mut pending_comments: Vec<String> = Vec::new();

    let flush_section = |current: &mut Option<SectionBuilder>,
                         sections: &mut Vec<TemplateSection>| {
        if let Some((header, path, mut raw_lines, keys)) = current.take() {
            while raw_lines.last().is_some_and(|l| l.trim().is_empty()) {
                raw_lines.pop();
            }
            if !keys.is_empty() {
                sections.push(TemplateSection {
                    header,
                    path,
                    raw_block: raw_lines.join("\n"),
                    keys,
                });
            }
        }
    };

    for line in template.lines() {
        let trimmed = line.trim();
        if let Some(header) = parse_table_header(line) {
            flush_section(&mut current, &mut sections);
            let mut raw = Vec::new();
            raw.push(format!("[{header}]"));
            current = Some((header.clone(), split_table_path(&header), raw, Vec::new()));
            pending_comments.clear();
            continue;
        }
        // A commented-out `[...]` header starts a standalone optional doc block; stop attaching
        // subsequent lines to the previous active section.
        if let Some(rest) = trimmed.strip_prefix('#')
            && rest.trim_start().starts_with('[')
        {
            if let Some((_, _, raw_lines, _)) = current.as_mut() {
                let trim = pending_comments.len().min(raw_lines.len());
                raw_lines.truncate(raw_lines.len() - trim);
            }
            flush_section(&mut current, &mut sections);
            pending_comments.clear();
            continue;
        }
        let Some((_, _, raw_lines, keys)) = current.as_mut() else {
            continue;
        };
        if trimmed.is_empty() {
            pending_comments.clear();
            raw_lines.push(String::new());
            continue;
        }
        if trimmed.starts_with('#') {
            pending_comments.push(line.to_owned());
            raw_lines.push(line.to_owned());
            continue;
        }
        if let Some(key) = parse_key_name(line) {
            let mut block_lines = std::mem::take(&mut pending_comments);
            block_lines.push(line.to_owned());
            keys.push(TemplateKey {
                name: key,
                block: block_lines.join("\n"),
            });
            raw_lines.push(line.to_owned());
        } else {
            pending_comments.clear();
            raw_lines.push(line.to_owned());
        }
    }
    flush_section(&mut current, &mut sections);
    sections
}

#[cfg(feature = "local")]
fn lookup_table<'a>(root: &'a toml::Table, path: &[String]) -> Option<&'a toml::Table> {
    let mut cur = root;
    for part in path {
        cur = cur.get(part)?.as_table()?;
    }
    Some(cur)
}

#[cfg(feature = "local")]
fn detect_eol(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

#[cfg(feature = "local")]
fn insert_into_section(text: &str, header: &str, snippet: &str) -> Option<String> {
    let target_path = split_table_path(header);
    let eol = detect_eol(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut section_start: Option<usize> = None;
    let mut in_triple_double = false;
    let mut in_triple_single = false;

    for (idx, line) in lines.iter().enumerate() {
        if !in_triple_double && !in_triple_single {
            let t = line.trim();
            if t.starts_with('#') {
                continue;
            }
            if let Some(found) = parse_table_header(line)
                && split_table_path(&found) == target_path
            {
                section_start = Some(idx);
                break;
            }
        }
        if !in_triple_single && line.matches("\"\"\"").count() % 2 == 1 {
            in_triple_double = !in_triple_double;
        }
        if !in_triple_double && line.matches("'''").count() % 2 == 1 {
            in_triple_single = !in_triple_single;
        }
    }

    let start = section_start?;
    let mut end = lines.len();
    in_triple_double = false;
    in_triple_single = false;
    for (idx, line) in lines.iter().enumerate().skip(start + 1) {
        if !in_triple_double && !in_triple_single {
            let t = line.trim();
            if t.starts_with('#') {
                continue;
            }
            if t.starts_with('[') && (parse_table_header(line).is_some() || t.starts_with("[[")) {
                end = idx;
                break;
            }
        }
        if !in_triple_single && line.matches("\"\"\"").count() % 2 == 1 {
            in_triple_double = !in_triple_double;
        }
        if !in_triple_double && line.matches("'''").count() % 2 == 1 {
            in_triple_single = !in_triple_single;
        }
    }

    // Walk back over trailing blank lines so we insert directly at the end of the active section.
    let mut insert_at = end;
    while insert_at > start + 1 && lines[insert_at - 1].trim().is_empty() {
        insert_at -= 1;
    }

    let mut out = String::with_capacity(text.len() + snippet.len() + 16);
    for line in &lines[..insert_at] {
        out.push_str(line);
        out.push_str(eol);
    }
    for line in snippet.lines() {
        out.push_str(line);
        out.push_str(eol);
    }
    for line in &lines[insert_at..] {
        out.push_str(line);
        out.push_str(eol);
    }
    Some(out)
}

#[cfg(feature = "local")]
fn append_block(text: &mut String, block: &str) {
    let eol = detect_eol(text);
    if !text.is_empty() && !text.ends_with('\n') {
        text.push_str(eol);
    }
    if !text.is_empty() && !(text.ends_with("\r\n\r\n") || text.ends_with("\n\n")) {
        text.push_str(eol);
    }
    for line in block.trim_end().lines() {
        text.push_str(line);
        text.push_str(eol);
    }
}

/// Losslessly merge missing default sections and keys from `template` into `existing`,
/// preserving all user values, comments, and formatting.
#[cfg(feature = "local")]
fn merge_toml_template(existing: &str, template: &str) -> Result<(String, Vec<String>)> {
    let user_table: toml::Table = toml::from_str(existing)
        .map_err(|error| format!("existing config is not valid TOML: {error}"))?;
    let sections = parse_template_sections(template);
    let mut out = existing.to_owned();
    let mut added = Vec::new();

    for section in &sections {
        match lookup_table(&user_table, &section.path) {
            None => {
                let mut candidate = out.clone();
                append_block(&mut candidate, &section.raw_block);
                if toml::from_str::<toml::Table>(&candidate).is_ok() {
                    out = candidate;
                    added.push(format!("[{}]", section.header));
                }
            }
            Some(existing_sec) => {
                let missing: Vec<&TemplateKey> = section
                    .keys
                    .iter()
                    .filter(|k| !existing_sec.contains_key(&k.name))
                    .collect();
                if missing.is_empty() {
                    continue;
                }
                let snippet = missing
                    .iter()
                    .map(|k| k.block.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                if let Some(updated) = insert_into_section(&out, &section.header, &snippet) {
                    out = updated;
                    for k in missing {
                        added.push(format!("{}.{}", section.header, k.name));
                    }
                } else {
                    let mut candidate = out.clone();
                    append_block(&mut candidate, &format!("[{}]\n{snippet}", section.header));
                    if toml::from_str::<toml::Table>(&candidate).is_ok() {
                        out = candidate;
                        for k in missing {
                            added.push(format!("{}.{}", section.header, k.name));
                        }
                    }
                }
            }
        }
    }

    Ok((out, added))
}

#[cfg(feature = "local")]
fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(feature = "local")]
fn find_in_path(binary: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(binary);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(feature = "local")]
fn find_executable(binary: &str, extra_home_rel: &[&str]) -> Option<PathBuf> {
    if let Some(found) = find_in_path(binary) {
        return Some(found);
    }
    if let Ok(home) = home_dir() {
        for rel in extra_home_rel {
            let candidate = home.join(rel);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(feature = "local")]
fn detect_installed_acp_profiles() -> Vec<DetectedAcpProfile> {
    struct DirectCandidate {
        id: &'static str,
        name: &'static str,
        bin: &'static str,
        extras: &'static [&'static str],
        args: &'static [&'static str],
        env: &'static [(&'static str, &'static str)],
        inject_mcp: Option<bool>,
    }
    let mut found = Vec::new();
    let direct = [
        DirectCandidate {
            id: "opencode",
            name: "OpenCode",
            bin: "opencode",
            extras: &[".opencode/bin/opencode", ".local/bin/opencode"],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "kimi",
            name: "Kimi Code",
            bin: "kimi",
            extras: &[".kimi-code/bin/kimi"],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "command-code",
            name: "Command Code",
            bin: "command-code",
            extras: &[],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "agy",
            name: "Antigravity",
            bin: "agy",
            extras: &[".local/bin/agy"],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "copilot",
            name: "GitHub Copilot",
            bin: "copilot",
            extras: &[],
            args: &["--acp", "--stdio"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "gemini",
            name: "Gemini CLI",
            bin: "gemini",
            extras: &[],
            args: &["--acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "goose",
            name: "Goose",
            bin: "goose",
            extras: &[".local/bin/goose"],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "qwen",
            name: "Qwen Code",
            bin: "qwen",
            extras: &[],
            args: &["--acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "factory-droid",
            name: "Factory Droid",
            bin: "droid",
            extras: &[".local/bin/droid"],
            args: &["exec", "--output-format", "acp-daemon"],
            env: &[
                ("DROID_DISABLE_AUTO_UPDATE", "true"),
                ("FACTORY_DROID_AUTO_UPDATE_ENABLED", "false"),
            ],
            inject_mcp: Some(false),
        },
        DirectCandidate {
            id: "cursor",
            name: "Cursor",
            bin: "cursor-agent",
            extras: &[".local/bin/cursor-agent"],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "traecli",
            name: "TRAE CLI",
            bin: "traecli",
            extras: &[],
            args: &["acp", "serve"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "kilo",
            name: "Kilo",
            bin: "kilo",
            extras: &[],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "minimax-code",
            name: "MiniMax Code",
            bin: "mcode",
            extras: &[".minimax-code/bin/mcode"],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "auggie",
            name: "Auggie",
            bin: "auggie",
            extras: &[],
            args: &["--acp"],
            env: &[("AUGMENT_DISABLE_AUTO_UPDATE", "1")],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "cline",
            name: "Cline",
            bin: "cline",
            extras: &[],
            args: &["--acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "kiro",
            name: "Kiro",
            bin: "kiro-cli",
            extras: &[".local/bin/kiro-cli"],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "qoder",
            name: "Qoder CLI",
            bin: "qodercli",
            extras: &[],
            args: &["--acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "junie",
            name: "Junie",
            bin: "junie",
            extras: &[],
            args: &["--acp", "true"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "codebuddy-code",
            name: "Codebuddy Code",
            bin: "codebuddy",
            extras: &[],
            args: &["--acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "devin",
            name: "Devin CLI",
            bin: "devin",
            extras: &[],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "grok",
            name: "Grok",
            bin: "grok",
            extras: &[],
            args: &["agent", "stdio"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "hermes",
            name: "Hermes",
            bin: "hermes",
            extras: &[],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "vtcode",
            name: "VT Code",
            bin: "vtcode",
            extras: &[],
            args: &["acp"],
            env: &[("VT_ACP_ENABLED", "1"), ("VT_ACP_ZED_ENABLED", "1")],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "stakpak",
            name: "Stakpak",
            bin: "stakpak",
            extras: &[],
            args: &["acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "mistral-vibe",
            name: "Mistral Vibe",
            bin: "vibe-acp",
            extras: &[],
            args: &[],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "dsh",
            name: "DeepSeek Harness",
            bin: "dsh",
            extras: &[],
            args: &["--profile", "acp"],
            env: &[],
            inject_mcp: None,
        },
        DirectCandidate {
            id: "glm-acp-agent",
            name: "GLM Agent",
            bin: "glm-acp-agent",
            extras: &[],
            args: &[],
            env: &[],
            inject_mcp: None,
        },
    ];
    for c in direct {
        if let Some(path) = find_executable(c.bin, c.extras) {
            found.push(DetectedAcpProfile {
                id: c.id,
                name: c.name,
                command: path.display().to_string(),
                args: c.args.to_vec(),
                env: c.env.iter().map(|(k, v)| (*k, (*v).to_owned())).collect(),
                inject_mcp: c.inject_mcp,
            });
        }
    }
    if let Some(amp_acp) = find_executable("amp-acp", &[]) {
        found.push(DetectedAcpProfile {
            id: "amp",
            name: "Amp",
            command: amp_acp.display().to_string(),
            args: Vec::new(),
            env: Vec::new(),
            inject_mcp: None,
        });
    } else if let Some(amp) = find_executable("amp", &[]) {
        found.push(DetectedAcpProfile {
            id: "amp",
            name: "Amp",
            command: amp.display().to_string(),
            args: vec!["acp"],
            env: Vec::new(),
            inject_mcp: None,
        });
    }
    let npx = find_in_path("npx");
    if let Some(adapter) = find_executable("codex-acp", &[".local/bin/codex-acp"]) {
        found.push(DetectedAcpProfile {
            id: "codex",
            name: "Codex",
            command: adapter.display().to_string(),
            args: vec![],
            env: vec![],
            inject_mcp: None,
        });
    } else if let (Some(codex_path), Some(npx_path)) = (find_executable("codex", &[]), npx.as_ref())
    {
        found.push(DetectedAcpProfile {
            id: "codex",
            name: "Codex",
            command: npx_path.display().to_string(),
            args: vec!["-y", "@agentclientprotocol/codex-acp"],
            env: vec![("CODEX_PATH", codex_path.display().to_string())],
            inject_mcp: None,
        });
    }
    if let Some(adapter) = find_executable("claude-agent-acp", &[".local/bin/claude-agent-acp"]) {
        found.push(DetectedAcpProfile {
            id: "claude",
            name: "Claude Code",
            command: adapter.display().to_string(),
            args: vec![],
            env: vec![],
            inject_mcp: None,
        });
    } else if let (Some(claude_path), Some(npx_path)) = (
        find_executable("claude", &[".local/bin/claude"]),
        npx.as_ref(),
    ) {
        found.push(DetectedAcpProfile {
            id: "claude",
            name: "Claude Code",
            command: npx_path.display().to_string(),
            args: vec!["-y", "@agentclientprotocol/claude-agent-acp"],
            env: vec![("CLAUDE_CODE_EXECUTABLE", claude_path.display().to_string())],
            inject_mcp: None,
        });
    }
    if let Some(pi_acp) = find_executable("pi-acp", &[".local/bin/pi-acp"]) {
        found.push(DetectedAcpProfile {
            id: "pi",
            name: "Pi",
            command: pi_acp.display().to_string(),
            args: Vec::new(),
            env: Vec::new(),
            inject_mcp: None,
        });
    } else if let (Some(_pi), Some(npx_path)) = (
        find_executable("pi", &[".local/bin/pi", ".pi/agent/bin/pi"]),
        npx.as_ref(),
    ) {
        found.push(DetectedAcpProfile {
            id: "pi",
            name: "Pi",
            command: npx_path.display().to_string(),
            args: vec!["-y", "pi-acp"],
            env: Vec::new(),
            inject_mcp: None,
        });
    }
    let zcode = find_executable("zcode-acp", &[".local/bin/zcode-acp"])
        .map(|path| (path, vec![]))
        .or_else(|| {
            let engine = env::var_os("ZCODE_CJS")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    PathBuf::from("/Applications/ZCode.app/Contents/Resources/glm/zcode.cjs")
                });
            if !engine.is_file() {
                return None;
            }
            find_executable("uvx", &[".local/bin/uvx"])
                .map(|path| (path, vec!["--from", "zcode-acp==0.9.1", "zcode-acp"]))
        });
    if let Some((path, args)) = zcode {
        found.push(DetectedAcpProfile {
            id: "zcode",
            name: "ZCode",
            command: path.display().to_string(),
            args,
            env: vec![("ZCODE_ACP_TRACE", "0".into())],
            inject_mcp: Some(false),
        });
    }
    found
}

#[cfg(feature = "local")]
fn format_acp_profile_block(p: &DetectedAcpProfile) -> String {
    let name_lit = toml::Value::String(p.name.to_owned());
    let cmd_lit = toml::Value::String(p.command.clone());
    let args_lit = toml::Value::Array(
        p.args
            .iter()
            .map(|a| toml::Value::String((*a).to_owned()))
            .collect(),
    );
    let mut lines = vec![
        format!("[agents.profiles.{}]", p.id),
        format!("name = {name_lit}"),
        format!("command = {cmd_lit}"),
        format!("args = {args_lit}"),
    ];
    if !p.env.is_empty() {
        let pairs: Vec<String> = p
            .env
            .iter()
            .map(|(k, v)| format!("{k} = {}", toml::Value::String(v.clone())))
            .collect();
        lines.push(format!("env = {{ {} }}", pairs.join(", ")));
    }
    if let Some(inject_mcp) = p.inject_mcp {
        lines.push(format!("inject_mcp = {inject_mcp}"));
    }
    lines.join("\n")
}

#[cfg(feature = "local")]
fn append_missing_acp_profiles(
    existing: &str,
    detected: &[DetectedAcpProfile],
) -> Result<(String, Vec<String>)> {
    if detected.is_empty() {
        return Ok((existing.to_owned(), Vec::new()));
    }
    let user_table: toml::Table = toml::from_str(existing)
        .map_err(|error| format!("existing config is not valid TOML: {error}"))?;
    if user_table
        .get("agents")
        .and_then(|a| a.get("discover_acp"))
        .and_then(toml::Value::as_bool)
        == Some(false)
    {
        return Ok((existing.to_owned(), Vec::new()));
    }
    let existing_profiles = user_table
        .get("agents")
        .and_then(|v| v.as_table())
        .and_then(|t| t.get("profiles"))
        .and_then(|v| v.as_table());

    let mut out = existing.to_owned();
    let mut added = Vec::new();
    for profile in detected {
        if existing_profiles.is_some_and(|m| m.contains_key(profile.id)) {
            continue;
        }
        let mut candidate = out.clone();
        append_block(&mut candidate, &format_acp_profile_block(profile));
        if toml::from_str::<toml::Table>(&candidate).is_ok() {
            out = candidate;
            added.push(format!("[agents.profiles.{}]", profile.id));
        }
    }
    Ok((out, added))
}

#[cfg(feature = "local")]
fn create_new(path: &Path, bytes: &[u8]) -> Result<bool> {
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            io::Write::write_all(&mut file, bytes)?;
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(format!("{}: {error}", path.display()).into()),
    }
}

#[cfg(feature = "local")]
fn create_new_dir(path: &Path) -> Result<bool> {
    match fs::create_dir(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(format!("{}: {error}", path.display()).into()),
    }
}

#[cfg(feature = "local")]
fn subscription_model(name: &str) -> bool {
    name.split_once('/').is_some_and(|(provider, _)| {
        provider == "cline-pass" || auth::builtin_provider(provider).is_some()
    })
}

#[derive(Clone, Default)]
pub struct Options {
    /// Project root
    pub workspace: Option<PathBuf>,
    /// Global configuration
    pub config: Option<PathBuf>,
    /// Session data and local service
    pub state_dir: Option<PathBuf>,
    /// Model for a new session
    pub model: Option<String>,
    /// Reasoning effort for a new session
    pub effort: Option<String>,
    /// Override the model endpoint
    pub base_url: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Execution {
    pub shell: String,
    pub timeout_ms: Option<u64>,
    #[serde(skip)]
    pub timeouts: Timeouts,
    pub result_bytes: usize,
    pub env_exclude: Vec<String>,
}
impl Default for Execution {
    fn default() -> Self {
        Self {
            shell: "/bin/bash".into(),
            timeout_ms: None,
            timeouts: Timeouts::default(),
            result_bytes: 16384,
            env_exclude: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timeouts {
    pub acp_connect_ms: u64,
    pub acp_commands_ms: u64,
    pub acp_idle_ms: u64,
    pub acp_compact_ms: u64,
    pub hook_ms: u64,
    pub shell_ms: u64,
    pub goal_check_ms: u64,
}
impl Default for Timeouts {
    fn default() -> Self {
        Self {
            acp_connect_ms: 30_000,
            acp_commands_ms: 5_000,
            acp_idle_ms: 900_000,
            acp_compact_ms: 120_000,
            hook_ms: 60_000,
            shell_ms: 0,
            goal_check_ms: 0,
        }
    }
}
impl Execution {
    #[cfg(feature = "local")]
    pub fn hook_timeout_ms(&self) -> Option<u64> {
        self.timeout_ms
            .into_iter()
            .chain(Some(self.timeouts.hook_ms).filter(|&ms| ms != 0))
            .min()
    }
}

#[cfg(feature = "local")]
impl Timeouts {
    pub fn load(path: &Path) -> Result<Self> {
        Ok(read_global(path, true)?.timeouts)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        update_section(path, "timeouts", toml::Table::try_from(self)?, None)
    }
}

// Edit value spans so the TUI and workbench preserve comments and unrelated keys.
#[cfg(feature = "local")]
fn update_section(
    path: &Path,
    section: &str,
    values: toml::Table,
    remove: Option<&str>,
) -> Result<()> {
    type Fields = BTreeMap<toml::Spanned<String>, toml::Spanned<toml::Value>>;
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Document {
        timeouts: Fields,
        model: Fields,
    }
    let mut text = if path.exists() {
        fs::read_to_string(path)?
    } else {
        String::new()
    };
    let doc: Document = toml::from_str(&text)?;
    let fields = if section == "timeouts" {
        doc.timeouts
    } else {
        doc.model
    };
    let mut edits = Vec::new();
    let mut missing = String::new();
    for (key, value) in values {
        if let Some(old) = fields.get(key.as_str()) {
            edits.push((old.span(), value.to_string()));
        } else {
            missing.push_str(&format!("{key} = {value}\n"));
        }
    }
    if let Some((key, value)) = remove.and_then(|k| fields.get_key_value(k)) {
        edits.push((key.span().start..value.span().end, String::new()));
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    for (range, value) in edits {
        text.replace_range(range, &value);
    }
    if !missing.is_empty() {
        text = insert_into_section(&text, section, &missing)
            .unwrap_or_else(|| format!("{text}\n[{section}]\n{missing}"));
    }
    let _: Global = toml::from_str(&text)?;
    write_atomic(path, text.as_bytes())
}

#[cfg(feature = "local")]
pub fn workbench_defaults(path: &Path) -> Result<praxis_protocol::protocol::WorkbenchDefaults> {
    let g = read_global(path, true)?;
    let file = catalog::read_models_file(&path.with_file_name("models.json"))?;
    let mut fast = BTreeMap::new();
    for (provider, entry) in file.providers {
        for model in entry.models {
            if let Some(value) = model.fast {
                fast.insert(format!("{provider}/{}", model.id), value);
            }
        }
    }
    Ok(praxis_protocol::protocol::WorkbenchDefaults {
        model: g.model.name,
        effort: g.model.effort,
        fallback: g.model.fallback,
        image: file.images.and_then(|v| v.default),
        fast,
        timeouts: serde_json::from_value(serde_json::to_value(g.timeouts)?)?,
    })
}

#[cfg(feature = "local")]
pub fn set_workbench_default(
    path: &Path,
    state: &Path,
    change: praxis_protocol::protocol::DefaultChange,
) -> Result<()> {
    use praxis_protocol::protocol::DefaultChange as Change;
    use serde_json::json;
    let models = path.with_file_name("models.json");
    let catalog = || ModelCatalog::load(&models, state).map(|v| v.0);
    let (key, value) = match change {
        Change::Model(name) => {
            if let Some(key) = &name {
                catalog()?.resolve(key)?;
            }
            ("name", name.map(toml::Value::String))
        }
        Change::Effort(effort) => {
            if let Some(value) = &effort {
                reasoning_effort(value).ok_or("unknown effort")?;
            }
            ("effort", effort.map(toml::Value::String))
        }
        Change::Fallback(keys) => {
            let catalog = catalog()?;
            for key in &keys {
                catalog.resolve(key)?;
            }
            ("fallback", Some(toml::Value::try_from(keys)?))
        }
        Change::Timeouts(values) => {
            let mut timeouts = serde_json::to_value(Timeouts::load(path)?)?;
            for (field, ms) in values {
                *timeouts.get_mut(&field).ok_or("unknown timeout")? = json!(ms);
            }
            return serde_json::from_value::<Timeouts>(timeouts)?.save(path);
        }
        Change::Image(_) | Change::Fast { .. } => {
            let catalog = catalog()?;
            let mut file = if models.exists() {
                serde_json::from_slice(&fs::read(&models)?)?
            } else {
                json!({})
            };
            match change {
                Change::Image(Some(key)) => {
                    if !catalog.images.models.contains_key(&key)
                        && !key.split_once('/').is_some_and(|(p, id)| {
                            !id.is_empty() && catalog.images.magpie.iter().any(|v| v == p)
                        })
                    {
                        return Err("unknown image provider or model".into());
                    }
                    file["images"]["default"] = json!(key);
                }
                Change::Image(None) => {
                    if let Some(images) = file["images"].as_object_mut() {
                        images.remove("default");
                    }
                }
                Change::Fast { model, enabled } => {
                    let (_, spec) = catalog.resolve(&model)?;
                    let provider = spec.provider.ok_or("expected provider/model")?;
                    let entries = &mut file["providers"][provider]["models"];
                    if entries.is_null() {
                        *entries = json!([]);
                    }
                    let entries = entries
                        .as_array_mut()
                        .ok_or("expected provider model list")?;
                    if let Some(entry) = entries.iter_mut().find(|entry| entry["id"] == spec.id) {
                        if let Some(on) = enabled {
                            entry["fast"] = json!(on);
                        } else {
                            entry.as_object_mut().unwrap().remove("fast");
                        }
                    } else if let Some(on) = enabled {
                        entries.push(json!({"id": spec.id, "fast": on}));
                    }
                }
                _ => unreachable!(),
            }
            let mut bytes = serde_json::to_vec_pretty(&file)?;
            bytes.push(b'\n');
            return write_atomic(&models, &bytes);
        }
    };
    let mut fields = toml::Table::new();
    if let Some(v) = value {
        fields.insert(key.to_owned(), v);
    }
    let remove = fields.is_empty().then_some(key);
    update_section(path, "model", fields, remove)
}

/// Defaults for the session goal.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Goal {
    /// Command run by `goal.done` when the goal did not name its own check.
    pub check: Option<String>,
}

/// How Core manages the working context.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Context {
    /// Compact before a model request once remaining tokens in the total
    /// context window fall below this fraction (with a minimum headroom on
    /// larger windows). `0` turns proactive threshold compaction off;
    /// overflow recovery remains active.
    pub auto_compact: f64,
}

impl Default for Context {
    fn default() -> Self {
        Self { auto_compact: 0.10 }
    }
}

/// Preferred web search routing mode (`[web].mode`).
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WebMode {
    #[default]
    Auto,
    Hosted,
    Mcp,
    Praxis,
    Off,
}

/// Web search configuration (`[web]`). Credentials remain independent from model login.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Web {
    pub mode: WebMode,
    /// Optional Praxis fallback backend id (e.g. `serper`, `tavily`, `brave`).
    pub backend: Option<String>,
    /// Optional HTTP endpoint override for the Praxis fallback backend.
    pub endpoint: Option<String>,
    /// Optional environment variable holding the search backend API key.
    pub api_key_env: Option<String>,
    /// Optional preferred MCP server name for search (e.g. `magpie`).
    pub mcp_server: Option<String>,
    /// Optional `User-Agent` header override for host web fetches and searches.
    pub user_agent: Option<String>,
}

#[cfg(feature = "local")]
impl Execution {
    pub fn filter_env(&self, command: &mut Command, env_references: &[String]) {
        for (name, _) in env::vars_os() {
            let name = name.to_string_lossy();
            if self.excludes_env(&name, env_references) {
                command.env_remove(name.as_ref());
            }
        }
    }

    pub fn excludes_env(&self, name: &str, env_references: &[String]) -> bool {
        env_references.iter().any(|key| key == name)
            || self
                .env_exclude
                .iter()
                .any(|pattern| env_name_matches(pattern, name))
    }
}

#[cfg(feature = "local")]
fn env_name_matches(pattern: &str, name: &str) -> bool {
    if !pattern.contains('*') {
        return pattern == name;
    }
    let anchored_end = !pattern.ends_with('*');
    let mut parts = pattern.split('*').peekable();
    let first = parts.next().unwrap_or_default();
    if !name.starts_with(first) {
        return false;
    }
    let mut remaining = &name[first.len()..];
    loop {
        let Some(part) = parts.next() else {
            return true;
        };
        if part.is_empty() {
            continue;
        }
        if anchored_end && parts.peek().is_none() {
            return remaining.ends_with(part);
        }
        let Some(index) = remaining.find(part) else {
            return false;
        };
        remaining = &remaining[index + part.len()..];
    }
}

/// Model, credential variable and execution options fixed when a session is
/// created. The token itself is read from the environment on every run.
/// `config_path` is the file named by `--config` or `PRAXIS_CONFIG`.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionConfig {
    pub model: SessionModel,
    pub execution: Execution,
    #[serde(default)]
    pub goal: Goal,
    #[serde(default)]
    pub context: Context,
    #[serde(default)]
    pub web: Web,
    pub sandbox: Sandbox,
    #[serde(default)]
    pub mcp_env_references: Vec<String>,
    /// Absent when the session used the default config path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_path: Option<PathBuf>,
}
#[cfg(feature = "local")]
impl SessionConfig {
    pub fn env_references(&self) -> Vec<String> {
        let mut references = self.model.env_references.clone();
        references.extend(self.mcp_env_references.iter().cloned());
        references
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionModel {
    pub fast: Option<bool>,
    pub name: Option<String>,
    pub key: String,
    pub id: String,
    pub provider: Option<String>,
    pub api: ModelApi,
    pub base_url: Option<String>,
    pub api_key_env: String,
    pub api_key_env_explicit: bool,
    pub env_references: Vec<String>,
    pub context_window: usize,
    pub reserve_output_tokens: usize,
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback: Vec<String>,
    pub pricing: ModelPrices,
}
impl Default for SessionModel {
    fn default() -> Self {
        Self {
            name: None,
            key: String::new(),
            id: String::new(),
            provider: None,
            api: ModelApi::OpenaiResponses,
            base_url: None,
            api_key_env: "PRAXIS_API_KEY".into(),
            api_key_env_explicit: false,
            env_references: Vec::new(),
            context_window: DEFAULT_CONTEXT_WINDOW,
            reserve_output_tokens: DEFAULT_RESERVE_OUTPUT_TOKENS,
            effort: None,
            fast: None,
            fallback: Vec::new(),
            pricing: ModelPrices::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub enum ModelApi {
    #[default]
    #[serde(rename = "openai-responses")]
    OpenaiResponses,
    #[serde(rename = "openai-completions")]
    OpenaiCompletions,
    #[serde(rename = "anthropic-messages")]
    AnthropicMessages,
    #[serde(rename = "openai-codex-responses")]
    OpenaiCodexResponses,
    #[serde(rename = "google-generative-ai")]
    GoogleGenerativeAi,
    #[serde(rename = "google-interactions")]
    GoogleInteractions,
}

impl ModelApi {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenaiResponses => "openai-responses",
            Self::OpenaiCompletions => "openai-completions",
            Self::AnthropicMessages => "anthropic-messages",
            Self::OpenaiCodexResponses => "openai-codex-responses",
            Self::GoogleGenerativeAi => "google-generative-ai",
            Self::GoogleInteractions => "google-interactions",
        }
    }
}

/// Validate an HTTP(S) base URL without user info, query or fragment.
pub fn validate_http_url(raw: &str, label: &str) -> Result<url::Url> {
    let base = raw.trim();
    if base.is_empty() {
        return Err(format!("{label} must not be empty").into());
    }
    let url = url::Url::parse(base).map_err(|_| format!("{label} is not a valid URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(format!(
            "{label} must be an http or https URL without user info, query or fragment"
        )
        .into());
    }
    Ok(url)
}

pub fn parse_custom_api(raw: &str) -> Result<ModelApi> {
    match raw.trim() {
        "openai-responses" => Ok(ModelApi::OpenaiResponses),
        "openai-completions" => Ok(ModelApi::OpenaiCompletions),
        "anthropic-messages" => Ok(ModelApi::AnthropicMessages),
        "google-generative-ai" => Ok(ModelApi::GoogleGenerativeAi),
        "google-interactions" => Ok(ModelApi::GoogleInteractions),
        other => Err(format!(
            "unsupported API format {other:?}; expected openai-responses, openai-completions, anthropic-messages, google-generative-ai, or google-interactions"
        )
        .into()),
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ModelPrices {
    pub input: Option<f64>,
    pub cached_input: Option<f64>,
    pub cache_write: Option<f64>,
    pub output: Option<f64>,
}

/// What a caller wants from the model catalog when it loads the configuration.
#[derive(Clone, Copy)]
pub enum CatalogUse<'a> {
    /// Run a turn with the configured model.
    Turn,
    /// List every model.
    Listing,
    /// Select this model by name.
    Model(&'a str),
}

#[derive(Clone, Debug)]
pub struct ModelSpec {
    pub key: String,
    pub id: String,
    pub provider: Option<String>,
    pub display_name: Option<String>,
    pub api: ModelApi,
    pub fast: bool,
    pub base_url: Option<String>,
    pub api_key_env: String,
    pub api_key_env_explicit: bool,
    pub env_references: Vec<String>,
    pub context_window: usize,
    pub reserve_output_tokens: usize,
    pub pricing: ModelPrices,
}

#[cfg(feature = "local")]
#[derive(Clone, Default)]
pub struct ModelCatalog {
    pub images: ImageModels,
    config_path: Option<PathBuf>,
    models: BTreeMap<String, ModelSpec>,
    providers: BTreeMap<String, CatalogProvider>,
    user_base_urls: BTreeSet<String>,
    remote_models: BTreeSet<String>,
    remote_catalog_path: Option<PathBuf>,
    /// Models whose context window, or output limit, no catalog file set.
    unset_context: BTreeSet<String>,
    unset_reserve: BTreeSet<String>,
}

#[cfg(feature = "local")]
#[derive(Clone, Default)]
struct CatalogProvider {
    api_key_env: Option<String>,
    name: Option<String>,
    base_url: Option<String>,
    default_model: Option<String>,
    api_key: Option<String>,
    headers: BTreeMap<String, String>,
}

#[cfg(feature = "local")]
pub struct RuntimeModel {
    pub key: String,
    pub id: String,
    pub api: ModelApi,
    pub fast: bool,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub max_tokens: usize,
    pub headers: BTreeMap<String, String>,
    pub auth: Option<(AuthStore, String, auth::AuthMethod)>,
    pub pricing: Option<ModelPrices>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Global {
    relay: Relay,
    model: Model,
    #[serde(deserialize_with = "execution_with_defaults")]
    execution: Execution,
    timeouts: Timeouts,
    goal: Goal,
    context: Context,
    web: Web,
    workspaces: BTreeMap<PathBuf, Workspace>,
    decisions: Decisions,
    remote: Vec<Remote>,
    bridge: Vec<Bridge>,
    agents: Agents,
    tui: Tui,
    log: Log,
    hooks: Vec<Hook>,
    sandbox: Sandbox,
}

fn validate_bridges(bridges: &[Bridge], path: &Path) -> Result<()> {
    for bridge in bridges {
        if bridge.name.is_empty() || bridge.name.contains('/') {
            return Err(format!("{}: bridge name must be a file name", path.display()).into());
        }
    }
    Ok(())
}

fn validate_log(log: &Log, path: &Path) -> Result<()> {
    crate::logging::validate_filter(&log.file_level)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if let Some(level) = log.stderr_level.as_deref() {
        crate::logging::validate_filter(level)
            .map_err(|error| format!("{}: {error}", path.display()))?;
    }
    crate::logging::validate_filter(&log.stdout_level)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if let Some(file) = log.file.as_deref() {
        let raw = file
            .to_str()
            .ok_or_else(|| format!("{}: non UTF-8 log.file", path.display()))?;
        crate::logging::expand_log_path(raw)
            .map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}

/// Read the `[log]` section of the user configuration on this machine.
pub fn load_log(config: Option<&Path>) -> Result<Log> {
    let options = Options {
        config: config.map(Path::to_path_buf),
        ..Default::default()
    };
    let path = Config::path(&options)?;
    let (named, _) = resolve(options.config, "PRAXIS_CONFIG", None, "");
    let global = read_global(&path, named.is_none())?;
    validate_log(&global.log, &path)?;
    validate_agents(&global.agents, &path)?;
    Ok(global.log)
}

/// How the terminal front end draws itself, set by the user.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default)]
pub struct Tui {
    /// Take the alternate screen and the mouse for the whole session instead
    /// of writing the conversation into the terminal's scrollback.
    pub fullscreen: bool,
    /// The palette for the terminal's background. `auto` asks the terminal.
    pub theme: TuiTheme,
    pub images: ImageMode,
    /// The widest the conversation gets, in columns; 0 for no limit.
    pub max_width: u16,
    /// How much room the input and the messages leave around text.
    pub density: Density,
}

/// The columns `[tui].max_width` accepts besides 0, which sets no limit.
pub const TUI_MAX_WIDTH: std::ops::RangeInclusive<u16> = 40..=200;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum TuiTheme {
    #[default]
    Auto,
    Dark,
    Light,
}

/// How much room the conversation leaves around text. `auto` is compact on
/// terminals of at most 24 rows.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    #[default]
    Auto,
    Compact,
    Normal,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ImageMode {
    #[default]
    Auto,
    Halfblocks,
    Kitty,
    Sixel,
    Iterm2,
    Off,
}

impl Default for Tui {
    fn default() -> Self {
        Self {
            fullscreen: true,
            theme: TuiTheme::Auto,
            images: ImageMode::Auto,
            max_width: 0,
            density: Density::Auto,
        }
    }
}

fn validate_tui(tui: &Tui, path: &Path) -> Result<()> {
    if tui.max_width != 0 && !TUI_MAX_WIDTH.contains(&tui.max_width) {
        return Err(format!(
            "{}: tui.max_width must be 0 (no limit) or between {} and {} columns",
            path.display(),
            TUI_MAX_WIDTH.start(),
            TUI_MAX_WIDTH.end()
        )
        .into());
    }
    Ok(())
}

impl Tui {
    /// Read the `[tui]` section of the user configuration on this machine.
    pub fn load(config: Option<&Path>) -> Result<Self> {
        let options = Options {
            config: config.map(Path::to_path_buf),
            ..Default::default()
        };
        let path = Config::path(&options)?;
        let (named, _) = resolve(options.config, "PRAXIS_CONFIG", None, "");
        let global = read_global(&path, named.is_none())?;
        validate_tui(&global.tui, &path)?;
        Ok(global.tui)
    }
}

/// Where the session's programs may write and whether they reach the
/// network, set by the user. The interpreters take it when they start.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Sandbox {
    pub mode: SandboxMode,
    pub network: bool,
    pub gpu: bool,
    pub writable_roots: Vec<PathBuf>,
    pub approval: Approval,
}

impl Default for Sandbox {
    fn default() -> Self {
        Self {
            mode: SandboxMode::default(),
            network: true,
            gpu: true,
            writable_roots: Vec::new(),
            approval: Approval::default(),
        }
    }
}

pub use praxis_protocol::values::{Approval, SandboxMode};

pub use praxis_policy::permissions::{Permission, Permissions};

impl Sandbox {
    #[cfg(feature = "local")]
    pub fn allows_unix_sockets(&self) -> bool {
        self.mode == SandboxMode::WorkspaceWrite && self.approval == Approval::Auto && self.network
    }

    pub fn permissions(&self) -> Permissions {
        Permissions {
            sandbox: self.mode,
            approval: self.approval,
            network: Some(self.network),
            gpu: Some(self.gpu),
            writable_roots: Some(self.writable_roots.clone()),
        }
    }
}

/// Named external ACP agent launch configuration under `[agents.profiles.<name>]`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default)]
pub struct AcpProfileConfig {
    pub name: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub inject_mcp: Option<bool>,
    pub http_mcp: Vec<String>,
}

#[cfg(feature = "local")]
impl From<DetectedAcpProfile> for AcpProfileConfig {
    fn from(p: DetectedAcpProfile) -> Self {
        Self {
            name: Some(p.name.into()),
            command: p.command,
            args: p.args.into_iter().map(String::from).collect(),
            env: p.env.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
            inject_mcp: p.inject_mcp,
            http_mcp: Vec::new(),
        }
    }
}

/// How many child agents may run at once, set by the user.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Agents {
    #[serde(skip)]
    pub timeouts: Timeouts,
    pub max_running: Option<u32>,
    /// How many session-to-session wakes may follow a user turn.
    pub max_wake_depth: Option<u32>,
    /// Turns other sessions may start here since the user's last message.
    pub max_unattended_wakes: Option<u32>,
    /// Include installed ACP agents alongside explicitly configured profiles.
    pub discover_acp: bool,
    /// Named external ACP agent profiles configured by the user.
    #[serde(default)]
    pub profiles: BTreeMap<String, AcpProfileConfig>,
    #[cfg(feature = "local")]
    #[serde(skip)]
    http_mcp_servers: Vec<agent_client_protocol::v1::schema::McpServerHttp>,
}

impl Default for Agents {
    fn default() -> Self {
        Self {
            timeouts: Timeouts::default(),
            max_running: None,
            max_wake_depth: None,
            max_unattended_wakes: None,
            discover_acp: true,
            profiles: BTreeMap::new(),
            #[cfg(feature = "local")]
            http_mcp_servers: Vec::new(),
        }
    }
}

fn validate_agents(agents: &Agents, path: &Path) -> Result<()> {
    for (id, profile) in &agents.profiles {
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(format!(
                "{}: invalid agents.profiles key `{id}` (use ASCII letters, digits, '-', '_', '.')",
                path.display()
            )
            .into());
        }
        if profile.command.trim().is_empty() {
            return Err(format!(
                "{}: agents.profiles.{id}.command must not be empty",
                path.display()
            )
            .into());
        }
    }
    Ok(())
}

impl Agents {
    /// Read the `[agents]` section of the user configuration on this machine.
    pub fn load(config: Option<&Path>) -> Result<Self> {
        let options = Options {
            config: config.map(Path::to_path_buf),
            ..Default::default()
        };
        let path = Config::path(&options)?;
        let (named, _) = resolve(options.config, "PRAXIS_CONFIG", None, "");
        let global = read_global(&path, named.is_none())?;
        validate_agents(&global.agents, &path)?;
        Ok(Self {
            timeouts: global.timeouts,
            ..global.agents
        })
    }

    #[cfg(feature = "local")]
    fn add_detected_profiles(&mut self, detected: Vec<DetectedAcpProfile>) {
        for p in detected {
            self.profiles
                .entry(p.id.to_owned())
                .or_insert_with(|| p.into());
        }
    }

    #[cfg(feature = "local")]
    pub fn acp_profile(&self, id: &str) -> Option<AcpProfileConfig> {
        self.profiles.get(id).cloned().or_else(|| {
            if !self.discover_acp {
                return None;
            }
            detect_installed_acp_profiles()
                .into_iter()
                .find(|p| p.id == id)
                .map(Into::into)
        })
    }

    #[cfg(feature = "local")]
    pub fn acp_profile_infos(mut self) -> Vec<praxis_protocol::protocol::AgentProfileInfo> {
        if self.discover_acp {
            self.add_detected_profiles(detect_installed_acp_profiles());
        }
        self.profiles
            .into_iter()
            .map(|(id, cfg)| praxis_protocol::protocol::AgentProfileInfo {
                id: id.clone(),
                name: Some(
                    cfg.name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| id.clone()),
                ),
                command: cfg.command,
            })
            .collect()
    }

    #[cfg(feature = "local")]
    pub fn resolve_acp_launch(&self, profile: &str, workspace: PathBuf) -> Result<AcpLaunchSpec> {
        let cfg = self
            .acp_profile(profile)
            .ok_or_else(|| format!("unknown ACP agent profile: {profile}"))?;
        let command = expand_config_value(&cfg.command)?;
        let mut env = BTreeMap::new();
        for (key, value) in &cfg.env {
            env.insert(key.clone(), expand_config_value(value)?);
        }
        let spec = AcpLaunchSpec {
            profile: profile.to_owned(),
            timeouts: self.timeouts,
            command,
            args: cfg.args,
            env,
            workspace,
            mcp_servers: Vec::new(),
            http_mcp_servers: if cfg.inject_mcp == Some(false) {
                Vec::new()
            } else {
                self.http_mcp_servers
                    .iter()
                    .filter(|s| cfg.http_mcp.contains(&s.name))
                    .cloned()
                    .collect()
            },
            inject_mcp: cfg.inject_mcp.unwrap_or(true),
        };
        spec.validate()?;
        Ok(spec)
    }
}

/// One user of one channel that reaches the daemon through a bridge.
#[derive(Clone, Debug, Deserialize)]
pub struct Remote {
    pub channel: String,
    pub user: String,
    #[serde(default)]
    pub allow: Vec<Permission>,
}

/// Something a hook is run for.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    /// Before a program of the model runs. The hook may stop it.
    BeforeExecution,
    /// After a program of the model ran.
    AfterExecution,
    /// When the model is about to end the turn. The hook may send it on.
    TurnEnd,
}

impl HookEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BeforeExecution => "before_execution",
            Self::AfterExecution => "after_execution",
            Self::TurnEnd => "turn_end",
        }
    }
}

/// A command the user asks to run when something happens in a session. It
/// runs in `[execution].shell` with the event as JSON on its standard input.
#[derive(Clone, Debug, Deserialize)]
pub struct Hook {
    pub event: HookEvent,
    pub command: String,
}

/// A bridge the daemon starts with itself and stops with itself.
#[derive(Clone, Debug, Deserialize)]
pub struct Bridge {
    #[serde(skip)]
    pub clear_env: bool,
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub login_shell: Option<bool>,
}

/// How long a kind of decision may wait for a person, and what is answered
/// when the time is up.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Decision {
    #[serde(deserialize_with = "duration")]
    pub timeout: Option<Duration>,
    pub on_timeout: OnTimeout,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OnTimeout {
    Accept,
    #[default]
    Deny,
}

impl OnTimeout {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Deny => "deny",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Decisions {
    pub write: Decision,
    pub undo: Decision,
    /// `praxis.auto.start`.
    pub auto: Decision,
    /// `praxis.ask_user`. Without a timeout it waits for the user.
    pub question: QuestionDecision,
}

/// How long `praxis.ask_user` waits. An unanswered question is declined: it
/// has nothing to accept.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
pub struct QuestionDecision {
    #[serde(deserialize_with = "duration")]
    pub timeout: Option<Duration>,
}

fn duration<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Duration>, D::Error> {
    let text = Option::<String>::deserialize(deserializer)?;
    text.map(|text| humantime::parse_duration(&text).map_err(serde::de::Error::custom))
        .transpose()
}

/// The parts of the user configuration that belong to the daemon: the bridges
/// it starts, the origins it admits and how it answers unattended decisions.
#[derive(Clone, Debug, Default)]
pub struct Daemon {
    /// The configuration file the daemon was started with, when it was named.
    /// Requests from a remote origin load this one and no other.
    pub config: Option<PathBuf>,
    pub remote: Vec<Remote>,
    pub relay: Relay,
    pub bridge: Vec<Bridge>,
    pub decisions: Decisions,
    pub agents: Agents,
    pub log: Log,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Relay {
    pub app_url: Option<String>,
    #[serde(default)]
    pub proxy: BTreeMap<String, String>,
    #[serde(default)]
    pub clients: BTreeMap<String, RelayClient>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum RelayClient {
    Wireguard { config: String },
    Tailscale { port: std::num::NonZeroU16 },
    Cloudflared { token_file: String },
}

impl Daemon {
    /// Read the daemon's sections of the user configuration. Only that file
    /// carries them: a project file has no way to admit a remote origin, to
    /// start a process or to answer a decision.
    pub fn load(config: Option<&Path>) -> Result<Self> {
        let options = Options {
            config: config.map(Path::to_path_buf),
            ..Default::default()
        };
        let path = Config::path(&options)?;
        // A configuration the user named must exist, as for every other command.
        let (named, _) = resolve(options.config, "PRAXIS_CONFIG", None, "");
        let global = read_global(&path, named.is_none())?;
        validate_log(&global.log, &path)?;
        validate_agents(&global.agents, &path)?;
        validate_bridges(&global.bridge, &path)?;
        Ok(Self {
            config: config.map(Path::to_path_buf),
            remote: global.remote,
            relay: global.relay,
            bridge: global.bridge,
            decisions: global.decisions,
            agents: global.agents,
            log: global.log,
        })
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Mcp {
    #[serde(rename = "mcpServers")]
    pub servers: BTreeMap<String, McpServer>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct McpServer {
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    #[serde(rename = "type")]
    pub transport: Option<McpTransport>,
    pub enabled: Option<bool>,
    pub timeout: Option<NonZeroU64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
pub enum McpTransport {
    #[serde(rename = "stdio")]
    Stdio,
    #[serde(rename = "streamable-http", alias = "http")]
    StreamableHttp,
}

#[cfg(feature = "local")]
#[derive(Default, Deserialize)]
#[serde(default)]
struct McpFile {
    #[serde(rename = "$schema")]
    _schema: Option<String>,
    #[serde(rename = "mcpServers")]
    servers: BTreeMap<String, McpServer>,
}

fn execution_with_defaults<'de, D>(deserializer: D) -> std::result::Result<Execution, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let mut execution =
        toml::Table::try_from(Execution::default()).map_err(serde::de::Error::custom)?;
    for (key, value) in toml::Table::deserialize(deserializer)? {
        if key != "timeout_ms" && !execution.contains_key(&key) {
            tracing::warn!(field = %key, "ignoring unknown execution option in config.toml");
            continue;
        }
        execution.insert(key, value);
    }
    Execution::deserialize(toml::Value::Table(execution)).map_err(serde::de::Error::custom)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Model {
    name: Option<String>,
    effort: Option<String>,
    base_url: Option<String>,
    api_key_env: Option<String>,
    context_window: Option<usize>,
    reserve_output_tokens: Option<usize>,
    fallback: Vec<String>,
}

#[cfg(feature = "local")]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ImageApi {
    OpenaiImages,
    OpenaiResponses,
    XaiImages,
    GoogleGenerativeAi,
    GoogleInteractions,
}

#[cfg(feature = "local")]
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ImageModels {
    pub default: Option<String>,
    pub models: BTreeMap<String, ImageApi>,
    pub magpie: Vec<String>,
}

#[cfg(feature = "local")]
#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct ModelsFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    images: Option<ImageModels>,
    #[serde(rename = "$schema", skip_serializing_if = "Option::is_none")]
    _schema: Option<String>,
    providers: BTreeMap<String, ProviderEntry>,
}

#[cfg(feature = "local")]
#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct ProviderEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    magpie_images: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api: Option<ModelApi>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fast: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_key_env: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    headers: BTreeMap<String, String>,
    models: Vec<ModelEntry>,
}

#[cfg(feature = "local")]
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct ModelEntry {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api: Option<ModelApi>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fast: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_window: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<usize>,
    #[serde(skip_serializing_if = "ModelCost::is_empty")]
    cost: ModelCost,
}

#[cfg(feature = "local")]
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct ModelCost {
    #[serde(skip_serializing_if = "Option::is_none")]
    input: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_read: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_write: Option<f64>,
}

#[cfg(feature = "local")]
impl ModelCost {
    fn is_empty(&self) -> bool {
        self.input.is_none()
            && self.output.is_none()
            && self.cache_read.is_none()
            && self.cache_write.is_none()
    }
}

#[derive(Deserialize)]
#[cfg_attr(not(feature = "local"), allow(dead_code))]
struct Workspace {
    memory_dir: PathBuf,
}
#[cfg(feature = "local")]
#[derive(Default, Deserialize)]
#[serde(default)]
struct Project {
    memory: ProjectMemory,
    /// Hooks of a trusted project. An untrusted one's file is not read.
    hooks: Vec<Hook>,
}
#[cfg(feature = "local")]
#[derive(Default, Deserialize)]
#[serde(default)]
struct ProjectMemory {
    dir: Option<PathBuf>,
}
pub use praxis_policy::trust::TrustStatus;
#[cfg(feature = "local")]
use praxis_policy::trust::WorkspacePolicy;

#[derive(Debug)]
pub struct ProjectTrust {
    pub root: PathBuf,
    pub state_dir: PathBuf,
    pub status: TrustStatus,
}

#[cfg(feature = "local")]
static TRUST_FILE_LOCK: Mutex<()> = Mutex::new(());

#[cfg(feature = "local")]
impl ProjectTrust {
    pub fn from_options(opts: &Options) -> Result<Self> {
        let workspace = match &opts.workspace {
            Some(path) => path.canonicalize()?,
            None => workspace()?,
        };
        if !workspace.is_dir() {
            return Err("workspace must be a directory".into());
        }
        let state_dir = resolve_state_dir(opts.state_dir.as_deref())?;
        Self::resolve(workspace, state_dir)
    }

    pub fn resolve(workspace: PathBuf, state_dir: PathBuf) -> Result<Self> {
        let root = project_root(&workspace)?;
        let status = read_trust_file(&state_dir)?.status(&root);
        Ok(Self {
            root,
            state_dir,
            status,
        })
    }

    pub fn record(&self, trusted: bool) -> Result<()> {
        Self::update(&self.state_dir, |data| data.set(self.root.clone(), trusted))
    }

    pub fn set_default(state_dir: &Path, trusted: bool) -> Result<()> {
        Self::update(state_dir, |data| data.trust_all = trusted)
    }

    fn update(state_dir: &Path, apply: impl FnOnce(&mut WorkspacePolicy)) -> Result<()> {
        let _in_proc = TRUST_FILE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        fs::create_dir_all(state_dir)?;
        let lock_file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(state_dir.join("trust.toml.lock"))?;
        lock_file.lock()?;
        let result = (|| -> Result<()> {
            let mut data = read_trust_file(state_dir)?;
            apply(&mut data);
            write_atomic(
                &state_dir.join("trust.toml"),
                toml::to_string(&data)?.as_bytes(),
            )
        })();
        let _ = lock_file.unlock();
        result
    }

    pub fn policy(state_dir: &Path) -> Result<WorkspacePolicy> {
        read_trust_file(state_dir)
    }
}

/// Replace `path` with `bytes` through a temporary file in its directory, so a
/// reader sees the old file or the new one. The file is readable by its owner
/// only, which `auth.json` needs.
#[cfg(feature = "local")]
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    io::Write::write_all(&mut temporary, bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// When a configuration value takes effect for a running host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApplyTiming {
    /// Read again per operation; no restart or new session.
    Hot,
    /// Existing sessions pick it up when they reload between turns.
    NextTurn,
    /// The next model request uses the new selection.
    NextModelRequest,
    /// Fixed when the process starts; applying the change waits for a restart.
    Restart,
}

impl ApplyTiming {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hot => "hot",
            Self::NextTurn => "next_turn",
            Self::NextModelRequest => "next_model_request",
            Self::Restart => "restart",
        }
    }
}

fn apply_timing(key: &str) -> ApplyTiming {
    if key.starts_with("agents.")
        || key.starts_with("decisions.")
        || key == "remote"
        || key.starts_with("remote.")
    {
        ApplyTiming::Hot
    } else if key.starts_with("model.") || key.starts_with("models.") {
        ApplyTiming::NextModelRequest
    } else if key.starts_with("log.")
        || matches!(
            key,
            "config" | "state_dir" | "workspace" | "project.trust" | "project.enabled"
        )
    {
        ApplyTiming::Restart
    } else {
        ApplyTiming::NextTurn
    }
}

fn duration_value(value: Option<Duration>) -> String {
    value.map_or_else(
        || "none".to_owned(),
        |duration| humantime::format_duration(duration).to_string(),
    )
}

/// One configuration field: the effective value, the value written in the
/// file when it comes from one, where it came from, and when it applies.
#[derive(Clone, Debug)]
pub struct ConfigField {
    pub key: String,
    pub value: String,
    pub file: Option<String>,
    pub source: String,
    pub scope: &'static str,
    pub apply: &'static str,
}

impl ConfigField {
    fn new(key: &str, value: String, source: &str) -> Self {
        Self {
            key: key.to_owned(),
            value,
            file: None,
            source: source.to_owned(),
            scope: "config",
            apply: apply_timing(key).as_str(),
        }
    }

    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "value": self.value,
            "source": self.source,
            "file": self.file,
            "scope": self.scope,
            "apply": self.apply,
        })
    }
}

#[cfg(feature = "local")]
fn field_scope(source: &str, global: &str, local: &str) -> &'static str {
    if source == "CLI" {
        "cli"
    } else if source.starts_with("PRAXIS_") || source == "RUST_LOG" {
        "env"
    } else if source == "trust state" || source == "disabled" {
        "trust"
    } else if source == "builtin model catalog" {
        "catalog"
    } else if source == "default" || source == "default model" {
        "default"
    } else if !global.is_empty() && source == global {
        "global"
    } else if !local.is_empty() && source == local {
        "project"
    } else if source.ends_with("models.json") {
        "models"
    } else if source.ends_with(".json") {
        "catalog"
    } else {
        "config"
    }
}

#[cfg(feature = "local")]
fn toml_field<'a>(table: &'a toml::Table, key: &str) -> Option<&'a toml::Value> {
    let mut parts = key.split('.');
    let mut value = table.get(parts.next()?)?;
    for part in parts {
        value = value.get(part)?;
    }
    Some(value)
}

#[cfg(feature = "local")]
fn toml_display(value: &toml::Value) -> String {
    match value {
        toml::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// A resolved configuration view kept for repeated queries of the same inputs.
#[derive(Clone, Debug)]
pub struct ConfigView {
    pub fields: Vec<ConfigField>,
    pub version: String,
}

impl ConfigView {
    pub fn fields_json(&self) -> serde_json::Value {
        serde_json::Value::Object(
            self.fields
                .iter()
                .map(|field| (field.key.clone(), field.json()))
                .collect(),
        )
    }

    pub fn report(&self, sources: bool) -> String {
        self.fields
            .iter()
            .map(|field| {
                if sources {
                    format!("{} = {} ({})", field.key, field.value, field.source)
                } else {
                    format!("{} = {}", field.key, field.value)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A published view of the daemon's settings, read under one lock.
#[derive(Clone, Debug, Default)]
pub struct ConfigPublication {
    pub path: Option<PathBuf>,
    /// Content version of the file the snapshot was built from.
    pub version: String,
    /// Error from the most recent failed read; the snapshot keeps the last
    /// valid values.
    pub error: Option<String>,
    pub agents: Agents,
    pub decisions: Decisions,
    pub remote: std::sync::Arc<[Remote]>,
    pub log: Log,
}

#[cfg(unix)]
type SettingsStamp = (Option<std::time::SystemTime>, u64, u64);
#[cfg(not(unix))]
type SettingsStamp = (Option<std::time::SystemTime>, u64);

#[cfg(unix)]
fn settings_stamp(meta: &fs::Metadata) -> SettingsStamp {
    use std::os::unix::fs::MetadataExt;
    (meta.modified().ok(), meta.len(), meta.ino())
}

#[cfg(not(unix))]
fn settings_stamp(meta: &fs::Metadata) -> SettingsStamp {
    (meta.modified().ok(), meta.len())
}

/// A short digest identifying the configuration file content.
fn content_version(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The daemon's published snapshot of the global settings it reads between
/// operations. A successful read replaces the whole snapshot under a new
/// version; a failed read keeps the previous snapshot and records the error.
#[derive(Default)]
pub struct HotSettings {
    config: Option<PathBuf>,
    path: Option<PathBuf>,
    stamp: Option<SettingsStamp>,
    loaded: bool,
    version: String,
    agents: Agents,
    decisions: Decisions,
    remote: std::sync::Arc<[Remote]>,
    log: Log,
    error: Option<String>,
    /// Last valid `config/show` views, keyed by the query inputs, kept so a
    /// broken file still answers with the last valid values and the error.
    views: BTreeMap<String, ConfigView>,
}

impl ConfigPublication {
    /// Published hot values: agent limits and decision timeouts.
    fn hot_values(&self) -> Vec<(String, String)> {
        let limits =
            |value: Option<u32>| value.map_or_else(|| "unlimited".to_owned(), |n| n.to_string());
        let mut values: Vec<(String, String)> = vec![
            (
                "agents.max_running".to_owned(),
                limits(self.agents.max_running),
            ),
            (
                "agents.max_wake_depth".to_owned(),
                limits(self.agents.max_wake_depth),
            ),
            (
                "agents.max_unattended_wakes".to_owned(),
                limits(self.agents.max_unattended_wakes),
            ),
            (
                "agents.discover_acp".to_owned(),
                self.agents.discover_acp.to_string(),
            ),
        ];
        for (prefix, decision) in [
            ("decisions.write", self.decisions.write),
            ("decisions.undo", self.decisions.undo),
            ("decisions.auto", self.decisions.auto),
        ] {
            values.push((
                format!("{prefix}.timeout"),
                duration_value(decision.timeout),
            ));
            values.push((
                format!("{prefix}.on_timeout"),
                decision.on_timeout.as_str().to_owned(),
            ));
        }
        values.push((
            "decisions.question.timeout".to_owned(),
            duration_value(self.decisions.question.timeout),
        ));
        values
    }

    fn log_values(&self) -> Vec<(String, String)> {
        vec![
            ("log.file_level".to_owned(), self.log.file_level.clone()),
            (
                "log.stderr_level".to_owned(),
                self.log
                    .stderr_level
                    .clone()
                    .unwrap_or_else(|| "auto".to_owned()),
            ),
            ("log.stdout_level".to_owned(), self.log.stdout_level.clone()),
            (
                "log.file".to_owned(),
                self.log
                    .file
                    .as_deref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default(),
            ),
            (
                "log.rotation".to_owned(),
                self.log.rotation.as_str().to_owned(),
            ),
            ("log.max_files".to_owned(), self.log.max_files.to_string()),
        ]
    }

    fn active_log_values(active: &crate::logging::ActiveLogConfig) -> Vec<(String, String)> {
        vec![
            ("log.file_level".to_owned(), active.file_level.clone()),
            ("log.stderr_level".to_owned(), active.stderr_level.clone()),
            ("log.stdout_level".to_owned(), active.stdout_level.clone()),
            (
                "log.file".to_owned(),
                active
                    .file
                    .as_deref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default(),
            ),
            (
                "log.rotation".to_owned(),
                active.rotation.as_str().to_owned(),
            ),
            ("log.max_files".to_owned(), active.max_files.to_string()),
        ]
    }

    /// Apply the values the daemon is actually using to a freshly parsed view.
    /// Hot fields come from this published snapshot; log fields keep the
    /// output the process resolved at startup, so a change that needs a
    /// restart shows the pending file value beside the running one.
    pub fn apply_runtime(
        &self,
        view: &mut ConfigView,
        active_log: Option<&crate::logging::ActiveLogConfig>,
    ) {
        let mut values = self.hot_values();
        if let Some(active) = active_log {
            values.extend(Self::active_log_values(active));
        }
        for (key, value) in values {
            if let Some(field) = view.fields.iter_mut().find(|field| field.key == key) {
                field.value = value;
            }
        }
    }

    /// Fields the daemon knows from its published snapshot, used when the file
    /// cannot be read and there is no previous query view to answer with. The
    /// log parameters keep what the process resolved at startup when known.
    pub fn fields(&self, active_log: Option<&crate::logging::ActiveLogConfig>) -> Vec<ConfigField> {
        let mut values = match active_log {
            Some(active) => Self::active_log_values(active),
            None => self.log_values(),
        };
        values.extend(self.hot_values());
        values
            .into_iter()
            .map(|(key, value)| {
                let mut field = ConfigField::new(&key, value, "published");
                field.scope = "global";
                field
            })
            .collect()
    }
}

impl HotSettings {
    /// Start from the daemon sections loaded at startup.
    pub fn startup(config: Option<&Path>, settings: &Daemon) -> Self {
        let options = Options {
            config: config.map(Path::to_path_buf),
            ..Default::default()
        };
        let path = Config::path(&options).ok();
        let (version, stamp) = match path.as_deref() {
            Some(path) => (
                content_version(&fs::read(path).unwrap_or_default()),
                fs::metadata(path).ok().map(|meta| settings_stamp(&meta)),
            ),
            None => (String::new(), None),
        };
        Self {
            config: config.map(Path::to_path_buf),
            path,
            stamp,
            loaded: true,
            version,
            agents: settings.agents.clone(),
            decisions: settings.decisions,
            remote: settings.remote.clone().into(),
            log: settings.log.clone(),
            error: None,
            views: BTreeMap::new(),
        }
    }

    /// Re-read the file when its stamp changed, then return the published
    /// snapshot. `config` is the optional file option the daemon runs with,
    /// `fallback` the settings it loaded at startup.
    pub fn publication(&mut self, config: Option<&Path>, fallback: &Daemon) -> ConfigPublication {
        self.sync(config, fallback);
        ConfigPublication {
            path: self.path.clone(),
            version: self.version.clone(),
            error: self.error.clone(),
            agents: self.agents.clone(),
            decisions: self.decisions,
            remote: self.remote.clone(),
            log: self.log.clone(),
        }
    }

    fn sync(&mut self, config: Option<&Path>, fallback: &Daemon) {
        if self.path.is_none() {
            if self.config.is_none() {
                self.config = config.map(Path::to_path_buf);
            }
            if self.config.is_none() {
                // A publisher that was never started from a file keeps the
                // fallback settings instead of reading the host default file.
                if !self.loaded {
                    self.agents = fallback.agents.clone();
                    self.decisions = fallback.decisions;
                    self.remote = fallback.remote.clone().into();
                    self.log = fallback.log.clone();
                    self.loaded = true;
                }
                return;
            }
            let options = Options {
                config: self.config.clone(),
                ..Default::default()
            };
            self.path = Config::path(&options).ok();
        }
        if !self.loaded {
            self.agents = fallback.agents.clone();
            self.decisions = fallback.decisions;
            self.remote = fallback.remote.clone().into();
            self.log = fallback.log.clone();
        }
        let Some(path) = self.path.clone() else {
            self.loaded = true;
            return;
        };
        let stamp = fs::metadata(&path).ok().map(|meta| settings_stamp(&meta));
        if self.loaded && stamp == self.stamp {
            return;
        }
        let bytes = fs::read(&path).ok();
        match Daemon::load(self.config.as_deref()) {
            Ok(fresh) => {
                self.version = bytes.as_deref().map(content_version).unwrap_or_default();
                self.agents = fresh.agents;
                self.decisions = fresh.decisions;
                self.remote = fresh.remote.into();
                self.log = fresh.log;
                self.error = None;
                // Cached query views describe the previous published version.
                self.views.clear();
            }
            Err(error) => {
                let message = error.to_string();
                tracing::warn!(
                    path = %path.display(),
                    error = %message,
                    "failed to reload config.toml; keeping previous published settings"
                );
                self.error = Some(message);
            }
        }
        self.stamp = stamp;
        self.loaded = true;
    }

    pub fn agents(&mut self, config: Option<&Path>, fallback: &Daemon) -> Agents {
        self.sync(config, fallback);
        self.agents.clone()
    }

    pub fn decisions(&mut self, config: Option<&Path>, fallback: &Daemon) -> Decisions {
        self.sync(config, fallback);
        self.decisions
    }

    pub fn remember_view(&mut self, key: String, view: ConfigView) {
        self.views.insert(key, view);
    }

    pub fn view(&self, key: &str) -> Option<ConfigView> {
        self.views.get(key).cloned()
    }
}

#[cfg(feature = "local")]
pub struct Config {
    pub workspace: PathBuf,
    pub state_dir: PathBuf,
    pub config_path: PathBuf,
    /// Whether the global file was named by --config or PRAXIS_CONFIG. A
    /// default path that does not exist is not a configuration of its own,
    /// so a client must not pass it on as one.
    pub config_explicit: bool,
    /// Digest of the configuration file content this snapshot was built from.
    pub version: String,
    pub memory_dir: PathBuf,
    pub model: Option<String>,
    pub model_key: String,
    pub model_id: String,
    pub model_provider: Option<String>,
    pub api: ModelApi,
    pub base_url: Option<String>,
    pub api_key_env: String,
    pub api_key_env_explicit: bool,
    pub env_references: Vec<String>,
    pub context_window: usize,
    pub reserve_output_tokens: usize,
    pub effort: Option<String>,
    pub model_fallback: Vec<String>,
    pub pricing: ModelPrices,
    pub model_catalog: Arc<ModelCatalog>,
    pub execution: Execution,
    pub goal: Goal,
    pub context: Context,
    pub web: Web,
    pub sandbox: Sandbox,
    pub mcp: Mcp,
    pub mcp_env_references: Vec<String>,
    pub project_root: PathBuf,
    pub project_trusted: bool,
    pub agents: Agents,
    pub log: Log,
    pub tui: Tui,
    /// The `[[hooks]]` of the user's configuration, then those of the
    /// project's when it is trusted.
    pub hooks: Vec<Hook>,
    fields: Vec<ConfigField>,
}

const GLOBAL_TOP_LEVEL_KEYS: &[&str] = &[
    "model",
    "execution",
    "timeouts",
    "goal",
    "context",
    "web",
    "workspaces",
    "decisions",
    "remote",
    "relay",
    "bridge",
    "agents",
    "tui",
    "log",
    "hooks",
    "sandbox",
];
#[cfg(feature = "local")]
const PROJECT_TOP_LEVEL_KEYS: &[&str] = &["memory", "hooks"];
#[cfg(feature = "local")]
const MODELS_TOP_LEVEL_KEYS: &[&str] = &["$schema", "providers", "images"];

fn warn_unknown_top_level<'a>(
    path: &Path,
    keys: impl IntoIterator<Item = &'a str>,
    known: &[&str],
) {
    for key in keys {
        if !known.contains(&key) {
            tracing::warn!(
                path = %path.display(),
                field = %key,
                "ignoring unknown top-level field in config file"
            );
        }
    }
}

fn read_typed_checked<T: serde::de::DeserializeOwned + Default>(
    path: &Path,
    optional: bool,
    known_keys: &[&str],
    warn_unknown: bool,
) -> Result<T> {
    match fs::read_to_string(path) {
        Ok(data) => {
            let table: toml::Table = data
                .parse()
                .map_err(|e: toml::de::Error| format!("{}: {}", path.display(), e.message()))?;
            if warn_unknown {
                warn_unknown_top_level(path, table.keys().map(String::as_str), known_keys);
            }
            table
                .try_into()
                .map_err(|e: toml::de::Error| format!("{}: {}", path.display(), e.message()).into())
        }
        Err(e) if optional && e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{}: {e}", path.display()).into()),
    }
}

fn read_global(path: &Path, optional: bool) -> Result<Global> {
    read_typed_checked(path, optional, GLOBAL_TOP_LEVEL_KEYS, true)
}

#[cfg(feature = "local")]
fn parse_models_file(path: &Path, text: &str, warn_unknown: bool) -> Result<ModelsFile> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| format!("{}: {error}", path.display()))?;
    if warn_unknown && let Some(obj) = value.as_object() {
        warn_unknown_top_level(path, obj.keys().map(String::as_str), MODELS_TOP_LEVEL_KEYS);
    }
    serde_json::from_value(value).map_err(|error| format!("{}: {error}", path.display()).into())
}
#[cfg(feature = "local")]
fn read(path: &Path, optional: bool) -> Result<toml::Table> {
    match fs::read_to_string(path) {
        Ok(data) => data
            .parse()
            .map_err(|e: toml::de::Error| format!("{}: {}", path.display(), e.message()).into()),
        Err(e) if optional && e.kind() == io::ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(e) => Err(format!("{}: {e}", path.display()).into()),
    }
}
#[cfg(feature = "local")]
fn decode<T: serde::de::DeserializeOwned>(table: &toml::Table, path: &Path) -> Result<T> {
    table
        .clone()
        .try_into()
        .map_err(|e: toml::de::Error| format!("{}: {e}", path.display()).into())
}

#[cfg(feature = "local")]
pub mod acp_mcp;

#[cfg(feature = "local")]
fn load_mcp(
    config_path: &Path,
    workspace: &Path,
    project_root: &Path,
    project_trusted: bool,
    env_references: &mut BTreeSet<String>,
) -> Result<(Mcp, Vec<agent_client_protocol::v1::schema::McpServerHttp>)> {
    let global_path = config_path.with_file_name("mcp.json");
    let mut servers = read_mcp(&global_path)?.servers;
    if project_trusted {
        let project_path = project_config(project_root).with_file_name("mcp.json");
        for (name, server) in read_mcp(&project_path)?.servers {
            let overrides_only =
                server.command.is_none() && server.url.is_none() && server.transport.is_none();
            if overrides_only {
                if !overrides_only_fields(&server) {
                    return Err(format!(
                        "{}: server {name:?} needs command or url, or only enabled for an override",
                        project_path.display()
                    )
                    .into());
                }
                let base = servers.get_mut(&name).ok_or_else(|| {
                    format!(
                        "{}: server {name:?} needs command or url, or a global server to override",
                        project_path.display()
                    )
                })?;
                if server.enabled.is_some() {
                    base.enabled = server.enabled;
                }
            } else {
                servers.insert(name, server);
            }
        }
    }

    for server in servers.values_mut() {
        if server.enabled == Some(false) {
            continue;
        }
        let cwd = server.cwd.as_ref().map(|path| path.to_string_lossy());
        for value in server
            .command
            .iter()
            .map(String::as_str)
            .chain(server.args.iter().map(String::as_str))
            .chain(server.env.values().map(String::as_str))
            .chain(server.url.iter().map(String::as_str))
            .chain(server.headers.values().map(String::as_str))
            .chain(cwd.iter().map(|value| value.as_ref()))
        {
            collect_env_references(value, env_references);
        }
        expand_option(&mut server.command)?;
        expand_values(&mut server.args)?;
        expand_option(&mut server.url)?;
        if let Some(cwd) = server.cwd.take() {
            let cwd = PathBuf::from(expand_config_value(&cwd.to_string_lossy())?);
            server.cwd = Some(if cwd.is_relative() {
                workspace.join(cwd)
            } else {
                cwd
            });
        }
    }
    let http_mcp_servers = acp_mcp::endpoints(&servers);
    Ok((Mcp { servers }, http_mcp_servers))
}

#[cfg(feature = "local")]
fn read_mcp(path: &Path) -> Result<McpFile> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|error| format!("{}: {error}", path.display()).into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(McpFile::default()),
        Err(error) => Err(format!("{}: {error}", path.display()).into()),
    }
}

#[cfg(feature = "local")]
fn overrides_only_fields(server: &McpServer) -> bool {
    server.args.is_empty()
        && server.env.is_empty()
        && server.cwd.is_none()
        && server.headers.is_empty()
        && server.timeout.is_none()
}

#[cfg(feature = "local")]
fn expand_option(value: &mut Option<String>) -> Result<()> {
    if let Some(raw) = value {
        *raw = expand_config_value(raw)?;
    }
    Ok(())
}

#[cfg(feature = "local")]
fn expand_values(values: &mut [String]) -> Result<()> {
    for value in values {
        *value = expand_config_value(value)?;
    }
    Ok(())
}

#[cfg(feature = "local")]
fn git_env_overridden() -> bool {
    env::var_os("GIT_DIR").is_some() || env::var_os("GIT_WORK_TREE").is_some()
}

/// Returns `Some(false)` when `config_path` is missing or has no `core.worktree`
/// (and no `[include]` / `[includeIf]` section that could supply one),
/// `Some(true)` when the caller should fall back to `git`, and `None` on I/O error.
#[cfg(feature = "local")]
fn config_has_core_worktree(config_path: &Path) -> Option<bool> {
    let text = match fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(false),
        Err(_) => return None,
    };
    let mut in_core = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[') {
            let Some((header, after)) = rest.split_once(']') else {
                return Some(true);
            };
            let after = after.trim();
            if !after.is_empty() && !after.starts_with('#') && !after.starts_with(';') {
                return Some(true);
            }
            let section = header.split(['"', ' ', '\t']).next().unwrap_or("");
            if section.eq_ignore_ascii_case("include") || section.eq_ignore_ascii_case("includeif")
            {
                return Some(true);
            }
            in_core = section.eq_ignore_ascii_case("core");
            continue;
        }
        if in_core {
            let key = trimmed.split(['=', ' ', '\t']).next().unwrap_or("");
            if key.eq_ignore_ascii_case("worktree") {
                return Some(true);
            }
        }
    }
    Some(false)
}

#[cfg(feature = "local")]
fn parse_gitdir_file(dot_git: &Path, dir: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(dot_git).ok()?;
    let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    if target.is_empty() {
        return None;
    }
    let path = Path::new(target);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        dir.join(path)
    };
    resolved.canonicalize().ok()
}

/// For a `.git` file belonging to a standard linked worktree listed by its
/// main repository (without `core.worktree`), returns the main checkout root.
#[cfg(feature = "local")]
fn standard_linked_worktree_main(dot_git: &Path, dir: &Path) -> Option<PathBuf> {
    let git_dir = parse_gitdir_file(dot_git, dir)?;
    let commondir_text = fs::read_to_string(git_dir.join("commondir")).ok()?;
    let common_raw = commondir_text.trim();
    if common_raw.is_empty() {
        return None;
    }
    let common_path = Path::new(common_raw);
    let common = if common_path.is_absolute() {
        common_path.to_path_buf()
    } else {
        git_dir.join(common_path)
    }
    .canonicalize()
    .ok()?;
    let mut inside = git_dir
        .strip_prefix(common.join("worktrees"))
        .ok()?
        .components();
    if !matches!(
        (inside.next(), inside.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return None;
    }
    let listed = fs::read_to_string(git_dir.join("gitdir")).ok()?;
    if Path::new(listed.trim()).canonicalize().ok()? != dot_git.canonicalize().ok()? {
        return None;
    }
    if config_has_core_worktree(&common.join("config")) != Some(false)
        || config_has_core_worktree(&git_dir.join("config")) != Some(false)
        || config_has_core_worktree(&git_dir.join("config.worktree")) != Some(false)
    {
        return None;
    }
    if common.file_name() != Some(std::ffi::OsStr::new(".git")) {
        return None;
    }
    let main = common.parent()?.to_path_buf();
    main.is_dir().then_some(main)
}

/// Fast-path pure-filesystem git layout discovery. Returns `Some((toplevel, main_root))`
/// for a plain repo or standard linked worktree, `None` when not in a git repo,
/// and `Err(())` when the caller should fall back to `git`.
#[cfg(feature = "local")]
fn probe_git_layout(start: &Path) -> std::result::Result<Option<(PathBuf, PathBuf)>, ()> {
    if git_env_overridden() {
        return Err(());
    }
    for dir in start.ancestors() {
        let dot_git = dir.join(".git");
        let meta = match fs::symlink_metadata(&dot_git) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(()),
        };
        if meta.is_dir() {
            if config_has_core_worktree(&dot_git.join("config")) != Some(false) {
                return Err(());
            }
            let root = dir.canonicalize().map_err(|_| ())?;
            return Ok(Some((root.clone(), root)));
        }
        if meta.is_file() {
            let main = standard_linked_worktree_main(&dot_git, dir).ok_or(())?;
            let toplevel = dir.canonicalize().map_err(|_| ())?;
            return Ok(Some((toplevel, main)));
        }
        return Err(());
    }
    Ok(None)
}

#[cfg(feature = "local")]
fn workspace() -> Result<PathBuf> {
    let cwd = env::current_dir()?;
    match probe_git_layout(&cwd) {
        Ok(Some((toplevel, _))) => return Ok(toplevel),
        Ok(None) => return Ok(cwd),
        Err(()) => {}
    }
    if let Ok(out) = Command::new("git")
        .args(["-c", "core.fsmonitor=false", "rev-parse", "--show-toplevel"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        && out.status.success()
    {
        return Ok(String::from_utf8(out.stdout)?.trim_end_matches('\n').into());
    }
    Ok(cwd)
}

#[cfg(feature = "local")]
fn project_config(project_root: &Path) -> PathBuf {
    project_root.join(".praxis/project.toml")
}

/// The project a directory belongs to. A git checkout, including a linked
/// worktree, uses the main checkout. That is the `core.worktree` of the
/// common git dir when it is set, as for a submodule whose git dir lives in
/// the superproject's `.git/modules`, and the main entry of `git worktree
/// list` otherwise. The workspace must lie inside that checkout or one of
/// the listed worktrees: a `.git` file or `core.worktree` pointing elsewhere
/// does not make a directory part of another project. Anything else is its
/// own project.
#[cfg(feature = "local")]
pub fn project_root(workspace: &Path) -> Result<PathBuf> {
    match probe_git_layout(workspace) {
        Ok(Some((_, main))) => return Ok(main),
        Ok(None) => return Ok(workspace.to_path_buf()),
        Err(()) => {}
    }
    let git = |dir: &Path, args: &[&str]| {
        Command::new("git")
            .args(["-c", "core.fsmonitor=false"])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| {
                String::from_utf8_lossy(&out.stdout)
                    .trim_end_matches('\n')
                    .to_owned()
            })
    };
    let Some(common) = git(
        workspace,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ) else {
        return Ok(workspace.to_path_buf());
    };
    let resolved = workspace.canonicalize()?;
    let common = PathBuf::from(common);
    let worktrees = match git(&common, &["config", "core.worktree"]) {
        Some(worktree) => vec![common.join(worktree).canonicalize()?],
        None => {
            let git_dir = format!("--git-dir={}", common.display());
            git(
                workspace,
                &[&git_dir, "worktree", "list", "--porcelain", "-z"],
            )
            .ok_or("git worktree list failed")?
            .split('\0')
            .filter_map(|field| field.strip_prefix("worktree "))
            .filter_map(|path| Path::new(path).canonicalize().ok())
            .collect()
        }
    };
    Ok(if worktrees.iter().any(|tree| resolved.starts_with(tree)) {
        worktrees[0].clone()
    } else {
        workspace.to_path_buf()
    })
}

fn home_dir() -> Result<PathBuf> {
    env::var_os("HOME")
        .filter(|s| !s.is_empty())
        .or_else(|| cfg!(windows).then(|| env::var_os("USERPROFILE")).flatten())
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".into())
}

pub fn resolve_state_dir(cli: Option<&Path>) -> Result<PathBuf> {
    let state = match cli {
        Some(path) => path.to_path_buf(),
        None => match env::var_os("PRAXIS_STATE_DIR") {
            Some(path) => PathBuf::from(path),
            None => home_dir()?.join(".local/state/praxis"),
        },
    };
    Ok(if state.is_relative() {
        env::current_dir()?.join(state)
    } else {
        state
    })
}

fn resolved_config_path(config: Option<PathBuf>) -> Result<PathBuf> {
    let path = match config {
        Some(path) => path,
        None => home_dir()?.join(".config/praxis/config.toml"),
    };
    Ok(if path.is_relative() {
        env::current_dir()?.join(path)
    } else {
        path
    })
}

/// The global configuration file a query resolves to, before parsing it.
#[cfg(feature = "local")]
pub fn query_config_path(
    config: Option<&Path>,
    env_override: Option<&ConfigEnv>,
) -> Result<PathBuf> {
    let (config, _) = resolve_with(
        config.map(Path::to_path_buf),
        "PRAXIS_CONFIG",
        env_override,
        None,
        "",
    );
    resolved_config_path(config)
}

#[cfg(feature = "local")]
fn read_trust_file(state_dir: &Path) -> Result<WorkspacePolicy> {
    let path = state_dir.join("trust.toml");
    match fs::read_to_string(&path) {
        Ok(text) => Ok(toml::from_str::<WorkspacePolicy>(&text)
            .map_err(|e| format!("{}: {}", path.display(), e.message()))?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(WorkspacePolicy::default()),
        Err(e) => Err(format!("{}: {e}", path.display()).into()),
    }
}

#[cfg(feature = "local")]
pub fn set_project_trust(state_dir: &Path, workspace: &Path, trusted: bool) -> Result<()> {
    let trust = ProjectTrust::resolve(workspace.canonicalize()?, state_dir.to_path_buf())?;
    trust.record(trusted)
}

fn resolve<T: From<String>>(
    cli: Option<T>,
    var: &str,
    file: Option<T>,
    path: &str,
) -> (Option<T>, String) {
    resolve_with(cli, var, None, file, path)
}

fn resolve_with<T: From<String>>(
    cli: Option<T>,
    var: &str,
    env_override: Option<&ConfigEnv>,
    file: Option<T>,
    path: &str,
) -> (Option<T>, String) {
    let env_value = match env_override {
        Some(overrides) => overrides.get(var).map(str::to_owned),
        None => env::var(var).ok(),
    };
    if cli.is_some() {
        (cli, "CLI".into())
    } else if let Some(value) = env_value {
        (Some(value.into()), var.into())
    } else if file.is_some() {
        (file, path.into())
    } else {
        (None, "default".into())
    }
}

#[derive(Clone, Debug, Default)]
pub struct ConfigEnv {
    pub config: Option<String>,
    pub state_dir: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub log: Option<String>,
    pub rust_log: Option<String>,
    pub log_file: Option<String>,
    pub log_file_level: Option<String>,
    pub log_stderr: Option<String>,
    pub log_stdout: Option<String>,
    pub state_dir_cli: Option<bool>,
}

impl ConfigEnv {
    fn get(&self, var: &str) -> Option<&str> {
        match var {
            "PRAXIS_CONFIG" => self.config.as_deref(),
            "PRAXIS_STATE_DIR" => self.state_dir.as_deref(),
            "PRAXIS_MODEL" => self.model.as_deref(),
            "PRAXIS_BASE_URL" => self.base_url.as_deref(),
            "PRAXIS_LOG" => self.log.as_deref(),
            "RUST_LOG" => self.rust_log.as_deref(),
            "PRAXIS_LOG_FILE" => self.log_file.as_deref(),
            "PRAXIS_LOG_FILE_LEVEL" => self.log_file_level.as_deref(),
            "PRAXIS_LOG_STDERR" => self.log_stderr.as_deref(),
            "PRAXIS_LOG_STDOUT" => self.log_stdout.as_deref(),
            _ => None,
        }
    }
}

pub fn reasoning_effort(value: &str) -> Option<&'static str> {
    let value = value.trim().to_ascii_lowercase();
    REASONING_EFFORTS
        .iter()
        .copied()
        .find(|effort| *effort == value)
}

#[cfg(feature = "local")]
fn prices(prices: ModelPrices) -> Result<ModelPrices> {
    if [
        prices.input,
        prices.cached_input,
        prices.cache_write,
        prices.output,
    ]
    .into_iter()
    .flatten()
    .any(|price| !price.is_finite() || price < 0.0)
    {
        return Err("model pricing must be finite and non-negative".into());
    }
    Ok(prices)
}

#[cfg(feature = "local")]
#[derive(Clone, Copy, Eq, PartialEq)]
enum MergeMode {
    Builtin,
    Remote,
    User,
}

#[cfg(feature = "local")]
const CATALOG_CACHE_CAP: usize = 16;

#[cfg(feature = "local")]
#[derive(Clone, Eq, PartialEq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    ino: u64,
}

#[cfg(feature = "local")]
impl FileStamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            ino: {
                use std::os::unix::fs::MetadataExt;
                meta.ino()
            },
        })
    }
}

#[cfg(feature = "local")]
#[derive(Clone, Eq, PartialEq)]
struct CatalogCacheKey {
    models_path: PathBuf,
    state_dir: PathBuf,
    models_stamp: Option<FileStamp>,
    cache_stamp: Option<FileStamp>,
    metadata_stamp: Option<FileStamp>,
}

#[cfg(feature = "local")]
impl CatalogCacheKey {
    fn capture(models_path: &Path, state_dir: &Path) -> Self {
        Self {
            models_path: models_path.to_path_buf(),
            state_dir: state_dir.to_path_buf(),
            models_stamp: FileStamp::of(models_path),
            cache_stamp: FileStamp::of(&catalog::path(state_dir)),
            metadata_stamp: FileStamp::of(&state_dir.join("model-metadata.json")),
        }
    }
}

#[cfg(feature = "local")]
struct StagedModel {
    spec: ModelSpec,
    context_given: bool,
    reserve_given: bool,
    user_has_base_url: bool,
}

#[cfg(feature = "local")]
impl ModelCatalog {
    /// Add every variable a provider or model of the catalog reads a key or
    /// header from, so child processes see none of them.
    pub fn add_env_references(&self, references: &mut Vec<String>) {
        let mut all = references.drain(..).collect::<BTreeSet<_>>();
        for spec in self.models.values() {
            all.extend(spec.env_references.iter().cloned());
        }
        for provider in self.providers.values() {
            all.extend(provider.api_key_env.iter().cloned());
            for value in provider.api_key.iter().chain(provider.headers.values()) {
                collect_env_references(value, &mut all);
            }
        }
        references.extend(all);
    }

    pub fn has_api_key(&self, provider: &str) -> bool {
        self.providers
            .get(provider)
            .is_some_and(|p| p.api_key.is_some())
    }

    /// Whether the provider's configured key yields a value now. A `!command`
    /// key is not run just to list models.
    fn provider_key_usable(&self, provider: &str) -> bool {
        self.providers
            .get(provider)
            .and_then(|p| p.api_key.as_deref())
            .is_some_and(|key| {
                key.starts_with('!') || expand_config_value(key).is_ok_and(|key| !key.is_empty())
            })
    }

    pub fn load(path: &Path, state_dir: &Path) -> Result<(Arc<Self>, bool)> {
        static LOADED: Mutex<Vec<(CatalogCacheKey, Arc<ModelCatalog>, bool)>> =
            Mutex::new(Vec::new());
        let key = CatalogCacheKey::capture(path, state_dir);
        let hit = {
            let mut entries = LOADED.lock().unwrap();
            entries
                .iter()
                .position(|(cached, _, _)| cached == &key)
                .map(|pos| {
                    let entry = entries.remove(pos);
                    let out = (Arc::clone(&entry.1), entry.2);
                    entries.push(entry);
                    out
                })
        };
        if let Some((catalog, user_models)) = hit {
            return Ok((catalog, user_models));
        }

        let mut catalog = builtin_catalog().clone();
        let cache_path = catalog::path(state_dir);
        catalog.remote_catalog_path = Some(cache_path.clone());
        let user_file = match fs::read_to_string(path) {
            Ok(text) => Some(parse_models_file(path, &text, true)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("{}: {error}", path.display()).into()),
        };
        if let Some(models) =
            catalog::cached_models_for(state_dir, user_file.as_ref().map(|file| &file.providers))
        {
            for (provider_id, provider) in models.providers {
                let mut seen = BTreeSet::new();
                let _ = catalog.merge_provider(
                    &cache_path,
                    provider_id,
                    provider,
                    MergeMode::Remote,
                    &mut seen,
                );
            }
        }
        let user_models = match user_file {
            Some(file) => catalog.merge_file(path, file, MergeMode::User)? > 0,
            None => false,
        };
        catalog.fill_missing(&metadata::Index::load(state_dir));
        catalog.normalize_oauth_base_urls();
        catalog.config_path = Some(path.with_file_name("config.toml"));
        let shared = Arc::new(catalog);
        {
            let mut entries = LOADED.lock().unwrap();
            if let Some(pos) = entries.iter().position(|(cached, _, _)| {
                cached.models_path == key.models_path && cached.state_dir == key.state_dir
            }) {
                entries.remove(pos);
            } else if entries.len() >= CATALOG_CACHE_CAP {
                entries.remove(0);
            }
            entries.push((key, Arc::clone(&shared), user_models));
        }
        Ok((shared, user_models))
    }

    /// Fill what no catalog file set from the models.dev and LiteLLM cache.
    fn fill_missing(&mut self, index: &metadata::Index) {
        for (key, spec) in &mut self.models {
            let found = index.lookup(spec.provider.as_deref().unwrap_or_default(), &spec.id);
            if self.unset_context.contains(key)
                && let Some(context) = found.context
            {
                spec.context_window = context;
            }
            if self.unset_reserve.contains(key)
                && let Some(output) = found
                    .output
                    .map(|output| catalog_reserve(output, spec.context_window))
            {
                spec.reserve_output_tokens = output;
            }
            if spec.reserve_output_tokens >= spec.context_window {
                spec.reserve_output_tokens = spec.context_window / 2;
            }
            let pricing = &mut spec.pricing;
            pricing.input = pricing.input.or(found.cost.input);
            pricing.output = pricing.output.or(found.cost.output);
            pricing.cached_input = pricing.cached_input.or(found.cost.cache_read);
            pricing.cache_write = pricing.cache_write.or(found.cost.cache_write);
        }
    }

    fn normalize_oauth_base_urls(&mut self) {
        let oauth_base_urls = auth::builtin_providers()
            .filter(|provider| provider.method == auth::AuthMethod::OAuth)
            .filter_map(|provider| {
                provider
                    .base_url
                    .as_ref()
                    .map(|base_url| (provider.id.as_str(), base_url.clone()))
            })
            .collect::<BTreeMap<_, _>>();
        for (provider_id, provider) in &mut self.providers {
            if let Some(base_url) = oauth_base_urls.get(provider_id.as_str()) {
                provider.base_url = Some(base_url.clone());
            }
        }
        for spec in self.models.values_mut() {
            let Some(provider_id) = spec.provider.as_deref() else {
                continue;
            };
            if let Some(base_url) = oauth_base_urls.get(provider_id) {
                spec.base_url = Some(base_url.clone());
            }
        }
    }

    fn merge_json(&mut self, path: &Path, text: &str, mode: MergeMode) -> Result<usize> {
        let mut file = parse_models_file(path, text, mode == MergeMode::User)?;
        if mode == MergeMode::Builtin {
            catalog::add_accounts(&mut file);
        }
        self.merge_file(path, file, mode)
    }

    fn merge_file(&mut self, path: &Path, file: ModelsFile, mode: MergeMode) -> Result<usize> {
        let mut seen = BTreeSet::new();
        let mut model_count = 0;
        if mode == MergeMode::User
            && let Some(images) = file.images
        {
            self.images = images;
        }
        for (provider_id, provider) in file.providers {
            if mode == MergeMode::User
                && provider.magpie_images == Some(true)
                && !self.images.magpie.contains(&provider_id)
            {
                self.images.magpie.push(provider_id.clone());
            }
            model_count += self.merge_provider(path, provider_id, provider, mode, &mut seen)?;
        }
        Ok(model_count)
    }

    fn merge_provider(
        &mut self,
        path: &Path,
        provider_id: String,
        provider: ProviderEntry,
        mode: MergeMode,
        seen: &mut BTreeSet<String>,
    ) -> Result<usize> {
        if provider_id.trim().is_empty() {
            return Err(format!("{}: provider id must not be empty", path.display()).into());
        }
        let provider_name = provider.name;
        let provider_base_url = provider.base_url;
        let provider_has_base_url = provider_base_url.is_some();
        let provider_default_model = provider.default_model;
        let provider_api = provider.api;
        let provider_api_key = provider.api_key;
        let provider_api_key_env = provider.api_key_env;
        let provider_headers = provider.headers;
        let existing_provider = self.providers.get(&provider_id);
        let api_key_env_default = provider_api_key_env.clone().unwrap_or_default();
        let provider_auth_changed = provider_api_key.is_some() || provider_api_key_env.is_some();
        let headers = if provider_headers.is_empty() {
            existing_provider.map(|p| &p.headers)
        } else {
            Some(&provider_headers)
        };
        let local_preset = (mode == MergeMode::User)
            .then(|| catalog::local_provider_preset(&provider_id))
            .flatten();
        let mut staged = Vec::with_capacity(provider.models.len());
        for entry in provider.models {
            let id = entry.id.trim();
            if id.is_empty() {
                return Err(format!(
                    "{}: providers.{provider_id} model id must not be empty",
                    path.display()
                )
                .into());
            }
            let key = format!("{provider_id}/{id}");
            if !seen.insert(key.clone())
                || (mode == MergeMode::Builtin && self.models.contains_key(&key))
            {
                return Err(format!("{}: duplicate model {key:?}", path.display()).into());
            }
            let entry_has_base_url = entry.base_url.is_some();
            let existing = self.models.get(&key);
            let file_api = (mode != MergeMode::Remote).then_some(entry.api).flatten();
            let mut api = file_api
                .or(provider_api)
                .or_else(|| existing.map(|model| model.api))
                .or_else(|| local_preset.map(|preset| preset.api))
                .ok_or_else(|| {
                    format!(
                        "{}: providers.{provider_id}.models.{id}.api is required",
                        path.display()
                    )
                })?;
            if provider_id == "openai-codex" {
                api = ModelApi::OpenaiCodexResponses;
            } else if api == ModelApi::OpenaiCodexResponses {
                return Err(format!(
                    "{}: providers.{provider_id}.models.{id}.api is only valid for openai-codex",
                    path.display()
                )
                .into());
            }
            let file_base_url = (mode != MergeMode::Remote)
                .then_some(entry.base_url.clone())
                .flatten();
            let base_url = file_base_url
                .or_else(|| provider_base_url.clone())
                .or_else(|| existing.and_then(|model| model.base_url.clone()))
                .or_else(|| local_preset.map(|preset| preset.base_url.to_owned()))
                .ok_or_else(|| {
                    format!(
                        "{}: providers.{provider_id}.models.{id}.baseUrl is required",
                        path.display()
                    )
                })?;
            let context_window = entry.context_window.unwrap_or_else(|| {
                existing.map_or(DEFAULT_CONTEXT_WINDOW, |model| model.context_window)
            });
            let fallback_reserve = existing.map_or(DEFAULT_RESERVE_OUTPUT_TOKENS, |model| {
                model.reserve_output_tokens
            });
            let requested_reserve = match (mode, entry.max_tokens) {
                (MergeMode::User, Some(max)) => max,
                (_, Some(max)) => catalog_reserve(max, context_window),
                (_, None) => fallback_reserve,
            };
            let reserve_output_tokens =
                if mode == MergeMode::Remote && requested_reserve >= context_window {
                    fallback_reserve.min(context_window / 2)
                } else {
                    requested_reserve
                };
            if context_window == 0 || reserve_output_tokens >= context_window {
                if mode == MergeMode::Remote {
                    continue;
                }
                return Err(format!(
                    "{}: providers.{provider_id}.models.{id}.contextWindow must be positive \
                     and greater than maxTokens",
                    path.display()
                )
                .into());
            }
            let requested_pricing = ModelPrices {
                input: entry
                    .cost
                    .input
                    .or_else(|| existing.and_then(|model| model.pricing.input)),
                cache_write: entry
                    .cost
                    .cache_write
                    .or_else(|| existing.and_then(|model| model.pricing.cache_write)),
                cached_input: entry
                    .cost
                    .cache_read
                    .or_else(|| existing.and_then(|model| model.pricing.cached_input)),
                output: entry
                    .cost
                    .output
                    .or_else(|| existing.and_then(|model| model.pricing.output)),
            };
            let pricing = match prices(requested_pricing) {
                Ok(pricing) => pricing,
                Err(_) if mode == MergeMode::Remote => {
                    existing.map_or_default(|model| model.pricing)
                }
                Err(error) => {
                    return Err(format!(
                        "{}: providers.{provider_id}.models.{id}.cost: {error}",
                        path.display()
                    )
                    .into());
                }
            };
            let api_key_env = if provider_auth_changed {
                api_key_env_default.clone()
            } else {
                existing.map_or_else(
                    || api_key_env_default.clone(),
                    |model| model.api_key_env.clone(),
                )
            };
            let mut env_references = BTreeSet::new();
            if !api_key_env.is_empty() {
                env_references.insert(api_key_env.clone());
            }
            if let Some(api_key) = provider_api_key
                .as_ref()
                .or_else(|| existing_provider.and_then(|p| p.api_key.as_ref()))
            {
                collect_env_references(api_key, &mut env_references);
            }
            if let Some(headers) = headers {
                for value in headers.values() {
                    collect_env_references(value, &mut env_references);
                }
            }
            let env_references = env_references.into_iter().collect::<Vec<_>>();
            staged.push(StagedModel {
                spec: ModelSpec {
                    key,
                    id: id.to_owned(),
                    provider: Some(provider_id.clone()),
                    display_name: entry
                        .name
                        .or_else(|| existing.and_then(|model| model.display_name.clone())),
                    api,
                    fast: mode == MergeMode::User && entry.fast.or(provider.fast).unwrap_or(false),
                    base_url: Some(base_url),
                    api_key_env,
                    api_key_env_explicit: false,
                    env_references,
                    context_window,
                    reserve_output_tokens,
                    pricing,
                },
                context_given: entry.context_window.is_some(),
                reserve_given: entry.max_tokens.is_some(),
                user_has_base_url: entry_has_base_url || provider_has_base_url,
            });
        }
        let model_count = staged.len();
        for item in staged {
            let key = &item.spec.key;
            if mode == MergeMode::Remote {
                self.remote_models.insert(key.clone());
            } else if mode == MergeMode::User {
                self.remote_models.remove(key);
                if item.user_has_base_url {
                    self.user_base_urls.insert(key.clone());
                } else {
                    self.user_base_urls.remove(key);
                }
            }
            let existed = self.models.contains_key(key);
            for (set, given) in [
                (&mut self.unset_context, item.context_given),
                (&mut self.unset_reserve, item.reserve_given),
            ] {
                if given {
                    set.remove(key);
                } else if !existed {
                    set.insert(key.clone());
                }
            }
            self.models.insert(item.spec.key.clone(), item.spec);
        }
        if mode == MergeMode::User && (provider_has_base_url || provider.fast.is_some()) {
            // A provider the user points elsewhere takes the models it did not list
            // along, so a built-in model never sends the user's key to the built-in host.
            for spec in self.models.values_mut().filter(|spec| {
                spec.provider.as_deref() == Some(provider_id.as_str()) && !seen.contains(&spec.key)
            }) {
                if let Some(url) = &provider_base_url {
                    spec.base_url = Some(url.clone());
                    self.user_base_urls.insert(spec.key.clone());
                }
                if let Some(fast) = provider.fast {
                    spec.fast = fast;
                }
            }
        }
        let existing = self.providers.remove(&provider_id).unwrap_or_default();
        self.providers.insert(
            provider_id,
            CatalogProvider {
                api_key_env: provider_api_key_env.or(existing.api_key_env),
                name: provider_name
                    .or(existing.name)
                    .or_else(|| local_preset.map(|preset| preset.name.to_owned())),
                base_url: provider_base_url
                    .or(existing.base_url)
                    .or_else(|| local_preset.map(|preset| preset.base_url.to_owned())),
                default_model: provider_default_model.or(existing.default_model),
                api_key: provider_api_key.or(existing.api_key),
                headers: if provider_headers.is_empty() {
                    existing.headers
                } else {
                    provider_headers
                },
            },
        );
        Ok(model_count)
    }

    pub fn contains(&self, query: &str) -> bool {
        self.models.contains_key(query) || self.models.values().any(|spec| spec.id == query)
    }

    pub fn resolve(&self, query: &str) -> Result<(String, ModelSpec)> {
        let query = query.trim();
        if query.is_empty() {
            return Err("model is not configured; set --model, PRAXIS_MODEL or model.name".into());
        }
        if let Some(spec) = self.models.get(query) {
            return Ok((query.to_owned(), spec.clone()));
        }
        let matches = self
            .models
            .iter()
            .filter(|(_, spec)| spec.id == query)
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [(key, spec)] => Ok(((*key).clone(), (*spec).clone())),
            [] => Err(format!("unknown model {query:?}").into()),
            _ => Err(format!(
                "model id {query:?} is ambiguous; use one of {}",
                matches
                    .iter()
                    .map(|(key, _)| key.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
            .into()),
        }
    }

    pub fn effective_fast(&self, model: &SessionModel) -> bool {
        model.fast.unwrap_or_else(|| {
            model.provider.is_some() && self.models.get(&model.key).is_some_and(|spec| spec.fast)
        })
    }

    pub fn runtime(&self, model: &SessionModel) -> Result<RuntimeModel> {
        self.runtime_with_auth(model, None)
    }

    fn runtime_with_auth(
        &self,
        model: &SessionModel,
        auth_snapshot: Option<&auth::AuthSnapshot>,
    ) -> Result<RuntimeModel> {
        let Some(provider_id) = model.provider.as_deref() else {
            let api_key = if model.api_key_env.is_empty() {
                None
            } else {
                let api_key = env::var(&model.api_key_env)
                    .ok()
                    .filter(|value| !value.is_empty());
                if api_key.is_none() && model.api_key_env_explicit {
                    return Err(format!(
                        "environment variable {} is not set or empty",
                        model.api_key_env
                    )
                    .into());
                }
                api_key
            };
            return Ok(RuntimeModel {
                key: model.id.clone(),
                id: model.id.clone(),
                api: model.api,
                fast: self.effective_fast(model),
                base_url: model.base_url.clone(),
                api_key,
                max_tokens: model.reserve_output_tokens,
                headers: BTreeMap::new(),
                auth: None,
                pricing: Some(model.pricing),
            });
        };
        let spec = self
            .models
            .get(&model.key)
            .ok_or_else(|| format!("unknown model {:?}", model.key))?;
        self.provider_runtime(model, provider_id, Some(spec), auth_snapshot)
    }

    pub fn image_runtime(&self, provider_id: &str, id: &str) -> Result<RuntimeModel> {
        let provider = self
            .providers
            .get(provider_id)
            .ok_or("unknown image provider in models.json")?;
        if auth::oauth_provider(provider_id).is_some() {
            return Err("image generation requires an API key provider".into());
        }
        let model = SessionModel {
            key: format!("{provider_id}/{id}"),
            id: id.to_owned(),
            base_url: provider.base_url.clone(),
            api_key_env: provider.api_key_env.clone().unwrap_or_default(),
            ..Default::default()
        };
        self.provider_runtime(&model, provider_id, None, None)
    }

    fn provider_runtime(
        &self,
        model: &SessionModel,
        provider_id: &str,
        spec: Option<&ModelSpec>,
        auth_snapshot: Option<&auth::AuthSnapshot>,
    ) -> Result<RuntimeModel> {
        let provider = &self.providers[provider_id];
        let mut auth = auth::oauth_provider(provider_id)
            .map(|_| {
                self.config_path
                    .as_deref()
                    .map(|path| {
                        (
                            AuthStore::new(path),
                            provider_id.to_owned(),
                            auth::AuthMethod::OAuth,
                        )
                    })
                    .ok_or("OAuth model catalog has no config path")
            })
            .transpose()?;
        let mut api_key = None;
        let mut owned_snapshot = None;
        if auth.is_none() {
            let path = self
                .config_path
                .as_deref()
                .ok_or("model catalog has no config path")?;
            let store = AuthStore::new(path);
            let snap = match auth_snapshot {
                Some(snap) => snap,
                None => owned_snapshot.insert(store.snapshot()?),
            };
            api_key = snap.api_key(provider_id)?;
            if snap.has_saved_provider(provider_id)? {
                auth = Some((store, provider_id.to_owned(), auth::AuthMethod::ApiKey));
            }
        }
        if api_key.is_none() && !model.api_key_env.is_empty() {
            api_key = env::var(&model.api_key_env)
                .ok()
                .filter(|value| !value.is_empty());
            if api_key.is_none() && model.api_key_env_explicit {
                return Err(format!(
                    "environment variable {} is not set or empty",
                    model.api_key_env
                )
                .into());
            }
        }
        if api_key.is_none() {
            api_key = provider
                .api_key
                .as_deref()
                .map(resolve_config_value)
                .transpose()?
                .filter(|value| !value.is_empty());
        }
        if api_key.is_none()
            && auth.as_ref().is_none_or(|(store, provider_id, _)| {
                match auth_snapshot.or(owned_snapshot.as_ref()) {
                    Some(snap) => snap
                        .ordered_accounts(provider_id)
                        .unwrap_or_default()
                        .is_empty(),
                    None => store
                        .ordered_accounts(provider_id)
                        .unwrap_or_default()
                        .is_empty(),
                }
            })
            && auth::builtin_provider(provider_id)
                .is_some_and(|provider| provider.method == auth::AuthMethod::ApiKey)
        {
            return Err(format!(
                "{} is not logged in; run `praxis auth login {provider_id}`",
                provider.name.as_deref().unwrap_or(provider_id)
            )
            .into());
        }
        let headers = provider
            .headers
            .iter()
            .map(|(name, value)| {
                resolve_config_value(value)
                    .map(|value| (name.clone(), value))
                    .map_err(|error| format!("could not resolve header {name:?}: {error}").into())
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        Ok(RuntimeModel {
            key: model.key.clone(),
            id: spec.map_or(&model.id, |s| &s.id).clone(),
            api: spec.map_or(model.api, |s| s.api),
            fast: self.effective_fast(model),
            base_url: model.base_url.clone(),
            api_key,
            max_tokens: spec.map_or(0, |s| s.reserve_output_tokens),
            headers,
            auth,
            pricing: spec.map(|s| s.pricing),
        })
    }

    pub fn failover_models(&self, current: &SessionModel) -> Vec<RuntimeModel> {
        let mut seen = BTreeSet::new();
        if !current.key.is_empty() {
            seen.insert(current.key.clone());
        }
        let mut out = Vec::new();
        let auth_snapshot = self
            .config_path
            .as_deref()
            .and_then(|path| AuthStore::new(path).snapshot().ok());
        let mut try_push = |spec: &ModelSpec| {
            if !seen.insert(spec.key.clone()) {
                return;
            }
            let candidate = SessionModel {
                name: Some(spec.key.clone()),
                key: spec.key.clone(),
                id: spec.id.clone(),
                provider: spec.provider.clone(),
                api: spec.api,
                base_url: spec.base_url.clone(),
                api_key_env: spec.api_key_env.clone(),
                api_key_env_explicit: spec.api_key_env_explicit,
                env_references: spec.env_references.clone(),
                context_window: spec.context_window,
                reserve_output_tokens: spec.reserve_output_tokens,
                effort: current.effort.clone(),
                fast: current.fast.filter(|v| !v),
                fallback: Vec::new(),
                pricing: spec.pricing,
            };
            if let Ok(rt) = self.runtime_with_auth(&candidate, auth_snapshot.as_ref())
                && has_usable_credentials(&rt, spec)
            {
                out.push(rt);
            }
        };
        for query in &current.fallback {
            if let Ok((_, spec)) = self.resolve(query) {
                try_push(&spec);
            }
        }
        if !current.id.is_empty() {
            for spec in self.models.values() {
                if spec.id == current.id && spec.provider != current.provider {
                    try_push(spec);
                }
            }
        }
        out
    }

    fn pricing_json(pricing: &ModelPrices) -> serde_json::Value {
        serde_json::json!({
            "input": pricing.input,
            "cached_input": pricing.cached_input,
            "cache_write": pricing.cache_write,
            "output": pricing.output,
        })
    }

    fn auth_statuses(&self) -> Result<BTreeMap<String, crate::auth::ProviderAccounts>> {
        let Some(path) = self.config_path.as_deref() else {
            return Ok(BTreeMap::new());
        };
        let providers = Config::auth_providers_from(path);
        let statuses = crate::auth::AuthStore::new(path).statuses(&providers)?;
        Ok(providers
            .into_iter()
            .zip(statuses)
            .map(|(provider, status)| (provider.id, status))
            .collect())
    }

    fn model_usable(
        &self,
        key: &str,
        model: &ModelSpec,
        accounts: &BTreeMap<String, crate::auth::ProviderAccounts>,
    ) -> bool {
        let Some(provider) = model.provider.as_deref() else {
            return true;
        };
        if accounts
            .get(provider)
            .is_some_and(|status| status.logged_in)
        {
            return true;
        }
        if self.provider_key_usable(provider) {
            return true;
        }
        if !model.api_key_env.is_empty()
            && std::env::var(&model.api_key_env)
                .ok()
                .is_some_and(|value| !value.is_empty())
        {
            return true;
        }
        // A user-configured custom baseUrl, built-in local provider, or loopback endpoint
        // without an explicit apiKey is usable without credentials.
        !self.has_api_key(provider)
            && (self.user_base_urls.contains(key)
                || (model.api_key_env.is_empty()
                    && (catalog::is_local_provider(provider)
                        || model
                            .base_url
                            .as_deref()
                            .is_some_and(catalog::is_loopback_base_url))))
    }

    pub fn json(&self, current: Option<&str>) -> serde_json::Value {
        let accounts = self.auth_statuses().unwrap_or_default();
        let current = current
            .and_then(|name| self.resolve(name).ok())
            .map(|(key, _)| key);
        serde_json::json!({
            "current": current,
            "models": self.models.iter().map(|(key, model)| {
                let usable = self.model_usable(key, model, &accounts);
                serde_json::json!({
                    "key": key,
                    "id": model.id,
                    "provider": model.provider,
                    "api": model.api.as_str(),
                    "fast": model.fast,
                    "context_window": model.context_window,
                    "reserve_output_tokens": model.reserve_output_tokens,
                    "pricing": Self::pricing_json(&model.pricing),
                    "usable": usable,
                })
            }).collect::<Vec<_>>(),
        })
    }

    /// The model catalog for the model itself: prices and usable accounts.
    pub fn agent_json(&self, current: Option<&str>) -> Result<serde_json::Value> {
        let accounts = self.auth_statuses()?;
        let current = current
            .and_then(|name| self.resolve(name).ok())
            .map(|(key, _)| key);
        let models = self
            .models
            .iter()
            .map(|(key, model)| {
                let status = model
                    .provider
                    .as_deref()
                    .and_then(|provider| accounts.get(provider));
                let usable = self.model_usable(key, model, &accounts);
                let account_names: Vec<String> = status
                    .into_iter()
                    .flat_map(|status| status.accounts.iter())
                    .map(|account| account.name.clone().unwrap_or_else(|| "default".to_owned()))
                    .collect();
                serde_json::json!({
                    "key": key,
                    "id": model.id,
                    "provider": model.provider,
                    "api": model.api.as_str(),
                    "fast": model.fast,
                    "context_window": model.context_window,
                    "reserve_output_tokens": model.reserve_output_tokens,
                    "pricing": Self::pricing_json(&model.pricing),
                    "usable": usable,
                    "accounts": account_names,
                    "current": current.as_deref() == Some(key.as_str()),
                })
            })
            .collect::<Vec<_>>();
        Ok(serde_json::json!({"current": current, "models": models}))
    }

    pub fn report(&self, current: Option<&str>) -> String {
        let current = current
            .and_then(|name| self.resolve(name).ok())
            .map(|(key, _)| key)
            .or_else(|| current.map(str::to_owned));
        self.models
            .iter()
            .map(|(key, model)| {
                let display = model
                    .display_name
                    .as_deref()
                    .filter(|name| *name != model.id)
                    .map_or_else(String::new, |name| format!(" ({name})"));
                format!(
                    "{} {key}{display} · api {}{} · context {} · input {} · cached {} · output {}",
                    if current.as_deref() == Some(key) {
                        "*"
                    } else {
                        " "
                    },
                    model.api.as_str(),
                    if model.fast { " · fast" } else { "" },
                    model.context_window,
                    model.pricing.input_report(),
                    model.pricing.cached_input_report(),
                    model.pricing.output_report(),
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(feature = "local")]
static BUILTIN_CATALOG: LazyLock<ModelCatalog> = LazyLock::new(|| {
    let mut catalog = ModelCatalog::default();
    catalog
        .merge_json(
            Path::new("<builtin-models>"),
            BUILTIN_MODELS,
            MergeMode::Builtin,
        )
        .unwrap_or_else(|error| panic!("invalid builtin-models.json: {error}"));
    catalog
});

#[cfg(feature = "local")]
fn builtin_catalog() -> &'static ModelCatalog {
    &BUILTIN_CATALOG
}

/// Provider ids in the order `builtin-models.json` lists them. The catalog
/// keeps them sorted by id, but the default model follows the file order.
#[cfg(feature = "local")]
fn builtin_provider_order() -> &'static [String] {
    static ORDER: LazyLock<Vec<String>> = LazyLock::new(|| {
        #[derive(Deserialize)]
        struct File {
            providers: indexmap::IndexMap<String, serde::de::IgnoredAny>,
        }
        serde_json::from_str::<File>(BUILTIN_MODELS)
            .expect("builtin-models.json was validated when the catalog loaded")
            .providers
            .into_keys()
            .collect()
    });
    &ORDER
}

#[cfg(feature = "local")]
pub(crate) fn builtin_auth_providers() -> Vec<AuthProvider> {
    let order = builtin_provider_order();
    let rank = |id: &str| order.iter().position(|ordered| ordered == id);
    let mut providers = builtin_catalog()
        .providers
        .iter()
        .map(|(id, provider)| AuthProvider {
            id: id.clone(),
            label: provider.name.clone().unwrap_or_else(|| id.clone()),
            method: auth::auth_method(id),
            default_model: provider.default_model.clone(),
            base_url: provider.base_url.clone(),
        })
        .collect::<Vec<_>>();
    providers.sort_by_key(|provider| rank(&provider.id).unwrap_or(usize::MAX));
    providers
}

#[cfg(feature = "local")]
pub fn resolve_config_value(value: &str) -> Result<String> {
    if let Some(command) = value.strip_prefix('!') {
        let output = Command::new("/bin/sh")
            .args(["-c", command])
            .output()
            .map_err(|_| "model config command could not run")?;
        if !output.status.success() {
            return Err("model config command failed".into());
        }
        return String::from_utf8(output.stdout)
            .map(|value| value.trim().to_owned())
            .map_err(|_| "model config command returned invalid UTF-8".into());
    }
    expand_config_value(value)
}

#[cfg(feature = "local")]
fn expand_config_value(value: &str) -> Result<String> {
    shellexpand::full(value)
        .map(|value| value.into_owned())
        .map_err(|error| format!("config environment error: {error}").into())
}

#[cfg(feature = "local")]
fn collect_env_references(value: &str, references: &mut BTreeSet<String>) {
    shellexpand::env_with_context_no_errors(value, |name| {
        references.insert(name.to_owned());
        Some("")
    });
}

#[cfg(feature = "local")]
fn has_usable_credentials(runtime: &RuntimeModel, spec: &ModelSpec) -> bool {
    if let Some((store, provider, _)) = &runtime.auth
        && !store
            .ordered_accounts(provider)
            .unwrap_or_default()
            .is_empty()
    {
        return true;
    }
    if runtime.api_key.is_some() {
        return true;
    }
    if spec.api_key_env.is_empty() && runtime.auth.is_none() {
        return true;
    }
    !spec.api_key_env_explicit
        && (spec
            .provider
            .as_deref()
            .is_some_and(catalog::is_local_provider)
            || spec
                .base_url
                .as_deref()
                .is_some_and(catalog::is_loopback_base_url))
}

#[cfg(feature = "local")]
impl ModelPrices {
    pub fn cost(
        &self,
        input_tokens: u64,
        cached_input_tokens: Option<u64>,
        written: u64,
        output_tokens: u64,
    ) -> Option<f64> {
        let input = self.input?;
        let output = self.output?;
        let cached_input_tokens = match cached_input_tokens {
            Some(n) => n,
            None if self.cached_input.is_none() || self.cached_input == self.input => 0,
            None => return None,
        };
        let cached_input = if cached_input_tokens == 0 {
            0.0
        } else {
            self.cached_input?
        };
        let write_price = if written == 0 { 0.0 } else { self.cache_write? };
        let fresh_input = input_tokens
            .saturating_sub(cached_input_tokens)
            .saturating_sub(written);
        Some(
            (fresh_input as f64 * input
                + cached_input_tokens as f64 * cached_input
                + written as f64 * write_price
                + output_tokens as f64 * output)
                / 1_000_000.0,
        )
    }

    fn input_report(&self) -> String {
        format!("{} /M", price_report(self.input))
    }

    fn cached_input_report(&self) -> String {
        format!("{} /M", price_report(self.cached_input))
    }

    fn output_report(&self) -> String {
        format!("{} /M", price_report(self.output))
    }
}

#[cfg(feature = "local")]
fn price_report(price: Option<f64>) -> String {
    price.map_or_else(|| "unknown".into(), |price| price.to_string())
}

#[cfg(not(feature = "local"))]
pub struct Config;

impl Config {
    pub fn path(opts: &Options) -> Result<PathBuf> {
        let (config, _) = resolve(opts.config.clone(), "PRAXIS_CONFIG", None, "");
        resolved_config_path(config)
    }

    pub fn effort_report(effort: Option<&str>) -> String {
        format!("effort {}", effort.unwrap_or("default"))
    }
}

#[cfg(feature = "local")]
impl Config {
    pub fn refresh_models(&self, force: bool) -> Result<bool> {
        let builtin = catalog::refresh(&self.state_dir, force)?;
        if !force {
            return Ok(builtin);
        }
        metadata::refresh(&self.state_dir)?;
        let (custom, error) = catalog::refresh_custom(&self.config_path)?;
        if let Some(error) = error {
            return Err(error.into());
        }
        Ok(builtin || custom)
    }

    pub async fn connect_custom_provider(
        config_path: &Path,
        store: &AuthStore,
        id: &str,
        account: Option<&str>,
        base_url: &str,
        api: ModelApi,
        api_key: &str,
    ) -> Result<usize> {
        catalog::connect_custom(config_path, store, id, account, base_url, api, api_key).await
    }

    pub fn load(opts: Options) -> Result<Self> {
        Self::load_for(opts, None)
    }

    /// Load the configuration; `wanted` says which model catalog entries the
    /// caller needs, so a stale or missing remote catalog is refreshed first.
    pub fn load_for(opts: Options, wanted: Option<CatalogUse<'_>>) -> Result<Self> {
        Self::load_for_env(opts, wanted, None)
    }

    pub fn load_with_trust(
        opts: Options,
        wanted: Option<CatalogUse<'_>>,
        trust: ProjectTrust,
    ) -> Result<Self> {
        Self::load_inner(opts, wanted, None, Some(trust))
    }

    pub fn load_for_env(
        opts: Options,
        wanted: Option<CatalogUse<'_>>,
        env_override: Option<&ConfigEnv>,
    ) -> Result<Self> {
        Self::load_inner(opts, wanted, env_override, None)
    }

    fn load_inner(
        opts: Options,
        wanted: Option<CatalogUse<'_>>,
        env_override: Option<&ConfigEnv>,
        precomputed_trust: Option<ProjectTrust>,
    ) -> Result<Self> {
        let mut fields: Vec<ConfigField> = Vec::new();
        let mut add = |key: &str, value: String, source: &str| {
            fields.push(ConfigField::new(key, value, source));
        };
        let source = if opts.workspace.is_some() {
            "CLI"
        } else {
            "default"
        };
        let workspace = match opts.workspace {
            Some(p) => p,
            None => workspace()?,
        }
        .canonicalize()?;
        if !workspace.is_dir() {
            return Err("workspace must be a directory".into());
        }
        add("workspace", workspace.display().to_string(), source);
        let (config, source) = resolve_with(opts.config, "PRAXIS_CONFIG", env_override, None, "");
        let optional = config.is_none();
        let path = resolved_config_path(config)?;
        let global = path.display().to_string();
        add("config", global.clone(), &source);
        let state_dir = resolve_state_dir(opts.state_dir.as_deref())?;
        let source = match env_override {
            Some(overrides) => match overrides.state_dir_cli {
                Some(true) => "CLI",
                Some(false) if overrides.state_dir.is_some() => "PRAXIS_STATE_DIR",
                Some(false) => "default",
                None => {
                    if opts.state_dir.is_some() {
                        "CLI"
                    } else if env::var_os("PRAXIS_STATE_DIR").is_some() {
                        "PRAXIS_STATE_DIR"
                    } else {
                        "default"
                    }
                }
            },
            None => {
                if opts.state_dir.is_some() {
                    "CLI"
                } else if env::var_os("PRAXIS_STATE_DIR").is_some() {
                    "PRAXIS_STATE_DIR"
                } else {
                    "default"
                }
            }
        };
        add("state_dir", state_dir.display().to_string(), source);
        let trust = match precomputed_trust {
            Some(trust) => trust,
            None => ProjectTrust::resolve(workspace.clone(), state_dir.clone())?,
        };
        add("project.trust", trust.status.as_str().into(), "trust state");
        let project_enabled = trust.status.is_trusted();
        add(
            "project.enabled",
            project_enabled.to_string(),
            "trust state",
        );
        let table = read(&path, optional)?;
        warn_unknown_top_level(
            &path,
            table.keys().map(String::as_str),
            GLOBAL_TOP_LEVEL_KEYS,
        );
        let g: Global = decode(&table, &path)?;
        let origin = |section: &str, key: &str| {
            if table.get(section).and_then(|v| v.get(key)).is_some() {
                global.as_str()
            } else {
                "default"
            }
        };
        validate_log(&g.log, &path)?;
        validate_tui(&g.tui, &path)?;
        let log_env = match env_override {
            Some(overrides) => crate::logging::LogEnv {
                file_level: overrides.log_file_level.clone(),
                log: overrides.log.clone(),
                rust_log: overrides.rust_log.clone(),
                file: overrides.log_file.clone(),
                stderr: overrides.log_stderr.clone(),
                stdout: overrides.log_stdout.clone(),
            },
            None => crate::logging::LogEnv::from_process(),
        };
        let resolved = g.log.resolve(
            &log_env,
            crate::logging::LogSources {
                file_level: origin("log", "file_level"),
                stderr_level: origin("log", "stderr_level"),
                stdout_level: origin("log", "stdout_level"),
                file: origin("log", "file"),
            },
        )?;
        crate::logging::validate_filter(&resolved.file_level)
            .map_err(|error| format!("{}: {error}", resolved.file_level_source))?;
        if let Some(level) = resolved.stderr_level.as_deref() {
            crate::logging::validate_filter(level)
                .map_err(|error| format!("{}: {error}", resolved.stderr_level_source))?;
        }
        crate::logging::validate_filter(&resolved.stdout_level)
            .map_err(|error| format!("{}: {error}", resolved.stdout_level_source))?;
        add(
            "log.file_level",
            resolved.file_level.clone(),
            &resolved.file_level_source,
        );
        add(
            "log.stderr_level",
            if resolved.stderr_configured {
                resolved.stderr_level.clone().unwrap_or_default()
            } else {
                "auto".into()
            },
            &resolved.stderr_level_source,
        );
        add(
            "log.stdout_level",
            resolved.stdout_level.clone(),
            &resolved.stdout_level_source,
        );
        let default_file = crate::logging::default_log_file(&state_dir);
        let display_file = resolved.file.as_deref().unwrap_or(&default_file);
        add(
            "log.file",
            display_file.display().to_string(),
            &resolved.file_source,
        );
        add(
            "log.rotation",
            resolved.rotation.as_str().into(),
            origin("log", "rotation"),
        );
        add(
            "log.max_files",
            resolved.max_files.to_string(),
            origin("log", "max_files"),
        );
        let log = Log {
            file_level: resolved.file_level,
            stderr_level: resolved.stderr_level,
            stdout_level: resolved.stdout_level,
            file: resolved.file,
            rotation: resolved.rotation,
            max_files: resolved.max_files,
        };
        let (model, s) = resolve_with(
            opts.model,
            "PRAXIS_MODEL",
            env_override,
            g.model.name.clone(),
            &global,
        );
        let effort = match opts.effort.as_deref() {
            Some(effort) => Some(reasoning_effort(effort).map(str::to_owned).ok_or_else(|| {
                format!("--effort must be one of {}", REASONING_EFFORTS.join(", "))
            })?),
            None => g
                .model
                .effort
                .as_deref()
                .map(|effort| {
                    reasoning_effort(effort).map(str::to_owned).ok_or_else(|| {
                        format!(
                            "{global}: model.effort must be one of {}",
                            REASONING_EFFORTS.join(", ")
                        )
                    })
                })
                .transpose()?,
        };
        add(
            "model.effort",
            effort.clone().unwrap_or_else(|| "default".into()),
            if opts.effort.is_some() {
                "CLI"
            } else {
                origin("model", "effort")
            },
        );
        let models_path = path.with_file_name("models.json");
        let models_origin = models_path.display().to_string();
        let (base_override, base_source) = resolve_with(
            opts.base_url,
            "PRAXIS_BASE_URL",
            env_override,
            None::<String>,
            &global,
        );
        let default_base_url = g.model.base_url.clone();
        let (mut model_catalog, user_has_models) = ModelCatalog::load(&models_path, &state_dir)?;
        let needs_auth_default =
            model.is_none() && base_override.is_none() && default_base_url.is_none();
        let model = if needs_auth_default {
            AuthStore::new(&path).default_model()?.or(model)
        } else {
            model
        };
        add(
            "model.name",
            model.clone().unwrap_or_default(),
            if s == "default" && model.is_some() {
                "default model"
            } else {
                &s
            },
        );
        let direct = base_override.is_some() || default_base_url.is_some();
        if let Some(use_) = wanted {
            let local_model = |name: &str| {
                !subscription_model(name)
                    && name
                        .split_once('/')
                        .is_some_and(|(provider, _)| catalog::is_local_provider(provider))
            };
            let missing_remote =
                |name: &str| subscription_model(name) && !model_catalog.contains(name);
            let missing_local = |name: &str| local_model(name) && !model_catalog.contains(name);
            let unknown_remote = (!direct && model.as_deref().is_some_and(missing_remote))
                || matches!(use_, CatalogUse::Model(name) if missing_remote(name));
            let unknown_local = (!direct && model.as_deref().is_some_and(missing_local))
                || matches!(use_, CatalogUse::Model(name) if missing_local(name));
            let refreshed = if unknown_remote || matches!(use_, CatalogUse::Listing) {
                catalog::refresh(&state_dir, unknown_remote)?
            } else if unknown_local {
                catalog::refresh_local_only(&state_dir)?
            } else {
                false
            };
            if refreshed {
                model_catalog = ModelCatalog::load(&models_path, &state_dir)?.0;
            }
        }
        if let Some(base_url) = base_override.as_ref() {
            for spec in Arc::make_mut(&mut model_catalog).models.values_mut() {
                if spec
                    .provider
                    .as_deref()
                    .is_none_or(|provider| auth::oauth_provider(provider).is_none())
                {
                    spec.base_url = Some(base_url.clone());
                }
            }
        }
        let default_api_key_env = g
            .model
            .api_key_env
            .clone()
            .unwrap_or_else(|| "PRAXIS_API_KEY".into());
        let api_key_env_explicit = g.model.api_key_env.is_some();
        let default_env_references = if default_api_key_env.is_empty() {
            Vec::new()
        } else {
            vec![default_api_key_env.clone()]
        };
        let default_context_window = g.model.context_window.unwrap_or(DEFAULT_CONTEXT_WINDOW);
        let default_reserve_output_tokens = g
            .model
            .reserve_output_tokens
            .unwrap_or(DEFAULT_RESERVE_OUTPUT_TOKENS);
        let catalog_selected = model
            .as_deref()
            .filter(|query| {
                model_catalog.contains(query)
                    || (!direct && (user_has_models || subscription_model(query)))
            })
            .map(|query| model_catalog.resolve(query))
            .transpose()?;
        let selected_key = catalog_selected
            .as_ref()
            .map_or_else(|| model.clone().unwrap_or_default(), |(key, _)| key.clone());
        let selected_user_base_url = catalog_selected
            .as_ref()
            .is_some_and(|(key, _)| model_catalog.user_base_urls.contains(key));
        let mut selected = catalog_selected.map_or_else(
            || ModelSpec {
                key: selected_key.clone(),
                id: model.clone().unwrap_or_default(),
                provider: None,
                display_name: None,
                api: ModelApi::OpenaiResponses,
                fast: false,
                base_url: base_override.clone().or_else(|| default_base_url.clone()),
                api_key_env: default_api_key_env.clone(),
                api_key_env_explicit,
                env_references: default_env_references,
                context_window: default_context_window,
                reserve_output_tokens: default_reserve_output_tokens,
                pricing: ModelPrices::default(),
            },
            |(_, spec)| spec,
        );
        let builtin_api_key_provider = selected.provider.as_deref().is_some_and(|provider_id| {
            auth::builtin_provider(provider_id)
                .is_some_and(|provider| provider.method == auth::AuthMethod::ApiKey)
        });
        if api_key_env_explicit {
            selected.api_key_env = default_api_key_env.clone();
            selected.api_key_env_explicit = api_key_env_explicit;
            if !selected.env_references.contains(&selected.api_key_env) {
                selected.env_references.push(selected.api_key_env.clone());
            }
        }
        if builtin_api_key_provider
            && !selected_user_base_url
            && base_override.is_none()
            && let Some(base_url) = default_base_url.as_ref()
        {
            selected.base_url = Some(base_url.clone());
        }
        let catalog_source = |key: &str| {
            if model_catalog.remote_models.contains(key) {
                model_catalog
                    .remote_catalog_path
                    .as_ref()
                    .map_or_else(|| models_origin.clone(), |path| path.display().to_string())
            } else {
                models_origin.clone()
            }
        };
        let selected_model_source = catalog_source(&selected_key);
        let model_origin = |key: &str| {
            if selected.provider.is_some() {
                selected_model_source.clone()
            } else if table
                .get("model")
                .and_then(|model| model.get(key))
                .is_some()
            {
                global.clone()
            } else {
                "default".into()
            }
        };
        let base_url = selected.base_url.clone();
        let oauth_base_url = selected
            .provider
            .as_deref()
            .is_some_and(|provider_id| auth::oauth_provider(provider_id).is_some());
        let source = if oauth_base_url {
            "builtin model catalog"
        } else if base_override.is_some() {
            base_source.as_str()
        } else if default_base_url.is_some() && builtin_api_key_provider && !selected_user_base_url
        {
            global.as_str()
        } else if selected.provider.is_some() {
            selected_model_source.as_str()
        } else if base_url.is_some() {
            global.as_str()
        } else {
            "default"
        };
        add(
            "model.base_url",
            base_url.clone().unwrap_or_default(),
            source,
        );
        let api_key_env = selected.api_key_env.clone();
        let api_key_env_explicit = selected.api_key_env_explicit;
        let mut env_references = selected.env_references.clone();
        if api_key_env.contains(['=', '\0']) {
            return Err(format!("{global}: invalid model.api_key_env").into());
        }
        if selected.provider.is_none() {
            add(
                "model.api_key_env",
                api_key_env.clone(),
                &model_origin("api_key_env"),
            );
        }
        let context_window = selected.context_window;
        let reserve_output_tokens = selected.reserve_output_tokens;
        if selected.provider.is_none()
            && model
                .as_deref()
                .is_some_and(|model| model.trim().is_empty())
        {
            return Err(format!("{global}: model.name must not be empty").into());
        }
        if selected.provider.is_none()
            && (context_window == 0 || reserve_output_tokens >= context_window)
        {
            return Err(format!(
                "{global}: model.context_window must be positive and greater than model.reserve_output_tokens"
            )
            .into());
        }
        for (key, value) in [
            ("context_window", context_window),
            ("reserve_output_tokens", reserve_output_tokens),
        ] {
            add(
                &format!("model.{key}"),
                value.to_string(),
                &model_origin(key),
            );
        }
        let pricing = selected.pricing;
        add("model.id", selected.id.clone(), &model_origin("id"));
        add(
            "model.provider",
            selected.provider.clone().unwrap_or_default(),
            &model_origin("provider"),
        );
        add(
            "model.api",
            selected.api.as_str().into(),
            &model_origin("api"),
        );
        let mut mcp_env_references = BTreeSet::new();
        let (mcp, http_mcp_servers) = load_mcp(
            &path,
            &workspace,
            &trust.root,
            project_enabled,
            &mut mcp_env_references,
        )?;
        env_references.extend(mcp_env_references.iter().cloned());
        let mcp_env_references = mcp_env_references.into_iter().collect();
        let mut execution = g.execution;
        execution.timeouts = g.timeouts;
        if execution.timeout_ms == Some(0)
            || execution.result_bytes == 0
            || execution.shell.is_empty()
        {
            return Err(format!(
                "{global}: execution requires shell and positive timeout_ms and result_bytes"
            )
            .into());
        }
        for (key, value) in serde_json::to_value(g.timeouts)?.as_object().unwrap() {
            add(
                &format!("timeouts.{key}"),
                value.to_string(),
                origin("timeouts", key),
            );
        }
        for (key, value) in serde_json::to_value(&execution)?.as_object().unwrap() {
            add(
                &format!("execution.{key}"),
                value
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| value.to_string()),
                origin("execution", key),
            )
        }
        let goal = g.goal;
        add(
            "goal.check",
            goal.check.clone().unwrap_or_default(),
            origin("goal", "check"),
        );
        let context = g.context;
        if !(0.0..1.0).contains(&context.auto_compact) {
            return Err(
                format!("{global}: context.auto_compact must be at least 0 and below 1").into(),
            );
        }
        add(
            "context.auto_compact",
            context.auto_compact.to_string(),
            origin("context", "auto_compact"),
        );
        let web = g.web;
        if let Some(key_env) = web.api_key_env.as_deref().filter(|k| !k.trim().is_empty()) {
            env_references.push(key_env.to_owned());
        }
        validate_agents(&g.agents, &path)?;
        validate_bridges(&g.bridge, &path)?;
        let mut acp_env_refs = BTreeSet::new();
        for profile in g.agents.profiles.values() {
            for value in profile.env.values() {
                collect_env_references(value, &mut acp_env_refs);
            }
        }
        env_references.extend(acp_env_refs);
        add(
            "web.mode",
            match web.mode {
                WebMode::Auto => "auto",
                WebMode::Hosted => "hosted",
                WebMode::Mcp => "mcp",
                WebMode::Praxis => "praxis",
                WebMode::Off => "off",
            }
            .to_owned(),
            origin("web", "mode"),
        );
        add(
            "web.user_agent",
            web.user_agent.clone().unwrap_or_default(),
            origin("web", "user_agent"),
        );
        let mut sandbox = g.sandbox;
        for root in &mut sandbox.writable_roots {
            *root = PathBuf::from(expand_config_value(
                root.to_str().ok_or("non UTF-8 sandbox.writable_roots")?,
            )?);
            if !root.is_absolute() {
                return Err(format!("{global}: sandbox.writable_roots must be absolute").into());
            }
        }
        for (key, value) in serde_json::to_value(&sandbox)?.as_object().unwrap() {
            add(
                &format!("sandbox.{key}"),
                value
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| value.to_string()),
                origin("sandbox", key),
            )
        }
        let project = project_config(&trust.root);
        let local = project.display().to_string();
        let p: Project =
            match read_typed_checked(&project, true, PROJECT_TOP_LEVEL_KEYS, project_enabled) {
                Ok(project) => project,
                Err(_) if !project_enabled => Project::default(),
                Err(error) => return Err(error),
            };
        if let Some(dir) = &p.memory.dir {
            add("project.memory.dir", dir.display().to_string(), &local);
        }
        let mut hooks = g.hooks;
        if project_enabled {
            hooks.extend(p.hooks);
        }
        if g.workspaces.keys().any(|p| !p.is_absolute()) {
            return Err(format!("{global}: workspaces keys must be absolute").into());
        }
        let mapped = g.workspaces.get(&workspace).or_else(|| {
            g.workspaces.iter().find_map(|(path, settings)| {
                (path.canonicalize().ok().as_ref() == Some(&workspace)).then_some(settings)
            })
        });
        let (dir, source) = if let Some(w) = mapped {
            (w.memory_dir.clone(), global.as_str())
        } else if project_enabled {
            if let Some(dir) = p.memory.dir {
                (dir, local.as_str())
            } else {
                (PathBuf::from(".praxis/memories"), "default")
            }
        } else {
            (PathBuf::from(".praxis/memories"), "disabled")
        };
        if dir.as_os_str().is_empty()
            || dir.is_absolute()
            || dir.components().any(|c| c == Component::ParentDir)
        {
            return Err(format!("{source}: invalid memory.dir").into());
        }
        add("memory.dir", dir.display().to_string(), source);
        for (key, model) in &model_catalog.models {
            let source = catalog_source(key);
            add(
                &format!("models.{key}.context_window"),
                model.context_window.to_string(),
                &source,
            );
            add(
                &format!("models.{key}.cost.input"),
                price_report(model.pricing.input),
                &source,
            );
            add(
                &format!("models.{key}.cost.cacheRead"),
                price_report(model.pricing.cached_input),
                &source,
            );
            add(
                &format!("models.{key}.cost.output"),
                price_report(model.pricing.output),
                &source,
            );
        }
        let agent_origin = |key: &str| {
            if toml_field(&table, &format!("agents.{key}")).is_some() {
                global.as_str()
            } else {
                "default"
            }
        };
        let limits =
            |value: Option<u32>| value.map_or_else(|| "unlimited".to_owned(), |n| n.to_string());
        add(
            "agents.max_running",
            limits(g.agents.max_running),
            agent_origin("max_running"),
        );
        add(
            "agents.max_wake_depth",
            limits(g.agents.max_wake_depth),
            agent_origin("max_wake_depth"),
        );
        add(
            "agents.max_unattended_wakes",
            limits(g.agents.max_unattended_wakes),
            agent_origin("max_unattended_wakes"),
        );
        add(
            "agents.discover_acp",
            g.agents.discover_acp.to_string(),
            agent_origin("discover_acp"),
        );
        let decisions_origin = |key: &str| {
            if toml_field(&table, key).is_some() {
                global.as_str()
            } else {
                "default"
            }
        };
        for (prefix, decision) in [
            ("decisions.write", g.decisions.write),
            ("decisions.undo", g.decisions.undo),
            ("decisions.auto", g.decisions.auto),
        ] {
            add(
                &format!("{prefix}.timeout"),
                duration_value(decision.timeout),
                decisions_origin(&format!("{prefix}.timeout")),
            );
            add(
                &format!("{prefix}.on_timeout"),
                decision.on_timeout.as_str().to_owned(),
                decisions_origin(&format!("{prefix}.on_timeout")),
            );
        }
        add(
            "decisions.question.timeout",
            duration_value(g.decisions.question.timeout),
            decisions_origin("decisions.question.timeout"),
        );
        let project_table = if project_enabled {
            read(&project, true).ok()
        } else {
            None
        };
        for field in &mut fields {
            if let Some(rest) = field.key.strip_prefix("project.") {
                field.file = project_table
                    .as_ref()
                    .and_then(|table| toml_field(table, rest))
                    .map(toml_display);
            } else if !field.key.starts_with("models.")
                && !matches!(field.key.as_str(), "workspace" | "config" | "state_dir")
            {
                field.file = toml_field(&table, &field.key).map(toml_display);
            }
            field.scope = field_scope(&field.source, &global, &local);
        }
        let version = content_version(&fs::read(&path).unwrap_or_default());
        Ok(Self {
            workspace,
            state_dir,
            config_path: path,
            config_explicit: !optional,
            version,
            memory_dir: dir,
            model,
            model_key: selected.key,
            model_id: selected.id,
            model_provider: selected.provider,
            api: selected.api,
            base_url,
            api_key_env,
            api_key_env_explicit,
            env_references,
            context_window,
            reserve_output_tokens,
            effort,
            model_fallback: g.model.fallback,
            pricing,
            model_catalog,
            execution,
            goal,
            context,
            web,
            sandbox,
            mcp,
            mcp_env_references,
            project_root: trust.root,
            project_trusted: project_enabled,
            agents: Agents {
                timeouts: g.timeouts,
                http_mcp_servers,
                ..g.agents
            },
            log,
            tui: g.tui,
            hooks,
            fields,
        })
    }
    pub fn session(&self) -> SessionConfig {
        SessionConfig {
            model: SessionModel {
                name: self.model.clone(),
                key: self.model_key.clone(),
                id: self.model_id.clone(),
                provider: self.model_provider.clone(),
                api: self.api,
                base_url: self.base_url.clone(),
                api_key_env: self.api_key_env.clone(),
                api_key_env_explicit: self.api_key_env_explicit,
                env_references: self.env_references.clone(),
                context_window: self.context_window,
                reserve_output_tokens: self.reserve_output_tokens,
                effort: self.effort.clone(),
                fast: None,
                fallback: self.model_fallback.clone(),
                pricing: self.pricing,
            },
            execution: self.execution.clone(),
            goal: self.goal.clone(),
            context: self.context.clone(),
            web: self.web.clone(),
            sandbox: self.sandbox.clone(),
            mcp_env_references: self.mcp_env_references.clone(),
            config_path: self.config_explicit.then(|| self.config_path.clone()),
        }
    }

    pub fn models_report(&self, current: Option<&str>) -> String {
        if self.model_catalog.models.is_empty() {
            return self.model.as_deref().map_or_else(
                || "no models configured".into(),
                |model| format!("{model} · no model catalog configured"),
            );
        }
        self.model_catalog.report(current)
    }

    pub fn model_spec(&self, name: &str) -> Result<ModelSpec> {
        self.model_catalog.resolve(name).map(|(_, spec)| spec)
    }

    pub fn model_catalog(&self) -> Arc<ModelCatalog> {
        Arc::clone(&self.model_catalog)
    }

    pub fn auth_providers(&self) -> Vec<AuthProvider> {
        Self::auth_providers_from_entries(self.model_catalog.providers.iter().map(
            |(id, provider)| {
                (
                    id.as_str(),
                    provider.name.as_deref(),
                    provider.default_model.as_deref(),
                    provider.base_url.as_deref(),
                )
            },
        ))
    }

    pub fn auth_providers_from(config_path: &Path) -> Vec<AuthProvider> {
        let file = catalog::read_models_file_optional(&config_path.with_file_name("models.json"));
        let merged = builtin_catalog();
        Self::auth_providers_from_entries(merged.providers.keys().chain(file.providers.keys()).map(
            |id| {
                let user = file.providers.get(id);
                let base = merged.providers.get(id);
                (
                    id.as_str(),
                    user.and_then(|p| p.name.as_deref())
                        .or_else(|| base.and_then(|p| p.name.as_deref())),
                    user.and_then(|p| p.default_model.as_deref())
                        .or_else(|| base.and_then(|p| p.default_model.as_deref())),
                    user.and_then(|p| p.base_url.as_deref())
                        .or_else(|| base.and_then(|p| p.base_url.as_deref())),
                )
            },
        ))
    }

    fn auth_providers_from_entries<'a>(
        entries: impl IntoIterator<Item = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>)>,
    ) -> Vec<AuthProvider> {
        let mut labels = BTreeMap::<String, String>::new();
        let mut custom = Vec::new();
        let mut seen_custom = BTreeSet::new();
        for (id, name, default_model, base_url) in entries {
            if auth::builtin_provider(id).is_some() {
                if let Some(name) = name {
                    labels.insert(id.to_owned(), name.to_owned());
                }
            } else if seen_custom.insert(id) {
                custom.push(AuthProvider {
                    id: id.to_owned(),
                    label: name.unwrap_or(id).to_owned(),
                    method: auth::auth_method(id),
                    default_model: default_model.map(str::to_owned),
                    base_url: base_url.map(str::to_owned),
                });
            }
        }
        let mut providers = auth::builtin_providers().cloned().collect::<Vec<_>>();
        for provider in &mut providers {
            if let Some(label) = labels.get(&provider.id) {
                provider.label = label.clone();
            }
        }
        providers.extend(custom);
        providers
    }

    /// The resolved field snapshot and the file version it was built from.
    pub fn view(&self) -> ConfigView {
        ConfigView {
            fields: self.fields.clone(),
            version: self.version.clone(),
        }
    }

    pub fn show_json(&self) -> serde_json::Value {
        self.view().fields_json()
    }

    pub fn models_json(&self, current: Option<&str>) -> serde_json::Value {
        self.model_catalog.json(current)
    }

    pub fn show(&self, sources: bool) -> String {
        self.view().report(sources)
    }
}

#[cfg(all(test, feature = "local"))]
mod tests {
    use super::{Config, ModelApi, ModelCatalog, ModelPrices, Options, env_name_matches};
    use std::{fs, path::Path, sync::Arc};

    fn config(root: &Path) -> std::path::PathBuf {
        root.join("config.toml")
    }

    #[test]
    fn workbench_model_defaults_round_trip() -> crate::Result<()> {
        use praxis_protocol::protocol::DefaultChange::*;
        let dir = tempfile::tempdir()?;
        let path = config(dir.path());
        let models = path.with_file_name("models.json");
        fs::write(
            &path,
            "[model]\neffort = \"low\" # keep\n[agents]\nmax_running = 3\n",
        )?;
        fs::write(
            &models,
            r#"{"providers":{"demo":{"baseUrl":"https://example.org","api":"openai-responses","models":[{"id":"chat"}],"magpieImages":true}},"images":{"magpie":["demo"]}}"#,
        )?;
        let save = |change| super::set_workbench_default(&path, dir.path(), change);
        save(Model(Some("demo/chat".into())))?;
        save(Effort(Some("high".into())))?;
        save(Fast {
            model: "demo/chat".into(),
            enabled: Some(true),
        })?;
        save(Image(Some("demo/group/art".into())))?;
        let d = super::workbench_defaults(&path)?;
        assert_eq!(d.model.as_deref(), Some("demo/chat"));
        assert!(d.fast["demo/chat"]);
        assert_eq!(d.image.as_deref(), Some("demo/group/art"));
        save(Model(None))?;
        save(Image(None))?;
        assert!(super::workbench_defaults(&path)?.model.is_none());
        let catalog = ModelCatalog::load(&models, dir.path())?.0;
        assert!(catalog.images.default.is_none());
        assert_eq!(catalog.images.magpie, ["demo"]);
        assert!(fs::read_to_string(&path)?.contains("effort = \"high\" # keep"));
        Ok(())
    }

    #[test]
    fn timeout_settings_preserve_unrelated_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = config(dir.path());
        fs::write(
            &path,
            "[timeouts]\nacp_idle_ms = 12 # keep\n[agents]\nmax_running = 3\n",
        )
        .unwrap();
        let mut t = super::Timeouts::load(&path).unwrap();
        assert_eq!(t.acp_idle_ms, 12);
        t.acp_idle_ms = 0;
        t.save(&path).unwrap();
        assert_eq!(super::Timeouts::load(&path).unwrap(), t);
        let saved = fs::read_to_string(path).unwrap();
        assert!(saved.contains("acp_idle_ms = 0 # keep"));
        assert!(saved.contains("[agents]\nmax_running = 3"));
    }

    #[test]
    fn environment_patterns_support_common_wildcards() {
        assert!(env_name_matches("*TOKEN*", "SERVICE_TOKEN_VALUE"));
        assert!(env_name_matches("AWS_*", "AWS_SECRET_ACCESS_KEY"));
        assert!(env_name_matches("*_KEY", "SERVICE_KEY"));
        assert!(env_name_matches("EXACT", "EXACT"));
        assert!(!env_name_matches("EXACT", "EXACT_SUFFIX"));
        assert!(!env_name_matches("*TOKEN*", "SERVICE_PASSWORD"));
        assert!(!env_name_matches("AWS_*", "SERVICE_AWS_KEY"));
        assert!(!env_name_matches("*_KEY", "SERVICE_KEY_OLD"));
    }

    #[test]
    fn tui_max_width_outside_its_range_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        for width in [39, 201] {
            fs::write(&path, format!("[tui]\nmax_width = {width}\n")).unwrap();
            let error = super::Tui::load(Some(&path)).unwrap_err().to_string();
            assert!(error.contains("between 40 and 200"), "{error}");
        }
        for width in [0, 200] {
            fs::write(&path, format!("[tui]\nmax_width = {width}\n")).unwrap();
            assert_eq!(super::Tui::load(Some(&path)).unwrap().max_width, width);
        }
    }

    #[test]
    fn tui_density_reads_the_three_values() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        for (text, density) in [
            ("", super::Density::Auto),
            ("[tui]\ndensity = \"compact\"\n", super::Density::Compact),
            ("[tui]\ndensity = \"normal\"\n", super::Density::Normal),
            ("[tui]\ndensity = \"auto\"\n", super::Density::Auto),
        ] {
            fs::write(&path, text).unwrap();
            assert_eq!(
                super::Tui::load(Some(&path)).unwrap().density,
                density,
                "{text:?}"
            );
        }
        fs::write(&path, "[tui]\ndensity = \"tight\"\n").unwrap();
        assert!(super::Tui::load(Some(&path)).is_err());
    }

    #[test]
    fn default_templates_load_like_a_missing_file() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("work");
        fs::create_dir(&workspace).unwrap();
        let state = root.path().join("state");
        let bare = root.path().join("bare.toml");
        let generated = root.path().join("generated.toml");
        fs::write(&bare, "").unwrap();
        fs::write(&generated, super::GLOBAL_CONFIG).unwrap();
        for path in [&bare, &generated] {
            assert_eq!(super::load_log(Some(path)).unwrap().file_level, "warn");
        }
        let load = |config: &Path| {
            Config::load(Options {
                workspace: Some(workspace.clone()),
                config: Some(config.to_path_buf()),
                state_dir: Some(state.clone()),
                ..Options::default()
            })
            .unwrap()
        };
        let plain = load(&bare);
        let filled = load(&generated);
        assert_eq!(plain.model, filled.model);
        assert!(filled.model.is_none());
        assert_eq!(plain.context_window, filled.context_window);
        assert_eq!(plain.reserve_output_tokens, filled.reserve_output_tokens);
        assert_eq!(plain.effort, filled.effort);
        assert_eq!(plain.base_url, filled.base_url);
        assert_eq!(plain.api_key_env, filled.api_key_env);
        assert_eq!(plain.api_key_env_explicit, filled.api_key_env_explicit);
        assert_eq!(plain.execution.shell, filled.execution.shell);
        assert_eq!(plain.execution.timeout_ms, filled.execution.timeout_ms);
        assert_eq!(plain.execution.result_bytes, filled.execution.result_bytes);
        assert_eq!(plain.execution.env_exclude, filled.execution.env_exclude);
        assert_eq!(plain.sandbox, filled.sandbox);
        assert_eq!(plain.goal.check, filled.goal.check);
        assert_eq!(plain.agents.max_running, filled.agents.max_running);
        assert_eq!(plain.agents.max_wake_depth, filled.agents.max_wake_depth);
        assert_eq!(
            plain.agents.max_unattended_wakes,
            filled.agents.max_unattended_wakes
        );
        assert!(plain.hooks.is_empty() && filled.hooks.is_empty());
        assert_eq!(plain.log, filled.log);
        let source = |config: &Config, key: &str| -> String {
            config
                .fields
                .iter()
                .find(|field| field.key == key)
                .map(|field| field.source.clone())
                .unwrap()
        };
        for key in [
            "model.name",
            "model.effort",
            "model.base_url",
            "model.context_window",
            "model.reserve_output_tokens",
            "model.api_key_env",
        ] {
            assert_eq!(source(&plain, key), source(&filled, key), "{key}");
            assert_eq!(source(&filled, key), "default", "{key}");
        }
        let plain_model = plain.model_spec("openai-codex/gpt-6.2-sol").unwrap();
        let filled_model = filled.model_spec("openai-codex/gpt-6.2-sol").unwrap();
        assert_eq!(plain_model.context_window, filled_model.context_window);
        assert_eq!(filled_model.context_window, 500_000);
        assert!(super::Tui::load(Some(&bare)).unwrap().fullscreen);
        assert_eq!(super::Tui::load(Some(&bare)).unwrap().max_width, 0);
        assert_eq!(
            super::Tui::load(Some(&generated)).unwrap().max_width,
            super::Tui::load(Some(&bare)).unwrap().max_width
        );
        assert_eq!(
            super::Tui::load(Some(&bare)).unwrap().fullscreen,
            super::Tui::load(Some(&generated)).unwrap().fullscreen
        );
        assert_eq!(
            super::load_log(Some(&bare)).unwrap(),
            super::load_log(Some(&generated)).unwrap()
        );
        let plain_daemon = super::Daemon::load(Some(&bare)).unwrap();
        let filled_daemon = super::Daemon::load(Some(&generated)).unwrap();
        assert_eq!(
            plain_daemon.decisions.write.on_timeout,
            filled_daemon.decisions.write.on_timeout
        );
        assert_eq!(
            plain_daemon.decisions.write.timeout,
            filled_daemon.decisions.write.timeout
        );
        assert_eq!(
            plain_daemon.decisions.undo.on_timeout,
            filled_daemon.decisions.undo.on_timeout
        );
        assert_eq!(
            plain_daemon.decisions.undo.timeout,
            filled_daemon.decisions.undo.timeout
        );
        assert_eq!(
            plain_daemon.decisions.auto.on_timeout,
            super::OnTimeout::Deny
        );
        assert_eq!(
            plain_daemon.decisions.auto.on_timeout,
            filled_daemon.decisions.auto.on_timeout
        );
        assert_eq!(
            plain_daemon.decisions.auto.timeout,
            filled_daemon.decisions.auto.timeout
        );
        assert_eq!(
            plain_daemon.decisions.question.timeout,
            filled_daemon.decisions.question.timeout
        );
        assert!(plain_daemon.remote.is_empty() && filled_daemon.remote.is_empty());
        assert!(plain_daemon.bridge.is_empty() && filled_daemon.bridge.is_empty());

        let with_project = root.path().join("with-project");
        let without_project = root.path().join("without-project");
        fs::create_dir(&with_project).unwrap();
        fs::create_dir(&without_project).unwrap();
        fs::create_dir(with_project.join(".praxis")).unwrap();
        fs::write(
            with_project.join(".praxis/project.toml"),
            super::PROJECT_CONFIG,
        )
        .unwrap();
        for project in [&with_project, &without_project] {
            super::ProjectTrust::resolve(project.canonicalize().unwrap(), state.clone())
                .unwrap()
                .record(true)
                .unwrap();
        }
        let load_project = |workspace: &Path| {
            Config::load(Options {
                workspace: Some(workspace.to_path_buf()),
                config: Some(bare.clone()),
                state_dir: Some(state.clone()),
                ..Options::default()
            })
            .unwrap()
        };
        let with_file = load_project(&with_project);
        let without_file = load_project(&without_project);
        assert_eq!(with_file.memory_dir, without_file.memory_dir);
        assert_eq!(
            with_file.memory_dir,
            std::path::PathBuf::from(".praxis/memories")
        );
        assert!(with_file.hooks.is_empty() && without_file.hooks.is_empty());
        assert!(!bare.with_file_name("auth.json").exists());
        assert!(!bare.with_file_name("models.json").exists());
    }

    #[test]
    fn cached_price_is_optional_without_cached_tokens() {
        let prices = ModelPrices {
            input: Some(1.0),
            cached_input: None,
            cache_write: None,
            output: Some(4.0),
        };
        assert_eq!(prices.cost(1_000_000, None, 0, 100_000), Some(1.4));
        assert_eq!(prices.cost(1_000_000, Some(1), 0, 0), None);
    }

    #[test]
    fn builtin_codex_catalog_is_overridable() {
        let root = tempfile::tempdir().unwrap();
        let models_path = root.path().join("models.json");
        fs::write(
            &models_path,
            r#"{
              "providers": {
                "openai-codex": {
                  "models": [{
                    "id": "gpt-6.2-sol",
                    "name": "Custom Codex",
                    "fast": true,
                    "contextWindow": 200000,
                    "maxTokens": 4096
                  }]
                }
              }
            }"#,
        )
        .unwrap();
        let (catalog, user_models) = ModelCatalog::load(&models_path, root.path()).unwrap();
        assert!(user_models);
        let (_, model) = catalog.resolve("openai-codex/gpt-6.2-sol").unwrap();
        assert_eq!(model.display_name.as_deref(), Some("Custom Codex"));
        assert!(model.fast);
        assert_eq!(model.context_window, 200_000);
        assert_eq!(model.reserve_output_tokens, 4096);
        assert_eq!(model.pricing.input, None);
    }

    #[test]
    fn provider_key_override_without_models_is_hidden_from_children() {
        let root = tempfile::tempdir().unwrap();
        let models_path = root.path().join("models.json");
        fs::write(
            &models_path,
            r#"{"providers": {
                "openai": {"apiKey": "${OVERRIDE_KEY}", "models": []},
                "other": {"baseUrl": "https://other.invalid/v1", "api": "openai-responses",
                          "headers": {"X-Token": "$OTHER_TOKEN"}, "models": [{"id": "m"}]}
            }}"#,
        )
        .unwrap();
        let (catalog, _) = ModelCatalog::load(&models_path, root.path()).unwrap();
        let mut references = Vec::new();
        catalog.add_env_references(&mut references);
        assert!(references.contains(&"OVERRIDE_KEY".to_owned()));
        assert!(references.contains(&"OTHER_TOKEN".to_owned()));
    }

    #[test]
    fn a_user_provider_base_url_takes_the_builtin_models_along() {
        let root = tempfile::tempdir().unwrap();
        let models_path = root.path().join("models.json");
        fs::write(
            &models_path,
            r#"{"providers": {"openrouter": {"baseUrl": "https://gateway.invalid/v1", "fast": true,
                "api": "openai-completions", "models": [{"id": "corp", "fast": false}]}}}"#,
        )
        .unwrap();
        let (catalog, _) = ModelCatalog::load(&models_path, root.path()).unwrap();
        assert!(!catalog.models["openrouter/corp"].fast);
        assert!(catalog.models["openrouter/anthropic/claude-sonnet-5.5"].fast);
        for key in ["openrouter/corp", "openrouter/anthropic/claude-sonnet-5.5"] {
            assert_eq!(
                catalog.models[key].base_url.as_deref(),
                Some("https://gateway.invalid/v1"),
                "{key}"
            );
        }
    }

    #[test]
    fn codex_login_selects_default_without_taking_over_direct_models() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("auth.json"),
            r#"{"openai-codex":{"type":"oauth","access":"access-test","refresh":"refresh-test","expires":1,"accountId":"acct-test"}}"#,
        )
        .unwrap();
        let path = config(root.path());
        fs::write(&path, "").unwrap();
        let selected = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(path.clone()),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(selected.model_key, "openai-codex/gpt-6.2-sol");
        assert_eq!(selected.api, ModelApi::OpenaiCodexResponses);

        fs::write(
            &path,
            "[model]\nname='direct-model'\nbase_url='https://direct.invalid/v1'",
        )
        .unwrap();
        let direct = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(path.clone()),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(direct.model_provider, None);
        assert_eq!(direct.api, ModelApi::OpenaiResponses);
    }

    #[test]
    fn default_model_follows_builtin_order_not_alphabetical_order() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("auth.json"),
            r#"{"anthropic":{"type":"api_key","key":"sk-test"},
                "openai-codex":{"type":"oauth","access":"a","refresh":"r","expires":1,"accountId":"acct"}}"#,
        )
        .unwrap();
        let path = config(root.path());
        fs::write(&path, "").unwrap();
        let selected = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(path),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(selected.model_key, "openai-codex/gpt-6.2-sol");
    }

    #[test]
    fn pi_api_key_credential_feeds_the_openai_catalog() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("auth.json"),
            r#"{"openai":{"type":"api_key","key":"sk-test-local"}}"#,
        )
        .unwrap();
        let path = config(root.path());
        fs::write(&path, "[model]\nname='openai/gpt-6.2-sol'").unwrap();
        let selected = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(path.clone()),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        let runtime = selected
            .model_catalog()
            .runtime(&selected.session().model)
            .unwrap();
        assert_eq!(runtime.api_key.as_deref(), Some("sk-test-local"));
    }

    #[test]
    fn base_override_keeps_builtin_api_models_and_uses_their_env_key() {
        let root = tempfile::tempdir().unwrap();
        let path = config(root.path());
        fs::write(&path, "").unwrap();
        let base_url = "http://127.0.0.1:9/v1";

        for (model, provider, api) in [
            ("openai/gpt-6.2-sol", "openai", ModelApi::OpenaiResponses),
            (
                "anthropic/claude-opus-5-5",
                "anthropic",
                ModelApi::AnthropicMessages,
            ),
        ] {
            let selected = Config::load(Options {
                workspace: Some(root.path().to_path_buf()),
                config: Some(path.clone()),
                state_dir: Some(root.path().join("state")),
                model: Some(model.into()),
                base_url: Some(base_url.into()),
                ..Default::default()
            })
            .unwrap();
            assert_eq!(selected.model_provider.as_deref(), Some(provider));
            assert_eq!(selected.api, api);
            assert_eq!(selected.base_url.as_deref(), Some(base_url));
            assert_eq!(selected.api_key_env, "PRAXIS_API_KEY");

            let mut session = selected.session().model;
            session.api_key_env = "PATH".into();
            let runtime = selected.model_catalog().runtime(&session).unwrap();
            assert_eq!(runtime.api, api);
            assert_eq!(runtime.base_url.as_deref(), Some(base_url));
            assert!(runtime.api_key.is_some());
        }

        let configured_url = "http://127.0.0.1:10/v1";
        fs::write(
            &path,
            format!("[model]\nname='openai/gpt-6.2-sol'\nbase_url='{configured_url}'"),
        )
        .unwrap();
        let selected = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(path.clone()),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(selected.model_provider.as_deref(), Some("openai"));
        assert_eq!(selected.base_url.as_deref(), Some(configured_url));

        let cli_url = "http://127.0.0.1:14/v1";
        let selected = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(path.clone()),
            state_dir: Some(root.path().join("state")),
            base_url: Some(cli_url.into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(selected.base_url.as_deref(), Some(cli_url));

        let user_url = "http://127.0.0.1:13/v1";
        fs::write(
            root.path().join("models.json"),
            format!(
                r#"{{"providers":{{"openai":{{"baseUrl":"{user_url}","models":[{{"id":"gpt-6.2-sol"}}]}}}}}}"#
            ),
        )
        .unwrap();
        let selected = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(path.clone()),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(selected.base_url.as_deref(), Some(user_url));

        let cli_url = "http://127.0.0.1:14/v1";
        let selected = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(path),
            state_dir: Some(root.path().join("state")),
            base_url: Some(cli_url.into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(selected.base_url.as_deref(), Some(cli_url));
    }

    #[test]
    fn plan_key_and_user_override_share_the_catalog() {
        let root = tempfile::tempdir().unwrap();
        let path = config(root.path());
        fs::write(&path, "").unwrap();
        let selected = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(path.clone()),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();

        let spec = selected.model_spec("minimax/MiniMax-M4").unwrap();
        assert_eq!(spec.api_key_env, "MINIMAX_M_PLAN_API_KEY");
        assert_eq!(
            spec.env_references,
            vec!["MINIMAX_M_PLAN_API_KEY".to_owned()]
        );

        let user_url = "http://127.0.0.1:15/v1";
        fs::write(
            root.path().join("models.json"),
            format!(
                r#"{{"providers":{{"minimax":{{"baseUrl":"{user_url}","apiKeyEnv":"CUSTOM_MINIMAX_KEY","models":[{{"id":"MiniMax-M4"}}]}}}}}}"#
            ),
        )
        .unwrap();
        let selected = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(path),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        let spec = selected.model_spec("minimax/MiniMax-M4").unwrap();
        assert_eq!(spec.base_url.as_deref(), Some(user_url));
        assert_eq!(spec.api_key_env, "CUSTOM_MINIMAX_KEY");
    }

    #[test]
    fn oauth_sessions_use_builtin_official_base_urls() {
        let root = tempfile::tempdir().unwrap();
        let path = config(root.path());
        fs::write(&path, "").unwrap();
        fs::write(
            root.path().join("models.json"),
            r#"{
              "providers": {
                "kimi-coding": {
                  "baseUrl": "http://127.0.0.1:7/v1",
                  "models": [{"id": "kimi-for-coding"}]
                },
                "openai-codex": {
                  "baseUrl": "http://127.0.0.1:8/v1",
                  "models": [{"id": "gpt-6.2-sol"}]
                },
                "github-copilot": {
                  "baseUrl": "http://127.0.0.1:11/v1",
                  "models": [{"id": "gemini-4-hydrogen"}]
                }
              }
            }"#,
        )
        .unwrap();

        for (model, official_url) in [
            (
                "kimi-coding/kimi-for-coding",
                "https://api.kimi.com/coding/v1",
            ),
            (
                "github-copilot/gemini-4-hydrogen",
                "https://api.individual.githubcopilot.com",
            ),
            (
                "openai-codex/gpt-6.2-sol",
                "https://chatgpt.com/backend-api/codex",
            ),
        ] {
            let selected = Config::load(Options {
                workspace: Some(root.path().to_path_buf()),
                config: Some(path.clone()),
                state_dir: Some(root.path().join("state")),
                model: Some(model.into()),
                base_url: Some("http://127.0.0.1:12/v1".into()),
                ..Default::default()
            })
            .unwrap();
            let spec = selected.model_spec(model).unwrap();
            let runtime = selected
                .model_catalog()
                .runtime(&selected.session().model)
                .unwrap();
            assert_eq!(spec.base_url.as_deref(), Some(official_url));
            assert_eq!(selected.base_url.as_deref(), Some(official_url));
            assert_eq!(runtime.base_url, selected.base_url);
            assert!(
                selected
                    .show(false)
                    .contains(&format!("model.base_url = {official_url}"))
            );
        }
    }

    #[test]
    fn a_linked_worktree_keeps_the_trust_of_its_project_root() {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("main");
        let linked = root.path().join("linked");
        let state = root.path().join("state");
        fs::create_dir(&main).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let status = std::process::Command::new("git")
                .current_dir(dir)
                .args(["-c", "user.email=p@example.com", "-c", "user.name=p"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&main, &["init"]);
        git(&main, &["commit", "--allow-empty", "-m", "base"]);
        git(
            &main,
            &["worktree", "add", "--detach", linked.to_str().unwrap()],
        );
        fs::create_dir(main.join(".praxis")).unwrap();
        fs::write(main.join(".praxis/project.toml"), "# main\n").unwrap();
        fs::create_dir(linked.join(".praxis")).unwrap();
        fs::write(linked.join(".praxis/project.toml"), "# linked\n").unwrap();
        let resolve = |workspace: &Path| {
            super::ProjectTrust::resolve(workspace.canonicalize().unwrap(), state.clone()).unwrap()
        };
        resolve(&main).record(true).unwrap();
        assert_eq!(resolve(&linked).status, super::TrustStatus::Trusted);
        fs::write(main.join(".praxis/project.toml"), "# edited\n").unwrap();
        assert_eq!(resolve(&linked).status, super::TrustStatus::Trusted);
    }

    #[test]
    fn trust_persists_across_config_edits_legacy_digests_and_concurrent_writes() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let project = root.path().join("project");
        fs::create_dir_all(project.join(".praxis")).unwrap();
        fs::create_dir_all(project.join(".agents/skills/demo")).unwrap();
        fs::write(project.join(".praxis/project.toml"), "# initial\n").unwrap();
        fs::write(
            project.join(".agents/skills/demo/SKILL.md"),
            "---\nname: demo\ndescription: initial\n---\nbody\n",
        )
        .unwrap();

        let canonical_project = project.canonicalize().unwrap();
        super::ProjectTrust::resolve(canonical_project.clone(), state.clone())
            .unwrap()
            .record(true)
            .unwrap();
        fs::write(project.join(".praxis/project.toml"), "# updated\n").unwrap();
        fs::write(
            project.join(".agents/skills/demo/SKILL.md"),
            "---\nname: demo\ndescription: updated\n---\nnew body\n",
        )
        .unwrap();
        assert_eq!(
            super::ProjectTrust::resolve(canonical_project.clone(), state.clone())
                .unwrap()
                .status,
            super::TrustStatus::Trusted
        );

        let legacy_trusted = root.path().join("legacy-trusted");
        let legacy_denied = root.path().join("legacy-denied");
        fs::create_dir_all(&legacy_trusted).unwrap();
        fs::create_dir_all(&legacy_denied).unwrap();
        let legacy_trusted = legacy_trusted.canonicalize().unwrap();
        let legacy_denied = legacy_denied.canonicalize().unwrap();
        let legacy_toml = format!(
            "[projects]\n{:?} = {{ trusted = true, digest = \"deadbeef\" }}\n{:?} = {{ trusted = false, digest = \"cafebabe\" }}\n",
            legacy_trusted.display().to_string(),
            legacy_denied.display().to_string(),
        );
        fs::write(state.join("trust.toml"), legacy_toml).unwrap();
        assert_eq!(
            super::ProjectTrust::resolve(legacy_trusted.clone(), state.clone())
                .unwrap()
                .status,
            super::TrustStatus::Trusted
        );
        assert_eq!(
            super::ProjectTrust::resolve(legacy_denied.clone(), state.clone())
                .unwrap()
                .status,
            super::TrustStatus::Untrusted
        );

        let concurrent_state = root.path().join("concurrent-state");
        let projects: Vec<_> = (0..8)
            .map(|i| {
                let dir = root.path().join(format!("proj-{i}"));
                fs::create_dir_all(&dir).unwrap();
                dir.canonicalize().unwrap()
            })
            .collect();
        std::thread::scope(|scope| {
            for dir in &projects {
                let dir = dir.clone();
                let concurrent_state = concurrent_state.clone();
                scope.spawn(move || {
                    super::ProjectTrust::resolve(dir, concurrent_state)
                        .unwrap()
                        .record(true)
                        .unwrap();
                });
            }
        });
        let recorded = super::ProjectTrust::policy(&concurrent_state)
            .unwrap()
            .admitted([]);
        assert_eq!(recorded.len(), projects.len());
        for dir in &projects {
            assert!(recorded.contains(dir), "missing {}", dir.display());
        }
    }

    #[test]
    fn project_root_follows_the_common_dir() {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("main");
        let linked = root.path().join("linked");
        let plain = root.path().join("plain");
        fs::create_dir(&main).unwrap();
        fs::create_dir(&plain).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&main, &["init"]);
        git(&main, &["config", "user.email", "praxis@example.com"]);
        git(&main, &["config", "user.name", "praxis"]);
        fs::write(main.join("README"), "base\n").unwrap();
        git(&main, &["add", "README"]);
        git(&main, &["commit", "-m", "base"]);
        let linked_arg = linked.to_str().unwrap().to_owned();
        git(&main, &["worktree", "add", "--detach", &linked_arg]);
        let main_root = super::project_root(&main).unwrap();
        assert_eq!(main_root, main.canonicalize().unwrap());
        assert_eq!(super::project_root(&linked).unwrap(), main_root);
        assert_eq!(super::project_root(&plain).unwrap(), plain);

        // A submodule keeps its git dir under the superproject's .git/modules.
        let app = root.path().join("app");
        fs::create_dir(&app).unwrap();
        git(&app, &["init"]);
        let main_arg = main.to_str().unwrap().to_owned();
        git(
            &app,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                &main_arg,
                "lib",
            ],
        );
        let lib = app.join("lib").canonicalize().unwrap();
        assert_eq!(super::project_root(&lib).unwrap(), lib);

        // A directory cannot claim another checkout through its own git
        // metadata.
        let gitfile = root.path().join("gitfile");
        fs::create_dir(&gitfile).unwrap();
        fs::write(
            gitfile.join(".git"),
            format!("gitdir: {}\n", main.join(".git").display()),
        )
        .unwrap();
        assert_eq!(super::project_root(&gitfile).unwrap(), gitfile);
        let configured = root.path().join("configured");
        fs::create_dir(&configured).unwrap();
        git(&configured, &["init"]);
        git(&configured, &["config", "core.worktree", &main_arg]);
        assert_eq!(super::project_root(&configured).unwrap(), configured);
    }

    #[test]
    fn resolve_rejects_ambiguous_short_model_id_and_expands_compound_api_key() {
        let catalog = super::builtin_catalog();
        let err = catalog.resolve("gpt-6.2-sol").unwrap_err().to_string();
        assert!(
            err.contains("ambiguous")
                && err.contains("openai/gpt-6.2-sol")
                && err.contains("openai-codex/gpt-6.2-sol"),
            "{err}"
        );

        let root = tempfile::tempdir().unwrap();
        let models_path = root.path().join("models.json");
        fs::write(
            &models_path,
            r#"{
              "providers": {
                "gw": {
                  "baseUrl": "https://gw.invalid/v1",
                  "api": "openai-responses",
                  "apiKey": "${PRAXIS_TEST_PART_1}:${PRAXIS_TEST_PART_2}",
                  "models": [{"id": "m1"}]
                }
              }
            }"#,
        )
        .unwrap();
        let (loaded, _) = ModelCatalog::load(&models_path, root.path()).unwrap();
        let (_, spec) = loaded.resolve("gw/m1").unwrap();
        assert!(spec.api_key_env.is_empty(), "{}", spec.api_key_env);
        assert!(
            spec.env_references
                .contains(&"PRAXIS_TEST_PART_1".to_owned())
        );
        assert!(
            spec.env_references
                .contains(&"PRAXIS_TEST_PART_2".to_owned())
        );
        unsafe {
            std::env::set_var("PRAXIS_TEST_PART_1", "alpha");
            std::env::set_var("PRAXIS_TEST_PART_2", "beta");
        }
        let mut loaded = loaded;
        Arc::make_mut(&mut loaded).config_path = Some(root.path().join("config.toml"));
        let runtime = loaded.runtime(&super::SessionModel {
            key: "gw/m1".into(),
            id: "m1".into(),
            provider: Some("gw".into()),
            api: spec.api,
            base_url: spec.base_url.clone(),
            api_key_env: spec.api_key_env.clone(),
            api_key_env_explicit: false,
            env_references: spec.env_references.clone(),
            context_window: spec.context_window,
            reserve_output_tokens: spec.reserve_output_tokens,
            pricing: spec.pricing,
            name: None,
            effort: None,
            fast: None,
            fallback: Vec::new(),
        });
        unsafe {
            std::env::remove_var("PRAXIS_TEST_PART_1");
            std::env::remove_var("PRAXIS_TEST_PART_2");
        }
        assert_eq!(runtime.unwrap().api_key.as_deref(), Some("alpha:beta"));
    }

    #[test]
    fn log_section_validates_level_expands_file_and_reports_sources() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("work");
        fs::create_dir(&workspace).unwrap();
        let state = root.path().join("state");
        let path = config(root.path());

        fs::write(&path, "[log]\nfile_level = \"verbose\"\n").unwrap();
        let error = super::load_log(Some(&path)).unwrap_err().to_string();
        assert!(error.contains("invalid log level"), "{error}");

        fs::write(&path, "[log]\nstderr_level = \"bogus\"\n").unwrap();
        let error = super::load_log(Some(&path)).unwrap_err().to_string();
        assert!(error.contains("invalid log level"), "{error}");

        fs::write(&path, "[log]\nstdout_level = \"bogus\"\n").unwrap();
        let error = super::load_log(Some(&path)).unwrap_err().to_string();
        assert!(error.contains("invalid log level"), "{error}");

        let target_log = root.path().join("logs/app.log");
        fs::write(
            &path,
            format!(
                "[log]\nfile_level = \"debug\"\nstderr_level = \"info\"\nstdout_level = \"warn\"\nfile = {:?}\nrotation = \"hourly\"\nmax_files = 14\n",
                target_log.display().to_string()
            ),
        )
        .unwrap();
        let loaded = super::load_log(Some(&path)).unwrap();
        assert_eq!(loaded.file_level, "debug");
        assert_eq!(loaded.stderr_level.as_deref(), Some("info"));
        assert_eq!(loaded.stdout_level, "warn");
        assert_eq!(loaded.file.as_deref(), Some(target_log.as_path()));
        assert_eq!(loaded.rotation, super::LogRotation::Hourly);
        assert_eq!(loaded.max_files, 14);

        let cfg = Config::load_for_env(
            Options {
                workspace: Some(workspace),
                config: Some(path.clone()),
                state_dir: Some(state),
                ..Options::default()
            },
            None,
            Some(&super::ConfigEnv::default()),
        )
        .unwrap();
        assert_eq!(cfg.log.file_level, "debug");
        assert_eq!(cfg.log.stderr_level.as_deref(), Some("info"));
        assert_eq!(cfg.log.stdout_level, "warn");
        assert_eq!(cfg.log.file.as_deref(), Some(target_log.as_path()));
        assert_eq!(cfg.log.rotation, super::LogRotation::Hourly);
        assert_eq!(cfg.log.max_files, 14);
        let report = cfg.show(true);
        let cfg_display = path.display().to_string();
        for expected in [
            format!("log.file_level = debug ({cfg_display})"),
            format!("log.stderr_level = info ({cfg_display})"),
            format!("log.stdout_level = warn ({cfg_display})"),
            format!("log.file = {} ({cfg_display})", target_log.display()),
            format!("log.rotation = hourly ({cfg_display})"),
            format!("log.max_files = 14 ({cfg_display})"),
        ] {
            assert!(report.contains(&expected), "{expected}\n{report}");
        }
    }

    #[test]
    fn model_catalog_load_reuses_arc_until_file_changes() {
        let root = tempfile::tempdir().unwrap();
        let models_path = root.path().join("models.json");
        fs::write(
            &models_path,
            r#"{"providers": {"cache-gw": {"baseUrl": "https://cache.invalid/v1", "api": "openai-responses", "models": [{"id": "m1"}]}}}"#,
        )
        .unwrap();
        let (first, _) = ModelCatalog::load(&models_path, root.path()).unwrap();
        let (second, _) = ModelCatalog::load(&models_path, root.path()).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.contains("cache-gw/m1"));

        fs::write(
            &models_path,
            r#"{"providers": {"cache-gw": {"baseUrl": "https://cache.invalid/v1", "api": "openai-responses", "models": [{"id": "m2-updated"}]}}}"#,
        )
        .unwrap();
        let (third, _) = ModelCatalog::load(&models_path, root.path()).unwrap();
        assert!(!Arc::ptr_eq(&first, &third));
        assert!(third.contains("cache-gw/m2-updated"));
        assert!(!third.contains("cache-gw/m1"));
    }

    #[test]
    fn command_code_builtin_preset_and_user_override() {
        let root = tempfile::tempdir().unwrap();
        let models_path = root.path().join("models.json");
        let (catalog, _) = ModelCatalog::load(&models_path, root.path()).unwrap();

        let (key, spec) = catalog
            .resolve("command-code/deepseek/deepseek-v4-flash")
            .unwrap();
        assert_eq!(key, "command-code/deepseek/deepseek-v4-flash");
        assert_eq!(spec.api, ModelApi::OpenaiCompletions);
        assert_eq!(
            spec.base_url.as_deref(),
            Some("https://api.commandcode.ai/provider/v1")
        );
        assert_eq!(spec.api_key_env, "CMD_API_KEY");
        assert!(spec.env_references.contains(&"CMD_API_KEY".to_owned()));
        let provider = catalog.providers.get("command-code").unwrap();
        assert_eq!(
            provider.default_model.as_deref(),
            Some("deepseek/deepseek-v4-flash")
        );
        assert_eq!(
            provider
                .headers
                .get("CommandCode-Session-Id")
                .map(String::as_str),
            Some("{session_id}")
        );

        // User models.json overriding baseUrl and adding a model preserves built-in headers when headers is omitted.
        fs::write(
            &models_path,
            r#"{"providers": {"command-code": {
                "baseUrl": "https://proxy.commandcode.invalid/v1",
                "api": "openai-completions",
                "models": [{"id": "anthropic/claude-sonnet-4-5", "contextWindow": 200000, "maxTokens": 16384}]
            }}}"#,
        )
        .unwrap();
        let (overridden, _) = ModelCatalog::load(&models_path, root.path()).unwrap();
        let (_, custom_spec) = overridden
            .resolve("command-code/anthropic/claude-sonnet-4-5")
            .unwrap();
        assert_eq!(
            custom_spec.base_url.as_deref(),
            Some("https://proxy.commandcode.invalid/v1")
        );
        assert_eq!(
            overridden.models["command-code/deepseek/deepseek-v4-flash"]
                .base_url
                .as_deref(),
            Some("https://proxy.commandcode.invalid/v1")
        );
        assert_eq!(
            overridden
                .providers
                .get("command-code")
                .unwrap()
                .headers
                .get("CommandCode-Session-Id")
                .map(String::as_str),
            Some("{session_id}")
        );
    }

    #[test]
    fn merge_toml_template_preserves_user_edits_and_comments_while_adding_missing_keys() {
        use super::{Density, GLOBAL_CONFIG, Global, ImageMode, merge_toml_template};

        let old_user_cfg = r#"# 我的自定义注释
[execution]
shell = "/bin/zsh"
result_bytes = 32768
env_exclude = ["SECRET_*"]

[context]
auto_compact = 0.15

[sandbox]
mode = "workspace-write"
network = false
writable_roots = []
approval = "on-request"

[tui]
fullscreen = true
max_width = 120

[agents]
max_running = 8
max_wake_depth = 3
max_unattended_wakes = 20

[decisions.write]
on_timeout = "deny"

[decisions.undo]
on_timeout = "deny"

[model]
name = "magpie/group/night-work"
"#;

        let (merged, added) = merge_toml_template(old_user_cfg, GLOBAL_CONFIG).unwrap();
        assert!(merged.contains("# 我的自定义注释"));
        assert!(merged.contains("shell = \"/bin/zsh\""));
        assert!(merged.contains("network = false"));
        assert!(merged.contains("max_width = 120"));
        assert!(merged.contains("max_running = 8"));
        assert!(merged.contains("name = \"magpie/group/night-work\""));

        assert!(added.contains(&"sandbox.gpu".to_owned()), "added={added:?}");
        assert!(added.contains(&"tui.theme".to_owned()), "added={added:?}");
        assert!(added.contains(&"tui.images".to_owned()), "added={added:?}");
        assert!(added.contains(&"tui.density".to_owned()), "added={added:?}");
        assert!(added.contains(&"[web]".to_owned()), "added={added:?}");
        assert!(added.contains(&"[log]".to_owned()), "added={added:?}");
        assert!(
            added.contains(&"[decisions.auto]".to_owned()),
            "added={added:?}"
        );

        let parsed: Global = toml::from_str(&merged).expect("merged config must deserialize");
        assert_eq!(parsed.execution.shell, "/bin/zsh");
        assert!(!parsed.sandbox.network);
        assert!(parsed.sandbox.gpu);
        assert_eq!(parsed.tui.max_width, 120);
        assert_eq!(parsed.tui.images, ImageMode::Auto);
        assert_eq!(parsed.tui.density, Density::Auto);
        assert_eq!(parsed.agents.max_running, Some(8));
        assert_eq!(
            parsed.model.name.as_deref(),
            Some("magpie/group/night-work")
        );

        // Running merge a second time must be a complete no-op.
        let (second, added2) = merge_toml_template(&merged, GLOBAL_CONFIG).unwrap();
        assert!(
            added2.is_empty(),
            "expected idempotent merge, got {added2:?}"
        );
        assert_eq!(second, merged);
    }

    #[test]
    fn append_missing_acp_profiles_preserves_custom_and_is_idempotent() {
        use super::{DetectedAcpProfile, Global, append_missing_acp_profiles};

        let base = r#"[agents]
max_running = 4

[agents.profiles.opencode]
name = "My Custom OpenCode"
command = "/custom/opencode"
args = ["acp", "--print-logs"]
"#;
        let detected = vec![
            DetectedAcpProfile {
                id: "opencode",
                name: "OpenCode",
                command: "/opt/homebrew/bin/opencode".into(),
                args: vec!["acp"],
                env: vec![],
                inject_mcp: None,
            },
            DetectedAcpProfile {
                id: "codex",
                name: "Codex",
                command: "npx".into(),
                args: vec!["-y", "@agentclientprotocol/codex-acp"],
                env: vec![("CODEX_PATH", "/opt/homebrew/bin/codex".into())],
                inject_mcp: None,
            },
            DetectedAcpProfile {
                id: "factory-droid",
                name: "Factory Droid",
                command: "/opt/homebrew/bin/droid".into(),
                args: vec!["exec", "--output-format", "acp-daemon"],
                env: vec![("DROID_DISABLE_AUTO_UPDATE", "true".into())],
                inject_mcp: Some(false),
            },
        ];

        let (merged, added) = append_missing_acp_profiles(base, &detected).unwrap();
        assert_eq!(
            added,
            vec![
                "[agents.profiles.codex]".to_owned(),
                "[agents.profiles.factory-droid]".to_owned(),
            ]
        );
        assert!(merged.contains("name = \"My Custom OpenCode\""));
        assert!(merged.contains("command = \"/custom/opencode\""));
        let parsed: Global = toml::from_str(&merged).unwrap();
        let mut runtime = toml::from_str::<Global>(base).unwrap().agents;
        runtime.add_detected_profiles(detected.clone());
        assert_eq!(runtime.profiles, parsed.agents.profiles);
        assert_eq!(
            parsed.agents.profiles["opencode"].command,
            "/custom/opencode"
        );
        assert_eq!(parsed.agents.profiles["codex"].command, "npx");
        assert_eq!(
            parsed.agents.profiles["codex"]
                .env
                .get("CODEX_PATH")
                .map(String::as_str),
            Some("/opt/homebrew/bin/codex")
        );
        assert_eq!(
            parsed.agents.profiles["factory-droid"].inject_mcp,
            Some(false)
        );

        let disabled = "[agents]\ndiscover_acp = false\n";
        assert_eq!(
            append_missing_acp_profiles(disabled, &detected).unwrap(),
            (disabled.to_owned(), vec![])
        );
        let (second, added2) = append_missing_acp_profiles(&merged, &detected).unwrap();
        assert!(added2.is_empty());
        assert_eq!(second, merged);
    }

    #[test]
    fn session_config_deserializes_legacy_model_without_key() {
        let legacy = r#"{"model":{"name":"gpt-5","base_url":null,"api_key_env":"OPENAI_API_KEY","context_window":200000,"reserve_output_tokens":16384,"effort":null,"pricing":{}},"execution":{"shell":"/bin/bash","timeout_ms":null,"result_bytes":16384,"env_exclude":[]},"sandbox":{"mode":"workspace-write","network":false,"writable_roots":[]}}"#;
        let parsed: super::SessionConfig = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.model.name.as_deref(), Some("gpt-5"));
        assert_eq!(parsed.model.key, "");
        assert_eq!(parsed.model.api_key_env, "OPENAI_API_KEY");
    }

    #[test]
    fn models_json_marks_configured_and_unconfigured_providers() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("work");
        fs::create_dir(&workspace).unwrap();
        let state = root.path().join("state");
        fs::create_dir(&state).unwrap();
        let config_path = root.path().join("config.toml");
        fs::write(&config_path, "").unwrap();
        let models_path = root.path().join("models.json");
        fs::write(
            &models_path,
            r#"{
              "providers": {
                "with-key": {
                  "baseUrl": "https://key.example/v1",
                  "api": "openai-completions",
                  "apiKey": "literal-key",
                  "models": [{"id": "m1"}]
                },
                "local-no-key": {
                  "baseUrl": "http://127.0.0.1:11434/v1",
                  "api": "openai-completions",
                  "models": [{"id": "qwen"}]
                },
                "missing-env": {
                  "baseUrl": "https://missing.example/v1",
                  "api": "openai-completions",
                  "apiKey": "$PRAXIS_TEST_DEFINITELY_UNSET_KEY_999",
                  "models": [{"id": "m2"}]
                }
              }
            }"#,
        )
        .unwrap();
        let cfg = Config::load(Options {
            workspace: Some(workspace),
            config: Some(config_path),
            state_dir: Some(state),
            ..Default::default()
        })
        .unwrap();
        let listed = cfg.models_json(None);
        let models = listed["models"].as_array().unwrap();
        let usable_of = |key: &str| {
            models
                .iter()
                .find(|m| m["key"] == key)
                .and_then(|m| m["usable"].as_bool())
        };
        assert_eq!(usable_of("with-key/m1"), Some(true));
        assert_eq!(usable_of("local-no-key/qwen"), Some(true));
        assert_eq!(usable_of("missing-env/m2"), Some(false));
        // Unconfigured builtin provider without auth or env key is marked unusable.
        if std::env::var("CMD_API_KEY")
            .ok()
            .is_none_or(|v| v.is_empty())
        {
            assert_eq!(
                usable_of("command-code/deepseek/deepseek-v4-flash"),
                Some(false)
            );
        }
    }

    #[test]
    fn agents_defaults_allow_parallel_local_workflows() {
        let agents = super::Agents::default();
        assert_eq!(agents.max_running, None);
        assert_eq!(agents.max_wake_depth, None);
        assert_eq!(agents.max_unattended_wakes, None);
    }

    #[test]
    fn unknown_fields_do_not_block_user_config_project_trust_or_models_loading() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("work");
        let state = root.path().join("state");
        fs::create_dir_all(workspace.join(".praxis")).unwrap();
        fs::create_dir_all(&state).unwrap();

        let config_path = root.path().join("config.toml");
        fs::write(
            &config_path,
            r#"
top_level_unknown = "ignored"
[future_section]
enabled = true

[model]
name = "custom-gw/m1"
extra_model_field = 42

[execution]
result_bytes = 32768
extra_exec_field = "ignored"

[agents]
max_running = 16
future_flag = true
"#,
        )
        .unwrap();

        fs::write(
            workspace.join(".praxis/project.toml"),
            r#"
unknown_project_top = true
[memory]
dir = ".praxis/custom-memories"
extra_memory_opt = "x"
"#,
        )
        .unwrap();

        let canonical_ws = workspace.canonicalize().unwrap();
        fs::write(
            state.join("trust.toml"),
            format!(
                "extra_trust_top = 1\n[projects]\n{:?} = {{ trusted = true, extra_entry_field = \"ok\" }}\n",
                canonical_ws.display().to_string()
            ),
        )
        .unwrap();

        fs::write(
            root.path().join("models.json"),
            r#"{
              "description": "user models file",
              "providers": {
                "custom-gw": {
                  "description": "Custom gateway",
                  "baseUrl": "https://gw.invalid/v1",
                  "api": "openai-responses",
                  "models": [{
                    "id": "m1",
                    "description": "Primary model",
                    "cost": {
                      "input": 1.5,
                      "note": "per million"
                    }
                  }]
                }
              }
            }"#,
        )
        .unwrap();

        let cfg = Config::load(Options {
            workspace: Some(workspace),
            config: Some(config_path),
            state_dir: Some(state),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(cfg.model.as_deref(), Some("custom-gw/m1"));
        assert_eq!(cfg.execution.result_bytes, 32768);
        assert_eq!(cfg.agents.max_running, Some(16));
        assert_eq!(cfg.agents.max_wake_depth, None);
        assert_eq!(cfg.agents.max_unattended_wakes, None);
        assert!(cfg.project_trusted);
        assert_eq!(
            cfg.memory_dir,
            std::path::PathBuf::from(".praxis/custom-memories")
        );
        let spec = cfg.model_spec("custom-gw/m1").unwrap();
        assert_eq!(spec.pricing.input, Some(1.5));
    }

    #[test]
    fn fields_report_file_runtime_value_scope_and_apply_timing() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("work");
        let state = root.path().join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        let path = root.path().join("config.toml");
        fs::write(
            &path,
            "[log]\nfile_level = \"debug\"\n[agents]\nmax_running = 4\n\
             [timeouts]\nacp_idle_ms = 10\n\
             [decisions.write]\ntimeout = \"12s\"\non_timeout = \"accept\"\n",
        )
        .unwrap();
        let env = super::ConfigEnv {
            log_file_level: Some("error".into()),
            ..Default::default()
        };
        let cfg = Config::load_for_env(
            Options {
                workspace: Some(workspace),
                config: Some(path.clone()),
                state_dir: Some(state),
                ..Default::default()
            },
            None,
            Some(&env),
        )
        .unwrap();
        let fields = cfg.show_json();
        assert!(!cfg.version.is_empty());
        let log = &fields["log.file_level"];
        assert_eq!(log["value"], "error");
        assert_eq!(log["file"], "debug");
        assert_eq!(log["source"], "PRAXIS_LOG_FILE_LEVEL");
        assert_eq!(log["scope"], "env");
        assert_eq!(log["apply"], "restart");
        let agents = &fields["agents.max_running"];
        assert_eq!(agents["value"], "4");
        assert_eq!(agents["file"], "4");
        assert_eq!(agents["scope"], "global");
        assert_eq!(agents["apply"], "hot");
        let timeouts = &fields["timeouts.acp_idle_ms"];
        assert_eq!(timeouts["value"], "10");
        assert_eq!(timeouts["file"], "10");
        assert_eq!(timeouts["apply"], "next_turn");
        let decisions = &fields["decisions.write.timeout"];
        assert_eq!(decisions["value"], "12s");
        assert_eq!(decisions["file"], "12s");
        assert_eq!(decisions["source"], path.display().to_string());
        assert_eq!(decisions["scope"], "global");
        assert_eq!(decisions["apply"], "hot");
        assert_eq!(fields["decisions.write.on_timeout"]["value"], "accept");
        assert_eq!(
            fields["decisions.write.on_timeout"]["source"],
            path.display().to_string()
        );
        let implicit = &fields["decisions.undo.timeout"];
        assert_eq!(implicit["source"], "default");
        assert_eq!(implicit["scope"], "default");
        assert_eq!(implicit["apply"], "hot");
    }

    #[test]
    fn hot_settings_publish_version_and_keep_last_valid_values_on_error() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        fs::write(
            &path,
            "[agents]\nmax_running = 2\n[[remote]]\nchannel='feishu'\nuser='a'\nallow=['read']\n",
        )
        .unwrap();
        let settings = super::Daemon::load(Some(&path)).unwrap();
        let mut hot = super::HotSettings::startup(Some(&path), &settings);
        let first = hot.publication(Some(&path), &settings);
        assert!(!first.version.is_empty());
        assert!(first.error.is_none());
        assert_eq!(first.agents.max_running, Some(2));
        assert!(
            first
                .fields(None)
                .iter()
                .any(|field| field.key == "log.file_level")
        );
        // A cached query view belongs to the published version; a failed read
        // keeps it, a newer successful publish drops it.
        hot.remember_view(
            "k".into(),
            super::ConfigView {
                fields: Vec::new(),
                version: first.version.clone(),
            },
        );
        assert!(hot.view("k").is_some());

        fs::write(&path, "not valid toml = [").unwrap();
        let failed = hot.publication(Some(&path), &settings);
        assert!(failed.error.is_some());
        assert_eq!(failed.agents.max_running, Some(2));
        assert_eq!(failed.version, first.version);
        assert_eq!(failed.remote[0].allow, [super::Permission::Read]);
        assert!(hot.view("k").is_some());

        fs::write(&path, "[agents]\nmax_running = 5\nmax_wake_depth = 6\n").unwrap();
        let updated = hot.publication(Some(&path), &settings);
        assert!(updated.error.is_none());
        assert_eq!(updated.agents.max_running, Some(5));
        assert!(updated.remote.is_empty());
        assert_ne!(updated.version, first.version);
        assert!(hot.view("k").is_none());
    }

    #[test]
    fn default_publisher_keeps_fallback_and_fields_use_active_log() {
        let fallback = super::Daemon {
            agents: super::Agents {
                max_running: Some(1234),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut hot = super::HotSettings::default();
        let published = hot.publication(None, &fallback);
        assert_eq!(published.agents.max_running, Some(1234));
        assert!(published.path.is_none());
        assert!(
            published
                .fields(None)
                .iter()
                .any(|field| field.key == "log.file_level")
        );

        let active = crate::logging::ActiveLogConfig {
            file: Some(std::path::PathBuf::from("/tmp/active.log")),
            file_level: "error".into(),
            stderr_level: "off".into(),
            stdout_level: "warn".into(),
            rotation: crate::logging::LogRotation::Hourly,
            max_files: 3,
        };
        let fields = published.fields(Some(&active));
        let find = |key: &str| fields.iter().find(|field| field.key == key).unwrap();
        assert_eq!(find("log.file_level").value, "error");
        assert_eq!(find("log.stderr_level").value, "off");
        assert_eq!(find("log.stdout_level").value, "warn");
        assert_eq!(find("log.file").value, "/tmp/active.log");
        assert_eq!(find("log.rotation").value, "hourly");
        assert_eq!(find("log.max_files").value, "3");
        assert_eq!(find("agents.max_running").value, "1234");
    }

    #[test]
    fn invalid_bridge_name_fails_config_and_daemon_load() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("work");
        let state = root.path().join("state");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&state).unwrap();
        let path = root.path().join("config.toml");
        fs::write(
            &path,
            "[[bridge]]\nname = \"bad/name\"\ncommand = \"true\"\n",
        )
        .unwrap();
        let daemon_error = super::Daemon::load(Some(&path)).err().unwrap().to_string();
        assert!(
            daemon_error.contains("bridge name must be a file name"),
            "{daemon_error}"
        );
        let config_error = Config::load(Options {
            workspace: Some(workspace),
            config: Some(path),
            state_dir: Some(state),
            ..Default::default()
        })
        .err()
        .unwrap()
        .to_string();
        assert!(
            config_error.contains("bridge name must be a file name"),
            "{config_error}"
        );
    }
}
