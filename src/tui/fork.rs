use super::{Cell, Effect, PickerKind, PickerRow, Tab};
use crate::rpc::types::ForkBoundary;

impl Tab {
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
            } => Some((self.question_turns.get(seq)?, text, images)),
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
            PickerKind::Fork(turn.clone(), boundary),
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
