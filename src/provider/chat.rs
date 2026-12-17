use crate::{
    Provider, ProviderResponse, Result,
    auth::AuthStore,
    cancel::Cancellation,
    config::{ModelApi, RuntimeModel},
    provider::{Delta, DeltaSink, RetrySink, Usage, runtime_model_url},
};
use backon::{BackoffBuilder, ExponentialBuilder};
use futures_util::StreamExt;
use genai::{
    Client, ModelIden, ServiceTarget,
    adapter::AdapterKind,
    chat::{
        ChatMessage, ChatOptions, ChatRequest, ChatStreamEvent, ContentPart, MessageContent,
        ReasoningEffort, StreamEnd, Tool, ToolCall, ToolChoice, ToolResponse, Usage as GenaiUsage,
    },
    resolver::{AuthData, Endpoint},
};
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tokio::runtime::Runtime;

const CANCEL_POLL: Duration = Duration::from_millis(25);
/// How often one request is sent again after a transient failure.
const RETRIES: usize = 4;
/// The longest the retries of one request wait in all. A server that asks
/// for more is not waited for.
const RETRY_WAIT: Duration = Duration::from_secs(60);

pub struct Chat {
    client: Client,
    target: ServiceTarget,
    effort: Option<String>,
    max_tokens: usize,
    headers: BTreeMap<String, String>,
    api: ModelApi,
    oauth: Option<(AuthStore, String)>,
    cancellation: Cancellation,
    delta: Option<DeltaSink>,
    retry: Option<RetrySink>,
    runtime: Runtime,
}

impl Chat {
    pub fn new(mut config: RuntimeModel, effort: Option<String>) -> Result<Self> {
        let target = destination(&mut config)?;
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            client: Client::builder().with_reqwest(http).build()?,
            target,
            effort,
            max_tokens: config.max_tokens,
            headers: config.headers,
            api: config.api,
            oauth: config.oauth,
            cancellation: Cancellation::new(),
            delta: None,
            retry: None,
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?,
        })
    }

    pub(crate) fn set_cancellation(&mut self, cancellation: Cancellation) {
        self.cancellation = cancellation;
    }

    pub(crate) fn set_delta_sink(&mut self, sink: DeltaSink) {
        self.delta = Some(sink);
    }

    pub(crate) fn set_retry_sink(&mut self, sink: RetrySink) {
        self.retry = Some(sink);
    }

    fn apply_model(&mut self, mut config: RuntimeModel, effort: Option<String>) -> Result<()> {
        let target = destination(&mut config)?;
        self.target = target;
        self.effort = effort;
        self.max_tokens = config.max_tokens;
        self.headers = config.headers;
        self.api = config.api;
        self.oauth = config.oauth;
        Ok(())
    }
}

fn destination(config: &mut RuntimeModel) -> Result<ServiceTarget> {
    let kind = match config.api {
        ModelApi::OpenaiResponses => AdapterKind::OpenAIResp,
        ModelApi::OpenaiCompletions => AdapterKind::OpenAI,
        ModelApi::AnthropicMessages => AdapterKind::Anthropic,
        ModelApi::OpenaiCodexResponses => AdapterKind::OpenAIResp,
        ModelApi::GoogleGenerativeAi => AdapterKind::Gemini,
        ModelApi::GoogleInteractions => AdapterKind::GeminiIx,
    };
    let (model, mut url) = runtime_model_url(config)?;
    let api_key = take_auth_headers(&mut config.headers)
        .or_else(|| config.api_key.clone())
        .unwrap_or_default();
    let auth = AuthData::from_single(api_key);
    url.set_path(&format!("{}/", url.path().trim_end_matches('/')));
    Ok(ServiceTarget {
        endpoint: Endpoint::from_owned(url.to_string()),
        auth,
        model: ModelIden::new(kind, model),
    })
}

impl Provider for Chat {
    fn reconfigure(&mut self, config: RuntimeModel, effort: Option<String>) -> Result<()> {
        self.apply_model(config, effort)
    }

    fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
        let turn_id = request["turn_id"].as_str().map(str::to_owned);
        // A request with `"stream": false` (compaction) is not the assistant's answer: nothing streams.
        let quiet = request["stream"] == false;
        let (request, tool_choice) = request_from(request)?;
        let mut options = request_options(self.api, self.max_tokens, self.effort.as_deref())?;
        if let Some(tool_choice) = tool_choice {
            options = options.with_tool_choice(tool_choice);
        }
        let Self {
            client,
            target,
            effort: _,
            max_tokens: _,
            headers,
            api: _,
            oauth,
            cancellation,
            delta,
            retry,
            runtime,
        } = self;
        let headers = expand_turn_headers(headers, turn_id.as_deref());
        let mut exchange = Box::pin(async {
            let mut backoff = ExponentialBuilder::default()
                .with_jitter()
                .with_max_times(RETRIES)
                .build();
            let mut waited = Duration::ZERO;
            let mut attempt = 0;
            loop {
                cancellation.check()?;
                let error = match exchange(
                    client,
                    target.clone(),
                    request.clone(),
                    options.clone(),
                    headers.clone(),
                    oauth.as_ref(),
                    delta.as_mut().filter(|_| !quiet),
                )
                .await
                {
                    Ok(response) => return Ok(response),
                    Err(error) => error,
                };
                let Some(transient) = error.downcast_ref::<Transient>() else {
                    return Err(error);
                };
                let Some(delay) = backoff.next().map(|delay| transient.delay.unwrap_or(delay))
                else {
                    return Err(error);
                };
                if waited + delay > RETRY_WAIT {
                    return Err(error);
                }
                waited += delay;
                attempt += 1;
                if let Some(sink) = retry.as_mut() {
                    sink(
                        turn_id.as_deref().unwrap_or_default(),
                        &json!({
                            "attempt": attempt,
                            "delay_ms": delay.as_millis() as u64,
                            "error": transient.reason,
                        }),
                    )?;
                }
                tokio::time::sleep(delay).await;
            }
        });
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

fn expand_turn_headers(
    headers: &BTreeMap<String, String>,
    turn_id: Option<&str>,
) -> BTreeMap<String, String> {
    headers
        .iter()
        .map(|(name, value)| {
            let value = match turn_id {
                Some(id) if value.contains("{turn_id}") => value.replace("{turn_id}", id),
                _ => value.clone(),
            };
            (name.clone(), value)
        })
        .collect()
}

async fn exchange(
    client: &Client,
    mut target: ServiceTarget,
    request: ChatRequest,
    mut options: ChatOptions,
    mut headers: BTreeMap<String, String>,
    oauth: Option<&(AuthStore, String)>,
    mut delta: Option<&mut DeltaSink>,
) -> Result<ProviderResponse> {
    if let Some((auth, provider)) = oauth {
        let credentials = auth.credentials(provider).await?;
        if matches!(provider.as_str(), "minimax-code" | "minimax-code-global") {
            headers.insert(
                "authorization".into(),
                format!("Bearer {}", credentials.access_token),
            );
            headers.insert("x-mavis-agent-id".into(), "main".into());
            target.auth = AuthData::from_single("praxis");
        } else {
            target.auth = AuthData::from_single(credentials.access_token);
        }
        if let Some(account_id) = credentials.account_id {
            codex_headers(&mut headers, account_id);
        }
    }
    if !headers.is_empty() {
        options = options.with_extra_headers(headers.into_iter().collect::<Vec<_>>());
    }
    // genai reads a cache count of 0 as absent. The raw frames tell a reported 0
    // from a missing field.
    let reported = Arc::new(Mutex::new(ReportedCache::default()));
    let frames = Arc::clone(&reported);
    options = options.with_raw_frame_fn(move |_, frame| {
        if let Some(frame) = frame.json() {
            frames.lock().unwrap().scan(&frame);
        }
    });
    let started = Instant::now();
    let mut response = client
        .exec_chat_stream(target, request, Some(&options))
        .await
        .map_err(|error| failed(error, false))?;
    let mut first_token_ms = None;
    // Once a piece of the reply has been shown, sending the request again
    // would show it twice.
    let mut streamed = false;
    let mut calling = false;
    while let Some(event) = response.stream.next().await {
        match event.map_err(|error| failed(error, streamed))? {
            ChatStreamEvent::Chunk(chunk) => {
                if let Some(sink) = delta.as_deref_mut() {
                    sink(Delta::Text(&chunk.content));
                }
                streamed = true;
                first_token_ms.get_or_insert_with(|| started.elapsed().as_millis() as u64);
            }
            ChatStreamEvent::ReasoningChunk(chunk) => {
                if let Some(sink) = delta.as_deref_mut() {
                    sink(Delta::Reasoning(&chunk.content));
                }
                streamed = true;
                first_token_ms.get_or_insert_with(|| started.elapsed().as_millis() as u64);
            }
            ChatStreamEvent::End(end) => {
                let reported = *reported.lock().unwrap();
                return output(end, first_token_ms, reported);
            }
            ChatStreamEvent::ToolCallChunk(_) => {
                if !calling && let Some(sink) = delta.as_deref_mut() {
                    sink(Delta::ToolCall);
                }
                calling = true;
                first_token_ms.get_or_insert_with(|| started.elapsed().as_millis() as u64);
            }
            ChatStreamEvent::ThoughtSignatureChunk(_) => {
                first_token_ms.get_or_insert_with(|| started.elapsed().as_millis() as u64);
            }
            ChatStreamEvent::Start | ChatStreamEvent::Heartbeat => {}
        }
    }
    Err("model stream ended before completion".into())
}

fn request_options(api: ModelApi, max_tokens: usize, effort: Option<&str>) -> Result<ChatOptions> {
    let mut options = ChatOptions::default()
        .with_capture_content(true)
        .with_capture_tool_calls(true)
        .with_capture_reasoning_content(true)
        .with_capture_usage(true);
    if api != ModelApi::OpenaiCodexResponses {
        options = options.with_max_tokens(u32::try_from(max_tokens)?);
    }
    match effort {
        // The Codex backend takes `disabled`, which genai's ReasoningEffort lacks.
        Some("persistent") if api == ModelApi::OpenaiCodexResponses => {
            options = options.with_extra_body(json!({"reasoning": {"effort": "disabled"}}));
        }
        Some("persistent") => {
            return Err("effort persistent is only available for the openai-codex provider".into());
        }
        Some(effort) => options = options.with_reasoning_effort(reasoning_effort(effort)?),
        None => {}
    }
    Ok(options)
}

fn codex_headers(headers: &mut BTreeMap<String, String>, account_id: String) {
    headers.insert("chatgpt-account-id".to_owned(), account_id);
    headers.insert("originator".to_owned(), "praxis".to_owned());
    headers.insert(
        "OpenAI-Beta".to_owned(),
        "responses=experimental".to_owned(),
    );
}

fn request_from(request: Value) -> Result<(ChatRequest, Option<ToolChoice>)> {
    let instructions = request["instructions"]
        .as_str()
        .ok_or("model request has no instructions")?;
    let input = request["input"]
        .as_array()
        .ok_or("model request has no input array")?;
    let with_meter = |index: usize, mut text: String| {
        if index + 1 == input.len()
            && let Some(meter) = request["meter"].as_str()
        {
            text.push_str("\n\n");
            text.push_str(meter);
        }
        text
    };
    let mut messages = Vec::new();
    let mut index = 0;
    while index < input.len() {
        let item = &input[index];
        if item["role"] == "user" {
            messages.push(user_message(with_meter(index, content_text(item)), item));
            index += 1;
            continue;
        }
        if item["type"] == "function_call_output" {
            let mut responses = Vec::new();
            while index < input.len() && input[index]["type"] == "function_call_output" {
                let output = &input[index];
                responses.push(ToolResponse::new(
                    output["call_id"]
                        .as_str()
                        .ok_or("function_call_output has no call_id")?,
                    with_meter(
                        index,
                        output["output"].as_str().unwrap_or_default().to_owned(),
                    ),
                ));
                index += 1;
            }
            messages.push(ChatMessage::tool(MessageContent::from_tool_responses(
                responses,
            )));
            continue;
        }
        if item["type"] == "message" || item["type"] == "function_call" {
            let mut parts = Vec::new();
            let mut reasoning = Vec::new();
            let mut signatures = Vec::new();
            let mut custom = Vec::new();
            while index < input.len()
                && input[index]["role"] != "user"
                && input[index]["type"] != "function_call_output"
            {
                let item = &input[index];
                if item["type"] == "message" {
                    for part in item["content"].as_array().into_iter().flatten() {
                        if part["type"]
                            .as_str()
                            .is_some_and(|kind| matches!(kind, "output_text" | "text"))
                            && let Some(text) = part["text"].as_str()
                        {
                            parts.push(ContentPart::Text(text.to_owned()));
                        }
                    }
                } else if item["type"] == "function_call" {
                    let arguments = item["arguments"]
                        .as_str()
                        .ok_or("function_call has no arguments")?;
                    let arguments = serde_json::from_str(arguments)
                        .map_err(|_| "function_call arguments are not valid JSON")?;
                    custom.extend(
                        item["custom_content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|part| ContentPart::from_custom(part.clone(), None)),
                    );
                    parts.push(ContentPart::ToolCall(ToolCall {
                        call_id: item["call_id"]
                            .as_str()
                            .ok_or("function_call has no call_id")?
                            .to_owned(),
                        fn_name: item["name"]
                            .as_str()
                            .ok_or("function_call has no name")?
                            .to_owned(),
                        fn_arguments: arguments,
                        thought_signatures: item["thought_signatures"].as_array().map(|values| {
                            values
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        }),
                    }));
                    reasoning.extend(
                        item["reasoning_content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(|text| ContentPart::ReasoningContent(text.to_owned())),
                    );
                    signatures.extend(
                        item["thought_signatures"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(|signature| ContentPart::ThoughtSignature(signature.to_owned())),
                    );
                }
                index += 1;
            }
            parts.extend(custom);
            parts.extend(reasoning);
            parts.extend(signatures);
            if !parts.is_empty() {
                messages.push(ChatMessage::assistant(MessageContent::from_parts(parts)));
            }
            continue;
        }
        index += 1;
    }
    let mut chat = ChatRequest::new(messages).with_system(instructions);
    if let Some(tools) = request["tools"].as_array() {
        chat = chat.with_tools(tools.iter().filter_map(tool_from));
    }
    let tool_choice = match request["tool_choice"].as_str() {
        Some(choice) => Some(match choice {
            "none" => ToolChoice::None,
            "auto" => ToolChoice::Auto,
            "required" => ToolChoice::Required,
            _ => return Err(format!("unsupported tool_choice {choice:?}").into()),
        }),
        None => None,
    };
    Ok((chat, tool_choice))
}

/// A user message; its images follow the text as image parts.
fn user_message(text: String, item: &Value) -> ChatMessage {
    let images = item["images"]
        .as_array()
        .filter(|images| !images.is_empty());
    let Some(images) = images else {
        return ChatMessage::user(text);
    };
    let mut parts = vec![ContentPart::Text(text)];
    parts.extend(images.iter().filter_map(|image| {
        Some(ContentPart::from_binary_base64(
            image["mime"].as_str()?,
            image["data"].as_str()?,
            None,
        ))
    }));
    ChatMessage::user(MessageContent::from_parts(parts))
}

fn content_text(item: &Value) -> String {
    let text = if let Some(text) = item["content"].as_str() {
        text.to_owned()
    } else {
        item["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect()
    };
    let Some(id) = item["from"].as_str() else {
        return text;
    };
    let name = item["from_name"].as_str().unwrap_or("");
    let depth = item["depth"].as_u64().unwrap_or(0);
    let from = if name.is_empty() {
        escape_attr(id)
    } else {
        format!("{} {}", escape_attr(id), escape_attr(name))
    };
    let mut tag = format!("from=\"{from}\" depth=\"{depth}\"");
    if let Some(kind) = item["kind"].as_str() {
        tag.push_str(&format!(" kind=\"{}\"", escape_attr(kind)));
    }
    if let Some(question) = item["question_id"].as_str() {
        tag.push_str(&format!(" question_id=\"{}\"", escape_attr(question)));
    }
    format!(
        "<praxis-message {tag}>{}</praxis-message>",
        escape_body(&text)
    )
}

fn escape_attr(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

fn escape_body(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

fn take_auth_headers(headers: &mut BTreeMap<String, String>) -> Option<String> {
    let authorization = headers.iter().find_map(|(name, value)| {
        name.eq_ignore_ascii_case("authorization")
            .then(|| bearer_token(value))
            .flatten()
    });
    let x_api_key = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("x-api-key"))
        .map(|(_, value)| value.clone());
    if authorization.is_some() || x_api_key.is_some() {
        headers.retain(|name, _| {
            !name.eq_ignore_ascii_case("authorization") && !name.eq_ignore_ascii_case("x-api-key")
        });
    }
    authorization.or(x_api_key)
}

fn bearer_token(value: &str) -> Option<String> {
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim().to_owned())
}

fn tool_from(tool: &Value) -> Option<Tool> {
    let name = tool["name"].as_str()?;
    let mut mapped = Tool::new(name);
    if let Some(description) = tool["description"].as_str() {
        mapped = mapped.with_description(description);
    }
    if let Some(parameters) = tool.get("parameters") {
        mapped = mapped.with_schema(parameters.clone());
    }
    Some(mapped)
}

fn reasoning_effort(effort: &str) -> Result<ReasoningEffort> {
    ReasoningEffort::from_keyword(effort)
        .ok_or_else(|| format!("unknown reasoning effort {effort:?}").into())
}

/// Cache counts the provider put on the wire, 0 included.
#[derive(Clone, Copy, Default)]
struct ReportedCache {
    read: Option<u64>,
    creation: Option<u64>,
}

impl ReportedCache {
    fn scan(&mut self, frame: &Value) {
        let Some(usage) = ["/usage", "/message/usage", "/response/usage"]
            .into_iter()
            .find_map(|path| frame.pointer(path))
        else {
            return;
        };
        let count = |paths: [&str; 3]| {
            paths
                .into_iter()
                .find_map(|path| usage.pointer(path))
                .and_then(Value::as_u64)
        };
        self.read = count([
            "/cache_read_input_tokens",
            "/prompt_tokens_details/cached_tokens",
            "/input_tokens_details/cached_tokens",
        ])
        .or(self.read);
        self.creation = count([
            "/cache_creation_input_tokens",
            "/prompt_tokens_details/cache_write_tokens",
            "/input_tokens_details/cache_write_tokens",
        ])
        .or(self.creation);
    }
}

fn output(
    end: StreamEnd,
    first_token_ms: Option<u64>,
    reported: ReportedCache,
) -> Result<ProviderResponse> {
    let stop = end
        .captured_stop_reason
        .as_ref()
        .ok_or("model stream ended before completion")?;
    let output_limit = matches!(stop.raw(), "max_tokens" | "length" | "max_output_tokens");
    let usage = end
        .captured_usage
        .as_ref()
        .and_then(|usage| map_usage(usage, reported));
    let content = end.captured_content.unwrap_or_default();
    let mut text = String::new();
    let mut reasoning = Vec::new();
    let mut signatures = Vec::new();
    let mut custom = Vec::new();
    let mut calls = Vec::new();
    for part in content {
        match part {
            ContentPart::Text(chunk) => text.push_str(&chunk),
            ContentPart::ReasoningContent(chunk) => reasoning.push(chunk),
            ContentPart::ThoughtSignature(signature) => signatures.push(signature),
            ContentPart::ToolCall(call) => calls.push(call),
            ContentPart::Custom(part) if part.typ() == Some("redacted_thinking") => {
                custom.push(part.data().clone());
            }
            ContentPart::Binary(_) | ContentPart::ToolResponse(_) | ContentPart::Custom(_) => {}
        }
    }
    if reasoning.is_empty()
        && let Some(content) = end.captured_reasoning_content
    {
        reasoning.push(content);
    }
    let mut output = Vec::new();
    if !text.is_empty() {
        output.push(serde_json::json!({
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": text}]
        }));
    }
    for (index, call) in calls.into_iter().enumerate() {
        let mut item = serde_json::json!({
            "type": "function_call",
            "name": call.fn_name,
            "call_id": call.call_id,
            "arguments": call
                .fn_arguments
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| call.fn_arguments.to_string())
        });
        if index == 0 {
            if !reasoning.is_empty() {
                item["reasoning_content"] = reasoning.clone().into();
            }
            if !signatures.is_empty() {
                item["thought_signatures"] = signatures.clone().into();
            }
            if !custom.is_empty() {
                item["custom_content"] = custom.clone().into();
            }
        }
        output.push(item);
    }
    Ok(ProviderResponse {
        output,
        usage,
        first_token_ms,
        output_limit,
    })
}

fn map_usage(usage: &GenaiUsage, reported: ReportedCache) -> Option<Usage> {
    let input_tokens = u64::try_from(usage.prompt_tokens?).ok()?;
    let output_tokens = u64::try_from(usage.completion_tokens?).ok()?;
    let cached_input_tokens = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|details| details.cached_tokens)
        .and_then(|tokens| u64::try_from(tokens).ok())
        .or(reported.read);
    let cache_creation_tokens = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|details| details.cache_creation_tokens)
        .and_then(|tokens| u64::try_from(tokens).ok())
        .or(reported.creation);
    Some(Usage {
        input_tokens,
        cached_input_tokens,
        cache_creation_tokens,
        output_tokens,
    })
}

/// A failure that may pass when the same request is sent again, before any
/// of the reply was streamed.
#[derive(Debug)]
struct Transient {
    /// What went wrong, in one line.
    reason: String,
    /// The wait the server asked for.
    delay: Option<Duration>,
    /// The error the request fails with when it is not sent again.
    message: String,
}

impl fmt::Display for Transient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Transient {}

fn failed(error: genai::Error, streamed: bool) -> Box<dyn std::error::Error> {
    match transient(&error).filter(|_| !streamed) {
        Some((reason, delay)) => Box::new(Transient {
            reason,
            delay,
            message: model_error(error).to_string(),
        }),
        None => model_error(error),
    }
}

/// Why the request may pass when sent again, and the wait the server asked
/// for: 429, a 5xx, Anthropic's in-stream overload, or a connection that
/// failed before the reply.
fn refused(error: &reqwest::Error) -> bool {
    let mut source = std::error::Error::source(error);
    while let Some(error) = source {
        if let Some(io) = error.downcast_ref::<std::io::Error>()
            && io.kind() == std::io::ErrorKind::ConnectionRefused
        {
            return true;
        }
        source = error.source();
    }
    false
}

fn transient(error: &genai::Error) -> Option<(String, Option<Duration>)> {
    // The streaming path reports a failed status or connection inside
    // `WebStream`.
    let error = match error {
        genai::Error::WebStream { error, .. } => match error.downcast_ref::<genai::Error>() {
            Some(error) => error,
            None => {
                let error = error.downcast_ref::<reqwest::Error>()?;
                // Nothing listening at the address is a wrong `base_url` or a
                // stopped gateway; waiting a minute would only delay the error.
                if refused(error) {
                    return None;
                }
                return (error.is_connect()
                    || error.is_timeout()
                    || error.is_request()
                    || error.is_body())
                .then(|| (error.to_string(), None));
            }
        },
        genai::Error::ChatResponse { body, .. } => {
            return (body.pointer("/error/type") == Some(&json!("overloaded_error")))
                .then(|| ("overloaded_error".to_owned(), None));
        }
        error => error,
    };
    let status = error.status()?;
    if !matches!(status.as_u16(), 429 | 500 | 502..=504 | 529) {
        return None;
    }
    let headers = error.headers();
    let header = |name| headers?.get(name)?.to_str().ok();
    // A spent quota answers 429 too, and stays spent.
    let text = error.to_string();
    if header("x-should-retry") == Some("false")
        || [
            "insufficient_quota",
            "usage_limit_reached",
            "context_length_exceeded",
            "invalid_request_error",
        ]
        .iter()
        .any(|code| text.contains(code))
    {
        return None;
    }
    Some((format!("HTTP {status}"), headers.and_then(server_delay)))
}

/// The wait asked by `retry-after-ms`, or `retry-after` in seconds or as a date.
fn server_delay(headers: &HeaderMap) -> Option<Duration> {
    let header = |name| headers.get(name)?.to_str().ok();
    if let Some(ms) = header("retry-after-ms").and_then(|ms| ms.trim().parse::<f64>().ok()) {
        return Duration::try_from_secs_f64(ms / 1000.0).ok();
    }
    let after = header("retry-after")?.trim();
    match after.parse() {
        Ok(seconds) => Some(Duration::from_secs(seconds)),
        Err(_) => Some(
            httpdate::parse_http_date(after)
                .ok()?
                .duration_since(SystemTime::now())
                .unwrap_or_default(),
        ),
    }
}

fn model_error(error: genai::Error) -> Box<dyn std::error::Error> {
    let error = error.to_string();
    if error.contains("context_length_exceeded") {
        "model endpoint: the model context window is full (context_length_exceeded); use /fold first, then /compact"
            .into()
    } else {
        format!("model stream failed: {error}").into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_headers_are_promoted_and_removed_case_insensitively() {
        let mut headers = BTreeMap::from([
            ("Authorization".into(), "bearer header-token".into()),
            ("X-Api-Key".into(), "api-token".into()),
            ("x-provider".into(), "header-value".into()),
        ]);
        assert_eq!(
            take_auth_headers(&mut headers).as_deref(),
            Some("header-token")
        );
        assert_eq!(
            headers,
            BTreeMap::from([("x-provider".into(), "header-value".into())])
        );
    }

    /// The body of the one request a model endpoint gets for a message that
    /// carries an image.
    fn body_for_image(api: ModelApi) -> Value {
        body_for_request(api, None)
    }

    fn body_for_request(api: ModelApi, effort: Option<&str>) -> Value {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        });
        let mut chat = Chat::new(
            RuntimeModel {
                id: "m".into(),
                api,
                base_url: Some(url),
                api_key: Some("key".into()),
                max_tokens: 1024,
                headers: BTreeMap::new(),
                oauth: None,
            },
            effort.map(str::to_owned),
        )
        .unwrap();
        let request = serde_json::json!({
            "instructions": "be brief",
            "input": [{
                "role": "user",
                "content": "look [image #1]",
                "images": [{"mime": "image/png", "data": "iVBORw0KGgo=", "name": "a.png"}],
            }],
            "tools": [],
        });
        assert!(chat.respond(request).is_err());
        server.join().unwrap()
    }

    #[test]
    fn an_image_goes_out_in_the_format_of_each_api() {
        let data_url = "data:image/png;base64,iVBORw0KGgo=";
        let body = body_for_image(ModelApi::OpenaiResponses);
        let parts = &body["input"][0]["content"];
        assert!(
            parts
                .as_array()
                .unwrap()
                .iter()
                .any(|part| { part["type"] == "input_image" && part["image_url"] == data_url }),
            "{body}"
        );
        let body = body_for_image(ModelApi::OpenaiCompletions);
        let messages = body["messages"].as_array().unwrap();
        let user = messages.iter().find(|message| message["role"] == "user");
        let parts = &user.unwrap()["content"];
        assert!(
            parts.as_array().unwrap().iter().any(|part| {
                part["type"] == "image_url" && part["image_url"]["url"] == data_url
            }),
            "{body}"
        );
        let body = body_for_image(ModelApi::AnthropicMessages);
        let parts = &body["messages"][0]["content"];
        assert!(
            parts.as_array().unwrap().iter().any(|part| {
                part["type"] == "image"
                    && part["source"]["type"] == "base64"
                    && part["source"]["media_type"] == "image/png"
                    && part["source"]["data"] == "iVBORw0KGgo="
            }),
            "{body}"
        );
    }

    #[test]
    fn persistent_effort_is_sent_to_codex_as_disabled() {
        let body = body_for_request(ModelApi::OpenaiCodexResponses, Some("persistent"));
        assert_eq!(body["reasoning"]["effort"], "disabled", "{body}");
        assert!(request_options(ModelApi::OpenaiResponses, 1024, Some("persistent")).is_err());
    }

    #[test]
    fn codex_omits_output_limit_and_sets_protocol_headers() {
        assert!(
            request_options(ModelApi::OpenaiCodexResponses, 16_384, None)
                .unwrap()
                .max_tokens
                .is_none()
        );
        assert_eq!(
            request_options(ModelApi::OpenaiResponses, 16_384, None)
                .unwrap()
                .max_tokens,
            Some(16_384)
        );
        let mut headers = BTreeMap::new();
        codex_headers(&mut headers, "acct-test".into());
        assert_eq!(headers["chatgpt-account-id"], "acct-test");
        assert_eq!(headers["originator"], "praxis");
    }
}
