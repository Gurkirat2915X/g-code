//! Core headless runtime for the `g-code` coding agent harness.

pub mod agent;
pub mod anthropic;
pub mod compact;
pub mod config;
pub mod installer;
pub mod mcp;
pub mod media;
pub mod model;
pub mod openai_compat;
pub mod paths;
pub mod policy;
pub mod provider;
pub mod services;
pub mod skills;
pub mod sound;
pub mod sse;
pub mod storage;
pub mod tools;
pub mod toolset;
pub mod updater;
pub mod web;
pub mod workspace;

pub use agent::{AgentConfig, AgentUiEvent, ApprovalDecision, ApprovalRequest, run_agent_loop};
pub use anthropic::AnthropicProvider;
pub use compact::{
    AUTO_COMPACT_THRESHOLD_PCT, COMPACT_KEEP_RECENT_MESSAGES, CompactionOutcome,
    DEFAULT_CONTEXT_WINDOW, MAX_AUTO_COMPACT_RETRIES, MICRO_COMPACT_KEEP_RECENT_MESSAGES,
    build_compacted_seed_message, compact_messages_with_provider, compact_wire_history,
    estimate_history_tokens, should_auto_compact,
};
pub use config::{
    ApiKeySource, AppConfig, AuthStore, McpConfig, McpServerConfig, McpTrustStore, ProviderKind,
    ProviderProfile, ProviderQuirks, SoundSettings, WebSearchProvider, WebSearchSettings,
    expand_env_vars, load_workspace_mcp_servers,
};
pub use mcp::{
    McpManager, McpPreset, McpServerSnapshot, McpServerSource, McpServerStatus, McpToolInfo,
    browser_mcp_presets, command_exists_on_path,
};
pub use media::{
    EncodedImage, encode_image_file, encode_rgba_clipboard, is_image_extension,
    unquote_dragged_path,
};
pub use updater::{
    PendingReleaseNotes, load_last_release_notes, save_release_notes_after_update,
    take_pending_release_notes,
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
pub use skills::{SkillCatalog, SkillEntry, SkillScope};
pub use sound::{SoundEvent, play_sound_for_event, play_sound_force};
pub use storage::{
    LoadedSession, RestoredTurn, SessionMeta, SessionRecord, SessionStore, SessionSummary,
    format_relative_age,
};
pub use tools::{
    ToolExecutionOutput, build_unified_diff, execute_tool, execute_tool_with_context,
    execute_tool_with_services, execute_tool_with_stream, preview_tool_diff,
    resolve_workspace_path, summarize_tool_target, tool_definitions,
};
pub use toolset::{DeferredTool, TOOL_SEARCH_NAME, ToolRegistry, tool_search_definition};
pub use web::{
    WEB_SEARCH_BACKENDS, WebSearchConfig, WebSearchResult, exec_web_fetch, exec_web_search,
    resolve_web_key_with_source, test_search_provider_key, url_host_label, validate_fetch_url,
    web_tool_definitions,
};
pub use workspace::{
    WorkspaceSummary, build_agent_system_prompt, build_agent_system_prompt_with_extras,
    inspect_workspace, load_global_instructions, load_workspace_instructions,
};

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
