//! Projection of one stored conversation onto the model that will answer it.
//!
//! History stays as recorded. Each outgoing request is derived from it for one
//! target route: provider-specific reasoning, signatures and custom blocks are
//! kept only for the model that produced them, tool calls and results are
//! paired without inventing results, and media the target cannot take becomes
//! an explicit placeholder instead of a failed request.

use crate::Result;
use genai::chat::{
    ChatMessage, ChatRequest, ContentPart, MessageContent, Tool, ToolCall, ToolChoice, ToolResponse,
};
use praxis_config::config::ModelApi;
use serde_json::{Value, json};
use std::collections::HashSet;

/// Text shown where a target without image input would otherwise receive an image.
pub(crate) const IMAGE_OMITTED: &str = "(image omitted: model does not support images)";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ProjectedMedia {
    /// Whether the projected request carries at least one image part.
    pub images: bool,
}

/// The route a request is projected for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Target<'a> {
    pub provider: Option<&'a str>,
    pub api: ModelApi,
    pub model: &'a str,
    /// Model-level image support, in addition to the protocol's.
    pub images_supported: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MediaKind {
    Image,
    Audio,
    Video,
    Document,
}

impl MediaKind {
    fn of_mime(mime: &str) -> Self {
        let lower = mime.to_ascii_lowercase();
        if lower.starts_with("image/") {
            Self::Image
        } else if lower.starts_with("audio/") {
            Self::Audio
        } else if lower.starts_with("video/") {
            Self::Video
        } else {
            Self::Document
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Document => "document",
        }
    }

    fn plural(self) -> &'static str {
        match self {
            Self::Image => "images",
            Self::Audio => "audio",
            Self::Video => "videos",
            Self::Document => "documents",
        }
    }

    fn omitted_note(self) -> String {
        format!(
            "({} omitted: model does not support {})",
            self.name(),
            self.plural()
        )
    }
}

fn protocol_supports(api: ModelApi, kind: MediaKind) -> bool {
    match kind {
        MediaKind::Image => true,
        MediaKind::Audio | MediaKind::Video => matches!(
            api,
            ModelApi::OpenaiCompletions
                | ModelApi::GoogleGenerativeAi
                | ModelApi::GoogleInteractions
        ),
        MediaKind::Document => matches!(
            api,
            ModelApi::AnthropicMessages
                | ModelApi::OpenaiResponses
                | ModelApi::OpenaiCodexResponses
                | ModelApi::GoogleGenerativeAi
                | ModelApi::GoogleInteractions
        ),
    }
}

impl Target<'_> {
    fn supports(&self, kind: MediaKind) -> bool {
        match kind {
            MediaKind::Image => self.images_supported && protocol_supports(self.api, kind),
            _ => protocol_supports(self.api, kind),
        }
    }

    /// Only an explicit matching provenance counts as same origin. History
    /// recorded before provenance was kept has unknown origin and is projected
    /// conservatively.
    fn same_origin(&self, item: &Value) -> bool {
        let Some(origin) = item.get("provenance").and_then(Value::as_object) else {
            return false;
        };
        let Some(api) = origin.get("api").and_then(Value::as_str) else {
            return false;
        };
        let Some(model) = origin.get("model").and_then(Value::as_str) else {
            return false;
        };
        let provider = origin.get("provider").and_then(Value::as_str);
        api == self.api.as_str() && model == self.model && provider == self.provider
    }
}

pub(crate) struct Projected {
    pub request: ChatRequest,
    pub media: ProjectedMedia,
}

/// Record which route produced assistant items, so a later request can keep
/// provider-specific material only where it is reusable.
pub(crate) fn annotate_provenance(
    output: &mut [Value],
    provider: Option<&str>,
    api: ModelApi,
    model: &str,
) {
    let provenance = json!({ "provider": provider, "api": api.as_str(), "model": model });
    for item in output {
        let Some(object) = item.as_object_mut() else {
            continue;
        };
        let assistant = match object.get("type").and_then(Value::as_str) {
            Some("function_call") => true,
            Some("message") => object.get("role").and_then(Value::as_str) == Some("assistant"),
            _ => false,
        };
        if assistant {
            object.insert("provenance".into(), provenance.clone());
        }
    }
}

