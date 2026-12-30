//! Measure one catalog route or ACP profile without creating a Praxis conversation.
use super::types::{FingerprintAction, FingerprintEvent as Event, FingerprintMatch};
use crate::acp_client::{AcpEvent, AcpPermissionReply, AcpSessionHandle, AcpStopReason};
use crate::{Result, cancel::Cancellation, config, daemon::Service, provider::chat::Chat};
use lmfpd::{Challenge, Detector, LoadOptions, Output};
use serde_json::json;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

fn library(svc: &Service, refresh: bool) -> Result<Detector> {
    let dir = svc.state.join("lmfpd");
    let cache = dir.join("data.bin");
    let mut options = LoadOptions {
        cache: cache.clone(),
        ..Default::default()
    };
    if let Ok(source) = std::env::var("PRAXIS_FINGERPRINT_SOURCE") {
        if !source.starts_with("https://") {
            return Err("PRAXIS_FINGERPRINT_SOURCE 必须是 HTTPS 目录".into());
        }
        options.sources = vec![format!("{}/", source.trim_end_matches('/'))];
    }
    if !refresh {
        return Ok(Detector::load(&options)?);
    }
    // A zero TTL returns stale data immediately. Explicit updates wait for the new bank.
    std::fs::create_dir_all(&dir)?;
    let staging = tempfile::tempdir_in(&dir)?;
    options.cache = staging.path().join("data.bin");
    let detector = Detector::load(&options)?;
    std::fs::rename(&options.cache, cache)?;
    Ok(detector)
}

struct Reply {
    text: String,
    model: Option<String>,
    tokens: Option<u64>,
    truncated: bool,
}

fn native(svc: &Service, model: &str) -> Result<Chat> {
    let path = config::global_config_path(svc.settings.config.as_deref())?;
    let (catalog, _) = config::ModelCatalog::load(&path.with_file_name("models.json"), &svc.state)?;
    let mut fixed = config::SessionConfig::default();
    crate::agent::select_model_config(&mut fixed, &catalog, model)?;
    let runtime = catalog.runtime(&fixed.model)?;
    let route = crate::agent::prepare_runtime(runtime, &uuid::Uuid::new_v4().to_string());
    Chat::new(route, None)
}

async fn acp_prompt(
    handle: &AcpSessionHandle,
    model: Option<&str>,
    prompt: String,
) -> Result<Reply> {
    if let Some(value) = model {
        let options = handle.config_options();
        let opt = crate::daemon::acp_model_option(&options, "model", &["model"])
            .ok_or("ACP 未提供模型选项")?;
        if value != opt.current_value {
            if !opt.options.iter().any(|o| o.value == value) {
                return Err("所选 ACP 模型已不可用".into());
            }
            handle
                .set_config_option(opt.id.clone(), value.to_owned())
                .await?;
            if handle.current_model().as_deref() != Some(value) {
                return Err("ACP 未切换到所选模型".into());
            }
        }
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_stop, stopped) = oneshot::channel();
    let read = async {
        let mut text = String::new();
        while let Some(event) = rx.recv().await {
            match event {
                AcpEvent::TextDelta(delta) => text.push_str(&delta),
                AcpEvent::Permission(req) => {
                    let _ = req.respond.send(AcpPermissionReply::Cancelled);
                    return Err("ACP 请求了工具权限，已终止本次采样".into());
                }
                AcpEvent::ToolCall(_) => {
                    return Err("ACP 调用了工具，无法用工具输出判断模型指纹".into());
                }
                AcpEvent::Disconnected(reason) => return Err(reason.into()),
                _ => {}
            }
        }
        Ok::<_, Box<dyn std::error::Error>>(text)
    };
    let ask = async { Ok(handle.prompt(prompt, Vec::new(), tx, stopped).await?) };
    let (text, (stop, usage)) = tokio::try_join!(read, ask)?;
    if !matches!(stop, AcpStopReason::EndTurn | AcpStopReason::MaxTokens) {
        return Err(format!("ACP 未正常完成采样 ({stop:?})").into());
    }
    Ok(Reply {
        text,
        model: handle.current_model(),
        truncated: stop == AcpStopReason::MaxTokens,
        tokens: usage.and_then(|u| Some(u.input_tokens? + u.output_tokens?)),
    })
}

