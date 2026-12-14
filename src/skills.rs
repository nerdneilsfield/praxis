use crate::{Result, config::Config};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

struct Skill {
    name: String,
    description: String,
    path: PathBuf,
    scope: &'static str,
    model_invocation: bool,
}

#[derive(Clone)]
pub(crate) struct Skills {
    global: Vec<PathBuf>,
    project: Option<PathBuf>,
}

impl Skills {
    pub(crate) fn from_config(config: &Config) -> Self {
        let mut global = Vec::new();
        if let Some(home) = env::var_os("HOME") {
            global.push(PathBuf::from(home).join(".agents/skills"));
        }
        if let Some(config_dir) = config.config_path.parent() {
            global.push(config_dir.join("skills"));
        }
        Self {
            global,
            project: config
                .project_trusted
                .then(|| config.project_root.join(".agents/skills")),
        }
    }

    pub(crate) fn report(&self) -> String {
        let skills = self.find();
        if skills.is_empty() {
            return "no skills configured".into();
        }
        skills
            .values()
            .map(|skill| {
                let invocation = if skill.model_invocation {
                    ""
                } else {
                    " (manual only)"
                };
                format!(
                    "{}{} [{}] {}",
                    skill.name,
                    invocation,
                    skill.scope,
                    skill.path.display()
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(crate) fn list(&self) -> Value {
        Value::Array(
            self.find()
                .into_values()
                .filter(|skill| skill.model_invocation)
                .map(|skill| {
                    json!({
                        "name": skill.name,
                        "description": skill.description,
                        "scope": skill.scope,
                        "path": skill.path,
                    })
                })
                .collect(),
        )
    }

    pub(crate) fn read(&self, name: &str) -> Result<Value> {
        let skill = self
            .find()
            .remove(name)
            .filter(|skill| skill.model_invocation)
            .ok_or_else(|| format!("unknown skill {name:?}"))?;
        let text = fs::read_to_string(&skill.path)?;
        Ok(json!({
            "name": skill.name,
            "scope": skill.scope,
            "path": skill.path,
            "text": text,
        }))
    }

    fn find(&self) -> BTreeMap<String, Skill> {
        let mut found = BTreeMap::new();
        for root in &self.global {
            discover(root, "global", true, &mut found);
        }
        if let Some(root) = &self.project {
            discover(root, "project", false, &mut found);
        }
        found
    }
}

fn discover(
    root: &Path,
    scope: &'static str,
    follow_links: bool,
    found: &mut BTreeMap<String, Skill>,
) {
    if !root.is_dir() {
        return;
    }
    let mut walk = WalkDir::new(root)
        .follow_links(follow_links)
        .sort_by_file_name()
        .into_iter();
    while let Some(entry) = walk.next() {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name().to_string_lossy();
        if entry.depth() > 0 && (name.starts_with('.') || name == "node_modules") {
            if entry.file_type().is_dir() {
                walk.skip_current_dir();
            }
            continue;
        }
        if !entry.file_type().is_dir() {
            continue;
        }
        let skill_file = entry.path().join("SKILL.md");
        let Ok(meta) = fs::symlink_metadata(&skill_file) else {
            continue;
        };
        if !meta.is_file() && !(follow_links && meta.file_type().is_symlink()) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&skill_file) else {
            continue;
        };
        let meta = metadata(&text);
        let skill_name = meta
            .name
            .filter(|name| !name.is_empty())
            .or_else(|| {
                entry
                    .path()
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        if !skill_name.is_empty() {
            found.insert(
                skill_name.clone(),
                Skill {
                    name: skill_name,
                    description: meta.description,
                    path: skill_file,
                    scope,
                    model_invocation: !meta.disable_model_invocation.unwrap_or(false),
                },
            );
        }
        walk.skip_current_dir();
    }
}

fn metadata(text: &str) -> Metadata {
    let normalized = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return Metadata::default();
    };
    let Some(end) = rest.find("\n---") else {
        return Metadata::default();
    };
    serde_saphyr::from_str(&rest[..end]).unwrap_or_default()
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Metadata {
    name: Option<String>,
    description: String,
    #[serde(rename = "disable-model-invocation")]
    disable_model_invocation: Option<bool>,
}
