//! OpenAI Chat Completions wire adapter covering NVIDIA NIM, OpenRouter, OpenAI, OpenCode Go, and Ollama.

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::ProviderProfile;
use crate::model::{
    CompletionRequest, ContentBlock, Message, ModelInfo, ProviderEvent, Role, StopReason,
    TokenUsage,
};
use crate::provider::{BoxFuture, LlmProvider, ProviderError, ProviderStream};
use crate::sse::{SseEvent, SseParser};

/// Shared HTTP connection pool encapsulated inside `g-code-core`.
#[derive(Debug, Clone, Default)]
pub struct HttpPool(reqwest::Client);

impl HttpPool {
    /// Creates a reusable HTTP client pool.
    pub fn new() -> Self {
        Self(reqwest::Client::new())
    }

    /// Returns a reference to the underlying `reqwest::Client`.
    pub fn client(&self) -> &reqwest::Client {
        &self.0
    }
}

/// Provider adapter for `/v1/chat/completions` streaming endpoints.
#[derive(Debug, Clone)]
pub struct OpenAiCompatProvider {
    id: String,
    client: reqwest::Client,
    profile: ProviderProfile,
    api_key: String,
    /// Stable conversation ID sent as `x-opencode-session` on OpenCode Go endpoints.
    go_session_id: Option<String>,
}

impl OpenAiCompatProvider {
    /// Creates an adapter backed by a default `reqwest::Client`.
    pub fn new(
        id: impl Into<String>,
        profile: ProviderProfile,
        api_key: impl Into<String>,
    ) -> Self {
        Self::with_client(id, reqwest::Client::new(), profile, api_key)
    }

    /// Creates an adapter reusing a shared [`HttpPool`].
    pub fn with_pool(
        id: impl Into<String>,
        pool: &HttpPool,
        profile: ProviderProfile,
        api_key: impl Into<String>,
    ) -> Self {
        Self::with_client(id, pool.0.clone(), profile, api_key)
    }

    /// Creates an adapter reusing a shared `reqwest::Client` connection pool.
    pub fn with_client(
        id: impl Into<String>,
        client: reqwest::Client,
        profile: ProviderProfile,
        api_key: impl Into<String>,
    ) -> Self {
        // OpenCode Go expects a stable per-conversation `x-opencode-session` header
        // for routing optimization; providers are built per conversation, so one ID
        // per provider instance approximates one per conversation.
        let go_session_id = if profile.base_url.contains("opencode.ai/inference/go") {
            Some(generate_go_session_id())
        } else {
            None
        };
        Self {
            id: id.into(),
            client,
            profile,
            api_key: api_key.into(),
            go_session_id,
        }
    }

    /// Builds the OpenAI Chat Completions JSON payload from a canonical [`CompletionRequest`].
    pub fn build_request_body(&self, req: &CompletionRequest) -> Value {
        let mut messages = Vec::new();
        if let Some(system) = &req.system {
            messages.push(json!({
                "role": "system",
                "content": system,
            }));
        }
        for msg in &req.messages {
            translate_message(msg, &mut messages);
        }

        let mut body = serde_json::Map::new();
        body.insert("model".into(), Value::String(req.model.clone()));
        body.insert("messages".into(), Value::Array(messages));
        body.insert("stream".into(), Value::Bool(true));

        if self.profile.quirks.send_stream_usage {
            body.insert("stream_options".into(), json!({ "include_usage": true }));
        }
        if let Some(max_tokens) = req.max_tokens {
            body.insert("max_tokens".into(), json!(max_tokens));
        }
        if let Some(temperature) = req.temperature {
            body.insert("temperature".into(), json!(temperature));
        }
        if !req.tools.is_empty() {
            let tools: Vec<Value> = req
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
                        }
                    })
                })
                .collect();
            body.insert("tools".into(), Value::Array(tools));
        }

        Value::Object(body)
    }

    /// Fetches available models from `GET {base_url}/models`.
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let url = format!("{}/models", self.profile.base_url.trim_end_matches('/'));
        let mut builder = self.client.get(&url);
        if !self.api_key.trim().is_empty() {
            builder = builder.bearer_auth(&self.api_key);
        }
        for (header, value) in &self.profile.quirks.extra_headers {
            builder = builder.header(header, value);
        }

        let response = builder.send().await?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let body = response.text().await.unwrap_or_default();
            return Err(ProviderError::HttpStatus { status, body });
        }

        let raw = response.text().await?;
        parse_models_json(&raw, &self.profile)
    }
}

