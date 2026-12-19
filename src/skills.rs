use crate::{Result, config::Config};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

pub(crate) struct ExpandedSkill {
    pub name: String,
    pub path: String,
    pub text: String,
}

struct Skill {
    name: String,
    description: String,
    path: PathBuf,
    scope: &'static str,
    model_invocation: bool,
    /// The text of a built-in skill; others are read from `path`.
    text: Option<&'static str>,
}

/// Skills shipped in the binary, in the order they are listed.
const BUILTIN: [&str; 7] = [
    include_str!("skills/builtin/praxis-python/SKILL.md"),
    include_str!("skills/builtin/praxis-agents/SKILL.md"),
    include_str!("skills/builtin/praxis-host/SKILL.md"),
    include_str!("skills/builtin/praxis-interpreters/SKILL.md"),
    include_str!("skills/builtin/praxis-charts/SKILL.md"),
    include_str!("skills/builtin/web-search/SKILL.md"),
    concat!(
        include_str!("skills/builtin/praxis-workflow/SKILL.md"),
        "\n```python\n",
        include_str!("skills/builtin/praxis-workflow/review.py"),
        "```\n",
    ),
];

fn builtin() -> impl Iterator<Item = Skill> {
    BUILTIN.into_iter().map(|text| {
        let meta = metadata(text).expect("built-in skill front matter");
        let name = meta.name.expect("built-in skill name");
        Skill {
            path: PathBuf::from(format!("builtin:{name}")),
            name,
            description: meta.description,
            scope: "builtin",
            model_invocation: true,
            text: Some(text),
        }
    })
}

