//! Decisions for one native turn. The caller owns effects and supplies cancellation at each dispatch.
pub(crate) mod budget;

use crate::Result;
use serde_json::Value;
use std::collections::HashMap;

/// The final text of a response, taken from its assistant messages.
pub(super) fn final_text(items: &[Value]) -> String {
    items
        .iter()
        .filter(|i| {
            i["type"] == "message" && i["role"] == "assistant" && i["phase"] != "commentary"
        })
        .filter_map(|i| i["content"].as_array())
        .flatten()
        .filter(|c| c["type"] == "output_text")
        .filter_map(|c| c["text"].as_str())
        .collect()
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Execute {
    #[serde(alias = "code")]
    pub command: String,
    #[serde(default)]
    pub reset: bool,
    #[serde(skip)]
    pub python: bool,
    pub timeout_ms: Option<u64>,
    /// Run once outside the sandbox, after the user approves.
    #[serde(default)]
    pub escalate: bool,
    #[serde(default)]
    pub justification: String,
    #[serde(skip)]
    pub context: Value,
    #[serde(skip)]
    pub context_status: Value,
    #[serde(skip)]
    pub operations: Vec<Value>,
}

pub(super) enum PlannedCall {
    Execute {
        call_id: String,
        program: Execute,
    },
    Reject {
        call_id: String,
        name: String,
        error: String,
        serializable: bool,
    },
}

fn deduplicate_calls(output: Vec<Value>, seen: &mut HashMap<String, Value>) -> Result<Vec<Value>> {
    let mut items: Vec<Value> = Vec::with_capacity(output.len());
    for item in output {
        if item["type"] == "function_call"
            && let Some(id) = item["call_id"].as_str().filter(|id| !id.is_empty())
        {
            if let Some(first) = seen.get(id) {
                if first.get("name") != item.get("name")
                    || first.get("arguments") != item.get("arguments")
                {
                    return Err(format!("conflicting function calls for call_id `{id}`").into());
                }
                continue;
            }
            seen.insert(id.to_owned(), item.clone());
        }
        items.push(item);
    }
    Ok(items)
}

pub(super) fn call_serializable(item: &Value) -> bool {
    item["call_id"].as_str().is_some_and(|id| !id.is_empty())
        && item["arguments"]
            .as_str()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .is_some_and(|value| value.is_object())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Recovery {
    Summary,
    FoldAndSummarize,
    Emergency,
}

#[derive(Default)]
pub(super) struct Turn {
    last_recovery: Option<Recovery>,
    pending: std::vec::IntoIter<PlannedCall>,
    had_calls: bool,
    continuation_calls: HashMap<String, Value>,
    continued_text: String,
    empty_replies: u8,
    ran_tool: bool,
    tool_timed_out: bool,
    checked_children: bool,
    checked_todos: bool,
}

pub(super) enum Next {
    Continue,
    Retry(&'static str),
    Finish { text: String, check_work: bool },
}

impl Turn {
    // A failed intervention advances immediately. If a retry overflows again,
    // resume at the next stage without replaying any previous tools.
    pub(super) fn recover(&mut self) -> Option<Recovery> {
        let next = match self.last_recovery {
            None => Recovery::Summary,
            Some(Recovery::Summary) => Recovery::FoldAndSummarize,
            Some(Recovery::FoldAndSummarize) => Recovery::Emergency,
            Some(Recovery::Emergency) => return None,
        };
        self.last_recovery = Some(next);
        Some(next)
    }

    pub(super) fn receive(&mut self, output: Vec<Value>, output_limit: bool) -> Result<Vec<Value>> {
        self.last_recovery = None;
        let items = deduplicate_calls(output, &mut self.continuation_calls)?;
        // Only a continuation can replay calls already paired with results.
        if !output_limit {
            self.continuation_calls.clear();
        }
        Ok(items)
    }

    pub(super) fn plan(&mut self, items: &[Value]) {
        let mut planned = Vec::new();
        for call in items.iter().filter(|i| i["type"] == "function_call") {
            let call_id = call["call_id"].as_str().unwrap_or_default().to_owned();
            let name = call["name"].as_str().unwrap_or_default();
            let serializable = call_serializable(call);
            if call_id.is_empty() {
                planned.push(PlannedCall::Reject {
                    call_id,
                    name: name.to_owned(),
                    error: "missing or empty call_id".into(),
                    serializable: false,
                });
                continue;
            }
            if name != "shell" && name != "python" {
                planned.push(PlannedCall::Reject {
                    call_id,
                    name: name.to_owned(),
                    error: format!("unknown function `{name}`; available functions: shell, python"),
                    serializable,
                });
                continue;
            }
            let Some(raw_args) = call["arguments"].as_str() else {
                planned.push(PlannedCall::Reject {
                    call_id,
                    name: name.to_owned(),
                    error: "missing arguments".into(),
                    serializable: false,
                });
                continue;
            };
            match serde_json::from_str::<Execute>(raw_args) {
                Ok(mut args) => {
                    args.python = name == "python";
                    planned.push(PlannedCall::Execute {
                        call_id,
                        program: args,
                    });
                }
                Err(error) => {
                    planned.push(PlannedCall::Reject {
                        call_id,
                        name: name.to_owned(),
                        error: format!("invalid arguments for `{name}`: {error}"),
                        serializable,
                    });
                }
            }
        }

        self.had_calls = !planned.is_empty();
        if self.had_calls {
            self.tool_timed_out = false;
        }
        self.pending = planned.into_iter();
    }

    pub(super) fn next_call(&mut self, cancelled: bool) -> Result<Option<PlannedCall>> {
        if cancelled && !self.pending.as_slice().is_empty() {
            return Err("turn cancelled".into());
        }
        Ok(self.pending.next())
    }

    pub(super) fn tool_finished(&mut self, timed_out: bool) {
        self.tool_timed_out |= timed_out;
    }

    pub(super) fn advance(&mut self, items: &[Value], output_limit: bool) -> Result<Next> {
        let had_calls = self.had_calls;
        let text = final_text(items);
        // Earlier unphased text cannot finish a response that ends in progress.
        let phase = items
            .iter()
            .rfind(|item| item["type"] == "message" && item["role"] == "assistant")
            .and_then(|item| item["phase"].as_str());
        let ends_in_progress = phase == Some("commentary");
        let has_text = !ends_in_progress && !text.trim().is_empty();

        if had_calls || has_text {
            self.empty_replies = 0;
        } else {
            self.empty_replies += 1;
            if self.empty_replies >= 3 {
                return Err("model returned empty responses repeatedly".into());
            }
        }
        if had_calls {
            self.continued_text.clear();
            self.ran_tool = true;
            return Ok(Next::Continue);
        }
        if output_limit {
            if has_text {
                self.continued_text.push_str(&text);
            }
            return Ok(Next::Continue);
        }
        if !has_text {
            return Ok(Next::Retry(if ends_in_progress {
                "Continue the requested work after your progress update. Use tools as needed or give the final answer when done."
            } else {
                "Your previous response contained neither text nor tool calls. Respond with text or call a tool."
            }));
        }
        let check_work = phase.is_none() && self.continued_text.is_empty() && self.ran_tool;
        let text = if self.continued_text.is_empty() {
            text
        } else {
            self.continued_text.push_str(&text);
            std::mem::take(&mut self.continued_text)
        };
        Ok(Next::Finish { text, check_work })
    }

    pub(super) fn empty_attempt(&self) -> Option<u8> {
        (self.empty_replies > 0).then_some(self.empty_replies)
    }

    pub(super) fn check_children(&mut self, running: impl FnOnce() -> bool) -> bool {
        if self.checked_children || self.tool_timed_out || !running() {
            return false;
        }
        self.checked_children = true;
        true
    }

    pub(super) fn check_todos(
        &mut self,
        load: impl FnOnce() -> Result<Option<String>>,
    ) -> Result<Option<String>> {
        if self.checked_todos {
            return Ok(None);
        }
        let todos = load()?;
        self.checked_todos = todos.is_some();
        Ok(todos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::{self, PromptItem};
    use serde_json::json;

    fn call(id: &str) -> Value {
        json!({"type":"function_call", "call_id":id, "name":"shell", "arguments":r#"{"command":"echo ok"}"#})
    }

    fn text(s: &str) -> Value {
        json!({"type":"message", "role":"assistant", "content":[{"type":"output_text", "text":s}]})
    }

    #[test]
    fn scripted_turn_keeps_tool_result_across_compaction_and_replay() -> Result<()> {
        let mut turn = Turn::default();
        let mut input = vec![
            PromptItem::event(text("old"), 1, "old".into()),
            PromptItem::event(json!({"role":"user","content":"go"}), 2, "now".into()),
        ];
        let mut script = [
            (vec![call("a")], true),
            (vec![call("a"), text("all ")], true),
            (vec![text("done")], false),
        ]
        .into_iter();
        let mut runs = 0;
        let answer = loop {
            let (reply, limited) = script.next().expect("unexpected model request");
            let items = turn.receive(reply, limited)?;
            turn.plan(&items);
            input.extend(
                items
                    .iter()
                    .cloned()
                    .map(|v| PromptItem::event(v, 3, "now".into())),
            );
            while let Some(call) = turn.next_call(false)? {
                let PlannedCall::Execute { call_id, program } = call else {
                    panic!("valid tool rejected")
                };
                assert_eq!(program.command, "echo ok");
                runs += 1;
                input.push(PromptItem::event(
                    json!({"type":"function_call_output","call_id":call_id,"output":"ok"}),
                    4,
                    "now".into(),
                ));
                turn.tool_finished(false);
            }
            match turn.advance(&items, limited)? {
                Next::Continue if script.len() == 2 => {
                    assert_eq!(turn.recover(), Some(Recovery::Summary));
                    assert_eq!(checkpoint::older_output_boundary(&input, "now", 0), None);
                    let (settled, before, tail) = checkpoint::open_turn(&input, "now").unwrap();
                    assert_eq!(settled.len(), 1);
                    let (from, to) = checkpoint::source_range(&input, &before);
                    input = checkpoint::compacted_input(
                        checkpoint::summary_item("handoff".into(), 5, from, to),
                        vec![],
                        tail,
                    );
                    assert_eq!(input[2].value["call_id"], "a");
                    assert_eq!(input[3].value["output"], "ok");
                }
                Next::Continue => {}
                Next::Finish { text, .. } => break text,
                Next::Retry(_) => panic!("unexpected retry"),
            }
        };
        assert_eq!(runs, 1);
        assert_eq!(answer, "all done");
        Ok(())
    }

    #[test]
    fn cancellation_leaves_undispatched_calls_pending() -> Result<()> {
        let mut turn = Turn::default();
        let items = turn.receive(vec![call("a"), call("b")], false)?;
        turn.plan(&items);
        assert!(
            matches!(turn.next_call(false)?,Some(PlannedCall::Execute{call_id,..}) if call_id=="a")
        );
        turn.tool_finished(false);
        assert!(turn.next_call(true).is_err());
        assert!(
            matches!(turn.pending.as_slice(),[PlannedCall::Execute{call_id,..}] if call_id=="b")
        );
        Ok(())
    }
}
