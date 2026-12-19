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
    file: usize,
    row: usize,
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
            file: 0,
            row: 0,
            left: 0,
        }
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
    pub fn key(&mut self, key: KeyCode) -> Vec<Effect> {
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
            self.result = None;
            return vec![Effect::Diff(self.request.clone())];
        }
        if key == KeyCode::Backspace && self.request.path.take().is_some() {
            self.row = 0;
            self.left = 0;
            if !matches!(self.result, Some(Ok(_))) {
                self.result = None;
                return vec![Effect::Diff(self.request.clone())];
            }
            return vec![];
        }
        let Some(Ok(data)) = &self.result else {
            return vec![];
        };
        let patch = self.request.path.is_some();
        let (pos, len) = if patch {
            (&mut self.row, data.diff.lines().count())
        } else {
            (&mut self.file, data.files.len())
        };
        let last = len.saturating_sub(1);
        match key {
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
                    self.result = None;
                    return vec![Effect::Diff(self.request.clone())];
                }
            }
            KeyCode::Char('y') if patch => {
                if let Some(line) = data
                    .diff
                    .lines()
                    .nth(self.row)
                    .and_then(|s| s.strip_prefix('+'))
                    && data
                        .diff
                        .lines()
                        .take(self.row)
                        .any(|s| s.starts_with("@@"))
                {
                    return vec![Effect::Copy(line.into())];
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
                title += &format!(" · {path} · L{}", self.row + 1)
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
                    let mut lines = data.diff.lines().skip(top);
                    for i in 0..area.height as usize {
                        let n = top + i;
                        let style = if n == selected {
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
                        let Some(line) = lines.next() else { break };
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
        browser.result = Some(Ok(Box::new(list)));
        browser.key(KeyCode::Down);
        assert!(
            matches!(&browser.key(KeyCode::Enter)[..],[Effect::Diff(req)] if req.path.as_deref()==Some("中文"))
        );
        let data = query(Scope::Head, Some("中文"));
        assert_eq!(data.files[1].added, 1);
        browser.result = Some(Ok(Box::new(data)));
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
        browser.key(KeyCode::Tab);
        assert_eq!(browser.request.scope, Scope::Staged);
        assert!(browser.request.path.is_none() && browser.result.is_none());
    }
}
