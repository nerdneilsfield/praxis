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
    /// The named phase the item belongs to. Phases are ordered by first
    /// appearance in the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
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
        #[serde(default)]
        phase: Option<String>,
        #[serde(default)]
        notes: Option<String>,
    },
}

impl From<&TodoItem> for TodoInput {
    fn from(item: &TodoItem) -> Self {
        Self::Item {
            id: (item.id > 0).then_some(item.id),
            text: item.text.clone(),
            status: Some(item.status.clone()),
            phase: item.phase.clone(),
            // A full snapshot must explicitly clear removed notes.
            notes: Some(item.notes.clone().unwrap_or_default()),
        }
    }
}

/// The items of one phase. Items without a phase form the phase named "".
pub struct Phase<'a> {
    pub name: &'a str,
    pub items: Vec<&'a TodoItem>,
}

impl Phase<'_> {
    pub fn done(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.status == "done")
            .count()
    }

    pub fn finished(&self) -> bool {
        self.done() == self.items.len()
    }
}

/// Group the items by phase name, phases in order of first appearance.
pub fn phases(items: &[TodoItem]) -> Vec<Phase<'_>> {
    let mut phases: Vec<Phase> = Vec::new();
    for item in items {
        let name = item.phase.as_deref().unwrap_or("");
        match phases.iter_mut().find(|phase| phase.name == name) {
            Some(phase) => phase.items.push(item),
            None => phases.push(Phase {
                name,
                items: vec![item],
            }),
        }
    }
    phases
}

/// The first phase that has an item not done, or `None` when all are done.
pub fn current_phase(phases: &[Phase]) -> Option<usize> {
    phases.iter().position(|phase| !phase.finished())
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
pub(crate) fn normalize(
    inputs: Vec<TodoInput>,
    next_id: u32,
    previous: &[TodoItem],
) -> Result<Vec<TodoItem>> {
    let mut next = next_id.max(1);
    let mut seen = HashSet::new();
    let mut items = Vec::with_capacity(inputs.len());
    for input in inputs {
        let (id, text, status, phase, notes) = match input {
            TodoInput::Text(text) => (None, text, None, None, None),
            TodoInput::Item {
                id,
                text,
                status,
                phase,
                notes,
            } => (id, text, status, phase, notes),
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
        let phase = phase.filter(|phase| !phase.trim().is_empty());
        let notes = notes
            .or_else(|| previous.iter().find(|item| item.id == id)?.notes.clone())
            .filter(|notes| !notes.trim().is_empty());
        items.push(TodoItem {
            id,
            text,
            status,
            phase,
            notes,
        });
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

impl TodoItem {
    pub fn text_with_notes(&self) -> String {
        match &self.notes {
            Some(notes) => format!("{} · {notes}", self.text),
            None => self.text.clone(),
        }
    }
}

/// One line per item: `id. [status] text`, with `(phase)` before the text
/// when the item has a phase.
#[cfg(feature = "local")]
pub(crate) fn list(items: &[TodoItem]) -> String {
    items
        .iter()
        .map(|item| {
            let text = item.text_with_notes();
            match &item.phase {
                Some(phase) => format!("{}. [{}] ({phase}) {text}\n", item.id, item.status),
                None => format!("{}. [{}] {text}\n", item.id, item.status),
            }
        })
        .collect()
}

#[cfg(feature = "local")]
pub(crate) fn parse_items(payload: &Value) -> Result<Vec<TodoItem>> {
    Ok(serde_json::from_value(payload["items"].clone())?)
}
