//! Anthropic Messages API (`/v1/messages`) wire adapter for Claude models.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::ProviderProfile;
use crate::model::{
    CompletionRequest, ContentBlock, ModelInfo, ProviderEvent, Role, StopReason, TokenUsage,
};
use crate::openai_compat::HttpPool;
use crate::provider::{BoxFuture, LlmProvider, ProviderError, ProviderStream};
use crate::sse::{SseEvent, SseParser};

const ANTHROPIC_API_VERSION: &str = "2023-06-01";
const DEFAULT_MAX_TOKENS: u32 = 4096;

/// Provider adapter for Anthropic's `/v1/messages` streaming endpoint.
#[derive(Debug, Clone)]
pub struct AnthropicProvider {
    id: String,
    client: reqwest::Client,
    profile: ProviderProfile,
    api_key: String,
}

impl AnthropicProvider {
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
        Self::with_client(id, pool.client().clone(), profile, api_key)
    }

    /// Creates an adapter with a caller-provided `reqwest::Client`.
    pub fn with_client(
        id: impl Into<String>,
        client: reqwest::Client,
        profile: ProviderProfile,
        api_key: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            client,
            profile,
            api_key: api_key.into(),
        }
    }

    fn messages_url(&self) -> String {
        format!("{}/messages", self.profile.base_url.trim_end_matches('/'))
    }

    fn models_url(&self) -> String {
        format!("{}/models", self.profile.base_url.trim_end_matches('/'))
    }

    fn apply_headers(&self, mut builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if !self.api_key.is_empty() {
            builder = builder.header("x-api-key", &self.api_key);
        }
        builder = builder.header("anthropic-version", ANTHROPIC_API_VERSION);
        for (name, val) in &self.profile.quirks.extra_headers {
            builder = builder.header(name, val);
        }
        builder
    }

    /// Fetches available Claude models from `GET /v1/models`.
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let req = self.apply_headers(self.client.get(self.models_url()));
        let response = req.send().await?;
        let status = response.status();
        if !status.is_success() {
            let err_body = response.text().await.unwrap_or_default();
            return Err(ProviderError::HttpStatus {
                status: status.as_u16(),
                body: err_body,
            });
        }
        let body = response.text().await?;
        parse_models_json(&body)
    }
}

impl LlmProvider for AnthropicProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn stream_chat(
        &self,
        req: CompletionRequest,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
        Box::pin(async move {
            let body = build_request_body(&req);
            let request = self
                .apply_headers(self.client.post(self.messages_url()))
                .header("content-type", "application/json")
                .json(&body);

            let response = request.send().await?;
            let status = response.status();
            if !status.is_success() {
                let err_body = response.text().await.unwrap_or_default();
                return Err(ProviderError::HttpStatus {
                    status: status.as_u16(),
                    body: err_body,
                });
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

/// Builds an Anthropic `/v1/messages` request payload from canonical [`CompletionRequest`].
pub fn build_request_body(req: &CompletionRequest) -> Value {
    let mut system_parts: Vec<String> = Vec::new();
    if let Some(sys) = &req.system {
        if !sys.trim().is_empty() {
            system_parts.push(sys.clone());
        }
    }

    let mut wire_messages: Vec<Value> = Vec::new();
    for msg in &req.messages {
        match msg.role {
            Role::System => {
                let txt = msg.text();
                if !txt.trim().is_empty() {
                    system_parts.push(txt);
                }
            }
            Role::User => {
                let blocks = build_user_blocks(&msg.content);
                if !blocks.is_empty() {
                    push_merged_message(&mut wire_messages, "user", blocks);
                }
            }
            Role::Tool => {
                let extra_images: Vec<Value> = msg
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Image {
                            media_type,
                            data_base64,
                            ..
                        } => Some(json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": data_base64,
                            }
                        })),
                        _ => None,
                    })
                    .collect();
                let mut blocks = Vec::new();
                // Attach images to the first tool_result only; cloning them into every
                // result would duplicate image payloads when one Tool message carries
                // multiple tool_result blocks.
                let mut first_tool_result = true;
                for block in &msg.content {
                    if let ContentBlock::ToolResult {
                        tool_call_id,
                        content,
                        is_error,
                    } = block
                    {
                        let tool_content = if extra_images.is_empty() || !first_tool_result {
                            Value::String(content.clone())
                        } else {
                            let mut arr = vec![json!({ "type": "text", "text": content })];
                            arr.extend(extra_images.clone());
                            Value::Array(arr)
                        };
                        first_tool_result = false;
                        blocks.push(json!({
                            "type": "tool_result",
                            "tool_use_id": tool_call_id,
                            "content": tool_content,
                            "is_error": is_error,
                        }));
                    }
                }
                if !blocks.is_empty() {
                    push_merged_message(&mut wire_messages, "user", blocks);
                }
            }
            Role::Assistant => {
                let mut blocks = Vec::new();
                for block in &msg.content {
                    match block {
                        ContentBlock::Text { text } if !text.is_empty() => {
                            blocks.push(json!({ "type": "text", "text": text }));
                        }
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                        } => {
                            blocks.push(json!({
                                "type": "tool_use",
                                "id": id,
                                "name": name,
                                "input": arguments,
                            }));
                        }
                        // Unsigned client-stored thinking blocks cannot be replayed verbatim.
                        ContentBlock::Thinking { .. }
                        | ContentBlock::Text { .. }
                        | ContentBlock::ToolResult { .. }
                        | ContentBlock::Image { .. } => {}
                    }
                }
                if !blocks.is_empty() {
                    push_merged_message(&mut wire_messages, "assistant", blocks);
                }
            }
        }
    }

    let mut body = json!({
        "model": req.model,
        "max_tokens": req.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
        "messages": wire_messages,
        "stream": true,
    });

    if !system_parts.is_empty() {
        body["system"] = json!([{
            "type": "text",
            "text": system_parts.join("\n\n"),
            "cache_control": { "type": "ephemeral" },
        }]);
    }
    if !req.tools.is_empty() {
        let mut tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                })
            })
            .collect();
        if let Some(last_tool) = tools.last_mut().and_then(Value::as_object_mut) {
            last_tool.insert(
                "cache_control".to_string(),
                json!({ "type": "ephemeral" }),
            );
        }
        body["tools"] = Value::Array(tools);
    }
    // Place an ephemeral breakpoint near the end of conversation history for high cache reuse across tool turns.
    if let Some(msgs) = body.get_mut("messages").and_then(Value::as_array_mut) {
        if msgs.len() >= 2 {
            let target_idx = msgs.len() - 2;
            if let Some(blocks) = msgs[target_idx]
                .get_mut("content")
                .and_then(Value::as_array_mut)
            {
                if let Some(last_block) = blocks.last_mut().and_then(Value::as_object_mut) {
                    last_block.insert(
                        "cache_control".to_string(),
                        json!({ "type": "ephemeral" }),
                    );
                }
            }
        }
    }
    if let Some(temp) = req.temperature {
        body["temperature"] = json!(temp);
    }

    body
}

