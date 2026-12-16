//! The task list of a session. Every change replaces the whole list and is
//! written as a `todo_updated` event.

#[cfg(feature = "local")]
use crate::Result;
use serde::{Deserialize, Serialize};
#[cfg(feature = "local")]
use serde_json::{Value, json};
#[cfg(feature = "local")]
use std::collections::HashSet;

pub const STATUSES: [&str; 3] = ["pending", "in_progress", "done"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoItem {
    pub id: u32,
    pub text: String,
    pub status: String,
}

/// One entry a caller supplies to `SetTodo` or `praxis.todo.set`: a plain
/// text, or an object with optional id and status.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum TodoInput {
    Text(String),
    Item {
        #[serde(default)]
        id: Option<u32>,
        #[serde(default)]
        text: String,
        #[serde(default)]
        status: Option<String>,
    },
}

impl TodoInput {
    pub fn item(id: u32, text: impl Into<String>, status: impl Into<String>) -> Self {
        Self::Item {
            id: Some(id),
            text: text.into(),
            status: Some(status.into()),
        }
    }
}

#[cfg(feature = "local")]
pub(crate) fn validate_status(status: &str) -> Result<()> {
    if STATUSES.contains(&status) {
        Ok(())
    } else {
        Err(format!("invalid todo status {status:?}; expected pending, in_progress or done").into())
    }
}

/// Turn caller input into the complete normalized list. Missing ids are
/// assigned from `next_id` up, so ids keep growing within a session.
#[cfg(feature = "local")]
pub(crate) fn normalize(inputs: Vec<TodoInput>, next_id: u32) -> Result<Vec<TodoItem>> {
    let mut next = next_id.max(1);
    let mut seen = HashSet::new();
    let mut items = Vec::with_capacity(inputs.len());
    for input in inputs {
        let (id, text, status) = match input {
            TodoInput::Text(text) => (None, text, None),
            TodoInput::Item { id, text, status } => (id, text, status),
        };
        if text.trim().is_empty() {
            return Err("invalid todo item: text cannot be empty".into());
        }
        let status = status.unwrap_or_else(|| "pending".to_owned());
        validate_status(&status)?;
        let id = match id {
            Some(0) => return Err("invalid todo item: id must be positive".into()),
            Some(id) => id,
            None => {
                while seen.contains(&next) {
                    next += 1;
                }
                let id = next;
                next += 1;
                id
            }
        };
        if !seen.insert(id) {
            return Err(format!("invalid todo item: duplicate id {id}").into());
        }
        items.push(TodoItem { id, text, status });
    }
    Ok(items)
}

#[cfg(feature = "local")]
pub(crate) fn payload(items: &[TodoItem]) -> Value {
    json!({"items": items})
}

#[cfg(feature = "local")]
pub(crate) fn report(items: &[TodoItem]) -> String {
    let done = items.iter().filter(|item| item.status == "done").count();
    format!("todo {done}/{}", items.len())
}

/// The note appended to the next model request after a user edit.
#[cfg(feature = "local")]
pub(crate) fn note(items: &[TodoItem]) -> String {
    let mut text = String::from("The user updated the todo list:\n");
    if items.is_empty() {
        text.push_str("(empty)\n");
    }
    text.push_str(&list(items));
    text
}

/// One line per item: `id. [status] text`.
#[cfg(feature = "local")]
pub(crate) fn list(items: &[TodoItem]) -> String {
    items
        .iter()
        .map(|item| format!("{}. [{}] {}\n", item.id, item.status, item.text))
        .collect()
}

#[cfg(feature = "local")]
pub(crate) fn parse_items(payload: &Value) -> Result<Vec<TodoItem>> {
    Ok(serde_json::from_value(payload["items"].clone())?)
}
