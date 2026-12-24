use super::{state::Effect, theme};
use crate::{
    refine::visible,
    rpc::types::{DiffScope as Scope, WorkspaceDiffResult, WorkspaceDiffStatus as Status},
};
use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};
use std::path::Path;

#[derive(Clone, PartialEq)]
pub struct Request {
    pub scope: Scope,
    pub revision: Option<String>,
    pub path: Option<String>,
}
pub struct Browser {
    pub request: Request,
    pub result: Option<Result<Box<WorkspaceDiffResult>, String>>,
    diff_len: usize,
    line_starts: Vec<usize>,
    file: usize,
    row: usize,
    pub(super) anchor: Option<usize>,
    left: usize,
}
impl Browser {
    pub fn new(revision: Option<String>) -> Self {
        Self {
            request: Request {
                scope: if revision.is_some() {
                    Scope::Commit
                } else {
                    Scope::Head
                },
                revision,
                path: None,
            },
            result: None,
            diff_len: 0,
            line_starts: Vec::new(),
            file: 0,
            row: 0,
            anchor: None,
            left: 0,
        }
    }
    pub fn set_result(&mut self, result: Result<Box<WorkspaceDiffResult>, String>) {
        self.anchor = None;
        if let Ok(data) = &result {
            self.diff_len = data.diff.len();
            self.line_starts = build_line_starts(&data.diff);
        } else {
            self.diff_len = 0;
            self.line_starts.clear();
        }
        self.result = Some(result);
    }
    fn clear_result(&mut self) {
        self.result = None;
        self.diff_len = 0;
        self.line_starts.clear();
    }
    fn has_line_starts(&self, diff: &str) -> bool {
        !self.line_starts.is_empty() && self.diff_len == diff.len()
    }
    pub fn selected_file(&self) -> Option<&str> {
        if let Some(path) = self.request.path.as_deref() {
            return Some(path);
        }
        self.result
            .as_ref()?
            .as_ref()
            .ok()?
            .files
            .get(self.file)
            .map(|f| f.path.as_str())
    }
    pub(super) fn annotation(&self) -> Option<String> {
        let anchor = self.anchor?;
        let path = self.request.path.as_ref()?;
        let data = self.result.as_ref()?.as_ref().ok()?;
        let (start, end) = (anchor.min(self.row), anchor.max(self.row));
        let mut snippet = String::new();
        let mut cursor = None;
        let mut old = Vec::new();
        let mut new = Vec::new();
        for (i, line) in data.diff.lines().enumerate().take(end + 1) {
            if i >= start {
                snippet.push_str(line);
                snippet.push('\n');
            }
            if let Some(header) = line.strip_prefix("@@ -") {
                let mut ranges = header.split_whitespace();
                let number = |s: &str| s.split(',').next()?.parse::<usize>().ok();
                cursor = Some((
                    number(ranges.next()?)?,
                    number(ranges.next()?.strip_prefix('+')?)?,
                ));
            } else if let Some((a, b)) = &mut cursor {
                if line.starts_with([' ', '-']) {
                    if i >= start {
                        old.push(*a);
                    }
                    *a += 1;
                }
                if line.starts_with([' ', '+']) {
                    if i >= start {
                        new.push(*b);
                    }
                    *b += 1;
                }
            }
        }
        let mut location = format!("{path} · Diff L{}–{}", start + 1, end + 1);
        for (label, lines) in [("原", old), ("新", new)] {
            if let (Some(a), Some(b)) = (lines.first(), lines.last()) {
                location.push_str(&format!(" · {label} L{a}–{b}"));
            }
        }
        Some(format!("\n{location}\n```diff\n{snippet}```\n批注："))
    }