fn build_user_blocks(blocks: &[ContentBlock]) -> Vec<Value> {
    let mut out = Vec::new();
    for b in blocks {
        match b {
            ContentBlock::Text { text } if !text.is_empty() => {
                out.push(json!({ "type": "text", "text": text }));
            }
            ContentBlock::Image {
                media_type,
                data_base64,
                ..
            } => {
                out.push(json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": media_type,
                        "data": data_base64,
                    }
                }));
            }
            ContentBlock::ToolResult {
                tool_call_id,
                content,
                is_error,
            } => {
                out.push(json!({
                    "type": "tool_result",
                    "tool_use_id": tool_call_id,
                    "content": content,
                    "is_error": is_error,
                }));
            }
            _ => {}
        }
    }
    out
}

fn push_merged_message(out: &mut Vec<Value>, role: &str, mut blocks: Vec<Value>) {
    if let Some(last) = out.last_mut() {
        if last.get("role").and_then(Value::as_str) == Some(role) {
            if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut) {
                arr.append(&mut blocks);
                return;
            }
        }
    }
    out.push(json!({
        "role": role,
        "content": blocks,
    }));
}

#[derive(Debug, Default)]
struct AnthropicStreamState {
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    stop_reason: Option<StopReason>,
    block_types: BTreeMap<usize, String>,
    finished: bool,
}

async fn stream_sse_response(
    mut response: reqwest::Response,
    tx: &mpsc::Sender<Result<ProviderEvent, ProviderError>>,
) -> Result<(), ProviderError> {
    let mut parser = SseParser::new();
    let mut state = AnthropicStreamState::default();

    while let Some(bytes) = response.chunk().await? {
        for sse_event in parser.feed(&bytes)? {
            if !handle_sse_event(sse_event, &mut state, tx).await? {
                return Ok(());
            }
        }
    }

    if let Some(tail) = parser.finish()? {
        if !handle_sse_event(tail, &mut state, tx).await? {
            return Ok(());
        }
    }

    if !state.finished {
        let stop = state.stop_reason.take().unwrap_or(StopReason::EndTurn);
        let _ = tx.send(Ok(ProviderEvent::Done(stop))).await;
    }
    Ok(())
}