// Both discovery and each sample use an empty directory and a fresh session/new.
async fn with_acp<T>(
    svc: &Service,
    profile: &str,
    cancel: &Cancellation,
    action: impl AsyncFnOnce(&AcpSessionHandle) -> Result<T>,
) -> Result<T> {
    let dir = tempfile::Builder::new()
        .prefix("praxis-fingerprint-")
        .tempdir()?;
    let mut spec = svc
        .agents()
        .resolve_acp_launch(profile, dir.path().canonicalize()?)?;
    spec.inject_mcp = false;
    spec.http_mcp_servers.clear();
    let handle = AcpSessionHandle::connect_with_services(
        spec,
        None,
        Some(cancel.clone()),
        std::sync::Arc::new(|| None),
    )
    .await?;
    let result = tokio::select! {
        _ = cancel.cancelled() => Err(cancel.reason().into()),
        result = action(&handle) => result,
    };
    handle.close().await;
    result
}

pub(super) fn run(
    svc: &Service,
    action: FingerprintAction,
    cancel: &Cancellation,
    send: impl Fn(Event) -> Result<()>,
) -> Result<()> {
    use FingerprintAction::*;
    let rt = tokio::runtime::Handle::current();
    let quick = match &action {
        AcpModels { profile } => {
            let event = rt.block_on(with_acp(svc, profile, cancel, async |handle| {
                let options = handle.config_options();
                let opt = crate::daemon::acp_model_option(&options, "model", &["model"]);
                let models = opt
                    .into_iter()
                    .flat_map(|o| &o.options)
                    .map(|o| (o.value.clone(), o.name.clone()))
                    .collect();
                Ok(Event::AcpModels {
                    current: handle.current_model(),
                    models,
                })
            }))?;
            return send(event);
        }
        Update => {
            return send(Event::Library {
                built_at: library(svc, true)?.built_at().to_owned(),
            });
        }
        Detect { quick, .. } | Acp { quick, .. } => *quick,
    };
    let detector = library(svc, false)?;
    send(Event::Library {
        built_at: detector.built_at().to_owned(),
    })?;
    let mut outputs = Vec::new();
    for Challenge {
        id,
        prompt,
        expected_count,
    } in lmfpd::generate_challenges(if quick { 1 } else { 3 })?
    {
        cancel.check()?;
        let start = Instant::now();
        let (sample, _) = cancel.follow_with_deadline(Some(start + Duration::from_secs(180)));
        let reply = match &action {
            Detect { model, .. } => {
                let mut chat = native(svc, model)?;
                chat.set_cancellation(sample);
                let response = chat.probe_once(json!({
                    "instructions":"", "input":[{"role":"user", "content":prompt}],
                    "tools":[], "store":false, "stream":true, "max_output_tokens":8192, "turn_id": id,
                }))?;
                Reply {
                    text: praxis_core::turn::final_text(&response.output),
                    model: Some(model.clone()),
                    tokens: response.usage.map(|u| u.input_tokens + u.output_tokens),
                    truncated: response.output_limit,
                }
            }
            Acp { profile, model, .. } => {
                rt.block_on(with_acp(svc, profile, &sample, async |handle| {
                    acp_prompt(handle, model.as_deref(), prompt).await
                }))?
            }
            _ => unreachable!(),
        };
        send(Event::Sample {
            expected: expected_count,
            model: reply.model,
            received: lmfpd::parse_numbers(&reply.text).len(),
            elapsed_ms: start.elapsed().as_millis() as u64,
            tokens: reply.tokens,
            truncated: reply.truncated,
        })?;
        outputs.push(Output {
            text: reply.text,
            expected_count,
        });
    }
    cancel.check()?;
    let result = detector.analyze(&outputs, false)?;
    send(Event::Result {
        used: result.used_outputs,
        decision: match result.decision {
            lmfpd::Decision::Scored => "scored",
            lmfpd::Decision::Partial => "partial",
            lmfpd::Decision::Unscorable => "unscorable",
            lmfpd::Decision::NotModel => "not_model",
        }
        .into(),
        matches: result
            .results
            .into_iter()
            .take(5)
            .map(|r| FingerprintMatch {
                model: r.model,
                name: r.display_name,
                family: r.family_name,
                score: r.score,
                probability: r.probability,
            })
            .collect(),
    })
}
