use criterion::{Criterion, criterion_group, criterion_main};
use praxis::{
    Provider, ProviderResponse, Result, Session,
    config::{Config, Options},
};
use serde_json::{Value, json};
use std::{fs, hint::black_box};

const TURNS: usize = 512;

struct Reply;

impl Provider for Reply {
    fn respond(&mut self, _request: Value) -> Result<ProviderResponse> {
        Ok(vec![json!({
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "benchmark reply"}]
        })]
        .into())
    }
}

fn long_session() -> (Config, String, tempfile::TempDir) {
    let temporary = tempfile::tempdir().unwrap();
    let workspace = temporary.path().join("workspace");
    let state = temporary.path().join("state");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(
        temporary.path().join("config.toml"),
        "[model]\nname='bench'\nbase_url='http://127.0.0.1:9/v1'\napi_key_env=''\n",
    )
    .unwrap();
    let config = Config::load(Options {
        workspace: Some(workspace),
        config: Some(temporary.path().join("config.toml")),
        state_dir: Some(state),
        ..Default::default()
    })
    .unwrap();
    let mut session = Session::create(&config).unwrap();
    let id = session.id().to_owned();
    let mut reply = Reply;
    for _ in 0..TURNS {
        session
            .turn(&mut reply, "continue the long session")
            .unwrap();
    }
    (config, id, temporary)
}

fn resume_and_context(c: &mut Criterion) {
    let (config, id, _temporary) = long_session();
    c.bench_function("session/resume_then_context_stats_512_turns", |b| {
        b.iter(|| {
            let session = Session::resume(&config, black_box(&id)).unwrap();
            let stats = session.context_stats().unwrap();
            black_box(stats.estimated_tokens);
        });
    });
}

criterion_group!(benches, resume_and_context);
criterion_main!(benches);
