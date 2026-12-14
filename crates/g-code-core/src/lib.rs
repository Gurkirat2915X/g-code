//! Core headless runtime for the `g-code` coding agent harness.

pub mod config;
pub mod installer;
pub mod model;
pub mod openai_compat;
pub mod paths;
pub mod provider;
pub mod sse;
pub mod storage;
pub mod updater;

pub use config::{ApiKeySource, AppConfig, AuthStore, ProviderKind, ProviderProfile, ProviderQuirks};
pub use model::{
    AgentEvent, CompletionRequest, ContentBlock, Message, ModelInfo, ProviderEvent, Role,
    StopReason, TokenUsage, ToolDefinition,
};
pub use openai_compat::{HttpPool, OpenAiCompatProvider};
pub use paths::AppPaths;
pub use provider::{BoxFuture, LlmProvider, ProviderError, ProviderStream, StreamAccumulator};
pub use storage::{
    LoadedSession, RestoredTurn, SessionMeta, SessionRecord, SessionStore, SessionSummary,
    format_relative_age,
};