    pub fn key(&mut self, key: KeyCode) -> Vec<Effect> {
        if matches!(key, KeyCode::Tab | KeyCode::Backspace) {
            self.anchor = None;
        }
        if key == KeyCode::Tab {
            self.request.scope = match self.request.scope {
                Scope::Head => Scope::Staged,
                Scope::Staged => Scope::Unstaged,
                Scope::Unstaged => Scope::Untracked,
                Scope::Untracked if self.request.revision.is_some() => Scope::Commit,
                _ => Scope::Head,
            };
            self.request.path = None;
            self.file = 0;
            self.row = 0;
            self.left = 0;
            self.clear_result();
            return vec![Effect::Diff(self.request.clone())];
        }
        if key == KeyCode::Backspace && self.request.path.take().is_some() {
            self.row = 0;
            self.left = 0;
            if !matches!(self.result, Some(Ok(_))) {
                self.clear_result();
                return vec![Effect::Diff(self.request.clone())];
            }
            return vec![];
        }
        let Some(Ok(data)) = &self.result else {
            return vec![];
        };
        let patch = self.request.path.is_some();
        let cached_lines = patch && self.has_line_starts(&data.diff);
        let len = if patch {
            if cached_lines {
                self.line_starts.len()
            } else {
                data.diff.lines().count()
            }
        } else {
            data.files.len()
        };
        let pos = if patch { &mut self.row } else { &mut self.file };
        let last = len.saturating_sub(1);
        match key {
            KeyCode::Char('v') if patch && len > 0 => {
                self.anchor = if self.anchor.is_some() {
                    None
                } else {
                    Some(self.row)
                }
            }
            KeyCode::Down | KeyCode::Char('j') => *pos = (*pos + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => *pos = pos.saturating_sub(1),
            KeyCode::Left => self.left = self.left.saturating_sub(8),
            KeyCode::Right => self.left += 8,
            KeyCode::PageDown => *pos = (*pos + 20).min(last),
            KeyCode::PageUp => *pos = pos.saturating_sub(20),
            KeyCode::Char('g') | KeyCode::Home => *pos = 0,
            KeyCode::Char('G') | KeyCode::End => *pos = last,
            KeyCode::Enter if !patch => {
                if let Some(f) = data.files.get(self.file) {
                    self.left = 0;
                    self.request.path = Some(f.path.clone());
                    self.clear_result();
                    return vec![Effect::Diff(self.request.clone())];
                }
            }
            KeyCode::Char('y') if patch => {
                let target = if cached_lines {
                    line_at(&data.diff, &self.line_starts, self.row)
                } else {
                    data.diff.lines().nth(self.row)
                };
                if let Some(line) = target.and_then(|s| s.strip_prefix('+')) {
                    let in_hunk = if cached_lines {
                        (0..self.row).any(|i| {
                            line_at(&data.diff, &self.line_starts, i)
                                .is_some_and(|s| s.starts_with("@@"))
                        })
                    } else {
                        data.diff
                            .lines()
                            .take(self.row)
                            .any(|s| s.starts_with("@@"))
                    };
                    if in_hunk {
                        return vec![Effect::Copy(line.into())];
                    }
                }
            }
            _ => {}
        }
        vec![]
    }
    pub fn title(&self, workspace: &Path) -> String {
        let label = match self.request.scope {
            Scope::Head => "HEAD",
            Scope::Staged => "暂存",
            Scope::Unstaged => "未暂存",
            Scope::Untracked => "未跟踪",
            Scope::Commit => "提交",
        };
        let mut title = label.to_owned();
        if let Some(Ok(data)) = &self.result {
            if data.remaining_bytes > 0 {
                title += &format!(" · 截断 剩余 {} B", data.remaining_bytes)
            }
            if self.request.scope == Scope::Commit {
                title += &format!(" · {:.10} → {:.10}", data.base, data.target)
            }
            if let Some(path) = &self.request.path {
                title += &format!(" · {path} · L{}", self.row + 1);
                if let Some(anchor) = self.anchor {
                    title += &format!(
                        " · 选区 L{}–{} · Enter 批注",
                        anchor.min(self.row) + 1,
                        anchor.max(self.row) + 1
                    );
                }
            }
            title += &format!(" · {}", data.branch);
        }
        visible(&format!("{title} · {}", workspace.display()))
    }
    pub fn draw(&self, area: Rect, buf: &mut Buffer) {
        let patch = self.request.path.is_some();
        let selected = if patch { self.row } else { self.file };
        let top = selected.saturating_sub(area.height as usize / 2);
        let width = area.width as usize;
        let put = |buf: &mut Buffer, i: usize, x: usize, w: usize, text: &str, style: Style| {
            let text = visible(&text.replace('\t', "    "));
            let offset = if w == 1 { 0 } else { self.left };
            buf.set_stringn(
                area.x + x as u16,
                area.y + i as u16,
                text.chars().skip(offset).collect::<String>(),
                w,
                style,
            );
        };
        let msg = match &self.result {
            None => "加载中…",
            Some(Err(e)) => e,
            Some(Ok(data)) => match data.status {
                Status::NotRepository => "当前目录不在 Git 工作区",
                Status::EmptyRepository => "尚无提交",
                Status::Clean => "此范围没有变更",
                Status::Changes if patch && data.diff.is_empty() => "文件已变化，请重新选择",
                Status::Changes => {
                    let cached_lines = patch && self.has_line_starts(&data.diff);
                    let mut lines = (!cached_lines && patch).then(|| data.diff.lines().skip(top));
                    for i in 0..area.height as usize {
                        let n = top + i;
                        let style = if n == selected
                            || self
                                .anchor
                                .is_some_and(|a| (a.min(selected)..=a.max(selected)).contains(&n))
                        {
                            Style::default().add_modifier(Modifier::REVERSED)
                        } else {
                            Style::default()
                        };
                        if !patch {
                            let Some(f) = data.files.get(n) else { break };
                            let stats = if f.kind == "mode" {
                                "仅权限".into()
                            } else if f.binary {
                                "二进制".into()
                            } else {
                                format!("+{} -{}", f.added, f.removed)
                            };
                            put(
                                buf,
                                i,
                                0,
                                width,
                                &format!("{} {stats}  {}", f.kind, f.path),
                                style,
                            );
                            continue;
                        }
                        let Some(line) = (if cached_lines {
                            line_at(&data.diff, &self.line_starts, n)
                        } else {
                            lines.as_mut().and_then(Iterator::next)
                        }) else {
                            break;
                        };
                        let style = theme::diff_color(line).patch(style);
                        if width >= 120 && (line.starts_with(['+', '-', ' '])) {
                            let mid = width / 2;
                            if !line.starts_with('+') {
                                put(buf, i, 0, mid, line, style)
                            }
                            put(buf, i, mid, 1, "│", Style::default());
                            if !line.starts_with('-') {
                                put(buf, i, mid + 1, width - mid - 1, line, style)
                            }
                        } else {
                            put(buf, i, 0, width, line, style)
                        }
                    }
                    return;
                }
            },
        };
        if area.height > 0 {
            put(buf, 0, 0, width, msg, Style::default())
        }
    }
}

fn build_line_starts(text: &str) -> Vec<usize> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut starts = vec![0];
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' && idx + 1 < text.len() {
            starts.push(idx + 1);
        }
    }
    starts
}

