use crate::{Provider, Result, config::SessionConfig};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};

const CONTEXT_LENGTH_EXCEEDED: &str = "context_length_exceeded";

pub struct Responses {
    client: reqwest::blocking::Client,
    url: reqwest::Url,
    model: String,
    authorization: Option<reqwest::header::HeaderValue>,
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
        let client = reqwest::blocking::Client::builder()
            // A model can spend more than 30 seconds reasoning between SSE frames.
            .connect_timeout(std::time::Duration::from_secs(30))
            .timeout(None)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            client,
            url,
            model,
            authorization,
        })
    }
}

impl Provider for Responses {
    fn respond(&mut self, mut request: Value) -> Result<Vec<Value>> {
        request["model"] = Value::String(self.model.clone());
        let mut post = self.client.post(self.url.clone()).json(&request);
        if let Some(authorization) = &self.authorization {
            post = post.header(reqwest::header::AUTHORIZATION, authorization.clone());
        }
        let response = post.send()?;
        let status = response.status();
        if !status.is_success() {
            let mut body = String::new();
            let _ = response.take(1 << 16).read_to_string(&mut body);
            return Err(failure(
                &format!("model endpoint returned HTTP {}", status.as_u16()),
                &body,
            ));
        }
        let mut reader = BufReader::new(response);
        let mut event = String::new();
        let mut data = String::new();
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                return Err("model stream ended before response.completed".into());
            }
            let text = line.strip_suffix('\n').unwrap_or(&line);
            let text = text.strip_suffix('\r').unwrap_or(text);
            if text.is_empty() {
                if !data.is_empty()
                    && let Some(output) = dispatch(&event, &data)?
                {
                    return Ok(output);
                }
                event.clear();
                data.clear();
                continue;
            }
            if text.starts_with(':') {
                continue;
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
        }
    }
}

/// Handle one event that was terminated by an empty line.
fn dispatch(event: &str, data: &str) -> Result<Option<Vec<Value>>> {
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
