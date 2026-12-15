//! Provider trait, streaming contract, and incremental chunk accumulator.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use serde_json::Value;
use thiserror::Error;
use tokio::sync::mpsc;

use crate::model::{CompletionRequest, ContentBlock, Message, ProviderEvent, Role};

/// Boxed `Send` future used so `LlmProvider` remains dyn-compatible (`Arc<dyn LlmProvider>`).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Channel receiving normalized streaming events from a provider call.
pub type ProviderStream = mpsc::Receiver<Result<ProviderEvent, ProviderError>>;

/// Errors returned while configuring, calling, or decoding an LLM provider.
#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("missing API key for profile '{profile}' (expected env var '{env_var}')")]
    MissingApiKey { profile: String, env_var: String },

    #[error("unknown provider profile '{0}'")]
    UnknownProfile(String),

    #[error("provider returned HTTP {status}: {body}")]
    HttpStatus { status: u16, body: String },

    #[error("HTTP transport error: {0}")]
    Transport(#[from] reqwest::Error),

    #[error("JSON serialization/deserialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid SSE stream payload: {0}")]
    InvalidStream(String),

    #[error("provider API error: {0}")]
    Api(String),

    #[error("request cancelled")]
    Cancelled,
}

/// Uniform async interface implemented by every wire protocol adapter.
pub trait LlmProvider: Send + Sync {
    /// Short identifier for this provider adapter (e.g. `"nvidia"`, `"openrouter"`).
    fn id(&self) -> &str;

    /// Opens a streaming chat completion and emits normalized [`ProviderEvent`]s.
    fn stream_chat(
        &self,
        req: CompletionRequest,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>>;
}

#[derive(Debug, Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

/// Stitches streaming text, thinking, and fragmented tool-call JSON deltas into one assistant [`Message`].
#[derive(Debug, Default)]
pub struct StreamAccumulator {
    text: String,
    thinking: String,
    tool_calls: BTreeMap<usize, PartialToolCall>,
}

impl StreamAccumulator {
    /// Creates an empty accumulator for a single assistant response turn.
    pub fn new() -> Self {
        Self::default()
    }

    /// Incorporates one incoming [`ProviderEvent`] delta.
    pub fn push(&mut self, event: &ProviderEvent) {
        match event {
            ProviderEvent::TextDelta(delta) => self.text.push_str(delta),
            ProviderEvent::ThinkingDelta(delta) => self.thinking.push_str(delta),
            ProviderEvent::ToolCallStart { index, id, name } => {
                let entry = self.tool_calls.entry(*index).or_default();
                if !id.is_empty() {
                    entry.id = id.clone();
                }
                if !name.is_empty() {
                    entry.name = name.clone();
                }
            }
            ProviderEvent::ToolCallArgsDelta { index, delta } => {
                self.tool_calls
                    .entry(*index)
                    .or_default()
                    .arguments
                    .push_str(delta);
            }
            ProviderEvent::Usage(_) | ProviderEvent::Done(_) => {}
        }
    }

    /// Finalizes accumulated chunks and parses tool-call JSON arguments into canonical [`ContentBlock`]s.
    pub fn finish(self) -> Result<Message, ProviderError> {
        let mut content = Vec::new();

        if !self.thinking.is_empty() {
            content.push(ContentBlock::Thinking {
                thinking: self.thinking,
            });
        }
        if !self.text.is_empty() {
            content.push(ContentBlock::Text { text: self.text });
        }

        for (_, call) in self.tool_calls {
            // Parameterless tools may stream an empty argument string.
            let arguments: Value = if call.arguments.trim().is_empty() {
                Value::Object(Default::default())
            } else {
                serde_json::from_str(&call.arguments)?
            };

            content.push(ContentBlock::ToolCall {
                id: call.id,
                name: call.name,
                arguments,
            });
        }

        Ok(Message {
            role: Role::Assistant,
            content,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{StopReason, TokenUsage};
    use serde_json::json;

    #[test]
    fn accumulator_stitches_text_thinking_and_fragmented_tool_calls() {
        let events = vec![
            ProviderEvent::ThinkingDelta("Let me check ".into()),
            ProviderEvent::ThinkingDelta("Cargo.toml.".into()),
            ProviderEvent::TextDelta("Reading file ".into()),
            ProviderEvent::TextDelta("now.".into()),
            ProviderEvent::ToolCallStart {
                index: 0,
                id: "call_abc".into(),
                name: "read_file".into(),
            },
            ProviderEvent::ToolCallArgsDelta {
                index: 0,
                delta: r#"{"path":"Cargo"#.into(),
            },
            ProviderEvent::ToolCallArgsDelta {
                index: 0,
                delta: r#".toml"}"#.into(),
            },
            ProviderEvent::Usage(TokenUsage {
                input_tokens: 12,
                output_tokens: 8,
                cached_tokens: 0,
                reasoning_tokens: 0,
            }),
            ProviderEvent::Done(StopReason::ToolUse),
        ];

        let mut acc = StreamAccumulator::new();
        for event in &events {
            acc.push(event);
        }

        let msg = acc.finish().unwrap();
        assert_eq!(msg.role, Role::Assistant);
        assert_eq!(
            msg.content,
            vec![
                ContentBlock::Thinking {
                    thinking: "Let me check Cargo.toml.".into(),
                },
                ContentBlock::Text {
                    text: "Reading file now.".into(),
                },
                ContentBlock::ToolCall {
                    id: "call_abc".into(),
                    name: "read_file".into(),
                    arguments: json!({ "path": "Cargo.toml" }),
                },
            ]
        );
    }

    #[test]
    fn accumulator_rejects_invalid_tool_json() {
        let mut acc = StreamAccumulator::new();
        acc.push(&ProviderEvent::ToolCallStart {
            index: 0,
            id: "call_bad".into(),
            name: "read_file".into(),
        });
        acc.push(&ProviderEvent::ToolCallArgsDelta {
            index: 0,
            delta: "{not valid json".into(),
        });

        let err = acc.finish().unwrap_err();
        assert!(matches!(err, ProviderError::Json(_)));
    }
}