fn line_at<'a>(text: &'a str, starts: &[usize], index: usize) -> Option<&'a str> {
    let start = *starts.get(index)?;
    let end = starts.get(index + 1).copied().unwrap_or(text.len());
    let slice = &text[start..end];
    Some(
        slice
            .strip_suffix('\n')
            .map_or(slice, |s| s.strip_suffix('\r').unwrap_or(s)),
    )
}

#[cfg(all(test, feature = "local"))]
mod tests {
    use super::*;
    use crate::inspect::workspace_diff;
    use std::{fs, process::Command};

    #[test]
    fn diff_scopes_selection_resize_and_copy() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{:?}", out.stderr);
            String::from_utf8(out.stdout).unwrap()
        };
        let query =
            |scope, path: Option<&str>| workspace_diff(dir, scope, Some("HEAD"), path).unwrap();
        assert_eq!(query(Scope::Head, None).status, Status::NotRepository);
        git(&["init", "-q"]);
        fs::write(dir.join("f"), "one\ntwo\n").unwrap();
        git(&["add", "f"]);
        git(&[
            "-c",
            "user.email=a@b",
            "-c",
            "user.name=a",
            "commit",
            "-qm",
            "base",
        ]);
        fs::write(dir.join("f"), "staged\ntwo\n").unwrap();
        git(&["add", "f"]);
        fs::write(dir.join("f"), "staged\nworking\n").unwrap();
        fs::write(dir.join("中文"), "新行\n").unwrap();
        assert_eq!(
            query(Scope::Staged, Some("f")).diff,
            git(&["diff", "--cached", "--", "f"])
        );
        assert_eq!(
            query(Scope::Unstaged, Some("f")).diff,
            git(&["diff", "--", "f"])
        );
        assert_eq!(
            query(Scope::Head, Some("f")).diff,
            git(&["diff", "HEAD", "--", "f"])
        );
        let old = query(Scope::Commit, Some("f"));
        assert!(old.diff.contains("+one") && !old.diff.contains("working"));
        let mut browser = Browser::new(None);
        let list = query(Scope::Head, None);
        assert_eq!(list.files.len(), 2);
        assert!(list.diff.is_empty());
        browser.set_result(Ok(Box::new(list)));
        browser.key(KeyCode::Down);
        assert!(
            matches!(&browser.key(KeyCode::Enter)[..],[Effect::Diff(req)] if req.path.as_deref()==Some("中文"))
        );
        let data = query(Scope::Head, Some("中文"));
        assert_eq!(data.files[1].added, 1);
        browser.set_result(Ok(Box::new(data)));
        browser.key(KeyCode::End);
        for width in [180, 80] {
            let area = Rect::new(0, 0, width, 20);
            let mut buf = Buffer::empty(area);
            browser.draw(area, &mut buf);
            assert_eq!(
                buf[(if width == 180 { 91 } else { 0 }, browser.row as u16)].symbol(),
                "+"
            );
            assert!(matches!(&browser.key(KeyCode::Char('y'))[..],[Effect::Copy(s)] if s=="新行"));
        }
        browser.key(KeyCode::Char('v'));
        assert!(browser.title(dir).contains("选区 L"));
        browser.key(KeyCode::Up);
        let note = browser.annotation().unwrap();
        assert!(note.contains("中文") && note.contains("+新行") && note.contains("新 L"));
        browser.key(KeyCode::Tab);
        assert!(browser.annotation().is_none());
        assert_eq!(browser.request.scope, Scope::Staged);
        assert!(browser.request.path.is_none() && browser.result.is_none());
    }
}