/// Generates the stable conversation ID sent as `x-opencode-session` on OpenCode Go
/// requests (recommended by the Go API for routing optimization).
fn generate_go_session_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("gcode-{}-{:x}", std::process::id(), nanos)
}

impl LlmProvider for OpenAiCompatProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn stream_chat(
        &self,
        req: CompletionRequest,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
        Box::pin(async move {
            let url = format!(
                "{}/chat/completions",
                self.profile.base_url.trim_end_matches('/')
            );
            let body = self.build_request_body(&req);

            // Skip empty auth header when connecting to keyless local servers.
            let mut builder = self.client.post(&url);
            if !self.api_key.trim().is_empty() {
                builder = builder.bearer_auth(&self.api_key);
            }
            let mut builder = builder.json(&body);

            for (header, value) in &self.profile.quirks.extra_headers {
                builder = builder.header(header, value);
            }
            if let Some(session) = &self.go_session_id {
                builder = builder.header("x-opencode-session", session);
            }

            let response = builder.send().await?;
            if !response.status().is_success() {
                let status = response.status().as_u16();
                let body = response.text().await.unwrap_or_default();
                return Err(ProviderError::HttpStatus { status, body });
            }

            let (tx, rx) = mpsc::channel(64);
            tokio::spawn(async move {
                if let Err(err) = stream_sse_response(response, &tx).await {
                    let _ = tx.send(Err(err)).await;
                }
            });

            Ok(rx)
        })
    }
}

fn translate_message(msg: &Message, out: &mut Vec<Value>) {
    match msg.role {
        Role::System => out.push(json!({ "role": "system", "content": msg.text() })),
        Role::User => {
            let has_images = msg
                .content
                .iter()
                .any(|b| matches!(b, ContentBlock::Image { .. }));
            if !has_images {
                out.push(json!({ "role": "user", "content": msg.text() }));
                return;
            }
            let mut parts = Vec::new();
            for block in &msg.content {
                match block {
                    ContentBlock::Text { text } if !text.is_empty() => {
                        parts.push(json!({ "type": "text", "text": text }));
                    }
                    ContentBlock::Image {
                        media_type,
                        data_base64,
                        ..
                    } => {
                        parts.push(json!({
                            "type": "image_url",
                            "image_url": {
                                "url": format!("data:{media_type};base64,{data_base64}"),
                            }
                        }));
                    }
                    _ => {}
                }
            }
            if parts.is_empty() {
                out.push(json!({ "role": "user", "content": msg.text() }));
            } else {
                out.push(json!({ "role": "user", "content": parts }));
            }
        }
        Role::Assistant => {
            let text = msg.text();
            let tool_calls: Vec<Value> = msg
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::ToolCall {
                        id,
                        name,
                        arguments,
                    } => Some(json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": arguments.to_string(),
                        }
                    })),
                    _ => None,
                })
                .collect();

            let content = if text.is_empty() && !tool_calls.is_empty() {
                Value::Null
            } else {
                Value::String(text)
            };

            let mut obj = serde_json::Map::new();
            obj.insert("role".into(), Value::String("assistant".into()));
            obj.insert("content".into(), content);
            if !tool_calls.is_empty() {
                obj.insert("tool_calls".into(), Value::Array(tool_calls));
            }
            out.push(Value::Object(obj));
        }
        Role::Tool => {
            let mut attached_images = Vec::new();
            for block in &msg.content {
                match block {
                    ContentBlock::ToolResult {
                        tool_call_id,
                        content,
                        ..
                    } => {
                        out.push(json!({
                            "role": "tool",
                            "tool_call_id": tool_call_id,
                            "content": content,
                        }));
                    }
                    ContentBlock::Image {
                        media_type,
                        data_base64,
                        label,
                    } => {
                        attached_images.push((media_type, data_base64, label));
                    }
                    _ => {}
                }
            }
            if !attached_images.is_empty() {
                let mut parts = vec![json!({
                    "type": "text",
                    "text": "Attached image(s) from the tool result above:"
                })];
                for (media_type, data_base64, _label) in attached_images {
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": {
                            "url": format!("data:{media_type};base64,{data_base64}"),
                        }
                    }));
                }
                out.push(json!({ "role": "user", "content": parts }));
            }
        }
    }
}