async fn handle_sse_event(
    event: SseEvent,
    state: &mut AnthropicStreamState,
    tx: &mpsc::Sender<Result<ProviderEvent, ProviderError>>,
) -> Result<bool, ProviderError> {
    let data = event.data.trim();
    if data.is_empty() {
        return Ok(true);
    }
    let ev_name = event.event.as_deref().unwrap_or("");
    let events = parse_sse_payload(ev_name, data, state)?;
    for pe in events {
        if matches!(pe, ProviderEvent::Done(_)) {
            state.finished = true;
        }
        if tx.send(Ok(pe)).await.is_err() {
            return Ok(false);
        }
    }
    Ok(!state.finished)
}

fn parse_sse_payload(
    event_name: &str,
    data: &str,
    state: &mut AnthropicStreamState,
) -> Result<Vec<ProviderEvent>, ProviderError> {
    let val: Value = serde_json::from_str(data)?;
    let kind = if !event_name.is_empty() {
        event_name
    } else {
        val.get("type").and_then(Value::as_str).unwrap_or("")
    };

    let mut out = Vec::new();
    match kind {
        "message_start" => {
            if let Some(usage) = val.pointer("/message/usage") {
                state.input_tokens = usage
                    .get("input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                state.cached_tokens = usage
                    .get("cache_read_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
            }
        }
        "content_block_start" => {
            let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(cb) = val.get("content_block") {
                let ctype = cb.get("type").and_then(Value::as_str).unwrap_or("");
                state.block_types.insert(idx, ctype.to_string());
                match ctype {
                    "tool_use" => {
                        let id = cb
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = cb
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        out.push(ProviderEvent::ToolCallStart {
                            index: idx,
                            id,
                            name,
                        });
                    }
                    "text" => {
                        if let Some(txt) = cb.get("text").and_then(Value::as_str) {
                            if !txt.is_empty() {
                                out.push(ProviderEvent::TextDelta(txt.to_string()));
                            }
                        }
                    }
                    "thinking" => {
                        if let Some(th) = cb.get("thinking").and_then(Value::as_str) {
                            if !th.is_empty() {
                                out.push(ProviderEvent::ThinkingDelta(th.to_string()));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "content_block_delta" => {
            let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(delta) = val.get("delta") {
                match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text_delta" => {
                        if let Some(txt) = delta.get("text").and_then(Value::as_str) {
                            if !txt.is_empty() {
                                out.push(ProviderEvent::TextDelta(txt.to_string()));
                            }
                        }
                    }
                    "thinking_delta" => {
                        if let Some(th) = delta.get("thinking").and_then(Value::as_str) {
                            if !th.is_empty() {
                                out.push(ProviderEvent::ThinkingDelta(th.to_string()));
                            }
                        }
                    }
                    "input_json_delta" => {
                        if let Some(pj) = delta.get("partial_json").and_then(Value::as_str) {
                            if !pj.is_empty() {
                                out.push(ProviderEvent::ToolCallArgsDelta {
                                    index: idx,
                                    delta: pj.to_string(),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "message_delta" => {
            if let Some(reason) = val.pointer("/delta/stop_reason").and_then(Value::as_str) {
                state.stop_reason = Some(map_stop_reason(reason));
            }
            if let Some(out_tok) = val.pointer("/usage/output_tokens").and_then(Value::as_u64) {
                state.output_tokens = out_tok;
                out.push(ProviderEvent::Usage(TokenUsage {
                    input_tokens: state.input_tokens,
                    output_tokens: state.output_tokens,
                    cached_tokens: state.cached_tokens,
                    reasoning_tokens: 0,
                }));
            }
        }
        "message_stop" => {
            let stop = state.stop_reason.take().unwrap_or(StopReason::EndTurn);
            out.push(ProviderEvent::Done(stop));
        }
        "error" => {
            let msg = val
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or(data)
                .to_string();
            // The HTTP response was already 200; report 503 so the agent's
            // `is_transient_provider_error` retry logic treats mid-stream provider
            // failures (e.g. transient overload) as retryable.
            return Err(ProviderError::HttpStatus {
                status: 503,
                body: msg,
            });
        }
        _ => {}
    }

    Ok(out)
}

fn map_stop_reason(reason: &str) -> StopReason {
    match reason {
        "end_turn" | "stop_sequence" => StopReason::EndTurn,
        "tool_use" => StopReason::ToolUse,
        "max_tokens" => StopReason::MaxTokens,
        other => StopReason::Other(other.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct AnthropicModelsResponse {
    #[serde(default)]
    data: Vec<AnthropicModelDto>,
}

#[derive(Debug, Deserialize)]
struct AnthropicModelDto {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
}

fn parse_models_json(body: &str) -> Result<Vec<ModelInfo>, ProviderError> {
    let parsed: AnthropicModelsResponse = serde_json::from_str(body)?;
    let mut models: Vec<ModelInfo> = parsed
        .data
        .into_iter()
        .map(|m| ModelInfo {
            id: m.id,
            name: m.display_name,
            is_free: false,
        })
        .collect();
    models.sort_by(|a, b| a.id.cmp(&b.id));
    models.dedup_by(|a, b| a.id == b.id);
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Message, ToolDefinition};
    use crate::provider::StreamAccumulator;

    #[test]
    fn build_request_body_translates_system_tools_and_tool_results() {
        let req = CompletionRequest::new(
            "claude-sonnet-4-20250514",
            vec![
                Message::user("Inspect Cargo.toml"),
                Message {
                    role: Role::Assistant,
                    content: vec![
                        ContentBlock::Thinking {
                            thinking: "internal".into(),
                        },
                        ContentBlock::ToolCall {
                            id: "toolu_1".into(),
                            name: "read_file".into(),
                            arguments: json!({ "path": "Cargo.toml" }),
                        },
                    ],
                },
                Message::tool_result("toolu_1", "[package]\nname = \"g-code\"", false),
            ],
        )
        .with_system("You are g-code.")
        .with_tools(vec![ToolDefinition {
            name: "read_file".into(),
            description: "Read file contents".into(),
            parameters: json!({ "type": "object" }),
        }]);

        let body = build_request_body(&req);
        assert_eq!(body["system"][0]["type"], "text");
        assert_eq!(body["system"][0]["text"], "You are g-code.");
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["tools"][0]["name"], "read_file");
        assert!(body["tools"][0]["input_schema"].is_object());
        assert_eq!(body["tools"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["messages"][1]["role"], "assistant");
        assert_eq!(body["messages"][1]["content"].as_array().unwrap().len(), 1);
        assert_eq!(body["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(
            body["messages"][1]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
        assert_eq!(body["messages"][2]["role"], "user");
        assert_eq!(body["messages"][2]["content"][0]["type"], "tool_result");
        assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], "toolu_1");
    }

    #[test]
    fn attaches_extra_images_to_only_the_first_tool_result() {
        let req = CompletionRequest::new(
            "claude-sonnet-4-20250514",
            vec![Message {
                role: Role::Tool,
                content: vec![
                    ContentBlock::ToolResult {
                        tool_call_id: "toolu_1".into(),
                        content: "first".into(),
                        is_error: false,
                    },
                    ContentBlock::ToolResult {
                        tool_call_id: "toolu_2".into(),
                        content: "second".into(),
                        is_error: false,
                    },
                    ContentBlock::Image {
                        media_type: "image/png".into(),
                        data_base64: "aGVsbG8=".into(),
                        label: None,
                    },
                ],
            }],
        );

        let body = build_request_body(&req);
        let content = body["messages"][0]["content"].as_array().unwrap();
        let results: Vec<&Value> = content
            .iter()
            .filter(|b| b["type"] == "tool_result")
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(
            results[0]["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| b["type"] == "image")
                .count(),
            1
        );
        assert!(results[1]["content"].is_string());
    }

    #[test]
    fn parses_anthropic_text_thinking_tool_use_and_usage_stream() {
        let events = [
            (
                "message_start",
                r#"{"type":"message_start","message":{"usage":{"input_tokens":120,"cache_read_input_tokens":40}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Checking workspace"}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Reading file."}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_9","name":"read_file","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"src/main.rs\"}"}}"#,
            ),
            (
                "message_delta",
                r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":55}}"#,
            ),
            ("message_stop", r#"{"type":"message_stop"}"#),
        ];

        let mut st = AnthropicStreamState::default();
        let mut acc = StreamAccumulator::new();
        let mut usage = None;
        let mut stop = None;

        for (ev, data) in events {
            for pe in parse_sse_payload(ev, data, &mut st).unwrap() {
                if let ProviderEvent::Usage(u) = pe {
                    usage = Some(u);
                }
                if let ProviderEvent::Done(ref r) = pe {
                    stop = Some(r.clone());
                }
                acc.push(&pe);
            }
        }

        let msg = acc.finish().unwrap();
        assert_eq!(stop, Some(StopReason::ToolUse));
        assert_eq!(
            usage,
            Some(TokenUsage {
                input_tokens: 120,
                output_tokens: 55,
                cached_tokens: 40,
                reasoning_tokens: 0,
            })
        );
        assert_eq!(msg.content.len(), 3);
        assert_eq!(
            msg.content[2],
            ContentBlock::ToolCall {
                id: "toolu_9".into(),
                name: "read_file".into(),
                arguments: json!({ "path": "src/main.rs" }),
            }
        );
    }

    #[test]
    fn parses_anthropic_models_list() {
        let json = r#"{
            "data": [
                {"id": "claude-sonnet-4-20250514", "display_name": "Claude Sonnet 4"},
                {"id": "claude-3-5-haiku-latest", "display_name": "Claude 3.5 Haiku"}
            ]
        }"#;
        let models = parse_models_json(json).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "claude-3-5-haiku-latest");
        assert!(!models[0].is_free);
    }
}
