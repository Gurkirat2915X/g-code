//! Core headless runtime for the `g-code` coding agent harness.

pub mod agent;
pub mod anthropic;
pub mod compact;
pub mod config;
pub mod daemon_client;
pub mod diagnostics;
pub mod gspace;
pub mod hashline;
pub mod hooks;
pub mod installer;
pub mod lsp;
pub mod mcp;
pub mod media;
pub mod memory;
pub mod model;
pub mod openai_compat;
pub mod patch;
pub mod paths;
pub mod policy;
pub mod provider;
pub mod repomap;
pub mod rules;
pub mod sandbox;
pub mod server;
pub mod services;
pub mod skills;
pub mod snapshot;
pub mod sound;
pub mod sse;
pub mod storage;
pub mod sysbin;
pub mod todo;
pub mod tools;
pub mod toolset;
pub mod trace;
pub mod updater;
pub mod web;
pub mod workspace;

pub use agent::{
    AgentConfig, AgentUiEvent, ApprovalDecision, ApprovalRequest, SubagentSnapshot,
    infer_context_window, run_agent_loop,
};
pub use anthropic::AnthropicProvider;
pub use compact::{
    AUTO_COMPACT_THRESHOLD_PCT, COMPACT_KEEP_RECENT_MESSAGES, CompactionOutcome,
    DEFAULT_CONTEXT_WINDOW, MAX_AUTO_COMPACT_RETRIES, MICRO_COMPACT_KEEP_RECENT_MESSAGES,
    build_compacted_seed_message, compact_messages_with_provider, compact_wire_history,
    estimate_history_tokens, should_auto_compact,
};
pub use config::{
    ApiKeySource, AppConfig, AuthStore, McpConfig, McpServerConfig, McpTrustStore, PermissionRules,
    ProviderKind, ProviderProfile, ProviderQuirks, RuleAction, SoundSettings, WebSearchProvider,
    WebSearchSettings, expand_env_vars, load_workspace_mcp_servers,
};
pub use diagnostics::{run_quick_diagnostics, supports_diagnostics_ext};
pub use gspace::{
    GModuleManifest, GModuleUpdateInfo, GSpaceInstallStage, auto_update_installed_gmodules,
    check_gmodule_updates, expected_gmodule_asset_names, gmodule_manifest_path,
    install_gmodule_from_github, load_gmodule_manifest, save_gmodule_manifest,
};
pub use hashline::{HashlineEdit, apply_hashline_edits, file_tag, format_hashlines, line_hash};
pub use hooks::{HookConfig, HookOutcome, run_event_hooks, run_post_tool_hooks, run_pre_tool_hooks};
pub use lsp::{exec_lsp, lsp_tool_definition};
pub use mcp::{
    McpManager, McpPreset, McpServerSnapshot, McpServerSource, McpServerStatus, McpToolInfo,
    browser_mcp_presets, command_exists_on_path,
};
pub use media::{
    EncodedImage, encode_image_file, encode_rgba_clipboard, is_image_extension,
    unquote_dragged_path,
};
pub use memory::{exec_memory, load_project_memory, memory_file_path, memory_tool_definition};
pub use updater::{
    PendingReleaseNotes, load_last_release_notes, save_release_notes_after_update,
    take_pending_release_notes,
};
pub use model::{
    AgentEvent, CompletionRequest, ContentBlock, Message, ModelInfo, ProviderEvent, Role,
    StopReason, TokenUsage, ToolDefinition,
};
pub use openai_compat::{HttpPool, OpenAiCompatProvider};
pub use patch::{PatchHunk, PatchOp, apply_patch_definition, exec_apply_patch, parse_patch};
pub use paths::AppPaths;
pub use policy::{ApprovalPreview, PermissionMode, PolicyDecision, PolicyEngine};
pub use provider::{BoxFuture, LlmProvider, ProviderError, ProviderStream, StreamAccumulator};
pub use repomap::{MAX_REPO_MAP_BYTES, build_repo_map, extract_file_symbols};
pub use rules::{PathRule, load_path_rules, matching_rules};
pub use sandbox::{
    DEFAULT_SPILL_THRESHOLD_BYTES, SandboxBackend, detect_sandbox_backend,
    is_sensitive_env_name, scrub_secret_env, spill_or_truncate_output,
};
pub use services::{
    ServiceLogsResult, ServiceManager, ServiceSnapshot, ServiceStartOutcome, ServiceStatus,
    spawn_shell_wrapped,
};
pub use skills::{SkillCatalog, SkillEntry, SkillScope};
pub use snapshot::SnapshotStore;
pub use sound::{SoundEvent, play_sound_for_event, play_sound_force};
pub use storage::{
    LoadedSession, RestoredTurn, SessionMeta, SessionRecord, SessionStore, SessionSummary,
    format_relative_age,
};
pub use todo::{
    TodoItem, TodoStatus, exec_todowrite, format_todo_list, format_todo_summary_badge,
    todo_tool_definitions,
};
pub use tools::{
    ToolExecutionOutput, build_unified_diff, execute_tool, execute_tool_with_context,
    execute_tool_with_services, execute_tool_with_stream, preview_tool_diff,
    resolve_workspace_path, summarize_tool_target, tool_definitions,
};
pub use toolset::{DeferredTool, TOOL_SEARCH_NAME, ToolRegistry, tool_search_definition};
pub use trace::{TraceSpan, TraceSummary, TraceWriter, summarize_trace_file};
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
