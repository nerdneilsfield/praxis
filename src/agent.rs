use crate::{Provider, Result, history::History, runtime};
use serde_json::{Value, json};
use std::path::Path;

pub fn run_turn(
    model: &mut impl Provider,
    workspace: &Path,
    state: &Path,
    prompt: &str,
) -> Result<String> {
    let mut history = History::start(workspace, state)?;
    let user = json!({"role":"user","content":prompt});
    history.event("user_message", &user)?;
    let mut input = vec![user];
    let mut execution = 0;
    loop {
        let items = model.respond(json!({
            "input":input,"store":false,"stream":true,"tool_choice":"auto",
            "tools":[{"type":"function","name":"execute","parameters":{
                "type":"object","properties":{"code":{"type":"string"}},
                "required":["code"],"additionalProperties":false
            }}]
        }))?;
        history.event("model_output", &json!(items))?;
        input.extend_from_slice(&items);
        let mut called = false;
        for call in items.iter().filter(|i| i["type"] == "function_call") {
            if call["name"] != "execute" {
                return Err("unknown function".into());
            }
            let call_id = call["call_id"].as_str().ok_or("missing call_id")?;
            let args: Value =
                serde_json::from_str(call["arguments"].as_str().ok_or("missing arguments")?)?;
            let code = args["code"].as_str().ok_or("missing code")?;
            called = true;
            execution += 1;
            let mut event = json!({"execution_id":format!("e{execution}"),"call_id":call_id});
            history.event("execution_started", &event)?;
            let result = runtime::execute(&history, code);
            match &result {
                Ok(value) => event["output"] = Value::String(value.to_string()),
                Err(error) => event["error"] = Value::String(error.to_string()),
            }
            history.event("execution_finished", &event)?;
            result?;
            input.push(
                json!({"type":"function_call_output","call_id":call_id,"output":event["output"]}),
            );
        }
        if called {
            continue;
        }
        let text: String = items
            .iter()
            .filter(|i| i["type"] == "message" && i["role"] == "assistant")
            .filter_map(|i| i["content"].as_array())
            .flatten()
            .filter(|c| c["type"] == "output_text")
            .filter_map(|c| c["text"].as_str())
            .collect();
        if text.is_empty() {
            return Err("response has no final text or tool calls".into());
        }
        history.event("turn_finished", &json!({"text":text}))?;
        return Ok(text);
    }
}
