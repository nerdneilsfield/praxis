//! History search leaves the live tab, its draft and its subscriptions alone.
use super::{
    popup::{Pager, PagerSource, PickerKind, PickerRow, Popup, workspace_label},
    state::{Effect, Tab},
};
use crate::rpc::types::{
    SearchHit, SearchScope, SessionEvent, SessionSearchParams, SessionSearchResult,
};

#[derive(Clone, PartialEq, Eq)]
pub struct Search {
    params: SessionSearchParams,
    hits: Vec<SearchHit>,
}

impl Search {
    pub fn select(&self, id: &str) -> Effect {
        if id.is_empty() {
            return Effect::Search(self.params.clone());
        }
        let cursor = id.parse::<i64>().unwrap();
        let hit = self.hits.iter().find(|hit| hit.cursor == cursor).unwrap();
        Effect::ReadHit(hit.clone())
    }
}

impl Tab {
    pub fn start_search(&mut self, scope: SearchScope, query: String) -> Effect {
        let params = SessionSearchParams {
            query,
            scope,
            kinds: None,
            before: None,
            limit: None,
            origin: None,
        };
        self.show_picker(
            PickerKind::Search(Box::new(Search {
                params: params.clone(),
                hits: Vec::new(),
            })),
            &format!("搜索中 · {}", params.query),
            Vec::new(),
            0,
        );
        Effect::Search(params)
    }

    pub fn search_page(
        &mut self,
        params: SessionSearchParams,
        result: Result<SessionSearchResult, String>,
    ) {
        let Some(Popup::Picker(picker)) = self.popups.last_mut() else {
            return;
        };
        let PickerKind::Search(search) = &mut picker.kind else {
            return;
        };
        if search.params != params {
            return;
        }
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                picker.title = format!("搜索失败 · {error}");
                return;
            }
        };
        if params.before.is_some() {
            picker.rows.pop(); // Replace the "more" row in place.
        }
        picker.title = format!("历史 · {}", params.query);
        for hit in page.items {
            let project = workspace_label(&hit.project);
            let name = hit.name.as_deref().unwrap_or(&hit.session_id);
            let kind = match hit.kind.as_str() {
                "question" => "问题",
                "answer" => "回答",
                "report" => "报告",
                _ => "错误",
            };
            let snippet = hit.snippet.replace(['\n', '\r'], " ");
            let label = format!("{kind} · {project} · {name}  {snippet}");
            picker.rows.push(PickerRow {
                id: hit.cursor.to_string(),
                search: format!("{label} {} {}", hit.project, hit.session_id),
                line: label.into(),
                group: None,
            });
            search.hits.push(hit);
        }
        search.params.before = page.next_before;
        if page.next_before.is_some() {
            picker.rows.push(PickerRow {
                id: String::new(),
                search: String::new(),
                line: "更早的结果…".into(),
                group: None,
            });
        }
        if picker.rows.is_empty() {
            picker.title = format!("没有匹配的历史 · {}", params.query);
        }
    }

    pub fn show_hit(&mut self, hit: SearchHit, result: Result<SessionEvent, String>) {
        let Some(Popup::Picker(picker)) = self.popups.last_mut() else {
            return;
        };
        if !matches!(picker.kind, PickerKind::Search(_))
            || picker
                .current()
                .is_none_or(|row| row.id != hit.cursor.to_string())
        {
            return;
        }
        let event = match result {
            Ok(event) => event,
            Err(error) => {
                picker.title = format!("读取失败 · {error}");
                return;
            }
        };
        let data = &event.payload;
        let fields: &[&str] = match event.kind.as_str() {
            "user_message" => &["content"],
            "turn_finished" => &["text"],
            "agent_report" => &["summary", "validation", "blockers"],
            "turn_failed" => &["reason"],
            _ => &["error"],
        };
        let text = fields
            .iter()
            .filter_map(|key| data[*key].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let title = format!(
            "{} · {} · seq {} · {}",
            hit.at, hit.session_id, hit.seq, hit.turn_id
        );
        let mut pager = Pager::new(&title, PagerSource::Message(text));
        pager.scroll = 0;
        self.popups.push(Popup::Pager(pager));
    }
}