pub(crate) fn parse_tool_choice(request: &Value) -> Result<Option<ToolChoice>> {
    match request["tool_choice"].as_str() {
        Some(choice) => Ok(Some(match choice {
            "none" => ToolChoice::None,
            "auto" => ToolChoice::Auto,
            "required" => ToolChoice::Required,
            _ => return Err(format!("unsupported tool_choice {choice:?}").into()),
        })),
        None => Ok(None),
    }
}

/// If the provider explicitly rejected image input for this model, the next
/// request omits images. Image-specific format/size/decode errors must not
/// poison the whole route.
pub(crate) fn looks_like_unsupported_image(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    if [
        "format",
        "image type",
        "file type",
        "media type",
        "mime",
        "size",
        "dimension",
        "decode",
        "encode",
        "corrupt",
        "invalid image",
    ]
    .iter()
    .any(|pattern| lower.contains(pattern))
    {
        return false;
    }
    [
        "does not support image input",
        "doesn't support image input",
        "unsupported image input",
        "no image input",
        "does not support image",
        "doesn't support image",
        "not support image input",
        "images are not supported",
        "image input is not supported",
        "image input isn't supported",
        "does not support vision",
        "doesn't support vision",
        "vision is not supported",
        "no vision support",
        "does not accept image",
        "doesn't accept image",
        "text-only model",
    ]
    .iter()
    .any(|pattern| lower.contains(pattern))
}

