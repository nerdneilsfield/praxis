use crate::{Result, config::Config};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    env, fs,
    io::{self, BufRead},
    path::{Path, PathBuf},
    sync::LazyLock,
};
use walkdir::WalkDir;

pub struct ExpandedSkill {
    pub name: String,
    pub path: String,
    pub text: String,
}

#[derive(Clone)]
struct Skill {
    name: String,
    description: String,
    path: PathBuf,
    scope: &'static str,
    model_invocation: bool,
    /// The text of a built-in skill; others are read from `path`.
    text: Option<&'static str>,
}

struct BuiltinCache {
    skills: Vec<Skill>,
    names: HashSet<String>,
}

static BUILTIN_CACHE: LazyLock<BuiltinCache> = LazyLock::new(|| {
    let skills: Vec<Skill> = crate::BUILTIN_SKILLS
        .into_iter()
        .map(|(_, text)| {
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
        .collect();
    let names = skills.iter().map(|skill| skill.name.clone()).collect();
    BuiltinCache { skills, names }
});

fn builtin() -> &'static [Skill] {
    &BUILTIN_CACHE.skills
}

/// Whether `name` is a built-in skill, or a skill that took its place.
pub fn is_builtin(name: &str) -> bool {
    BUILTIN_CACHE.names.contains(name)
}

/// Return the embedded text of a built-in skill without requiring a daemon or config.
pub fn read_builtin(name: &str) -> Option<&'static str> {
    builtin()
        .iter()
        .find(|skill| skill.name == name)
        .and_then(|skill| skill.text)
}

#[derive(Clone)]
pub struct Skills {
    global: Vec<PathBuf>,
    project: Option<PathBuf>,
}

impl Skills {
    pub fn from_config(config: &Config) -> Self {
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

    pub fn report_json(&self) -> Value {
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

    pub fn list(&self) -> Value {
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

    pub fn read(&self, name: &str) -> Result<Value> {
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
    pub fn expand_mentions(&self, text: &str, allow_manual: bool) -> Vec<ExpandedSkill> {
        if !text.contains('$') {
            return Vec::new();
        }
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
            discover(root, "project", true, &mut found);
        }
        let mut skills: Vec<Skill> = builtin()
            .iter()
            .map(|skill| found.remove(&skill.name).unwrap_or_else(|| skill.clone()))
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
        let meta = if follow_links {
            fs::metadata(&skill_file)
        } else {
            fs::symlink_metadata(&skill_file)
        };
        let Ok(meta) = meta else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(meta) = read_metadata(&skill_file) else {
            continue;
        };
        let Some(meta) = meta else {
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

fn read_metadata(path: &Path) -> io::Result<Option<Metadata>> {
    let file = fs::File::open(path)?;
    let mut reader = io::BufReader::new(file);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(Some(Metadata::default()));
    }
    let first = line.trim_start_matches('\u{feff}');
    if first.starts_with("---\r") && first != "---\r\n" {
        return Ok(metadata(first));
    }
    let Some(rest) = first.strip_suffix('\n') else {
        return Ok(Some(Metadata::default()));
    };
    if rest.strip_suffix('\r').unwrap_or(rest) != "---" {
        return Ok(Some(Metadata::default()));
    }
    let mut buf = String::from(first);
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        buf.push_str(&line);
        let stripped = line.strip_suffix('\n').unwrap_or(&line);
        let stripped = stripped.strip_suffix('\r').unwrap_or(stripped);
        if stripped.starts_with("---") {
            return Ok(metadata(&buf));
        }
    }
}

fn metadata(text: &str) -> Option<Metadata> {
    let text = text.trim_start_matches('\u{feff}');
    let rest = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))
        .or_else(|| text.strip_prefix("---\r"));
    let Some(rest) = rest else {
        return Some(Metadata::default());
    };
    let mut start = 0;
    let yaml = loop {
        let rel = rest[start..].find("---")?;
        let pos = start + rel;
        if pos == 0 || matches!(rest.as_bytes()[pos - 1], b'\n' | b'\r') {
            let tail = &rest[pos + 3..];
            if !tail.is_empty() && !tail.starts_with('\n') && !tail.starts_with('\r') {
                return None;
            }
            break &rest[..pos];
        }
        start = pos + 3;
    };
    if yaml.trim().is_empty() {
        return None;
    }
    let yaml = if yaml.contains('\r') {
        Cow::Owned(yaml.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(yaml)
    };
    serde_saphyr::from_str(&yaml).ok()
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
    fn trusted_project_skills_follow_symlinks_and_handle_cycles() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared/cool-skill");
        let project = dir.path().join("project/.agents/skills");
        fs::create_dir_all(&shared).unwrap();
        fs::create_dir_all(&project).unwrap();
        fs::write(
            shared.join("SKILL.md"),
            "---\nname: cool-skill\ndescription: Shared via symlink\n---\nbody\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&shared, project.join("cool-skill")).unwrap();
        std::os::unix::fs::symlink(&project, project.join("cycle")).unwrap();

        let skills = Skills {
            global: Vec::new(),
            project: Some(project),
        };
        let found: Vec<String> = skills
            .list()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["name"].as_str().map(str::to_owned))
            .collect();
        assert!(found.contains(&"cool-skill".to_owned()), "{found:?}");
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
                ("praxis-history", "builtin"),
                ("praxis-jobs", "builtin"),
                ("praxis-files", "builtin"),
                ("praxis-agents", "global"),
                ("praxis-host", "builtin"),
                ("praxis-interpreters", "builtin"),
                ("praxis-charts", "builtin"),
                ("praxis-handoff", "builtin"),
                ("web-search", "builtin"),
                ("praxis-workflow", "builtin"),
                ("praxis-acp", "builtin"),
                ("praxis-forum", "builtin"),
                ("answer-me-with-html", "builtin"),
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
