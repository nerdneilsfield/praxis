use crate::{Provider, Result, cancel::Cancellation, config::SessionConfig};
use serde_json::Value;
use std::time::Duration;
use tokio::runtime::Runtime;

const CONTEXT_LENGTH_EXCEEDED: &str = "context_length_exceeded";
const CANCEL_POLL: Duration = Duration::from_millis(25);

type DeltaSink = Box<dyn FnMut(&str) + Send>;

pub struct Responses {
    client: reqwest::Client,
    url: reqwest::Url,
    model: String,
    authorization: Option<reqwest::header::HeaderValue>,
    cancellation: Cancellation,
    delta: Option<DeltaSink>,
    runtime: Runtime,
}

impl Responses {
    pub fn new(config: &SessionConfig) -> Result<Self> {
        let model = config
            .model
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or("model is not configured; set --model, PRAXIS_MODEL or model.name")?
            .to_owned();
        let base = config
            .model
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .ok_or("model.base_url is not configured; set --base-url, PRAXIS_BASE_URL or model.base_url")?;
        let mut url = reqwest::Url::parse(base).map_err(|_| "model.base_url is not a valid URL")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(
                "model.base_url must be an http or https URL without user info, query or fragment"
                    .into(),
            );
        }
        let path = format!("{}/responses", url.path().trim_end_matches('/'));
        url.set_path(&path);
        let authorization = if config.model.api_key_env.is_empty() {
            None
        } else {
            let key = std::env::var(&config.model.api_key_env)
                .ok()
                .filter(|key| !key.is_empty())
                .ok_or_else(|| {
                    format!(
                        "environment variable {} is not set or empty",
                        config.model.api_key_env
                    )
                })?;
            Some(
                reqwest::header::HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| {
                    format!(
                        "the value of {} is not a valid HTTP header value",
                        config.model.api_key_env
                    )
                })?,
            )
        };
        let client = reqwest::Client::builder()
            // A model can spend more than 30 seconds reasoning between SSE frames.
            .connect_timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(Self {
            client,
            url,
            model,
            authorization,
            cancellation: Cancellation::new(),
            delta: None,
            runtime,
        })
    }

    pub(crate) fn set_cancellation(&mut self, cancellation: Cancellation) {
        self.cancellation = cancellation;
    }

    pub(crate) fn set_delta_sink(&mut self, sink: DeltaSink) {
        self.delta = Some(sink);
    }
}

impl Provider for Responses {
    fn respond(&mut self, mut request: Value) -> Result<Vec<Value>> {
        request["model"] = Value::String(self.model.clone());
        let Self {
            client,
            url,
            model: _,
            authorization,
            cancellation,
            delta,
            runtime,
        } = self;
        let mut exchange = Box::pin(exchange(
            client,
            url,
            authorization.as_ref(),
            cancellation,
            delta.as_mut(),
            request,
        ));
        runtime.block_on(async {
            loop {
                match tokio::time::timeout(CANCEL_POLL, &mut exchange).await {
                    Ok(result) => return result,
                    Err(_) if cancellation.is_cancelled() => {
                        return Err("turn cancelled".into());
                    }
                    Err(_) => {}
                }
            }
        })
    }
}

async fn exchange(
    client: &reqwest::Client,
    url: &reqwest::Url,
    authorization: Option<&reqwest::header::HeaderValue>,
    cancellation: &Cancellation,
    mut delta: Option<&mut DeltaSink>,
    request: Value,
) -> Result<Vec<Value>> {
    let mut post = client.post(url.clone()).json(&request);
    if let Some(authorization) = authorization {
        post = post.header(reqwest::header::AUTHORIZATION, authorization);
    }
    let mut response = post.send().await?;
    let status = response.status();
    if !status.is_success() {
        let mut body = Vec::new();
        while body.len() < 1 << 16 {
            let Some(chunk) = response.chunk().await? else {
                break;
            };
            body.extend_from_slice(&chunk);
        }
        return Err(failure(
            &format!("model endpoint returned HTTP {}", status.as_u16()),
            &String::from_utf8_lossy(&body),
        ));
    }
    let mut pending = Vec::new();
    let mut event = String::new();
    let mut data = String::new();
    while let Some(chunk) = response.chunk().await? {
        cancellation.check()?;
        pending.extend_from_slice(&chunk);
        while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
            let line = pending.drain(..=end).collect::<Vec<_>>();
            if let Some(output) = handle_line(&line[..end], &mut event, &mut data, &mut delta)? {
                return Ok(output);
            }
        }
    }
    Err("model stream ended before response.completed".into())
}

fn handle_line(
    line: &[u8],
    event: &mut String,
    data: &mut String,
    delta: &mut Option<&mut DeltaSink>,
) -> Result<Option<Vec<Value>>> {
    let text = std::str::from_utf8(line)?;
    let text = text.strip_suffix('\r').unwrap_or(text);
    if text.is_empty() {
        let output = if data.is_empty() {
            None
        } else {
            dispatch(event, data, delta)?
        };
        event.clear();
        data.clear();
        return Ok(output);
    }
    if text.starts_with(':') {
        return Ok(None);
    }
    let (field, value) = match text.split_once(':') {
        Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
        None => (text, ""),
    };
    match field {
        "data" => {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value);
        }
        "event" => {
            event.clear();
            event.push_str(value);
        }
        _ => {}
    }
    Ok(None)
}

/// Handle one event that was terminated by an empty line.
fn dispatch(
    event: &str,
    data: &str,
    delta: &mut Option<&mut DeltaSink>,
) -> Result<Option<Vec<Value>>> {
    if data.trim() == "[DONE]" {
        return Err("model stream ended before response.completed".into());
    }
    let value: Value = serde_json::from_str(data).map_err(|_| "invalid JSON in model stream")?;
    let kind = match (value.get("type").and_then(Value::as_str), event) {
        (Some(kind), event) if event.is_empty() || event == kind => kind,
        (Some(_), _) => return Err("model stream event name and data type disagree".into()),
        (None, "") => return Ok(None),
        (None, event) => event,
    };
    match kind {
        "response.output_text.delta" => {
            if let Some(sink) = delta
                && let Some(text) = value["delta"].as_str()
            {
                sink(text);
            }
            Ok(None)
        }
        "response.completed" => {
            let response = &value["response"];
            match response.get("status").and_then(Value::as_str) {
                None | Some("completed") => {}
                Some(_) => {
                    return Err(failure("model response did not complete", data));
                }
            }
            let output = response["output"]
                .as_array()
                .ok_or("model response.completed has no output array")?;
            Ok(Some(output.clone()))
        }
        "response.failed" => Err(failure("model response failed", data)),
        "response.incomplete" => Err(failure("model response ended incomplete", data)),
        "error" => Err(failure("model stream reported an error", data)),
        _ => Ok(None),
    }
}

/// Build an error that never echoes the raw payload.
fn failure(summary: &str, raw: &str) -> Box<dyn std::error::Error> {
    if raw.contains(CONTEXT_LENGTH_EXCEEDED) {
        format!(
            "{summary}: the model context window is full ({CONTEXT_LENGTH_EXCEEDED}); start a new session"
        )
        .into()
    } else {
        summary.to_owned().into()
    }
}