pub(crate) fn project(request: &Value, target: &Target<'_>) -> Result<Projected> {
    let instructions = request["instructions"]
        .as_str()
        .ok_or("model request has no instructions")?;
    let input = request["input"]
        .as_array()
        .ok_or("model request has no input array")?;
    let status_line = request
        .get("context_status")
        .and_then(praxis_context::context_budget::format_status_line);
    let meter = request["meter"].as_str();
    let mut media = ProjectedMedia::default();
    let mut pending = Vec::new();
    let mut last_user = None;
    let mut last_tool = None;
    let mut index = 0;
    while index < input.len() {
        let item = &input[index];
        if item["role"] == "user" {
            last_user = Some(pending.len());
            pending.push(Pending::User(index));
            index += 1;
            continue;
        }
        if matches!(item["type"].as_str(), Some("message" | "function_call")) {
            let group_start = index;
            let mut group_end = index;
            while group_end < input.len()
                && input[group_end]["role"] != "user"
                && input[group_end]["type"] != "function_call_output"
            {
                group_end += 1;
            }
            let mut outputs_end = group_end;
            while outputs_end < input.len() && input[outputs_end]["type"] == "function_call_output"
            {
                outputs_end += 1;
            }
            let mut group_calls = HashSet::new();
            for entry in &input[group_start..group_end] {
                if entry["type"] == "function_call" {
                    let call_id = entry["call_id"]
                        .as_str()
                        .ok_or("function_call has no call_id")?;
                    group_calls.insert(call_id.to_owned());
                }
            }
            let mut answered = HashSet::new();
            let mut responses = Vec::new();
            for (entry_index, entry) in input.iter().enumerate().take(outputs_end).skip(group_end) {
                let call_id = entry["call_id"]
                    .as_str()
                    .ok_or("function_call_output has no call_id")?;
                if !group_calls.contains(call_id) || !answered.insert(call_id.to_owned()) {
                    tracing::debug!(
                        call_id,
                        "dropping unpaired or duplicate function_call_output from model request"
                    );
                    continue;
                }
                responses.push((call_id.to_owned(), entry_index));
            }
            if let Some(message) =
                assistant_message(&input[group_start..group_end], &answered, target)?
            {
                pending.push(Pending::Assistant(message));
            }
            if !responses.is_empty() {
                last_tool = Some(pending.len());
                pending.push(Pending::Tool(responses));
            }
            index = outputs_end;
            continue;
        }
        index += 1;
    }
    let suffix_position = match input.last() {
        Some(last) if last["role"] == "user" => last_user,
        Some(last) if last["type"] == "function_call_output" => match (last_user, last_tool) {
            (Some(user), Some(tool)) => Some(user.max(tool)),
            (user, tool) => user.or(tool),
        },
        _ => None,
    };
    let mut messages = Vec::new();
    for (position, entry) in pending.into_iter().enumerate() {
        let suffix = (Some(position) == suffix_position).then_some((meter, status_line.as_deref()));
        match entry {
            Pending::User(index) => {
                let text = suffix.map_or_else(
                    || content_text(&input[index]),
                    |(meter, status)| append_suffix(content_text(&input[index]), meter, status),
                );
                messages.push(user_message(&text, &input[index], target, &mut media));
            }
            Pending::Assistant(message) => messages.push(message),
            Pending::Tool(responses) => {
                let last = responses.len().saturating_sub(1);
                let responses = responses
                    .into_iter()
                    .enumerate()
                    .map(|(position, (call_id, entry_index))| {
                        let mut output = input[entry_index]["output"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned();
                        if position == last
                            && let Some((meter, status)) = suffix
                        {
                            output = append_suffix(output, meter, status);
                        }
                        ToolResponse::new(call_id, output)
                    })
                    .collect();
                messages.push(ChatMessage::tool(MessageContent::from_tool_responses(
                    responses,
                )));
            }
        }
    }
    let mut chat = ChatRequest::new(messages).with_system(instructions);
    if let Some(tools) = request["tools"].as_array() {
        chat = chat.with_tools(tools.iter().filter_map(tool_from));
    }
    Ok(Projected {
        request: chat,
        media,
    })
}

enum Pending {
    User(usize),
    Assistant(ChatMessage),
    Tool(Vec<(String, usize)>),
}

fn append_suffix(mut text: String, meter: Option<&str>, status_line: Option<&str>) -> String {
    let has_meter = if let Some(meter) = meter {
        text.push_str("\n\n");
        text.push_str(meter);
        true
    } else {
        false
    };
    if let Some(status) = status_line {
        text.push_str(if has_meter { "\n" } else { "\n\n" });
        text.push_str(status);
    }
    text
}

fn assistant_message(
    items: &[Value],
    answered: &HashSet<String>,
    target: &Target<'_>,
) -> Result<Option<ChatMessage>> {
    let mut parts = Vec::new();
    for item in items {
        let same_origin = target.same_origin(item);
        let reasoning = string_list(&item["reasoning_content"]);
        let signatures = if same_origin {
            string_list(&item["thought_signatures"])
        } else {
            Vec::new()
        };
        if item["type"] == "message" {
            for text in &reasoning {
                if !text.is_empty() {
                    if same_origin {
                        parts.push(ContentPart::ReasoningContent(text.clone()));
                    } else {
                        parts.push(ContentPart::Text(text.clone()));
                    }
                }
            }
            if same_origin {
                for custom in item["custom_content"].as_array().into_iter().flatten() {
                    parts.push(ContentPart::from_custom(custom.clone(), None));
                }
                for signature in &signatures {
                    parts.push(ContentPart::ThoughtSignature(signature.clone()));
                }
            }
            for part in item["content"].as_array().into_iter().flatten() {
                if part["type"]
                    .as_str()
                    .is_some_and(|kind| matches!(kind, "output_text" | "text"))
                {
                    let text = part["text"].as_str().unwrap_or_default();
                    if !text.is_empty() {
                        parts.push(ContentPart::Text(text.to_owned()));
                    }
                    for (field, kind) in [
                        ("image_url", MediaKind::Image),
                        ("audio_url", MediaKind::Audio),
                    ] {
                        if let Some(url) = part[field].as_str().filter(|url| !url.is_empty())
                            && text.is_empty()
                        {
                            parts.push(ContentPart::Text(format!(
                                "[{} output: {}]",
                                kind.name(),
                                url_mime(url).unwrap_or("binary")
                            )));
                        }
                    }
                }
            }
            continue;
        }
        if item["type"] == "function_call" {
            let call_id = item["call_id"]
                .as_str()
                .ok_or("function_call has no call_id")?
                .to_owned();
            if !answered.contains(&call_id) {
                tracing::debug!(
                    call_id,
                    "dropping unanswered function_call from model request"
                );
                continue;
            }
            let name = item["name"]
                .as_str()
                .ok_or("function_call has no name")?
                .to_owned();
            let raw_arguments = item["arguments"]
                .as_str()
                .ok_or("function_call has no arguments")?;
            let arguments: Value = serde_json::from_str(raw_arguments)
                .map_err(|_| "function_call arguments are not valid JSON")?;
            for text in &reasoning {
                if !text.is_empty() {
                    if same_origin {
                        parts.push(ContentPart::ReasoningContent(text.clone()));
                    } else {
                        parts.push(ContentPart::Text(text.clone()));
                    }
                }
            }
            if same_origin {
                for custom in item["custom_content"].as_array().into_iter().flatten() {
                    parts.push(ContentPart::from_custom(custom.clone(), None));
                }
                for signature in &signatures {
                    parts.push(ContentPart::ThoughtSignature(signature.clone()));
                }
            }
            let thought_signatures = if signatures.is_empty() {
                None
            } else {
                Some(signatures.clone())
            };
            parts.push(ContentPart::ToolCall(ToolCall {
                call_id,
                fn_name: name,
                fn_arguments: arguments,
                thought_signatures,
            }));
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    Ok(Some(ChatMessage::assistant(MessageContent::from_parts(
        parts,
    ))))
}

fn string_list(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => vec![text.clone()],
        Value::Array(values) => values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn url_mime(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("data:")?;
    let (mime, _) = rest.split_once(';')?;
    Some(mime)
}

/// A user message; its images follow the text as image parts.
fn user_message(
    text: &str,
    item: &Value,
    target: &Target<'_>,
    media: &mut ProjectedMedia,
) -> ChatMessage {
    let images = item["images"]
        .as_array()
        .filter(|images| !images.is_empty());
    let mut parts = vec![ContentPart::Text(text.to_owned())];
    let mut omitted_image = text.contains(IMAGE_OMITTED);
    if let Some(images) = images {
        for image in images {
            let (Some(mime), Some(data)) = (image["mime"].as_str(), image["data"].as_str()) else {
                continue;
            };
            let kind = MediaKind::of_mime(mime);
            if target.supports(kind) {
                if kind == MediaKind::Image {
                    media.images = true;
                }
                parts.push(ContentPart::from_binary_base64(
                    mime,
                    data,
                    image["name"].as_str().map(str::to_owned),
                ));
            } else if kind == MediaKind::Image {
                omitted_image = true;
            } else {
                parts.push(ContentPart::Text(kind.omitted_note()));
            }
        }
    }
    if omitted_image && !text.contains(IMAGE_OMITTED) {
        parts.push(ContentPart::Text(IMAGE_OMITTED.to_owned()));
    }
    ChatMessage::user(MessageContent::from_parts(parts))
}

pub fn content_text(item: &Value) -> String {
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
    let source = match id.split_once(':') {
        Some(("schedule", _)) => "schedule",
        Some(("job", _)) => "job",
        Some(("watch", _)) => "watch",
        Some(("remote", _)) => "remote-agent",
        _ if id == "auto" => "auto",
        _ => "agent",
    };
    let mut tag = format!(r#"source="{source}" from="{from}" depth="{depth}""#);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn request(input: Vec<Value>) -> Value {
        json!({"instructions": "be brief", "input": input, "tools": []})
    }

    fn target<'a>(provider: &'a str, api: ModelApi, model: &'a str) -> Target<'a> {
        Target {
            provider: Some(provider),
            api,
            model,
            images_supported: true,
        }
    }

    #[test]
    fn switching_models_projects_signatures_and_reasoning_without_rewriting_history() {
        let original = request(vec![
            json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "answer"}],
                "reasoning_content": ["thought"],
                "provenance": {"provider": "anthropic", "api": "anthropic-messages", "model": "claude"}
            }),
            json!({
                "type": "function_call",
                "name": "shell",
                "call_id": "c1",
                "arguments": "{}",
                "reasoning_content": ["plan"],
                "thought_signatures": ["sig"],
                "custom_content": [{"type": "redacted_thinking", "data": "x"}],
                "provenance": {"provider": "anthropic", "api": "anthropic-messages", "model": "claude"}
            }),
            json!({"type": "function_call_output", "call_id": "c1", "output": "ok"}),
        ]);
        let snapshot = original.clone();

        let same = target("anthropic", ModelApi::AnthropicMessages, "claude");
        let projected = project(&original, &same).unwrap();
        let parts = projected.request.messages[0].content.parts();
        assert!(parts.iter().any(
            |part| matches!(part, ContentPart::ReasoningContent(text) if text.as_str() == "thought")
        ));
        assert!(parts.iter().any(
            |part| matches!(part, ContentPart::ReasoningContent(text) if text.as_str() == "plan")
        ));
        assert!(parts.iter().any(
            |part| matches!(part, ContentPart::ThoughtSignature(sig) if sig.as_str() == "sig")
        ));
        assert!(parts.iter().any(|part| matches!(part, ContentPart::Custom(custom) if custom.data()["type"] == "redacted_thinking")));
        assert!(parts.iter().any(|part| matches!(part, ContentPart::ToolCall(call) if call.call_id == "c1" && call.thought_signatures == Some(vec!["sig".to_owned()]))));
        assert_eq!(original, snapshot);

        let switched = target("openai", ModelApi::OpenaiResponses, "gpt");
        let projected = project(&original, &switched).unwrap();
        let parts = projected.request.messages[0].content.parts();
        assert!(!parts.iter().any(|part| matches!(
            part,
            ContentPart::ThoughtSignature(_)
                | ContentPart::Custom(_)
                | ContentPart::ReasoningContent(_)
        )));
        assert!(
            parts
                .iter()
                .any(|part| matches!(part, ContentPart::Text(text) if text.as_str() == "thought"))
        );
        assert!(
            parts
                .iter()
                .any(|part| matches!(part, ContentPart::Text(text) if text.as_str() == "plan"))
        );
        assert!(parts.iter().any(|part| matches!(part, ContentPart::ToolCall(call) if call.call_id == "c1" && call.thought_signatures.is_none())));
        assert_eq!(original, snapshot);
    }

    #[test]
    fn legacy_history_without_provenance_is_projected_as_unknown_origin() {
        let original = request(vec![
            json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "answer"}],
                "reasoning_content": ["old thought"]
            }),
            json!({
                "type": "function_call",
                "name": "shell",
                "call_id": "c1",
                "arguments": "{}",
                "reasoning_content": ["legacy thought"],
                "thought_signatures": ["sig"],
                "custom_content": [{"type": "redacted_thinking", "data": "x"}]
            }),
            json!({"type": "function_call_output", "call_id": "c1", "output": "ok"}),
        ]);
        let snapshot = original.clone();
        let projected = project(
            &original,
            &target("openai", ModelApi::OpenaiResponses, "gpt"),
        )
        .unwrap();
        let parts = projected.request.messages[0].content.parts();
        assert!(!parts.iter().any(|part| matches!(
            part,
            ContentPart::ThoughtSignature(_)
                | ContentPart::Custom(_)
                | ContentPart::ReasoningContent(_)
        )));
        assert!(
            parts.iter().any(
                |part| matches!(part, ContentPart::Text(text) if text.as_str() == "old thought")
            )
        );
        assert!(parts.iter().any(
            |part| matches!(part, ContentPart::Text(text) if text.as_str() == "legacy thought")
        ));
        assert!(
            parts
                .iter()
                .any(|part| matches!(part, ContentPart::Text(text) if text.as_str() == "answer"))
        );
        assert!(parts.iter().any(|part| matches!(part, ContentPart::ToolCall(call) if call.call_id == "c1" && call.thought_signatures.is_none())));
        assert_eq!(original, snapshot);
    }

    #[test]
    fn an_unknown_entry_between_call_and_output_keeps_the_pair() {
        let original = request(vec![
            json!({"role": "user", "content": "go"}),
            json!({"type": "function_call", "name": "shell", "call_id": "c1", "arguments": "{}"}),
            json!({"type": "reasoning", "summary": "not a message"}),
            json!({"type": "function_call_output", "call_id": "c1", "output": "ok"}),
        ]);
        let projected = project(
            &original,
            &target("openai", ModelApi::OpenaiResponses, "gpt"),
        )
        .unwrap();
        assert_eq!(projected.request.messages.len(), 3);
        let assistant = projected.request.messages[1].content.parts();
        assert!(
            assistant
                .iter()
                .any(|part| matches!(part, ContentPart::ToolCall(call) if call.call_id == "c1"))
        );
        let tool = projected.request.messages[2].content.parts();
        assert!(
            matches!(&tool[0], ContentPart::ToolResponse(response) if response.call_id == "c1" && response.content == "ok")
        );
    }

    #[test]
    fn dropped_tail_output_moves_meter_and_status_to_the_last_retained_output() {
        let mut original = request(vec![
            json!({"role": "user", "content": "go"}),
            json!({"type": "function_call", "name": "shell", "call_id": "c1", "arguments": "{}"}),
            json!({"type": "function_call_output", "call_id": "c1", "output": "kept"}),
            json!({"type": "function_call_output", "call_id": "c1", "output": "duplicate"}),
        ]);
        original["meter"] = json!("METER");
        original["context_status"] = json!({"window": 100000});
        let projected = project(
            &original,
            &target("openai", ModelApi::OpenaiResponses, "gpt"),
        )
        .unwrap();
        let tool = projected.request.messages[2].content.parts();
        assert_eq!(tool.len(), 1);
        let ContentPart::ToolResponse(response) = &tool[0] else {
            panic!("expected tool response");
        };
        assert!(response.content.contains("kept"));
        assert!(
            response.content.contains("\n\nMETER"),
            "{}",
            response.content
        );
        assert!(
            response.content.contains("[context_status "),
            "{}",
            response.content
        );
    }

    #[test]
    fn an_unanswered_call_with_invalid_arguments_is_dropped() {
        let original = request(vec![
            json!({"role": "user", "content": "go"}),
            json!({"type": "function_call", "name": "shell", "call_id": "broken", "arguments": "{"}),
            json!({"role": "user", "content": "next"}),
        ]);
        let projected = project(
            &original,
            &target("openai", ModelApi::OpenaiResponses, "gpt"),
        )
        .unwrap();
        assert_eq!(projected.request.messages.len(), 2);
        assert!(
            projected
                .request
                .messages
                .iter()
                .flat_map(|message| message.content.parts())
                .all(|part| !matches!(part, ContentPart::ToolCall(_)))
        );

        let answered_invalid = request(vec![
            json!({"type": "function_call", "name": "shell", "call_id": "c1", "arguments": "{"}),
            json!({"type": "function_call_output", "call_id": "c1", "output": "ok"}),
        ]);
        assert!(
            project(
                &answered_invalid,
                &target("openai", ModelApi::OpenaiResponses, "gpt")
            )
            .is_err()
        );
    }

    #[test]
    fn tool_pairing_drops_orphans_and_unanswered_calls_without_inventing_results() {
        let original = request(vec![
            json!({"role": "user", "content": "go"}),
            json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "calling"}]}),
            json!({"type": "function_call", "name": "shell", "call_id": "c1", "arguments": "{}"}),
            json!({"type": "function_call", "name": "shell", "call_id": "c2", "arguments": "{}"}),
            json!({"type": "function_call_output", "call_id": "c2", "output": "result2"}),
            json!({"type": "function_call_output", "call_id": "c2", "output": "duplicate"}),
            json!({"type": "function_call_output", "call_id": "orphan", "output": "orphan"}),
            json!({"role": "user", "content": "next"}),
        ]);
        let snapshot = original.clone();
        let projected = project(
            &original,
            &target("openai", ModelApi::OpenaiResponses, "gpt"),
        )
        .unwrap();
        assert_eq!(projected.request.messages.len(), 4);
        let assistant = projected.request.messages[1].content.parts();
        let calls: Vec<&ToolCall> = assistant
            .iter()
            .filter_map(|part| match part {
                ContentPart::ToolCall(call) => Some(call),
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].call_id.as_str(), "c2");
        assert!(
            assistant
                .iter()
                .any(|part| matches!(part, ContentPart::Text(text) if text.as_str() == "calling"))
        );
        let tool = projected.request.messages[2].content.parts();
        assert_eq!(tool.len(), 1);
        assert!(
            matches!(&tool[0], ContentPart::ToolResponse(response) if response.call_id == "c2" && response.content == "result2")
        );
        assert!(projected
            .request
            .messages
            .iter()
            .flat_map(|message| message.content.parts())
            .all(|part| !matches!(part, ContentPart::ToolResponse(response) if response.call_id == "c1" || response.call_id == "orphan")));
        assert_eq!(original, snapshot);
    }

    #[test]
    fn media_projects_by_protocol_and_target_support() {
        let original = request(vec![json!({
            "role": "user",
            "content": "look",
            "images": [
                {"mime": "image/png", "data": "AA==", "name": "a.png"},
                {"mime": "audio/mpeg", "data": "AQ=="}
            ]
        })]);
        let responses = target("openai", ModelApi::OpenaiResponses, "m");
        let projected = project(&original, &responses).unwrap();
        assert!(projected.media.images);
        let parts = projected.request.messages[0].content.parts();
        assert_eq!(
            parts
                .iter()
                .filter(|part| matches!(part, ContentPart::Binary(_)))
                .count(),
            1
        );
        assert!(
            parts.iter().any(
                |part| matches!(part, ContentPart::Text(text) if text.contains("audio omitted"))
            )
        );

        let completions = target("openai", ModelApi::OpenaiCompletions, "m");
        let projected = project(&original, &completions).unwrap();
        let parts = projected.request.messages[0].content.parts();
        assert_eq!(
            parts
                .iter()
                .filter(|part| matches!(part, ContentPart::Binary(_)))
                .count(),
            2
        );
        assert!(
            !parts
                .iter()
                .any(|part| matches!(part, ContentPart::Text(text) if text.contains("omitted")))
        );

        let no_images = Target {
            images_supported: false,
            ..responses
        };
        let projected = project(&original, &no_images).unwrap();
        assert!(!projected.media.images);
        let parts = projected.request.messages[0].content.parts();
        assert!(
            !parts
                .iter()
                .any(|part| matches!(part, ContentPart::Binary(_)))
        );
        assert!(
            parts.iter().any(
                |part| matches!(part, ContentPart::Text(text) if text.as_str() == IMAGE_OMITTED)
            )
        );
    }

    #[test]
    fn image_rejection_messages_are_recognized() {
        assert!(looks_like_unsupported_image(
            "model does not support image input"
        ));
        assert!(looks_like_unsupported_image("vision is not supported"));
        assert!(looks_like_unsupported_image(
            "images are not supported by this model"
        ));
        assert!(looks_like_unsupported_image("image input isn't supported"));
        assert!(looks_like_unsupported_image("unsupported image input"));
        assert!(!looks_like_unsupported_image(
            "unsupported image format: image/webp"
        ));
        assert!(!looks_like_unsupported_image("unsupported image size"));
        assert!(!looks_like_unsupported_image("image dimensions too large"));
        assert!(!looks_like_unsupported_image("failed to decode image"));
        assert!(!looks_like_unsupported_image("image encode failed"));
        assert!(!looks_like_unsupported_image("invalid image data"));
        assert!(!looks_like_unsupported_image("rate limit exceeded"));
    }
}
