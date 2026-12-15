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

    pub(crate) fn report_json(&self) -> Value {
        json!({
            "skills": self.find().into_values().map(|skill| json!({
                "name": skill.name,
                "description": skill.description,
                "scope": skill.scope,
                "path": skill.path,
                "model_invocation": skill.model_invocation,
            })).collect::<Vec<_>>(),
        })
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
        let Some(meta) = metadata(&text) else {
            walk.skip_current_dir();
            continue;
        };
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

fn metadata(text: &str) -> Option<Metadata> {
    let normalized = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return Some(Metadata::default());
    };
    let yaml = if let Some(after) = rest.strip_prefix("---")
        && (after.is_empty() || after.starts_with('\n'))
    {
        ""
    } else {
        let end = rest.find("\n---")?;
        let tail = &rest[end + 4..];
        if !tail.is_empty() && !tail.starts_with('\n') {
            return None;
        }
        &rest[..end]
    };
    if yaml.trim().is_empty() {
        return None;
    }
    serde_saphyr::from_str(yaml).ok()
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Metadata {
    name: Option<String>,
    description: String,
    #[serde(rename = "disable-model-invocation")]
    disable_model_invocation: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::{discover, metadata};
    use std::{collections::BTreeMap, fs};

    #[test]
    fn front_matter_survives_bom_and_crlf() {
        let meta = metadata(
            "\u{feff}---\r\nname: crlf\r\ndescription: Works\r\ndisable-model-invocation: true\r\n---\r\nbody",
        )
        .unwrap();
        assert_eq!(meta.name.as_deref(), Some("crlf"));
        assert_eq!(meta.description, "Works");
        assert_eq!(meta.disable_model_invocation, Some(true));
        assert!(metadata("---\n---\nbody").is_none());
        assert!(
            metadata("---\ndisable-model-invocation: true\ndescription: [bad\n---\n").is_none()
        );
        assert!(metadata("---\ndisable-model-invocation: true\n").is_none());
    }

    #[test]
    fn discovery_uses_directory_name_and_skips_hidden_nested_and_linked_skills() {
        let root = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let file = root.path().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        };
        write("skills/plain/SKILL.md", "no front matter");
        write("skills/group/inner/SKILL.md", "---\nname: inner\n---\n");
        write("skills/.hidden/SKILL.md", "---\nname: hidden\n---\n");
        write("skills/node_modules/dep/SKILL.md", "---\nname: dep\n---\n");
        write("skills/outer/SKILL.md", "---\nname: outer\n---\n");
        write("skills/outer/nested/SKILL.md", "---\nname: nested\n---\n");
        write("elsewhere/linked/SKILL.md", "---\nname: linked\n---\n");
        std::os::unix::fs::symlink(
            root.path().join("elsewhere/linked"),
            root.path().join("skills/linked"),
        )
        .unwrap();

        let names = |follow_links| {
            let mut found = BTreeMap::new();
            discover(
                &root.path().join("skills"),
                "test",
                follow_links,
                &mut found,
            );
            found.into_keys().collect::<Vec<_>>()
        };
        assert_eq!(names(false), ["inner", "outer", "plain"]);
        assert_eq!(names(true), ["inner", "linked", "outer", "plain"]);
    }
}
