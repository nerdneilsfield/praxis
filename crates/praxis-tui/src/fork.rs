use super::{Cell, Effect, PickerKind, PickerRow, Tab};
use crate::rpc::types::ForkBoundary;

impl Tab {
    pub(super) fn open_messages(&mut self) {
        let rows: Vec<_> = self
            .cells
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(index, cell)| {
                let (role, text) = match cell {
                    Cell::User { text, sender, .. } => {
                        (sender.as_deref().unwrap_or("用户"), text.clone())
                    }
                    Cell::Assistant { head: true, .. } => {
                        ("助手", self.assistant_block_at(index)?.2)
                    }
                    _ => return None,
                };
                let preview = text
                    .trim()
                    .chars()
                    .take(100)
                    .collect::<String>()
                    .replace(['\n', '\r'], " ");
                Some(PickerRow {
                    id: index.to_string(),
                    search: format!("{role} {text}"),
                    line: format!("{role}  {preview}").into(),
                    group: None,
                })
            })
            .collect();
        if rows.is_empty() {
            self.hint = Some("当前没有可选消息".into());
            return;
        }
        self.show_picker(PickerKind::Messages, "选择消息", rows, 0);
    }

    pub(crate) fn message_actions(&mut self, mut index: usize) {
        while index > 0
            && matches!(
                self.cells.get(index),
                Some(Cell::Assistant { head: false, .. })
            )
        {
            index -= 1;
        }
        let role = match self.cells.get(index) {
            Some(Cell::User { sender, .. }) => sender.as_deref().unwrap_or("用户"),
            Some(Cell::Assistant { .. }) => "助手",
            _ => return,
        };
        let rows = [
            ("Jump", "跳转到消息"),
            ("Revert", "回退到所属回合前 · 确认后恢复文件并新建会话"),
            ("Copy", "复制消息文本"),
            ("Fork", "从所属回合分叉 · 保留当前文件"),
        ]
        .into_iter()
        .map(|(id, label)| {
            let line = format!("{id}  {label}");
            PickerRow {
                id: id.into(),
                search: line.clone(),
                line: line.into(),
                group: None,
            }
        })
        .collect();
        self.show_picker(
            PickerKind::MessageActions(index),
            &format!("{role}消息操作"),
            rows,
            0,
        );
    }

    pub(super) fn message_action(&mut self, index: usize, action: &str) -> Vec<Effect> {
        let (seq, text) = match self.cells.get(index) {
            Some(Cell::User { seq, text, .. }) => (*seq, text.clone()),
            Some(Cell::Assistant { .. }) => {
                let Some((seq, _, text)) = self.assistant_block_at(index) else {
                    self.hint = Some("消息已失效，请重新选择".into());
                    return vec![];
                };
                (seq, text)
            }
            _ => {
                self.hint = Some("消息已失效，请重新选择".into());
                return vec![];
            }
        };
        match action {
            "Jump" => {
                self.jump_cell = Some(index);
                self.hint = Some("已跳转到所选消息".into());
            }
            "Copy" => {
                self.hint = Some(format!("已复制 {} 个字符", text.chars().count()));
                return vec![Effect::Copy(text)];
            }
            "Revert" | "Fork" => {
                let Some(session) = self.session.clone() else {
                    self.hint = Some("没有活动会话".into());
                    return vec![];
                };
                let Some(turn) = seq.and_then(|seq| self.message_turns.get(&seq)).cloned() else {
                    self.hint = Some("无法定位消息所属回合".into());
                    return vec![];
                };
                let revert = action == "Revert";
                let (boundary, title, label) = if revert {
                    (
                        ForkBoundary::Before,
                        "确认回退到回合前 · Enter 确认 · Esc 取消",
                        "回退本回合及之后的消息和文件 · 保留原对话 · 文件改动另行确认",
                    )
                } else {
                    (
                        ForkBoundary::After,
                        "确认分叉",
                        "回合后 · 未结束则取回合前 · 保留文件",
                    )
                };
                let preview = format!("{label} · {turn}");
                self.show_picker(
                    PickerKind::Fork(turn, boundary, revert),
                    title,
                    vec![PickerRow {
                        id: session,
                        search: preview.clone(),
                        line: preview.into(),
                        group: None,
                    }],
                    0,
                );
            }
            _ => {}
        }
        vec![]
    }

    pub(super) fn preview_fork(&mut self, id: &str, rewind: bool) -> Vec<Effect> {
        let Some(session) = self.session.clone() else {
            return vec![];
        };
        let Some(cells) = id
            .parse::<usize>()
            .ok()
            .map(|n| n.min(self.cells.len()))
            .and_then(|idx| self.cells.get(..idx))
        else {
            self.hint = Some("没有可定位的原问题".into());
            return vec![];
        };
        let mut questions = cells.iter().rev().filter_map(|cell| match cell {
            Cell::User {
                seq: Some(seq),
                text,
                images,
                ..
            } => Some((self.message_turns.get(seq)?, text, images)),
            _ => None,
        });
        let Some((turn, mut text, mut images)) = questions.next() else {
            self.hint = Some("没有可定位的原问题".into());
            return vec![];
        };
        for (_, question, attached) in questions.take_while(|q| q.0 == turn) {
            text = question;
            images = attached;
        }
        let (boundary, label) = if rewind {
            (ForkBoundary::Before, "回合前 · 恢复草稿")
        } else {
            (ForkBoundary::After, "回合后 · 未结束则取回合前")
        };
        let preview = format!(
            "{label} · {} 张图 · {}",
            images.len(),
            text.lines().next().unwrap_or_default()
        );
        self.show_picker(
            PickerKind::Fork(turn.clone(), boundary, false),
            &format!("新会话，文件不回退 · {session} · 所属回合 {turn}"),
            vec![PickerRow {
                id: session,
                search: preview.clone(),
                line: preview.into(),
                group: None,
            }],
            0,
        );
        vec![]
    }
}