/// Whether `name` is a built-in skill, or a skill that took its place.
pub(crate) fn is_builtin(name: &str) -> bool {
    builtin().any(|skill| skill.name == name)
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

    pub(crate) fn report_json(&self) -> Value {
        json!({
            "skills": self.find().into_iter().map(|skill| json!({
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
                .into_iter()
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
            .into_iter()
            .find(|skill| skill.name == name && skill.model_invocation)
            .ok_or_else(|| format!("unknown skill {name:?}"))?;
        let text = match skill.text {
            Some(text) => text.to_owned(),
            None => fs::read_to_string(&skill.path)?,
        };
        Ok(json!({
            "name": skill.name,
            "scope": skill.scope,
            "path": skill.path,
            "text": text,
        }))
    }

    /// Expand `$skill-name` mentions in a message. Only direct user messages
    /// (`allow_manual == true`) expand `disable-model-invocation` skills; unknown
    /// tokens like `$PATH` are ignored.
    pub(crate) fn expand_mentions(&self, text: &str, allow_manual: bool) -> Vec<ExpandedSkill> {
        let mut by_name: BTreeMap<String, Skill> = self
            .find()
            .into_iter()
            .filter(|skill| allow_manual || skill.model_invocation)
            .map(|skill| (skill.name.clone(), skill))
            .collect();
        let mut out = Vec::new();
        let mut prev_char: Option<char> = None;
        let mut iter = text.char_indices().peekable();
        while let Some((idx, ch)) = iter.next() {
            if ch == '$' {
                let boundary_before = prev_char.is_none_or(|p| !is_skill_token_char(p) && p != '$');
                if boundary_before {
                    let start = idx + ch.len_utf8();
                    let mut end = start;
                    while let Some(&(next_idx, next_ch)) = iter.peek() {
                        if !is_skill_token_char(next_ch) {
                            break;
                        }
                        end = next_idx + next_ch.len_utf8();
                        prev_char = Some(next_ch);
                        iter.next();
                    }
                    if end > start {
                        let raw = &text[start..end];
                        let matched = by_name.remove(raw).or_else(|| {
                            raw.ends_with('.')
                                .then(|| raw.trim_end_matches('.'))
                                .and_then(|trimmed| by_name.remove(trimmed))
                        });
                        if let Some(skill) = matched {
                            let body = match skill.text {
                                Some(s) => Some(s.to_owned()),
                                None => fs::read_to_string(&skill.path).ok(),
                            };
                            if let Some(body) = body {
                                out.push(ExpandedSkill {
                                    name: skill.name,
                                    path: skill.path.display().to_string(),
                                    text: body,
                                });
                            }
                        }
                    } else {
                        prev_char = Some(ch);
                    }
                    continue;
                }
            }
            prev_char = Some(ch);
        }
        out
    }

    /// Built-in skills first in their fixed order (a skill of the same name
    /// takes the slot), then the others by name.
    fn find(&self) -> Vec<Skill> {
        let mut found = BTreeMap::new();
        for root in &self.global {
            discover(root, "global", true, &mut found);
        }
        if let Some(root) = &self.project {
            discover(root, "project", false, &mut found);
        }
        let mut skills: Vec<Skill> = builtin()
            .map(|skill| found.remove(&skill.name).unwrap_or(skill))
            .collect();
        skills.extend(found.into_values());
        skills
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
                    text: None,
                },
            );
        }
        walk.skip_current_dir();
    }
}

fn is_skill_token_char(ch: char) -> bool {
    !ch.is_whitespace()
        && !matches!(
            ch,
            ',' | ';'
                | ':'
                | '!'
                | '?'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | '"'
                | '\''
                | '`'
                | '$'
                | '，'
                | '。'
                | '；'
                | '：'
                | '！'
                | '？'
                | '（'
                | '）'
                | '、'
        )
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
    use super::{Skills, discover, metadata};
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

    #[test]
    fn builtin_skills_come_first_and_can_be_overridden() {
        let root = tempfile::tempdir().unwrap();
        for name in ["praxis-agents", "zeta", "alpha"] {
            let dir = root.path().join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: mine\n---\nmine {name}"),
            )
            .unwrap();
        }
        let skills = Skills {
            global: vec![root.path().to_owned()],
            project: None,
        };
        let list = skills.list();
        let seen: Vec<(&str, &str)> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|s| (s["name"].as_str().unwrap(), s["scope"].as_str().unwrap()))
            .collect();
        assert_eq!(
            seen,
            [
                ("praxis-python", "builtin"),
                ("praxis-agents", "global"),
                ("praxis-host", "builtin"),
                ("praxis-interpreters", "builtin"),
                ("praxis-charts", "builtin"),
                ("web-search", "builtin"),
                ("praxis-workflow", "builtin"),
                ("alpha", "global"),
                ("zeta", "global"),
            ]
        );
        let python = skills.read("praxis-python").unwrap();
        assert_eq!(python["path"], "builtin:praxis-python");
        assert!(
            python["text"]
                .as_str()
                .unwrap()
                .contains("# The `praxis` module")
        );
        assert!(
            skills.read("praxis-agents").unwrap()["text"]
                .as_str()
                .unwrap()
                .ends_with("mine praxis-agents")
        );
    }

    #[test]
    fn expand_mentions_resolves_builtin_and_manual_skills_and_skips_unknowns() {
        let root = tempfile::tempdir().unwrap();
        for (dir_name, content) in [
            (
                "manual-only",
                "---\nname: manual-only\ndescription: manual\ndisable-model-invocation: true\n---\nmanual instructions",
            ),
            (
                "review.v2",
                "---\nname: review.v2\ndescription: dotted\n---\ndotted review",
            ),
            (
                "代码审查",
                "---\nname: 代码审查\ndescription: cjk\n---\ncjk instructions",
            ),
        ] {
            let dir = root.path().join(dir_name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("SKILL.md"), content).unwrap();
        }
        let skills = Skills {
            global: vec![root.path().to_owned()],
            project: None,
        };
        let prompt = "check $PATH and $100 and foo$praxis-python then use $manual-only, $review.v2, $代码审查 and $praxis-python.";
        let expanded = skills.expand_mentions(prompt, true);
        let names: Vec<&str> = expanded.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            ["manual-only", "review.v2", "代码审查", "praxis-python"]
        );
        assert!(expanded[0].text.contains("manual instructions"));
        assert!(expanded[1].text.contains("dotted review"));
        assert!(expanded[2].text.contains("cjk instructions"));
        assert!(expanded[3].text.contains("# The `praxis` module"));

        let agent_expanded = skills.expand_mentions(prompt, false);
        let agent_names: Vec<&str> = agent_expanded.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(agent_names, ["review.v2", "代码审查", "praxis-python"]);
    }
}