async fn stream_sse_response(
    mut response: reqwest::Response,
    tx: &mpsc::Sender<Result<ProviderEvent, ProviderError>>,
) -> Result<(), ProviderError> {
    let mut parser = SseParser::new();
    let mut pending_stop: Option<StopReason> = None;

    while let Some(bytes) = response.chunk().await? {
        for sse_event in parser.feed(&bytes)? {
            if !handle_sse_event(sse_event, &mut pending_stop, tx).await? {
                return Ok(());
            }
        }
    }

    if let Some(tail) = parser.finish()? {
        if !handle_sse_event(tail, &mut pending_stop, tx).await? {
            return Ok(());
        }
    }

    let stop = pending_stop.unwrap_or(StopReason::EndTurn);
    let _ = tx.send(Ok(ProviderEvent::Done(stop))).await;
    Ok(())
}

/// Processes one SSE event; returns `Ok(false)` when stream finished or receiver dropped.
async fn handle_sse_event(
    event: SseEvent,
    pending_stop: &mut Option<StopReason>,
    tx: &mpsc::Sender<Result<ProviderEvent, ProviderError>>,
) -> Result<bool, ProviderError> {
    let data = event.data.trim();
    if data.is_empty() {
        return Ok(true);
    }
    if data == "[DONE]" {
        let stop = pending_stop.take().unwrap_or(StopReason::EndTurn);
        let _ = tx.send(Ok(ProviderEvent::Done(stop))).await;
        return Ok(false);
    }

    let parsed = parse_chunk_json(data)?;
    for delta in parsed.deltas {
        if tx.send(Ok(delta)).await.is_err() {
            return Ok(false);
        }
    }
    if let Some(usage) = parsed.usage {
        if tx.send(Ok(ProviderEvent::Usage(usage))).await.is_err() {
            return Ok(false);
        }
    }
    if let Some(reason) = parsed.finish_reason {
        // Hold finish_reason until [DONE]/EOF so trailing usage chunks arrive before Done.
        *pending_stop = Some(reason);
    }
    Ok(true)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ParsedChunk {
    deltas: Vec<ProviderEvent>,
    usage: Option<TokenUsage>,
    finish_reason: Option<StopReason>,
}

#[derive(Debug, Deserialize)]
struct WireChunk {
    #[serde(default)]
    choices: Vec<WireChoice>,
    usage: Option<WireUsage>,
    error: Option<WireError>,
}

#[derive(Debug, Deserialize)]
struct WireError {
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireChoice {
    delta: Option<WireDelta>,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireDelta {
    content: Option<String>,
    reasoning_content: Option<String>,
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Vec<WireToolCallDelta>,
}

#[derive(Debug, Deserialize)]
struct WireToolCallDelta {
    #[serde(default)]
    index: usize,
    id: Option<String>,
    function: Option<WireFunctionDelta>,
}

#[derive(Debug, Deserialize)]
struct WireFunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireUsage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    prompt_tokens_details: Option<WirePromptDetails>,
    completion_tokens_details: Option<WireCompletionDetails>,
}

#[derive(Debug, Deserialize)]
struct WirePromptDetails {
    cached_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct WireCompletionDetails {
    reasoning_tokens: Option<u64>,
}

fn parse_chunk_json(raw: &str) -> Result<ParsedChunk, ProviderError> {
    let chunk: WireChunk = serde_json::from_str(raw)?;
    if let Some(err) = chunk.error {
        return Err(ProviderError::Api(
            err.message
                .unwrap_or_else(|| "Mid-stream provider error".into()),
        ));
    }
    let mut out = ParsedChunk::default();

    if let Some(choice) = chunk.choices.into_iter().next() {
        if let Some(delta) = choice.delta {
            if let Some(thinking) = delta.reasoning_content.or(delta.reasoning) {
                if !thinking.is_empty() {
                    out.deltas.push(ProviderEvent::ThinkingDelta(thinking));
                }
            }
            if let Some(text) = delta.content {
                if !text.is_empty() {
                    out.deltas.push(ProviderEvent::TextDelta(text));
                }
            }
            for tc in delta.tool_calls {
                let name = tc.function.as_ref().and_then(|f| f.name.clone());
                if tc.id.is_some() || name.is_some() {
                    out.deltas.push(ProviderEvent::ToolCallStart {
                        index: tc.index,
                        id: tc.id.unwrap_or_default(),
                        name: name.unwrap_or_default(),
                    });
                }
                if let Some(args) = tc.function.and_then(|f| f.arguments) {
                    if !args.is_empty() {
                        out.deltas.push(ProviderEvent::ToolCallArgsDelta {
                            index: tc.index,
                            delta: args,
                        });
                    }
                }
            }
        }

        if let Some(reason) = choice.finish_reason {
            out.finish_reason = Some(map_stop_reason(&reason));
        }
    }

    if let Some(usage) = chunk.usage {
        out.usage = Some(TokenUsage {
            input_tokens: usage.prompt_tokens.unwrap_or(0),
            output_tokens: usage.completion_tokens.unwrap_or(0),
            cached_tokens: usage
                .prompt_tokens_details
                .and_then(|d| d.cached_tokens)
                .unwrap_or(0),
            reasoning_tokens: usage
                .completion_tokens_details
                .and_then(|d| d.reasoning_tokens)
                .unwrap_or(0),
        });
    }

    Ok(out)
}

fn map_stop_reason(reason: &str) -> StopReason {
    match reason {
        "stop" => StopReason::EndTurn,
        "tool_calls" | "function_call" => StopReason::ToolUse,
        "length" => StopReason::MaxTokens,
        "content_filter" => StopReason::ContentFilter,
        other => StopReason::Other(other.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct WireModelsResponse {
    #[serde(default)]
    data: Vec<WireModelEntry>,
}

#[derive(Debug, Deserialize)]
struct WireModelEntry {
    id: String,
    name: Option<String>,
    pricing: Option<WireModelPricing>,
}

#[derive(Debug, Deserialize)]
struct WireModelPricing {
    prompt: Option<String>,
    completion: Option<String>,
}

/// Parses an OpenAI-compatible `/models` JSON payload into sorted [`ModelInfo`] entries.
pub fn parse_models_json(
    raw: &str,
    profile: &ProviderProfile,
) -> Result<Vec<ModelInfo>, ProviderError> {
    let parsed: WireModelsResponse = serde_json::from_str(raw)?;
    let is_openrouter = profile.base_url.contains("openrouter.ai");

    let mut models: Vec<ModelInfo> = parsed
        .data
        .into_iter()
        .map(|entry| {
            let is_free = if is_openrouter {
                entry.id.ends_with(":free")
                    || entry.pricing.as_ref().is_some_and(|p| {
                        is_zero_price(p.prompt.as_deref()) && is_zero_price(p.completion.as_deref())
                    })
            } else {
                true
            };

            ModelInfo {
                id: entry.id,
                name: entry.name,
                is_free,
            }
        })
        .collect();

    models.sort_by(|a, b| b.is_free.cmp(&a.is_free).then_with(|| a.id.cmp(&b.id)));
    Ok(models)
}

fn is_zero_price(raw: Option<&str>) -> bool {
    raw.and_then(|s| s.trim().parse::<f64>().ok())
        .is_some_and(|v| v == 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ToolDefinition;
    use crate::provider::StreamAccumulator;

    #[test]
    fn build_request_body_translates_system_tools_and_tool_results() {
        let profile = crate::config::AppConfig::default().profiles["nvidia"].clone();
        let provider = OpenAiCompatProvider::new("nvidia", profile, "test-key");

        let req = CompletionRequest::new(
            "nvidia/nemotron-3.5-super-vl-120b-a12b",
            vec![
                Message::user("Read Cargo.toml"),
                Message {
                    role: Role::Assistant,
                    content: vec![ContentBlock::ToolCall {
                        id: "call_1".into(),
                        name: "read_file".into(),
                        arguments: json!({ "path": "Cargo.toml" }),
                    }],
                },
                Message::tool_result("call_1", "[package]", false),
            ],
        )
        .with_system("You are helpful.")
        .with_tools(vec![ToolDefinition {
            name: "read_file".into(),
            description: "Read file".into(),
            parameters: json!({ "type": "object" }),
        }]);

        let body = provider.build_request_body(&req);
        assert_eq!(body["model"], "nvidia/nemotron-3.5-super-vl-120b-a12b");
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(body["messages"][3]["role"], "tool");
        assert_eq!(body["tools"][0]["function"]["name"], "read_file");
    }

    #[test]
    fn opencode_go_profile_sends_session_header() {
        let go = crate::config::AppConfig::default().profiles["opencode-go"].clone();
        let provider = OpenAiCompatProvider::new("opencode-go", go, "test-key");
        assert!(provider.go_session_id.is_some());

        let openrouter = crate::config::AppConfig::default().profiles["openrouter"].clone();
        let other = OpenAiCompatProvider::new("openrouter", openrouter, "test-key");
        assert!(other.go_session_id.is_none());
    }

    #[test]
    fn parses_nvidia_reasoning_content_and_openrouter_tool_deltas() {
        let c1 = r#"{"choices":[{"delta":{"reasoning_content":"Thinking..."}}]}"#;
        let c2 = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_7","function":{"name":"read_file","arguments":"{\"path\":"}}]}}]}"#;
        let c3 = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"src/lib.rs\"}"}}]},"finish_reason":"tool_calls"}]}"#;
        let c4 = r#"{"choices":[],"usage":{"prompt_tokens":42,"completion_tokens":15}}"#;

        let mut acc = StreamAccumulator::new();
        for raw in [c1, c2, c3, c4] {
            let parsed = parse_chunk_json(raw).unwrap();
            for event in &parsed.deltas {
                acc.push(event);
            }
        }

        let msg = acc.finish().unwrap();
        assert_eq!(
            msg.content,
            vec![
                ContentBlock::Thinking {
                    thinking: "Thinking...".into(),
                },
                ContentBlock::ToolCall {
                    id: "call_7".into(),
                    name: "read_file".into(),
                    arguments: json!({ "path": "src/lib.rs" }),
                },
            ]
        );

        let usage_chunk = parse_chunk_json(c4).unwrap();
        assert_eq!(
            usage_chunk.usage,
            Some(TokenUsage {
                input_tokens: 42,
                output_tokens: 15,
                cached_tokens: 0,
                reasoning_tokens: 0,
            })
        );
    }

    #[test]
    fn parses_openrouter_reasoning_alias_field() {
        let raw = r#"{"choices":[{"delta":{"reasoning":"step 1","content":"Hello!"}}]}"#;
        let parsed = parse_chunk_json(raw).unwrap();
        assert_eq!(
            parsed.deltas,
            vec![
                ProviderEvent::ThinkingDelta("step 1".into()),
                ProviderEvent::TextDelta("Hello!".into()),
            ]
        );
    }

    #[test]
    fn parses_nvidia_and_openrouter_models_lists() {
        let cfg = crate::config::AppConfig::default();

        let nv_json = r#"{"data":[
            {"id":"nvidia/nemotron-3.5-super-vl-120b-a12b"},
            {"id":"nvidia/nemotron-3.5-bolt-e4b"}
        ]}"#;
        let nv_models = parse_models_json(nv_json, &cfg.profiles["nvidia"]).unwrap();
        assert_eq!(nv_models.len(), 2);
        assert!(nv_models.iter().all(|m| m.is_free));
        assert_eq!(nv_models[0].id, "nvidia/nemotron-3.5-bolt-e4b");

        let or_json = r#"{"data":[
            {"id":"anthropic/claude-sonnet-4.6","name":"Claude Sonnet 4.6","pricing":{"prompt":"0.000003","completion":"0.000015"}},
            {"id":"nvidia/nemotron-3.5-super-vl:free","name":"Nemotron Free","pricing":{"prompt":"0","completion":"0"}}
        ]}"#;
        let or_models = parse_models_json(or_json, &cfg.profiles["openrouter"]).unwrap();
        assert_eq!(or_models[0].id, "nvidia/nemotron-3.5-super-vl:free");
        assert!(or_models[0].is_free);
        assert!(!or_models[1].is_free);
    }

    #[test]
    fn parse_chunk_json_surfaces_mid_stream_error() {
        let raw = r#"{"error":{"message":"Upstream rate limit exceeded"}}"#;
        let err = parse_chunk_json(raw).unwrap_err();
        assert!(
            matches!(err, ProviderError::Api(ref msg) if msg == "Upstream rate limit exceeded"),
            "unexpected error: {err:?}"
        );

        let fallback = r#"{"error":{}}"#;
        let err2 = parse_chunk_json(fallback).unwrap_err();
        assert!(matches!(err2, ProviderError::Api(ref msg) if msg == "Mid-stream provider error"));
    }
}
