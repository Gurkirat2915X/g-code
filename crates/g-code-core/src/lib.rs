//! Core headless runtime for the `g-code` coding agent harness.

pub mod agent;
pub mod anthropic;
pub mod config;
pub mod installer;
pub mod model;
pub mod openai_compat;
pub mod paths;
pub mod policy;
pub mod provider;
pub mod services;
pub mod sse;
pub mod storage;
pub mod tools;
pub mod updater;
pub mod workspace;

pub use agent::{AgentConfig, AgentUiEvent, ApprovalDecision, ApprovalRequest, run_agent_loop};
pub use anthropic::AnthropicProvider;
pub use config::{
    ApiKeySource, AppConfig, AuthStore, ProviderKind, ProviderProfile, ProviderQuirks,
};
pub use model::{
    AgentEvent, CompletionRequest, ContentBlock, Message, ModelInfo, ProviderEvent, Role,
    StopReason, TokenUsage, ToolDefinition,
};
pub use openai_compat::{HttpPool, OpenAiCompatProvider};
pub use paths::AppPaths;
pub use policy::{ApprovalPreview, PermissionMode, PolicyDecision, PolicyEngine};
pub use provider::{BoxFuture, LlmProvider, ProviderError, ProviderStream, StreamAccumulator};
pub use services::{
    ServiceLogsResult, ServiceManager, ServiceSnapshot, ServiceStartOutcome, ServiceStatus,
    spawn_shell_wrapped,
};
pub use storage::{
    LoadedSession, RestoredTurn, SessionMeta, SessionRecord, SessionStore, SessionSummary,
    format_relative_age,
};
pub use tools::{
    ToolExecutionOutput, build_unified_diff, execute_tool, execute_tool_with_services,
    execute_tool_with_stream, preview_tool_diff, resolve_workspace_path, summarize_tool_target,
    tool_definitions,
};
pub use workspace::{WorkspaceSummary, build_agent_system_prompt, inspect_workspace};

/// Instantiates the right wire-protocol [`LlmProvider`] for `profile.kind`.
pub fn build_provider(
    id: impl Into<String>,
    pool: &HttpPool,
    profile: ProviderProfile,
    api_key: impl Into<String>,
) -> Box<dyn LlmProvider> {
    match profile.kind {
        ProviderKind::OpenAiCompat => {
            Box::new(OpenAiCompatProvider::with_pool(id, pool, profile, api_key))
        }
        ProviderKind::Anthropic => {
            Box::new(AnthropicProvider::with_pool(id, pool, profile, api_key))
        }
    }
}

/// Fetches the model catalog from any supported [`ProviderKind`].
pub async fn list_provider_models(
    id: &str,
    pool: &HttpPool,
    profile: ProviderProfile,
    api_key: String,
) -> Result<Vec<ModelInfo>, ProviderError> {
    match profile.kind {
        ProviderKind::OpenAiCompat => {
            OpenAiCompatProvider::with_pool(id, pool, profile, api_key)
                .list_models()
                .await
        }
        ProviderKind::Anthropic => {
            AnthropicProvider::with_pool(id, pool, profile, api_key)
                .list_models()
                .await
        }
    }
}
