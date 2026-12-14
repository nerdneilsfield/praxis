use praxis::{
    Provider, ProviderResponse, Result, Session,
    config::{Config, Options},
};

use serde_json::{Value, json};
use std::fs;

struct Fixture {
    replies: std::vec::IntoIter<Value>,
    requests: Vec<Value>,
}
impl Provider for Fixture {
    fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
        self.requests.push(request);
        let output = self
            .replies
            .next()
            .ok_or("scripted model replies exhausted")?["output"]
            .as_array()
            .unwrap()
            .clone();
        Ok(output.into())
    }
}

fn run_turn(
    model: &mut impl Provider,
    workspace: &std::path::Path,
    state: &std::path::Path,
    prompt: &str,
) -> Result<String> {
    fs::create_dir_all(state)?;
    let config_path = state.join("config.toml");
    fs::write(
        &config_path,
        "[execution]\nenv_exclude=['CARGO_PKG_*']\nresult_bytes=1024\n",
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace.to_path_buf()),
        config: Some(config_path),
        state_dir: Some(state.to_path_buf()),
        ..Default::default()
    })?;
    Session::create(&config)?.turn(model, prompt)
}

#[test]
fn native_shell_turn() -> Result<()> {
    let root = tempfile::tempdir()?;
    let commands = [
        "printf ran$CARGO_PKG_NAME > result; cat result; exit 7",
        "praxis process start 'printf hello$CARGO_PKG_NAME' > task; cat task",
        "praxis process read $(cut -d '\"' -f4 task)",
        "praxis output lines $(cut -d '\"' -f4 task) --contains hello",
        "praxis session context",
        "printf '%02048d' 1",
    ];
    let mut replies = Vec::new();
    for (index, cmd) in commands.iter().enumerate() {
        let command = cmd.replace("praxis ", &format!("'{}' ", env!("CARGO_BIN_EXE_praxis")));
        replies.push(json!({"output":[{
            "type":"function_call", "name":"shell", "call_id":index.to_string(),
            "arguments":json!({"command":command}).to_string()
        }]}));
    }
    replies.push(json!({"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}]}));
    let mut model = Fixture {
        requests: vec![],
        replies: replies.into_iter(),
    };
    assert_eq!(
        run_turn(&mut model, root.path(), &root.path().join("state"), "start")?,
        "done"
    );
    let outputs: Vec<Value> = model.requests.last().unwrap()["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["output"].as_str())
        .map(serde_json::from_str)
        .collect::<serde_json::Result<_>>()?;
    assert_eq!(outputs[0]["exitCode"], 7);
    assert_eq!(outputs[0]["output"], "ran");
    let read = |idx: usize| {
        serde_json::from_str::<Value>(outputs[idx]["output"].as_str().unwrap()).unwrap()
    };
    assert_eq!(read(1)["taskId"], read(1)["outputId"]);
    assert_eq!(read(2)["text"], "hello");
    assert!(read(3).to_string().contains("hello"));
    assert!(read(4)["meter"].as_str().unwrap().contains("context"));
    assert_eq!(outputs[5]["truncated"], true);
    assert_eq!(outputs[5]["output"].as_str().unwrap().len(), 1024);
    Ok(())
}
