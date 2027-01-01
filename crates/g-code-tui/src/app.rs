//! Pure state machine, session persistence hooks, slash-command handling, and unit tests.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ratatui::layout::{Position, Rect};
use ratatui::text::Line;
use tokio::sync::{mpsc, oneshot};

use g_code_core::storage::unix_now_secs;
use g_code_core::{
    AgentUiEvent, AppConfig, AppPaths, ApprovalDecision, ApprovalPreview, AuthStore, ContentBlock,
    EncodedImage, McpManager, McpTrustStore, Message, PermissionMode, PolicyEngine, ProviderEvent,
    ProviderProfile, Role, ServiceManager, SessionStore, SessionSummary, SkillCatalog,
    SnapshotStore, SoundEvent, StopReason, StreamAccumulator, SubagentSnapshot, TodoItem,
    TokenUsage, build_agent_system_prompt_with_extras, encode_image_file, estimate_history_tokens,
    format_todo_list, load_global_instructions, load_last_release_notes, play_sound_for_event,
    play_sound_force, summarize_tool_target, take_pending_release_notes, unquote_dragged_path,
};

use crate::checkpoints_ui::CheckpointsModalState;
use crate::gspace_ui::GSpaceModalState;
use crate::help::{HelpModalState, ScreenContext};
use crate::mcp_ui::McpModalState;
use crate::picker::{ModelPickerState, PickerFocus};
use crate::release_notes_ui::ReleaseNotesModalState;
use crate::services_ui::ServicesModalState;
use crate::sessions::SessionPickerState;
use crate::setup::{SetupMode, SetupWizardState};
use crate::skills_ui::SkillsModalState;
use crate::subagents_ui::SubagentsModalState;
use crate::widgets::TextInput;

/// Number of recent transcript entries rendered initially when resuming long sessions.
pub const HISTORY_PAGE_SIZE: usize = 40;

pub const CHAT_SYSTEM_PROMPT: &str =
    "You are g-code, a helpful, concise Rust and software engineering assistant.";

/// Built-in slash commands shown in `/` autocomplete suggestions.
pub const SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/new", "Start a new chat session (Ctrl+L)"),
    ("/compact", "Summarize older context turns (/compact [focus])"),
    ("/model", "Open provider & model picker (Ctrl+M)"),
    ("/mcp", "Inspect rmcp MCP servers, trust workspace, and tools"),
    ("/sessions", "Resume or manage saved chats (Ctrl+S)"),
    ("/services", "Inspect, restart, or stop background services"),
    ("/g-space", "Browse g-space optional modules & install paths"),
    ("/g-hub", "Launch g-hub desktop app if installed"),
    ("/settings", "Open Settings (max steps, search, sound, paths)"),
    ("/usage", "Show 200k context & token breakdown (Ctrl+U)"),
    ("/ask", "Permission mode: Ask before writes & shell"),
    (
        "/auto",
        "Permission mode: Auto-allow workspace writes & edits",
    ),
    (
        "/yolo",
        "Permission mode: Auto-approve all tools & commands",
    ),
    ("/setup", "Configure providers & test API keys"),
    ("/skills", "Browse & invoke local/global SKILL.md skills"),
    ("/image", "Attach an image file (/image <path>, Alt+V, or drag-drop)"),
    ("/whatsnew", "Show What's New release notes for this version"),
    ("/secret", "Toggle Secret Mode (stealth theme, no saving)"),
    ("/chat", "Switch to simple Chat mode (web/chat tools only)"),
    ("/code", "Switch back to full g-code coding mode"),
    ("/sound", "Toggle notification sounds (/sound [on|off|test|status])"),
    ("/undo", "Undo last turn and restore files from shadow git snapshot"),
    ("/redo", "Redo an undone turn and restore snapshot"),
    ("/checkpoints", "Open rollback picker for saved turn checkpoints"),
    ("/rollback", "Alias for /checkpoints"),
    ("/todos", "Show the agent's tracked session todo list"),
    ("/agents", "Inspect running & recent child subagents"),
    ("/review", "Run an independent read-only critic review on git diff"),
    ("/copy", "Copy latest assistant reply to clipboard"),
    ("/mouse", "Toggle mouse capture (off = drag-select chat text)"),
    ("/thinking", "Expand or minimize thinking blocks (Ctrl+T)"),
    ("/clear", "Clear current chat (Ctrl+L)"),
    (
        "/help",
        "Open contextual options & shortcuts dialog (Ctrl+H)",
    ),
    ("/update", "Check GitHub for newer release & auto-install"),
    ("/exit", "Exit g-code"),
    ("/quit", "Exit g-code"),
];

/// Launch-time options passed from `g-code-cli` into `run_tui`.
#[derive(Debug, Clone, Default)]
pub struct TuiLaunchOptions {
    pub initial_target: Option<String>,
    pub secret_mode: bool,
    pub continue_latest: bool,
    pub open_sessions_on_start: bool,
    pub resume_session_id: Option<String>,
    pub open_setup_on_start: bool,
    pub disable_update_check: bool,
    pub permission_mode: PermissionMode,
}

/// Execution state for one rendered tool card inside an assistant turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCardStatus {
    Running,
    Done,
    Error,
}

/// Compact collapsible tool execution card shown inside [`ChatEntry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallCard {
    pub id: String,
    pub name: String,
    pub target: String,
    pub status: ToolCardStatus,
    pub summary: String,
    pub output: String,
    pub diff: Option<String>,
    pub expanded: bool,
}

/// Pending interactive confirmation waiting for the user (`y`/`a`/`n`/`Esc`).
pub struct PendingApproval {
    pub call_id: String,
    pub preview: ApprovalPreview,
    pub reply_tx: oneshot::Sender<ApprovalDecision>,
}

impl fmt::Debug for PendingApproval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingApproval")
            .field("call_id", &self.call_id)
            .field("preview", &self.preview)
            .finish()
    }
}

/// Visual role of an item in the TUI transcript pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    User,
    Assistant,
    System,
}

/// Single rendered turn or notice shown in the chat transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatEntry {
    pub role: ChatRole,
    pub thinking: String,
    pub content: String,
    pub tool_calls: Vec<ToolCallCard>,
}

/// Action returned to the async event loop after submitting composer text.
#[derive(Debug)]
pub enum SubmitAction {
    StartAgent {
        profile_name: String,
        profile: ProviderProfile,
        api_key: String,
        model: String,
        cwd: PathBuf,
        system_prompt: String,
        history: Vec<Message>,
    },
    Compact {
        profile_name: String,
        profile: ProviderProfile,
        api_key: String,
        model: String,
        cwd: PathBuf,
        system_prompt: String,
        history: Vec<Message>,
        focus: Option<String>,
    },
    OpenModelPicker {
        profile: String,
    },
    OpenMcp,
    OpenSetup,
    CheckForUpdates,
    Quit,
}

/// Action returned to the async event loop after a left mouse click.
#[derive(Debug, PartialEq, Eq)]
pub enum ClickAction {
    Redraw,
    SubmitComposer,
    CancelStream,
    CyclePermissionMode,
    ApprovalAction(&'static str),
    OpenModelPicker(String),
    FetchCatalog(String),
    RefreshCatalog(String),
    RunCommand(&'static str),
    SetupAction(&'static str),
    ServiceAction(&'static str),
    SkillsAction(&'static str),
    McpAction(&'static str),
    GSpaceInstall(usize),
    GSpaceUninstall(usize),
    SendQueuedNow(usize),
    RemoveQueued(usize),
    RollbackCheckpoint(usize),
    ActivateSettingsRow(usize),
}

/// Screen rectangles recorded during rendering so mouse clicks hit exact UI controls.
#[derive(Debug, Default, Clone)]
pub struct UiHitboxes {
    pub model_badge: Option<Rect>,
    pub settings_modal: Option<Rect>,
    pub settings_rows: Vec<(Rect, usize)>,
    pub secret_badge: Option<Rect>,
    pub mode_badge: Option<Rect>,
    pub services_badge: Option<Rect>,
    pub subagents_badge: Option<Rect>,
    pub load_older_banner: Option<Rect>,
    pub scrollbar_track: Option<Rect>,
    pub composer_text_area: Option<Rect>,
    pub composer_h_scroll: usize,
    pub send_or_cancel_btn: Option<Rect>,
    pub thinking_rows: Vec<Rect>,
    /// `(screen_rect, entry_idx, max_scroll_from_top)` for scrollable expanded thinking blocks.
    pub thinking_scroll_rects: Vec<(Rect, usize, usize)>,
    pub tool_card_rows: Vec<(Rect, usize, usize)>,
    pub approval_modal: Option<Rect>,
    pub approval_actions: Vec<(Rect, &'static str)>,
    pub command_rows: Vec<(Rect, &'static str)>,
    pub footer_actions: Vec<(Rect, &'static str)>,
    pub picker_modal: Option<Rect>,
    pub picker_provider_panel: Option<Rect>,
    pub picker_model_panel: Option<Rect>,
    pub picker_provider_search: Option<Rect>,
    pub picker_provider_tabs: Vec<(Rect, String)>,
    pub picker_free_toggle: Option<Rect>,
    pub picker_refresh_btn: Option<Rect>,
    pub picker_search_area: Option<Rect>,
    pub picker_model_rows: Vec<(Rect, usize)>,
    pub picker_use_btn: Option<Rect>,
    pub picker_focus_btn: Option<Rect>,
    pub picker_close_btn: Option<Rect>,
    pub picker_add_provider_btn: Option<Rect>,
    pub sessions_modal: Option<Rect>,
    pub sessions_cwd_toggle: Option<Rect>,
    pub sessions_new_btn: Option<Rect>,
    pub sessions_search_area: Option<Rect>,
    pub sessions_rows: Vec<(Rect, usize)>,
    pub sessions_resume_btn: Option<Rect>,
    pub sessions_delete_btn: Option<Rect>,
    pub sessions_close_btn: Option<Rect>,
    pub setup_modal: Option<Rect>,
    pub setup_rows: Vec<(Rect, usize)>,
    pub setup_actions: Vec<(Rect, &'static str)>,
    pub help_modal: Option<Rect>,
    pub help_rows: Vec<(Rect, usize)>,
    pub help_run_btn: Option<Rect>,
    pub help_close_btn: Option<Rect>,
    pub usage_badge: Option<Rect>,
    pub usage_modal: Option<Rect>,
    pub usage_close_btn: Option<Rect>,
    pub services_modal: Option<Rect>,
    pub services_rows: Vec<(Rect, usize)>,
    pub services_actions: Vec<(Rect, &'static str)>,
    pub skills_modal: Option<Rect>,
    pub skills_rows: Vec<(Rect, usize)>,
    pub skills_actions: Vec<(Rect, &'static str)>,
    pub mcp_modal: Option<Rect>,
    pub mcp_rows: Vec<(Rect, usize)>,
    pub mcp_actions: Vec<(Rect, &'static str)>,
    pub release_notes_modal: Option<Rect>,
    pub release_notes_close_btn: Option<Rect>,
    pub pending_image_chips: Vec<(Rect, usize)>,
    pub queued_send_btns: Vec<(Rect, usize)>,
    pub queued_remove_btns: Vec<(Rect, usize)>,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedEntryRender {
    pub(crate) role: ChatRole,
    pub(crate) md_width: u16,
    pub(crate) show_thinking: bool,
    pub(crate) secret_mode: bool,
    pub(crate) thinking_len: usize,
    pub(crate) thinking_scroll: Option<usize>,
    pub(crate) content_len: usize,
    pub(crate) tool_sig: u64,
    pub(crate) is_active: bool,
    pub(crate) spinner_frame: &'static str,
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) wrapped_rows: u16,
    pub(crate) line_positions: Vec<u16>,
    pub(crate) thinking_header_rel: Option<usize>,
    /// `(start_rel_line, end_rel_line_exclusive, max_scroll)` of the expanded thinking window.
    pub(crate) thinking_body_rel: Option<(usize, usize, usize)>,
    pub(crate) tool_header_rels: Vec<(usize, usize)>,
}

#[derive(Debug, Default)]
pub(crate) struct UsageTokenCache {
    pub(crate) prefix_count: usize,
    pub(crate) prefix_user: u64,
    pub(crate) prefix_thinking: u64,
    pub(crate) prefix_reply: u64,
    pub(crate) prefix_history_count: usize,
    pub(crate) prefix_image_count: u64,
    pub(crate) last_thinking_len: usize,
    pub(crate) last_thinking_tokens: u64,
    pub(crate) last_content_len: usize,
    pub(crate) last_content_tokens: u64,
    pub(crate) last_draft_len: usize,
    pub(crate) last_draft_tokens: u64,
    pub(crate) system_ptr: usize,
    pub(crate) system_len: usize,
    pub(crate) system_tokens: u64,
}

impl UsageTokenCache {
    pub(crate) fn invalidate_entries(&mut self) {
        self.prefix_count = 0;
        self.prefix_user = 0;
        self.prefix_thinking = 0;
        self.prefix_reply = 0;
        self.prefix_history_count = 0;
        self.prefix_image_count = 0;
        self.last_thinking_len = 0;
        self.last_thinking_tokens = 0;
        self.last_content_len = 0;
        self.last_content_tokens = 0;
    }
}

/// Saved turn + shadow-git tree checkpoint for `/undo` and `/redo`.
#[derive(Debug, Clone)]
pub struct UndoCheckpoint {
    pub tree_sha: Option<String>,
    pub history: Vec<Message>,
    pub entries: Vec<ChatEntry>,
}

/// UI and conversation state backed by optional JSONL session persistence.
#[derive(Debug)]
pub struct AppState {
    pub config: AppConfig,
    pub dotenv: BTreeMap<String, String>,
    pub auth: AuthStore,
    pub paths: AppPaths,
    pub launch_cwd: String,
    pub current_cwd: String,
    pub session_store: Option<SessionStore>,
    /// Off-thread session-listing channel; when set, `open_session_picker` lists
    /// sessions on a blocking thread and the picker opens once the list arrives.
    pub session_list_tx: Option<mpsc::UnboundedSender<Vec<SessionSummary>>>,
    pub active_session_id: Option<String>,
    pub secret_mode: bool,
    pub active_profile: String,
    pub active_model: String,
    pub history: Vec<Message>,
    pub entries: Vec<ChatEntry>,
    pub hidden_older_entries: Vec<ChatEntry>,
    pub persisted_turn_count: usize,
    pub skills: SkillCatalog,
    pub cached_system_prompt: String,
    pub composer: TextInput,
    pub scroll_from_bottom: u16,
    pub max_scroll: u16,
    pub show_thinking: bool,
    pub chat_mode: bool,
    /// Per-entry scroll offset (lines from top) for expanded thinking blocks; `None` = auto-follow bottom.
    pub thinking_scrolls: std::collections::HashMap<usize, usize>,
    pub is_streaming: bool,
    pub tick_count: usize,
    pub last_usage: Option<TokenUsage>,
    pub session_usage: TokenUsage,
    pub session_turns: usize,
    pub last_stop: Option<StopReason>,
    pub usage_open: bool,
    pub settings_open: bool,
    pub settings_selected: usize,
    pub permission_mode: PermissionMode,
    pub policy: Arc<Mutex<PolicyEngine>>,
    pub pending_approval: Option<PendingApproval>,
    pub command_selected_idx: usize,
    pub status_notice: String,
    pub picker: ModelPickerState,
    pub sessions_picker: SessionPickerState,
    pub setup: SetupWizardState,
    pub help: HelpModalState,
    pub services: Arc<ServiceManager>,
    pub services_modal: ServicesModalState,
    pub gspace_modal: GSpaceModalState,
    pub checkpoints_modal: CheckpointsModalState,
    pub skills_modal: SkillsModalState,
    pub mcp: Arc<McpManager>,
    pub mcp_trust: McpTrustStore,
    pub mcp_modal: McpModalState,
    pub pending_images: Vec<EncodedImage>,
    pub queued_prompts: std::collections::VecDeque<String>,
    pub prompt_history: Vec<String>,
    pub history_cursor: Option<usize>,
    pub history_draft: String,
    pub mouse_capture_enabled: bool,
    pub release_notes: ReleaseNotesModalState,
    pub snapshots: SnapshotStore,
    pub undo_stack: Vec<UndoCheckpoint>,
    pub redo_stack: Vec<UndoCheckpoint>,
    pub todos: Vec<TodoItem>,
    pub subagents: Vec<SubagentSnapshot>,
    pub subagents_modal: SubagentsModalState,
    pub hitboxes: UiHitboxes,
    pub(crate) render_cache: Vec<Option<CachedEntryRender>>,
    pub(crate) usage_cache: UsageTokenCache,
    accumulator: Option<StreamAccumulator>,
    turn_usage_counted: bool,
    needs_paragraph_break: bool,
}

impl AppState {
    /// Initializes TUI state from global config, `.env`, auth store, and launch options.
    pub fn new(
        config: AppConfig,
        dotenv: BTreeMap<String, String>,
        auth: AuthStore,
        paths: AppPaths,
        current_cwd: String,
        enable_storage: bool,
        opts: &TuiLaunchOptions,
    ) -> Self {
        let mut entries = Vec::new();
        let session_store = enable_storage.then(|| SessionStore::new(paths.sessions_dir()));

        let (active_profile, active_model, status_notice) =
            if opts.initial_target.is_none() && config.default_profile.trim().is_empty() {
                (String::new(), String::new(), "Run /setup".to_string())
            } else {
                match config.resolve_target(opts.initial_target.as_deref()) {
                    Ok((name, profile, model)) => {
                        let notice = match profile.resolve_api_key_with_sources(name, &dotenv, &auth) {
                            Ok(_) => "Ready".to_string(),
                            Err(err) => {
                                if !opts.open_setup_on_start {
                                    entries.push(ChatEntry {
                                        role: ChatRole::System,
                                        thinking: String::new(),
                                        content: format!("{err} (run /setup to add a key)"),
                                        tool_calls: Vec::new(),
                                    });
                                }
                                format!("Missing {}", profile.api_key_env)
                            }
                        };
                        (name.to_string(), model, notice)
                    }
                    Err(err) => {
                        entries.push(ChatEntry {
                            role: ChatRole::System,
                            thinking: String::new(),
                            content: format!("{err}; falling back to default profile."),
                            tool_calls: Vec::new(),
                        });
                        let fallback = &config.default_profile;
                        let model = config
                            .profiles
                            .get(fallback)
                            .map(|p| p.default_model.clone())
                            .unwrap_or_default();
                        (fallback.clone(), model, "Ready".to_string())
                    }
                }
            };

        let picker = ModelPickerState::new(&config, &dotenv, &auth);
        let mcp_trust = McpTrustStore::load(&paths.trusted_mcp_file());
        let mut release_notes = ReleaseNotesModalState::default();
        if let Some(pending) = take_pending_release_notes(&paths.pending_release_notes_file()) {
            release_notes.open_with(pending);
        }
        let skills =
            SkillCatalog::discover(Path::new(&current_cwd), Some(&paths.skills_dir()));
        let cached_system_prompt = build_agent_system_prompt_with_extras(
            Path::new(&current_cwd),
            load_global_instructions(&paths.config_dir).as_deref(),
            skills.format_system_prompt_xml().as_deref(),
        );

        let mut initial_policy = PolicyEngine::new(opts.permission_mode);
        initial_policy.set_rules(config.permissions.clone());
        let snapshots = SnapshotStore::new(paths.data_dir.join("snapshots"));

        Self {
            config,
            dotenv,
            auth,
            paths,
            launch_cwd: current_cwd.clone(),
            current_cwd,
            session_store,
            session_list_tx: None,
            active_session_id: None,
            secret_mode: opts.secret_mode,
            active_profile,
            active_model,
            history: Vec::new(),
            entries,
            hidden_older_entries: Vec::new(),
            persisted_turn_count: 0,
            skills,
            cached_system_prompt,
            composer: TextInput::default(),
            scroll_from_bottom: 0,
            max_scroll: 0,
            show_thinking: false,
            chat_mode: false,
            thinking_scrolls: std::collections::HashMap::new(),
            is_streaming: false,
            tick_count: 0,
            last_usage: None,
            session_usage: TokenUsage::default(),
            session_turns: 0,
            last_stop: None,
            usage_open: false,
            settings_open: false,
            settings_selected: 0,
            permission_mode: opts.permission_mode,
            policy: Arc::new(Mutex::new(initial_policy)),
            pending_approval: None,
            command_selected_idx: 0,
            status_notice,
            picker,
            sessions_picker: SessionPickerState::default(),
            setup: SetupWizardState::default(),
            help: HelpModalState::default(),
            services: Arc::new(ServiceManager::new()),
            services_modal: ServicesModalState::default(),
            gspace_modal: GSpaceModalState::default(),
            checkpoints_modal: CheckpointsModalState::default(),
            skills_modal: SkillsModalState::default(),
            mcp: Arc::new(McpManager::new()),
            mcp_trust,
            mcp_modal: McpModalState::default(),
            pending_images: Vec::new(),
            queued_prompts: std::collections::VecDeque::new(),
            prompt_history: Vec::new(),
            history_cursor: None,
            history_draft: String::new(),
            mouse_capture_enabled: true,
            release_notes,
            snapshots,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            todos: Vec::new(),
            subagents: Vec::new(),
            subagents_modal: SubagentsModalState::default(),
            hitboxes: UiHitboxes::default(),
            render_cache: Vec::new(),
            usage_cache: UsageTokenCache::default(),
            accumulator: None,
            turn_usage_counted: false,
            needs_paragraph_break: false,
        }
    }

    /// Attaches an encoded image to the next outgoing prompt (up to 4 images).
    pub fn attach_image(&mut self, mut img: EncodedImage) -> Result<String, String> {
        const MAX_IMAGES_PER_PROMPT: usize = 4;
        if self.pending_images.len() >= MAX_IMAGES_PER_PROMPT {
            return Err(format!(
                "Maximum {MAX_IMAGES_PER_PROMPT} image attachments per message (click a chip to remove)."
            ));
        }
        let base_label = img.label.clone();
        if self.pending_images.iter().any(|existing| existing.label == img.label) {
            let n = self.pending_images.len() + 1;
            img.label = format!("{n}-{base_label}");
        }
        let msg = format!(
            "Attached image `{}` ({}x{}, {})",
            img.label, img.width, img.height, img.media_type
        );
        self.pending_images.push(img);
        self.status_notice = msg.clone();
        Ok(msg)
    }

    /// Resolves `raw_path` relative to `current_cwd`, decodes/scales it, and attaches it.
    pub fn attach_image_from_path(&mut self, raw_path: &str) -> Result<String, String> {
        let cleaned = unquote_dragged_path(raw_path);
        if cleaned.is_empty() {
            return Err("Usage: /image <path-to-image>".into());
        }
        let p = Path::new(cleaned);
        let full = if p.is_absolute() {
            p.to_path_buf()
        } else {
            Path::new(&self.current_cwd).join(p)
        };
        let encoded = encode_image_file(&full)?;
        self.attach_image(encoded)
    }

    pub fn remove_pending_image(&mut self, idx: usize) {
        if idx < self.pending_images.len() {
            self.pending_images.remove(idx);
            self.status_notice = if self.pending_images.is_empty() {
                "Ready".into()
            } else {
                format!("{} image(s) attached", self.pending_images.len())
            };
        }
    }

    /// Refreshes local + global skills and cached workspace system prompt for `current_cwd`.
    pub fn refresh_workspace_context(&mut self) {
        let cwd_path = std::path::Path::new(&self.current_cwd);
        let global_skills = self.paths.skills_dir();
        self.skills = SkillCatalog::discover(cwd_path, Some(&global_skills));
        self.cached_system_prompt = build_agent_system_prompt_with_extras(
            cwd_path,
            load_global_instructions(&self.paths.config_dir).as_deref(),
            self.skills.format_system_prompt_xml().as_deref(),
        );
    }

    /// Loads one older page (`HISTORY_PAGE_SIZE`) from `hidden_older_entries` into the top of `entries`.
    pub fn load_older_history_page(&mut self) -> bool {
        if self.hidden_older_entries.is_empty() {
            return false;
        }
        let take_start = self
            .hidden_older_entries
            .len()
            .saturating_sub(HISTORY_PAGE_SIZE);
        let mut page: Vec<ChatEntry> = self.hidden_older_entries.drain(take_start..).collect();
        let old_entries = std::mem::take(&mut self.entries);
        page.extend(old_entries);
        self.entries = page;
        self.render_cache.clear();
        self.thinking_scrolls.clear();
        self.usage_cache.invalidate_entries();
        true
    }

    /// Replaces in-memory `history` with compacted messages, writes a JSONL checkpoint, and shows a notice.
    pub fn apply_compacted_context(
        &mut self,
        summary: String,
        compacted_messages: Vec<Message>,
        dropped_count: usize,
    ) {
        let kept_count = compacted_messages.len().saturating_sub(1);
        let kept_disk_idx = self.persisted_turn_count.saturating_sub(kept_count);
        if !self.secret_mode
            && let (Some(store), Some(id)) = (&self.session_store, &self.active_session_id)
        {
            let _ = store.append_compacted(id, &summary, kept_disk_idx);
        }
        self.history = compacted_messages;
        let est_tokens = estimate_history_tokens(&self.cached_system_prompt, &self.history);
        self.last_usage = Some(TokenUsage {
            input_tokens: est_tokens,
            ..Default::default()
        });
        self.push_system(format!(
            "🗜 Context compacted ({dropped_count} earlier messages summarized; {kept_count} recent messages retained)."
        ));
    }

    pub fn set_permission_mode(&mut self, mode: PermissionMode) {
        self.permission_mode = mode;
        if let Ok(mut guard) = self.policy.lock() {
            guard.set_mode(mode);
        }
        self.push_system(format!("Permission mode set to {}.", mode.label()));
    }

    pub fn cycle_permission_mode(&mut self) {
        let next = self.permission_mode.cycle();
        self.set_permission_mode(next);
    }

    pub fn toggle_tool_card(&mut self, entry_idx: usize, tool_idx: usize) {
        if let Some(entry) = self.entries.get_mut(entry_idx)
            && let Some(card) = entry.tool_calls.get_mut(tool_idx)
        {
            card.expanded = !card.expanded;
            if let Some(slot) = self.render_cache.get_mut(entry_idx) {
                *slot = None;
            }
        }
    }

    pub fn resolve_pending_approval(&mut self, action: &str) -> bool {
        let Some(pending) = self.pending_approval.take() else {
            return false;
        };
        match action {
            "approve_once" => {
                let _ = pending.reply_tx.send(ApprovalDecision::AllowOnce);
                self.status_notice = format!("Running {}...", pending.preview.tool_name);
                false
            }
            "approve_session" => {
                let _ = pending.reply_tx.send(ApprovalDecision::AllowSession);
                self.status_notice = format!("Running {}...", pending.preview.tool_name);
                false
            }
            "approve_deny" => {
                let _ = pending
                    .reply_tx
                    .send(ApprovalDecision::Deny("Declined by user".into()));
                self.status_notice = "Tool declined".into();
                false
            }
            "approve_cancel" => {
                drop(pending);
                true
            }
            _ => {
                self.pending_approval = Some(pending);
                false
            }
        }
    }

    pub fn tick(&mut self) {
        self.tick_count = self.tick_count.wrapping_add(1);
    }

    pub fn current_screen(&self) -> ScreenContext {
        if self.setup.open {
            ScreenContext::SetupWizard
        } else if self.sessions_picker.open {
            ScreenContext::SessionPicker
        } else if self.picker.open {
            ScreenContext::ModelPicker
        } else {
            ScreenContext::Chat
        }
    }

    /// Refreshes provider list and status notice after saving Setup Wizard edits.
    pub fn refresh_after_config_change(&mut self) {
        self.picker.cache.clear();
        self.picker
            .sync_providers(&self.config, &self.dotenv, &self.auth);
        self.setup.sync_providers(&self.config);
        if let Some(prof) = self.config.profiles.get(&self.active_profile) {
            if prof
                .resolve_api_key_with_sources(&self.active_profile, &self.dotenv, &self.auth)
                .is_ok()
            {
                self.status_notice = "Ready".into();
            }
        }
    }

    /// Toggles Secret Mode (stealth theme + starts a fresh empty chat with zero disk persistence).
    pub fn toggle_secret_mode(&mut self) {
        self.secret_mode = !self.secret_mode;
        self.clear_chat();
    }

    /// Opens the Session Resume picker. When a background listing channel is
    /// wired up (TUI runtime), sessions are listed off the UI thread and the
    /// picker opens once the list is ready; otherwise it falls back to a
    /// synchronous listing (tests / storage disabled).
    pub fn open_session_picker(&mut self) {
        if self.session_store.is_some()
            && let Some(tx) = self.session_list_tx.clone()
        {
            let sessions_dir = self.paths.sessions_dir();
            tokio::task::spawn_blocking(move || {
                let sessions = SessionStore::new(sessions_dir)
                    .list_sessions()
                    .unwrap_or_default();
                let _ = tx.send(sessions);
            });
            return;
        }
        let sessions = self
            .session_store
            .as_ref()
            .and_then(|s| s.list_sessions().ok())
            .unwrap_or_default();
        self.sessions_picker
            .open_with(sessions, self.current_cwd.clone(), unix_now_secs());
    }

    /// Loads a stored session from disk into the active chat view.
    pub fn resume_session(&mut self, session_id: &str) {
        let Some(store) = &self.session_store else {
            return;
        };
        match store.load_session(session_id) {
            Ok(loaded) => {
                self.history = loaded.to_messages();
                self.persisted_turn_count = loaded.turns.len();
                let mut restored_entries: Vec<ChatEntry> = Vec::new();
                for t in loaded.turns {
                    match t.role {
                        Role::User => restored_entries.push(ChatEntry {
                            role: ChatRole::User,
                            thinking: String::new(),
                            content: t.content,
                            tool_calls: Vec::new(),
                        }),
                        Role::Assistant => {
                            let tool_calls = t
                                .blocks
                                .iter()
                                .filter_map(|b| match b {
                                    ContentBlock::ToolCall {
                                        id,
                                        name,
                                        arguments,
                                    } => Some(ToolCallCard {
                                        id: id.clone(),
                                        name: name.clone(),
                                        target: summarize_tool_target(name, arguments),
                                        status: ToolCardStatus::Done,
                                        summary: format!(
                                            "{name} {}",
                                            summarize_tool_target(name, arguments)
                                        ),
                                        output: String::new(),
                                        diff: None,
                                        expanded: false,
                                    }),
                                    _ => None,
                                })
                                .collect();
                            restored_entries.push(ChatEntry {
                                role: ChatRole::Assistant,
                                thinking: t.thinking,
                                content: t.content,
                                tool_calls,
                            });
                        }
                        Role::Tool => {
                            for b in &t.blocks {
                                if let ContentBlock::ToolResult {
                                    tool_call_id,
                                    content,
                                    is_error,
                                } = b
                                {
                                    for entry in restored_entries.iter_mut().rev() {
                                        if let Some(card) = entry
                                            .tool_calls
                                            .iter_mut()
                                            .find(|c| c.id == *tool_call_id)
                                        {
                                            card.output = content.clone();
                                            card.status = if *is_error {
                                                ToolCardStatus::Error
                                            } else {
                                                ToolCardStatus::Done
                                            };
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        Role::System => restored_entries.push(ChatEntry {
                            role: ChatRole::System,
                            thinking: t.thinking,
                            content: t.content,
                            tool_calls: Vec::new(),
                        }),
                    }
                }
                self.todos = loaded.todos;
                self.undo_stack = loaded
                    .checkpoints
                    .into_iter()
                    .map(|(tree_sha, history_len, entries_len)| UndoCheckpoint {
                        tree_sha,
                        history: self.history.iter().take(history_len).cloned().collect(),
                        entries: restored_entries
                            .iter()
                            .take(entries_len)
                            .cloned()
                            .collect(),
                    })
                    .collect();
                self.redo_stack.clear();
                if restored_entries.len() > HISTORY_PAGE_SIZE {
                    let keep_start = restored_entries.len() - HISTORY_PAGE_SIZE;
                    self.entries = restored_entries.split_off(keep_start);
                    self.hidden_older_entries = restored_entries;
                } else {
                    self.hidden_older_entries.clear();
                    self.entries = restored_entries;
                }
                self.render_cache.clear();
        self.thinking_scrolls.clear();
                self.usage_cache.invalidate_entries();
                self.active_session_id = Some(loaded.meta.id);
                self.pending_images.clear();
                if let Ok(mut guard) = self.policy.lock() {
                    guard.clear_session_grants();
                }
                let prev_cwd = self.current_cwd.clone();
                if !loaded.meta.cwd.is_empty() {
                    self.current_cwd = loaded.meta.cwd;
                }
                if self.current_cwd != prev_cwd {
                    let env_path = Path::new(&self.current_cwd).join(".env");
                    self.dotenv = g_code_core::config::load_dotenv_file(&env_path);
                }
                self.subagents.clear();
                self.refresh_workspace_context();
                // Preserve the user's requested privacy mode: `g-code --secret -c`
                // or `--secret -r <id>` must not silently re-enable disk persistence.
                self.scroll_from_bottom = 0;
                self.last_usage = None;
                self.session_usage = TokenUsage::default();
                self.session_turns = 0;
                self.last_stop = None;
                self.usage_open = false;
                self.turn_usage_counted = false;
                if let Some(prof) = self.config.profiles.get(&loaded.current_profile) {
                    self.active_profile = loaded.current_profile;
                    self.active_model = loaded.current_model;
                    self.status_notice = if prof
                        .resolve_api_key_with_sources(
                            &self.active_profile,
                            &self.dotenv,
                            &self.auth,
                        )
                        .is_ok()
                    {
                        "Resumed".into()
                    } else {
                        format!("Missing {}", prof.api_key_env)
                    };
                } else {
                    self.status_notice = "Resumed".into();
                }
            }
            Err(err) => {
                self.push_system(format!("Failed to resume session '{session_id}': {err}"));
            }
        }
    }

    /// Deletes a session file and removes it from the Session Picker list.
    pub fn delete_selected_session(&mut self) {
        let Some(id) = self.sessions_picker.selected_session_id() else {
            return;
        };
        if let Some(store) = &self.session_store {
            if let Err(err) = store.delete_session(&id) {
                self.push_system(format!("Failed to delete session: {err}"));
                return;
            }
        }
        if self.active_session_id.as_deref() == Some(id.as_str()) {
            self.active_session_id = None;
        }
        self.sessions_picker.remove_by_id(&id);
    }

    /// Returns matching slash commands when the user is typing a `/...` command prefix.
    pub fn matching_commands(&self) -> Vec<(&'static str, &'static str)> {
        if self.is_streaming
            || !self.composer.text.starts_with('/')
            || self.composer.text.contains(' ')
        {
            return Vec::new();
        }
        let prefix = self.composer.text.as_str();
        SLASH_COMMANDS
            .iter()
            .copied()
            .filter(|(cmd, _)| cmd.starts_with(prefix))
            .collect()
    }

    pub fn autocomplete_command(&mut self) {
        if let Some(cmd) = self.selected_command() {
            self.composer.set(cmd);
            self.command_selected_idx = 0;
        }
    }

    pub fn selected_command(&self) -> Option<&'static str> {
        let list = self.matching_commands();
        if list.is_empty() {
            return None;
        }
        let idx = self.command_selected_idx.min(list.len() - 1);
        Some(list[idx].0)
    }

    pub fn move_command_up(&mut self) {
        let len = self.matching_commands().len();
        if len == 0 {
            self.command_selected_idx = 0;
            return;
        }
        self.command_selected_idx = self.command_selected_idx.min(len - 1);
        if self.command_selected_idx == 0 {
            self.command_selected_idx = len - 1;
        } else {
            self.command_selected_idx -= 1;
        }
    }

    pub fn move_command_down(&mut self) {
        let len = self.matching_commands().len();
        if len == 0 {
            self.command_selected_idx = 0;
            return;
        }
        self.command_selected_idx = (self.command_selected_idx + 1) % len;
    }

    pub fn clamp_command_selection(&mut self) {
        let len = self.matching_commands().len();
        if len == 0 {
            self.command_selected_idx = 0;
        } else if self.command_selected_idx >= len {
            self.command_selected_idx = len - 1;
        }
    }

    pub fn open_model_picker(&mut self, profile: &str, query: &str) {
        self.picker
            .sync_providers(&self.config, &self.dotenv, &self.auth);
        self.picker.open_for(profile, query);
    }

    pub fn open_default_model_picker(&mut self, profile: &str, return_to_setup: bool) {
        self.picker
            .sync_providers(&self.config, &self.dotenv, &self.auth);
        self.picker.open_for_default(profile, return_to_setup);
    }

    pub fn close_picker(&mut self) {
        let return_to_setup = self.picker.return_to_setup;
        self.picker.close();
        if return_to_setup {
            self.setup.sync_providers(&self.config);
            self.setup.mode = SetupMode::Browse;
            self.setup.open = true;
        }
    }

    pub fn confirm_picker_selection(&mut self) {
        let Some((profile_name, model_id)) = self.picker.selected_target() else {
            return;
        };
        let pick_default = self.picker.pick_default_mode;
        let return_to_setup = self.picker.return_to_setup;
        self.picker.close();
        if pick_default {
            self.apply_default_model_selection(&profile_name, model_id, return_to_setup);
        } else {
            self.apply_model_selection(&profile_name, model_id);
        }
    }

    pub fn apply_default_model_selection(
        &mut self,
        profile_name: &str,
        model: String,
        return_to_setup: bool,
    ) {
        let Some(prof) = self.config.profiles.get_mut(profile_name) else {
            self.push_system(format!("Unknown provider profile '{profile_name}'"));
            return;
        };
        prof.default_model = model.clone();
        self.config.default_profile = profile_name.to_string();
        self.setup.default_explicitly_chosen = true;

        let auth_err = self.auth.save(&self.paths.auth_file()).err();
        let save_err = self.config.save_to_path(&self.paths.config_file()).err();
        self.apply_model_selection(profile_name, model.clone());
        if let Some(ref err) = save_err.as_ref().or(auth_err.as_ref()) {
            self.push_system(format!(
                "Default updated in memory (config save failed: {err})"
            ));
        } else {
            self.push_system(format!("Default saved: {profile_name}:{model}"));
        }

        if return_to_setup {
            self.setup.sync_providers(&self.config);
            self.setup.mode = SetupMode::Browse;
            self.setup.open = true;
            self.setup.status_line = if let Some(err) = save_err {
                format!("Default set to {profile_name}:{model} (save failed: {err})")
            } else {
                format!("Default set to {profile_name}:{model}.")
            };
        }
    }

    pub fn apply_model_selection(&mut self, profile_name: &str, model: String) {
        let Some(profile) = self.config.profiles.get(profile_name) else {
            self.push_system(format!("Unknown provider profile '{profile_name}'"));
            return;
        };

        let (notice, warning) =
            match profile.resolve_api_key_with_sources(profile_name, &self.dotenv, &self.auth) {
                Ok(_) => ("Ready".to_string(), None),
                Err(err) => (
                    format!("Missing {}", profile.api_key_env),
                    Some(format!("Warning: {err}")),
                ),
            };
        if let Some(msg) = warning {
            self.push_system(msg);
        }

        self.active_profile = profile_name.to_string();
        self.active_model = model.clone();
        self.status_notice = notice;

        if !self.secret_mode {
            if let (Some(store), Some(id)) = (&self.session_store, &self.active_session_id) {
                let _ = store.append_model_change(id, profile_name, &model);
            }
        }
        self.push_system(format!("Switched to {profile_name}:{model}"));
    }

    /// Copies the latest non-empty assistant reply to the OS clipboard via `arboard`.
    pub fn copy_last_assistant_message(&mut self) {
        let Some(text) = self
            .entries
            .iter()
            .rev()
            .find(|e| e.role == ChatRole::Assistant && !e.content.trim().is_empty())
            .map(|e| e.content.clone())
        else {
            self.push_system("No assistant reply to copy yet.");
            return;
        };
        match arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text)) {
            Ok(()) => self.status_notice = "Copied reply to clipboard".into(),
            Err(err) => self.push_system(format!("Clipboard copy failed: {err}")),
        }
    }

    /// Pops the oldest queued prompt into the composer so the caller submits it
    /// through the same path as direct input (slash commands like `/model`,
    /// `/new`, or `/undo` are executed, not sent verbatim to the LLM).
    pub fn take_next_queued_prompt(&mut self) -> bool {
        match self.queued_prompts.pop_front() {
            Some(next) => {
                self.composer.set(next);
                true
            }
            None => false,
        }
    }

    pub fn toggle_thinking(&mut self) {
        self.show_thinking = !self.show_thinking;
    }

    pub fn clear_chat(&mut self) {
        self.history.clear();
        self.entries.clear();
        self.hidden_older_entries.clear();
        self.pending_images.clear();
        self.queued_prompts.clear();
        self.todos.clear();
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.persisted_turn_count = 0;
        self.render_cache.clear();
        self.thinking_scrolls.clear();
        self.usage_cache.invalidate_entries();
        self.active_session_id = None;
        if let Ok(mut guard) = self.policy.lock() {
            guard.clear_session_grants();
        }
        let prev_cwd = self.current_cwd.clone();
        self.current_cwd = self.launch_cwd.clone();
        if self.current_cwd != prev_cwd {
            self.dotenv = g_code_core::config::load_dotenv_file(
                &Path::new(&self.current_cwd).join(".env"),
            );
        }
        self.subagents.clear();
        self.refresh_workspace_context();
        self.last_usage = None;
        self.session_usage = TokenUsage::default();
        self.session_turns = 0;
        self.last_stop = None;
        self.usage_open = false;
        self.turn_usage_counted = false;
        self.scroll_from_bottom = 0;
        if let Ok((name, profile, model)) = self.config.resolve_target(None) {
            self.active_profile = name.to_string();
            self.active_model = model;
            self.status_notice = if self.secret_mode {
                "Secret Mode (no disk history)".into()
            } else if profile
                .resolve_api_key_with_sources(name, &self.dotenv, &self.auth)
                .is_ok()
            {
                "Ready".into()
            } else {
                format!("Missing {}", profile.api_key_env)
            };
        } else {
            self.status_notice = if self.secret_mode {
                "Secret Mode (no disk history)".into()
            } else {
                "Ready".into()
            };
        }
    }

    pub fn scroll_up(&mut self, lines: u16) {
        let paged = self.scroll_from_bottom >= self.max_scroll
            && !self.hidden_older_entries.is_empty()
            && self.load_older_history_page();
        let next = self.scroll_from_bottom.saturating_add(lines);
        self.scroll_from_bottom = if paged {
            next
        } else {
            next.min(self.max_scroll)
        };
    }

    pub fn scroll_down(&mut self, lines: u16) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(lines);
    }

    pub fn clamp_scroll(&mut self, max_scroll: u16) {
        self.max_scroll = max_scroll;
        self.scroll_from_bottom = self.scroll_from_bottom.min(max_scroll);
    }

    pub fn set_cursor_from_click(&mut self, click_x: u16) {
        if let Some(area) = self.hitboxes.composer_text_area {
            self.composer
                .set_cursor_from_click(area.x, click_x, self.hitboxes.composer_h_scroll);
        }
    }

    pub fn drag_composer_selection(&mut self, col: u16, row: u16) -> bool {
        if let Some(area) = self.hitboxes.composer_text_area
            && row == area.y
        {
            self.composer
                .drag_select_to_click(area.x, col, self.hitboxes.composer_h_scroll);
            return true;
        }
        false
    }

    /// Processes a left mouse click against recorded [`UiHitboxes`].
    pub fn handle_left_click(&mut self, col: u16, row: u16) -> Option<ClickAction> {
        let pos = Position::new(col, row);

        if self.pending_approval.is_some() {
            for (rect, action) in &self.hitboxes.approval_actions {
                if rect.contains(pos) {
                    return Some(ClickAction::ApprovalAction(*action));
                }
            }
            return None;
        }

        if self.settings_open {
            for (rect, idx) in &self.hitboxes.settings_rows {
                if rect.contains(pos) {
                    self.settings_selected = *idx;
                    return Some(ClickAction::ActivateSettingsRow(*idx));
                }
            }
            if self
                .hitboxes
                .settings_modal
                .is_some_and(|m| !m.contains(pos))
            {
                self.settings_open = false;
                return Some(ClickAction::Redraw);
            }
            return None;
        }

        if self.release_notes.open {
            if self
                .hitboxes
                .release_notes_close_btn
                .is_some_and(|r| r.contains(pos))
                || self
                    .hitboxes
                    .release_notes_modal
                    .is_some_and(|m| !m.contains(pos))
            {
                self.release_notes.close();
                return Some(ClickAction::Redraw);
            }
            return None;
        }

        if self.help.open {
            if self
                .hitboxes
                .help_close_btn
                .is_some_and(|r| r.contains(pos))
                || self.hitboxes.help_modal.is_some_and(|m| !m.contains(pos))
            {
                self.help.close();
                return Some(ClickAction::Redraw);
            }
            if self.hitboxes.help_run_btn.is_some_and(|r| r.contains(pos)) {
                if let Some(cmd) = self.help.selected_command() {
                    self.help.close();
                    return Some(ClickAction::RunCommand(cmd));
                }
                return None;
            }
            for (rect, idx) in &self.hitboxes.help_rows {
                if rect.contains(pos) {
                    if self.help.selected_idx == *idx {
                        if let Some(cmd) = self.help.selected_command() {
                            self.help.close();
                            return Some(ClickAction::RunCommand(cmd));
                        }
                    } else {
                        self.help.selected_idx = *idx;
                    }
                    return Some(ClickAction::Redraw);
                }
            }
            return None;
        }

        if self.setup.open {
            for (rect, action) in &self.hitboxes.setup_actions {
                if rect.contains(pos) {
                    return Some(ClickAction::SetupAction(*action));
                }
            }
            if matches!(self.setup.mode, SetupMode::Browse) {
                for (rect, idx) in &self.hitboxes.setup_rows {
                    if rect.contains(pos) {
                        if self.setup.selected_idx == *idx {
                            return Some(ClickAction::SetupAction("setup_edit"));
                        }
                        self.setup.selected_idx = *idx;
                        return Some(ClickAction::Redraw);
                    }
                }
            }
            for (rect, cmd) in &self.hitboxes.footer_actions {
                if rect.contains(pos) && *cmd == "/help" {
                    self.help.toggle(ScreenContext::SetupWizard);
                    return Some(ClickAction::Redraw);
                }
            }
            if self.hitboxes.setup_modal.is_some_and(|m| !m.contains(pos)) {
                return Some(ClickAction::SetupAction("setup_save"));
            }
            return None;
        }

        if self.checkpoints_modal.open {
            for (rect, stack_idx) in &self.checkpoints_modal.row_rects {
                if rect.contains(pos) {
                    return Some(ClickAction::RollbackCheckpoint(*stack_idx));
                }
            }
            if self
                .checkpoints_modal
                .modal_rect
                .is_some_and(|m| !m.contains(pos))
            {
                self.checkpoints_modal.close();
                return Some(ClickAction::Redraw);
            }
            return None;
        }

        if self.gspace_modal.open {
            if self.gspace_modal.installing.is_some() {
                if !self.gspace_modal.is_installing_busy() {
                    self.gspace_modal.installing = None;
                    return Some(ClickAction::Redraw);
                }
                return None;
            }
            for (rect, idx) in &self.gspace_modal.uninstall_btn_rects {
                if rect.contains(pos) {
                    return Some(ClickAction::GSpaceUninstall(*idx));
                }
            }
            for (rect, idx) in &self.gspace_modal.install_btn_rects {
                if rect.contains(pos) {
                    return Some(ClickAction::GSpaceInstall(*idx));
                }
            }
            if self
                .gspace_modal
                .modal_rect
                .is_some_and(|m| !m.contains(pos))
            {
                self.gspace_modal.close();
                return Some(ClickAction::Redraw);
            }
            return None;
        }

        if self.subagents_modal.open {
            if self
                .subagents_modal
                .close_rect
                .is_some_and(|r| r.contains(pos))
                || self
                    .subagents_modal
                    .modal_rect
                    .is_some_and(|m| !m.contains(pos))
            {
                self.subagents_modal.close();
                return Some(ClickAction::Redraw);
            }
            for (rect, idx) in &self.subagents_modal.row_rects {
                if rect.contains(pos) {
                    if self.subagents_modal.selected_idx != *idx {
                        self.subagents_modal.selected_idx = *idx;
                        self.subagents_modal.detail_scroll = 0;
                    }
                    return Some(ClickAction::Redraw);
                }
            }
            return None;
        }

        if self.mcp_modal.open {
            for (rect, action) in &self.hitboxes.mcp_actions {
                if rect.contains(pos) {
                    let act = *action;
                    if act == "mcp:close" {
                        self.mcp_modal.close();
                        return Some(ClickAction::Redraw);
                    }
                    return Some(ClickAction::McpAction(act));
                }
            }
            if self.hitboxes.mcp_modal.is_some_and(|m| !m.contains(pos)) {
                self.mcp_modal.close();
                return Some(ClickAction::Redraw);
            }
            for (rect, idx) in &self.hitboxes.mcp_rows {
                if rect.contains(pos) {
                    self.mcp_modal.select_row(*idx);
                    return Some(ClickAction::Redraw);
                }
            }
            return None;
        }

        if self.skills_modal.open {
            for (rect, action) in &self.hitboxes.skills_actions {
                if rect.contains(pos) {
                    let act = *action;
                    if act == "skills:close" {
                        self.skills_modal.close();
                        return Some(ClickAction::Redraw);
                    }
                    return Some(ClickAction::SkillsAction(act));
                }
            }
            if self
                .hitboxes
                .skills_modal
                .is_some_and(|m| !m.contains(pos))
            {
                self.skills_modal.close();
                return Some(ClickAction::Redraw);
            }
            for (rect, idx) in &self.hitboxes.skills_rows {
                if rect.contains(pos) {
                    self.skills_modal.selected_idx = *idx;
                    self.skills_modal.status_line.clear();
                    return Some(ClickAction::Redraw);
                }
            }
            return None;
        }

        if self.services_modal.open {
            for (rect, action) in &self.hitboxes.services_actions {
                if rect.contains(pos) {
                    let act = *action;
                    if act == "svc_close" {
                        self.services_modal.close();
                        return Some(ClickAction::Redraw);
                    }
                    return Some(ClickAction::ServiceAction(act));
                }
            }
            if self
                .hitboxes
                .services_modal
                .is_some_and(|m| !m.contains(pos))
            {
                self.services_modal.close();
                return Some(ClickAction::Redraw);
            }
            for (rect, idx) in &self.hitboxes.services_rows {
                if rect.contains(pos) {
                    self.services_modal.selected_idx = *idx;
                    self.services_modal.status_line.clear();
                    return Some(ClickAction::Redraw);
                }
            }
            return None;
        }

        if self.sessions_picker.open {
            if self
                .hitboxes
                .sessions_cwd_toggle
                .is_some_and(|r| r.contains(pos))
            {
                self.sessions_picker.toggle_cwd_only();
                return Some(ClickAction::Redraw);
            }
            if self
                .hitboxes
                .sessions_new_btn
                .is_some_and(|r| r.contains(pos))
            {
                self.sessions_picker.close();
                self.clear_chat();
                return Some(ClickAction::Redraw);
            }
            if self
                .hitboxes
                .sessions_resume_btn
                .is_some_and(|r| r.contains(pos))
            {
                if let Some(id) = self.sessions_picker.selected_session_id() {
                    self.sessions_picker.close();
                    self.resume_session(&id);
                }
                return Some(ClickAction::Redraw);
            }
            if self
                .hitboxes
                .sessions_delete_btn
                .is_some_and(|r| r.contains(pos))
            {
                self.delete_selected_session();
                return Some(ClickAction::Redraw);
            }
            if self
                .hitboxes
                .sessions_close_btn
                .is_some_and(|r| r.contains(pos))
                || self
                    .hitboxes
                    .sessions_modal
                    .is_some_and(|m| !m.contains(pos))
            {
                self.sessions_picker.close();
                return Some(ClickAction::Redraw);
            }
            for (rect, cmd) in &self.hitboxes.footer_actions {
                if rect.contains(pos) && *cmd == "/help" {
                    self.help.toggle(ScreenContext::SessionPicker);
                    return Some(ClickAction::Redraw);
                }
            }
            if let Some(search_rect) = self.hitboxes.sessions_search_area {
                if search_rect.contains(pos) {
                    self.sessions_picker
                        .search
                        .set_cursor_from_click(search_rect.x, col, 0);
                    return Some(ClickAction::Redraw);
                }
            }
            for (rect, filtered_idx) in &self.hitboxes.sessions_rows {
                if rect.contains(pos) {
                    if self.sessions_picker.selected_idx == *filtered_idx {
                        if let Some(id) = self.sessions_picker.selected_session_id() {
                            self.sessions_picker.close();
                            self.resume_session(&id);
                        }
                    } else {
                        self.sessions_picker.selected_idx = *filtered_idx;
                    }
                    return Some(ClickAction::Redraw);
                }
            }
            return None;
        }

        if self.picker.open {
            for (rect, name) in &self.hitboxes.picker_provider_tabs {
                if rect.contains(pos) {
                    let chosen = name.clone();
                    self.picker.focus = PickerFocus::Providers;
                    self.picker.select_provider(&chosen);
                    return Some(ClickAction::FetchCatalog(chosen));
                }
            }

            if self
                .hitboxes
                .picker_add_provider_btn
                .is_some_and(|r| r.contains(pos))
            {
                self.picker.close();
                self.setup.open_with(&self.config, false);
                return Some(ClickAction::Redraw);
            }

            if self
                .hitboxes
                .picker_focus_btn
                .is_some_and(|r| r.contains(pos))
            {
                self.picker.toggle_focus();
                return Some(ClickAction::Redraw);
            }

            if let Some(psearch) = self.hitboxes.picker_provider_search {
                if psearch.contains(pos) {
                    self.picker.focus = PickerFocus::Providers;
                    self.picker
                        .provider_search
                        .set_cursor_from_click(psearch.x, col, 0);
                    return Some(ClickAction::Redraw);
                }
            }

            if self
                .hitboxes
                .picker_free_toggle
                .is_some_and(|r| r.contains(pos))
            {
                self.picker.focus = PickerFocus::Models;
                self.picker.toggle_free_only();
                return Some(ClickAction::Redraw);
            }

            if self
                .hitboxes
                .picker_refresh_btn
                .is_some_and(|r| r.contains(pos))
            {
                self.picker.focus = PickerFocus::Models;
                return Some(ClickAction::RefreshCatalog(
                    self.picker.active_provider().to_string(),
                ));
            }

            if let Some(search_rect) = self.hitboxes.picker_search_area {
                if search_rect.contains(pos) {
                    self.picker.focus = PickerFocus::Models;
                    self.picker
                        .search
                        .set_cursor_from_click(search_rect.x, col, 0);
                    return Some(ClickAction::Redraw);
                }
            }

            if self
                .hitboxes
                .picker_use_btn
                .is_some_and(|r| r.contains(pos))
            {
                self.confirm_picker_selection();
                return Some(ClickAction::Redraw);
            }

            if self
                .hitboxes
                .picker_close_btn
                .is_some_and(|r| r.contains(pos))
            {
                self.close_picker();
                return Some(ClickAction::Redraw);
            }

            if self
                .hitboxes
                .picker_modal
                .is_some_and(|modal| !modal.contains(pos))
            {
                self.close_picker();
                return Some(ClickAction::Redraw);
            }

            for (rect, cmd) in &self.hitboxes.footer_actions {
                if rect.contains(pos) && *cmd == "/help" {
                    self.help.toggle(ScreenContext::ModelPicker);
                    return Some(ClickAction::Redraw);
                }
            }

            for (rect, filtered_idx) in &self.hitboxes.picker_model_rows {
                if rect.contains(pos) {
                    self.picker.focus = PickerFocus::Models;
                    if self.picker.selected_idx == *filtered_idx {
                        self.confirm_picker_selection();
                    } else {
                        self.picker.selected_idx = *filtered_idx;
                    }
                    return Some(ClickAction::Redraw);
                }
            }

            if self
                .hitboxes
                .picker_provider_panel
                .is_some_and(|r| r.contains(pos))
            {
                self.picker.focus = PickerFocus::Providers;
                return Some(ClickAction::Redraw);
            }
            if self
                .hitboxes
                .picker_model_panel
                .is_some_and(|r| r.contains(pos))
            {
                self.picker.focus = PickerFocus::Models;
                return Some(ClickAction::Redraw);
            }

            return None;
        }

        if self.usage_open {
            if self
                .hitboxes
                .usage_close_btn
                .is_some_and(|r| r.contains(pos))
                || self.hitboxes.usage_modal.is_some_and(|m| !m.contains(pos))
            {
                self.usage_open = false;
                return Some(ClickAction::Redraw);
            }
            return None;
        }

        if !self.is_streaming && self.hitboxes.model_badge.is_some_and(|r| r.contains(pos)) {
            let profile = self.active_profile.clone();
            self.open_model_picker(&profile, "");
            let resolved = self.picker.active_provider().to_string();
            return Some(ClickAction::OpenModelPicker(resolved));
        }

        if self.hitboxes.usage_badge.is_some_and(|r| r.contains(pos)) {
            self.usage_open = !self.usage_open;
            return Some(ClickAction::Redraw);
        }

        if !self.is_streaming && self.hitboxes.secret_badge.is_some_and(|r| r.contains(pos)) {
            self.toggle_secret_mode();
            return Some(ClickAction::Redraw);
        }

        if self
            .hitboxes
            .services_badge
            .is_some_and(|r| r.contains(pos))
        {
            self.services_modal.open_modal();
            return Some(ClickAction::Redraw);
        }

        if self
            .hitboxes
            .subagents_badge
            .is_some_and(|r| r.contains(pos))
        {
            self.subagents_modal.open_modal();
            return Some(ClickAction::Redraw);
        }

        if self.hitboxes.mode_badge.is_some_and(|r| r.contains(pos)) {
            self.cycle_permission_mode();
            return Some(ClickAction::CyclePermissionMode);
        }

        if self
            .hitboxes
            .load_older_banner
            .is_some_and(|r| r.contains(pos))
        {
            if self.load_older_history_page() {
                self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(10);
            }
            return Some(ClickAction::Redraw);
        }

        if self.hitboxes.thinking_rows.iter().any(|r| r.contains(pos)) {
            self.toggle_thinking();
            return Some(ClickAction::Redraw);
        }

        for (rect, entry_idx, tool_idx) in &self.hitboxes.tool_card_rows {
            if rect.contains(pos) {
                let (e_idx, t_idx) = (*entry_idx, *tool_idx);
                self.toggle_tool_card(e_idx, t_idx);
                return Some(ClickAction::Redraw);
            }
        }

        if self
            .hitboxes
            .send_or_cancel_btn
            .is_some_and(|r| r.contains(pos))
        {
            return if self.is_streaming {
                Some(ClickAction::CancelStream)
            } else {
                Some(ClickAction::SubmitComposer)
            };
        }

        if let Some(track) = self.hitboxes.scrollbar_track {
            if track.contains(pos) {
                let mid = track.y + track.height / 2;
                if row < mid {
                    self.scroll_up(10);
                } else {
                    self.scroll_down(10);
                }
                return Some(ClickAction::Redraw);
            }
        }

        for (rect, cmd) in &self.hitboxes.command_rows {
            if rect.contains(pos) {
                let cmd_str = *cmd;
                self.composer.set(cmd_str);
                return Some(ClickAction::RunCommand(cmd_str));
            }
        }

        for (rect, cmd) in &self.hitboxes.footer_actions {
            if rect.contains(pos) {
                let cmd_str = *cmd;
                if cmd_str == "cancel" {
                    return Some(ClickAction::CancelStream);
                }
                if cmd_str == "/help" {
                    self.help.toggle(ScreenContext::Chat);
                    return Some(ClickAction::Redraw);
                }
                if !self.is_streaming
                    || cmd_str == "/thinking"
                    || cmd_str == "/quit"
                    || cmd_str == "/services"
                {
                    self.composer.set(cmd_str);
                    return Some(ClickAction::RunCommand(cmd_str));
                }
                return None;
            }
        }

        for (rect, idx) in &self.hitboxes.queued_remove_btns {
            if rect.contains(pos) {
                return Some(ClickAction::RemoveQueued(*idx));
            }
        }
        for (rect, idx) in &self.hitboxes.queued_send_btns {
            if rect.contains(pos) {
                return Some(ClickAction::SendQueuedNow(*idx));
            }
        }

        for (rect, idx) in &self.hitboxes.pending_image_chips {
            if rect.contains(pos) {
                let i = *idx;
                self.remove_pending_image(i);
                return Some(ClickAction::Redraw);
            }
        }

        if self
            .hitboxes
            .composer_text_area
            .is_some_and(|r| r.contains(pos))
        {
            self.set_cursor_from_click(col);
            return Some(ClickAction::Redraw);
        }

        None
    }

    /// Submits the current composer buffer as either a slash command or a chat turn.
    pub fn submit_input(&mut self) -> Option<SubmitAction> {
        let trimmed = self.composer.text.trim().to_string();
        if trimmed.is_empty() {
            if self.pending_images.is_empty() || self.is_streaming {
                return None;
            }
            let default_prompt = "Please inspect the attached image(s).".to_string();
            return self.submit_user_prompt(default_prompt.clone(), default_prompt);
        }
        if self.is_streaming {
            let cmd_head = trimmed.split_whitespace().next().unwrap_or("");
            let allowed_while_streaming = matches!(
                cmd_head,
                "/quit"
                    | "/exit"
                    | "/services"
                    | "/copy"
                    | "/mouse"
                    | "/help"
                    | "/usage"
                    | "/tokens"
                    | "/thinking"
                    | "/agents"
                    | "/g-space"
                    | "/g-hub"
                    | "/settings"
                    | "/modules"
                    | "/checkpoints"
                    | "/rollback"
                    | "/chat"
                    | "/code"
                    | "/skills"
                    | "/mcp"
                    | "/todos"
                    | "/whatsnew"
                    | "/mode"
                    | "/ask"
                    | "/auto"
                    | "/yolo"
            );
            if !allowed_while_streaming {
                self.queued_prompts.push_back(trimmed);
                self.composer.clear();
                self.command_selected_idx = 0;
                self.status_notice = format!(
                    "Queued ({} pending · F2 / Ctrl+Enter force-sends)",
                    self.queued_prompts.len()
                );
                return None;
            }
        }

        let resolved_slash = if trimmed.starts_with('/')
            && !trimmed.contains(' ')
            && self.skills.find(&trimmed).is_none()
            && !SLASH_COMMANDS.iter().any(|(c, _)| *c == trimmed)
            && !matches!(
                trimmed.as_str(),
                "/normal" | "/tokens" | "/clear" | "/exit" | "/quit" | "/resume"
            ) {
            self.selected_command()
                .map(ToOwned::to_owned)
                .unwrap_or(trimmed)
        } else {
            trimmed
        };

        self.composer.clear();
        self.command_selected_idx = 0;

        if resolved_slash.starts_with('/') {
            return self.handle_slash_command(&resolved_slash);
        }
        let text = resolved_slash;
        self.record_prompt_history(&text);
        self.submit_user_prompt(text.clone(), text)
    }

    pub fn record_prompt_history(&mut self, prompt: &str) {
        let trimmed = prompt.trim();
        if trimmed.is_empty() || self.secret_mode {
            return;
        }
        if self.prompt_history.last().map(String::as_str) != Some(trimmed) {
            self.prompt_history.push(trimmed.to_string());
            if self.prompt_history.len() > 100 {
                self.prompt_history.remove(0);
            }
        }
        self.history_cursor = None;
        self.history_draft.clear();
    }

    pub fn recall_history_prev(&mut self) -> bool {
        if self.prompt_history.is_empty() {
            return false;
        }
        let next = match self.history_cursor {
            None => {
                self.history_draft = self.composer.text.clone();
                self.prompt_history.len() - 1
            }
            Some(0) => 0,
            Some(idx) => idx - 1,
        };
        self.history_cursor = Some(next);
        self.composer.set(self.prompt_history[next].clone());
        true
    }

    pub fn recall_history_next(&mut self) -> bool {
        let Some(cur) = self.history_cursor else {
            return false;
        };
        if cur + 1 < self.prompt_history.len() {
            let next = cur + 1;
            self.history_cursor = Some(next);
            self.composer.set(self.prompt_history[next].clone());
        } else {
            self.history_cursor = None;
            let draft = std::mem::take(&mut self.history_draft);
            self.composer.set(draft);
        }
        true
    }

    fn submit_user_prompt(
        &mut self,
        display_text: String,
        wire_text: String,
    ) -> Option<SubmitAction> {
        let target_spec = format!("{}:{}", self.active_profile, self.active_model);
        let (profile_name, profile, model) = match self.config.resolve_target(Some(&target_spec)) {
            Ok((name, prof, model)) => (name.to_string(), prof.clone(), model),
            Err(err) => {
                self.push_system(format!("Error: {err}"));
                return None;
            }
        };

        let api_key =
            match profile.resolve_api_key_with_sources(&profile_name, &self.dotenv, &self.auth) {
                Ok((key, _)) => key,
                Err(err) => {
                    self.push_system(format!("Error: {err} (run /setup to configure)"));
                    self.status_notice = format!("Missing {}", profile.api_key_env);
                    return None;
                }
            };

        let images = std::mem::take(&mut self.pending_images);
        let wire_msg = if images.is_empty() {
            Message::user(&wire_text)
        } else {
            Message::user_with_images(
                &wire_text,
                images
                    .iter()
                    .map(|img| {
                        (
                            img.media_type.clone(),
                            img.data_base64.clone(),
                            Some(img.label.clone()),
                        )
                    })
                    .collect(),
            )
        };
        let ui_display = if images.is_empty() {
            display_text
        } else {
            let labels: Vec<String> = images
                .iter()
                .map(|i| format!("[🖼 {} ({}x{})]", i.label, i.width, i.height))
                .collect();
            format!("{}\n{display_text}", labels.join(" "))
        };
        if !self.secret_mode {
            if let Some(store) = &self.session_store {
                if self.active_session_id.is_none() {
                    if let Ok(meta) = store.create_session(
                        &ui_display,
                        &self.current_cwd,
                        &profile_name,
                        &model,
                    ) {
                        self.active_session_id = Some(meta.id);
                    }
                }
                if let Some(id) = &self.active_session_id {
                    if store.append_message(id, &wire_msg).is_ok() {
                        self.persisted_turn_count += 1;
                    }
                }
            }
        }

        if !cfg!(test) && !self.secret_mode && !self.chat_mode {
            let tree_sha = self.snapshots.capture(Path::new(&self.current_cwd));
            if self.undo_stack.len() >= 20 {
                self.undo_stack.remove(0);
            }
            let history_len = self.history.len();
            let entries_len = self.entries.len();
            if let (Some(store), Some(id)) = (&self.session_store, &self.active_session_id) {
                let _ = store.append_checkpoint(id, tree_sha.clone(), history_len, entries_len);
            }
            self.undo_stack.push(UndoCheckpoint {
                tree_sha,
                history: self.history.clone(),
                entries: self.entries.clone(),
            });
            self.redo_stack.clear();
        }

        self.history.push(wire_msg);
        self.entries.push(ChatEntry {
            role: ChatRole::User,
            thinking: String::new(),
            content: ui_display,
            tool_calls: Vec::new(),
        });
        self.entries.push(ChatEntry {
            role: ChatRole::Assistant,
            thinking: String::new(),
            content: String::new(),
            tool_calls: Vec::new(),
        });

        self.is_streaming = true;
        self.tick_count = 0;
        self.scroll_from_bottom = 0;
        self.status_notice = "Streaming".into();
        self.accumulator = Some(StreamAccumulator::new());
        self.turn_usage_counted = false;
        self.needs_paragraph_break = false;

        let cwd = PathBuf::from(&self.current_cwd);

        Some(SubmitAction::StartAgent {
            profile_name,
            profile,
            api_key,
            model,
            cwd,
            system_prompt: self.cached_system_prompt.clone(),
            history: self.history.clone(),
        })
    }

    /// Applies one incremental [`AgentUiEvent`] from the background agent task.
    pub fn on_agent_event(&mut self, event: AgentUiEvent) {
        match event {
            AgentUiEvent::ThinkingDelta(delta) => {
                if let Some(last) = self.entries.last_mut()
                    && last.role == ChatRole::Assistant
                {
                    last.thinking.push_str(&delta);
                }
            }
            AgentUiEvent::TextDelta(delta) => {
                if let Some(last) = self.entries.last_mut()
                    && last.role == ChatRole::Assistant
                {
                    if self.needs_paragraph_break && !delta.is_empty() {
                        if !last.content.ends_with('\n') {
                            last.content.push_str("\n\n");
                        }
                        self.needs_paragraph_break = false;
                    }
                    last.content.push_str(&delta);
                }
            }
            AgentUiEvent::Usage(usage) => {
                self.last_usage = Some(usage);
                if !self.turn_usage_counted {
                    self.session_usage.add_assign(&usage);
                    self.session_turns += 1;
                    self.turn_usage_counted = true;
                }
            }
            AgentUiEvent::ToolStarted { id, name, target } => {
                self.status_notice = if target.is_empty() {
                    format!("Running {name}...")
                } else {
                    format!("Running {name} {target}...")
                };
                if let Some(last) = self.entries.last_mut()
                    && last.role == ChatRole::Assistant
                {
                    if !last.content.is_empty() {
                        self.needs_paragraph_break = true;
                    }
                    last.tool_calls.push(ToolCallCard {
                        id,
                        name: name.clone(),
                        target: target.clone(),
                        status: ToolCardStatus::Running,
                        summary: if target.is_empty() {
                            name
                        } else {
                            format!("{name} {target}")
                        },
                        output: String::new(),
                        diff: None,
                        expanded: false,
                    });
                }
            }
            AgentUiEvent::ApprovalNeeded(req) => {
                play_sound_for_event(&self.config.sound, SoundEvent::Permission);
                self.status_notice = format!("Approve {}? (y/a/n)", req.preview.tool_name);
                self.pending_approval = Some(PendingApproval {
                    call_id: req.call_id,
                    preview: req.preview,
                    reply_tx: req.reply_tx,
                });
            }
            AgentUiEvent::ToolOutputDelta { id, delta } => {
                if let Some(last) = self.entries.last_mut()
                    && last.role == ChatRole::Assistant
                    && let Some(card) = last.tool_calls.iter_mut().find(|c| c.id == id)
                {
                    card.output.push_str(&delta);
                    const MAX_LIVE_PREVIEW: usize = 24 * 1024;
                    if card.output.len() > MAX_LIVE_PREVIEW {
                        let mut cut = card.output.len() - MAX_LIVE_PREVIEW;
                        while cut < card.output.len() && !card.output.is_char_boundary(cut) {
                            cut += 1;
                        }
                        card.output.drain(..cut);
                    }
                    card.expanded = true;
                }
            }
            AgentUiEvent::ToolFinished {
                id,
                summary,
                output,
                diff,
                is_error,
                ..
            } => {
                self.status_notice = "Streaming".into();
                if let Some(last) = self.entries.last_mut()
                    && last.role == ChatRole::Assistant
                    && let Some(card) = last.tool_calls.iter_mut().find(|c| c.id == id)
                {
                    card.status = if is_error {
                        ToolCardStatus::Error
                    } else {
                        ToolCardStatus::Done
                    };
                    card.summary = summary;
                    const MAX_STORED_TOOL_OUTPUT: usize = 24 * 1024;
                    card.output = if output.len() > MAX_STORED_TOOL_OUTPUT {
                        let mut cut = MAX_STORED_TOOL_OUTPUT;
                        while cut > 0 && !output.is_char_boundary(cut) {
                            cut -= 1;
                        }
                        format!("{}\n… [output truncated in memory]", &output[..cut])
                    } else {
                        output
                    };
                    card.expanded = is_error || diff.is_some();
                    card.diff = diff;
                }
                play_sound_for_event(&self.config.sound, SoundEvent::Tool);
            }
            AgentUiEvent::SubagentUpdated(snap) => {
                if let Some(existing) = self.subagents.iter_mut().find(|s| s.id == snap.id) {
                    *existing = snap;
                } else {
                    self.subagents.push(snap);
                    if self.subagents.len() > 40 {
                        if let Some(rm_idx) = self.subagents.iter().position(|s| !s.running) {
                            self.subagents.remove(rm_idx);
                        } else {
                            self.subagents.remove(0);
                        }
                    }
                }
            }
            AgentUiEvent::TodosUpdated(list) => {
                if !self.secret_mode
                    && let (Some(store), Some(id)) = (&self.session_store, &self.active_session_id)
                {
                    let _ = store.append_todos(id, &list);
                }
                self.todos = list;
            }
            AgentUiEvent::MessageProduced(msg) => {
                let is_tool = msg.role == Role::Tool;
                if !self.secret_mode
                    && let (Some(store), Some(id)) = (&self.session_store, &self.active_session_id)
                    && store.append_message(id, &msg).is_ok()
                {
                    self.persisted_turn_count += 1;
                }
                self.history.push(msg);
                if is_tool {
                    self.turn_usage_counted = false;
                }
            }
            AgentUiEvent::ContextCompacted {
                summary,
                compacted_messages,
                dropped_count,
                ..
            } => {
                self.apply_compacted_context(summary, compacted_messages, dropped_count);
            }
            AgentUiEvent::StatusNotice(notice) => {
                self.status_notice = notice;
            }
            AgentUiEvent::Completed { stop_reason, .. } => {
                play_sound_for_event(&self.config.sound, SoundEvent::Complete);
                self.is_streaming = false;
                self.pending_approval = None;
                self.accumulator = None;
                self.needs_paragraph_break = false;
                self.last_stop = Some(stop_reason);
                self.status_notice = if self.secret_mode {
                    "Secret Mode".into()
                } else {
                    "Ready".into()
                };
            }
            AgentUiEvent::Cancelled { .. } => {
                self.cancel_stream();
            }
            AgentUiEvent::Failed(err) => {
                play_sound_for_event(&self.config.sound, SoundEvent::Error);
                self.fail_stream(&err);
            }
        }
    }

    pub fn on_provider_event(&mut self, event: ProviderEvent) {
        if let Some(acc) = &mut self.accumulator {
            acc.push(&event);
        }

        match event {
            ProviderEvent::ThinkingDelta(delta) => {
                if let Some(last) = self.entries.last_mut() {
                    if last.role == ChatRole::Assistant {
                        last.thinking.push_str(&delta);
                    }
                }
            }
            ProviderEvent::TextDelta(delta) => {
                if let Some(last) = self.entries.last_mut() {
                    if last.role == ChatRole::Assistant {
                        last.content.push_str(&delta);
                    }
                }
            }
            ProviderEvent::Usage(usage) => {
                self.last_usage = Some(usage);
                if !self.turn_usage_counted {
                    self.session_usage.add_assign(&usage);
                    self.session_turns += 1;
                    self.turn_usage_counted = true;
                }
            }
            ProviderEvent::Done(reason) => {
                self.last_stop = Some(reason);
                self.finish_stream();
            }
            ProviderEvent::ToolCallStart { .. } | ProviderEvent::ToolCallArgsDelta { .. } => {}
        }
    }

    pub fn fail_stream(&mut self, err: &str) {
        self.is_streaming = false;
        self.pending_approval = None;
        self.accumulator = None;
        self.needs_paragraph_break = false;
        self.finalize_incomplete_tool_calls("Interrupted by stream error.");
        self.pop_unanswered_user_turn();
        self.push_system(format!("Stream error: {err}"));
        self.status_notice = "Error".into();
    }

    pub fn cancel_stream(&mut self) {
        if !self.is_streaming {
            return;
        }
        self.is_streaming = false;
        self.pending_approval = None;
        self.accumulator = None;
        self.needs_paragraph_break = false;
        self.finalize_incomplete_tool_calls("Cancelled by user.");
        self.pop_unanswered_user_turn();

        if let Some(last) = self.entries.last_mut() {
            if last.role == ChatRole::Assistant {
                if last.content.is_empty() && last.thinking.is_empty() {
                    last.content.push_str("[cancelled]");
                } else {
                    last.content.push_str("\n[cancelled]");
                }
            }
        }
        self.status_notice = "Cancelled".into();
    }

    fn finalize_incomplete_tool_calls(&mut self, reason: &str) {
        if let Some(last) = self.entries.last_mut()
            && last.role == ChatRole::Assistant
        {
            for card in &mut last.tool_calls {
                if card.status == ToolCardStatus::Running {
                    card.status = ToolCardStatus::Error;
                    card.summary = format!("{} cancelled", card.name);
                }
            }
        }
        if let Some(slot) = self.render_cache.last_mut() {
            *slot = None;
        }

        let mut done_ids = Vec::new();
        let mut assistant_calls = None;
        for msg in self.history.iter().rev() {
            match msg.role {
                Role::Tool => {
                    for b in &msg.content {
                        if let ContentBlock::ToolResult { tool_call_id, .. } = b {
                            done_ids.push(tool_call_id.clone());
                        }
                    }
                }
                Role::Assistant => {
                    let calls: Vec<String> = msg
                        .content
                        .iter()
                        .filter_map(|b| match b {
                            ContentBlock::ToolCall { id, .. } => Some(id.clone()),
                            _ => None,
                        })
                        .collect();
                    assistant_calls = Some(calls);
                    break;
                }
                Role::User | Role::System => break,
            }
        }

        if let Some(calls) = assistant_calls {
            for id in calls {
                if !done_ids.iter().any(|d| d == &id) {
                    let tool_msg = Message::tool_result(id, reason, true);
                    if !self.secret_mode
                        && let (Some(store), Some(id)) =
                            (&self.session_store, &self.active_session_id)
                        && store.append_message(id, &tool_msg).is_ok()
                    {
                        self.persisted_turn_count += 1;
                    }
                    self.history.push(tool_msg);
                }
            }
        }
    }

    fn finish_stream(&mut self) {
        self.is_streaming = false;
        if let Some(acc) = self.accumulator.take() {
            match acc.finish() {
                Ok(msg) if !msg.content.is_empty() => {
                    if !self.secret_mode {
                        if let (Some(store), Some(id)) =
                            (&self.session_store, &self.active_session_id)
                        {
                            let thinking = self
                                .entries
                                .last()
                                .map(|e| e.thinking.as_str())
                                .unwrap_or("");
                            let text = msg.text();
                            if store.append_turn(id, Role::Assistant, thinking, &text).is_ok() {
                                self.persisted_turn_count += 1;
                            }
                        }
                    }
                    self.history.push(msg);
                }
                Ok(_) => {
                    self.pop_unanswered_user_turn();
                }
                Err(err) => {
                    self.pop_unanswered_user_turn();
                    self.push_system(format!("Finalize error: {err}"));
                }
            }
        }
        self.status_notice = if self.secret_mode {
            "Secret Mode".into()
        } else {
            "Ready".into()
        };
    }

    fn pop_unanswered_user_turn(&mut self) {
        if matches!(
            self.history.last(),
            Some(msg) if msg.role == Role::User
        ) {
            self.history.pop();
        }
    }

    fn handle_slash_command(&mut self, input: &str) -> Option<SubmitAction> {
        let mut parts = input.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("");
        let arg = parts.next().map(str::trim).unwrap_or("");

        match cmd {
            "/quit" | "/exit" => return Some(SubmitAction::Quit),
            "/new" | "/clear" => self.clear_chat(),
            "/compact" => return self.handle_compact_command(arg),
            "/thinking" => self.toggle_thinking(),
            "/secret" => self.toggle_secret_mode(),
            "/chat" => {
                self.chat_mode = true;
                self.push_system("Switched to Chat mode (restricted to chat/web tools only). Type /code to return.");
            }
            "/code" => {
                self.chat_mode = false;
                self.push_system("Switched to g-code mode (full coding tools enabled).");
            }
            "/sound" => self.handle_sound_command(arg),
            "/undo" => self.handle_undo_command(),
            "/checkpoints" | "/rollback" => {
                self.checkpoints_modal.open_modal(self.undo_stack.len());
            }
            "/redo" => self.handle_redo_command(),
            "/todos" => {
                let text = format_todo_list(&self.todos);
                self.push_system(text);
            }
            "/agents" | "/subagents" => self.subagents_modal.open_modal(),
            "/copy" => self.copy_last_assistant_message(),
            "/mouse" => {
                self.mouse_capture_enabled = !self.mouse_capture_enabled;
                if self.mouse_capture_enabled {
                    self.push_system("Mouse capture enabled (clicks & scroll wheel active). Hold Shift+drag to select text.");
                } else {
                    self.push_system("Mouse capture disabled — drag-select any chat text freely. Run /mouse to re-enable clicks & wheel scroll.");
                }
            }
            "/review" => {
                let focus = if arg.is_empty() {
                    String::new()
                } else {
                    format!(" Focus especially on: {arg}.")
                };
                let display = if arg.is_empty() {
                    "/review".to_string()
                } else {
                    format!("/review {arg}")
                };
                let prompt = format!(
                    "Use the `task` tool with role `review` to perform an independent read-only code review of the current `git diff` (and untracked changes if relevant). Report prioritized bugs, edge cases, regressions, or security risks with exact file paths and line numbers.{focus}"
                );
                return self.submit_user_prompt(display, prompt);
            }
            "/normal" => {
                if self.secret_mode {
                    self.toggle_secret_mode();
                } else {
                    self.push_system("Already in normal mode.");
                }
            }
            "/sessions" | "/resume" => self.open_session_picker(),
            "/skills" => {
                self.refresh_workspace_context();
                self.skills_modal.open_modal();
            }
            "/mcp" => return Some(SubmitAction::OpenMcp),
            "/services" => self.services_modal.open_modal(),
            "/g-space" | "/modules" => self.gspace_modal.open_modal(),
            "/g-hub" => {
                let bin = self.paths.gspace_module_bin("g-hub");
                if bin.exists() {
                    let mut cmd = std::process::Command::new(&bin);
                    cmd.stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null());
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        cmd.creation_flags(0x0800_0000);
                    }
                    match cmd.spawn() {
                        Ok(_) => self.push_system_notice(format!(
                            "Launched `g-hub` ({}).",
                            bin.display()
                        )),
                        Err(err) => self.push_system_notice(format!(
                            "Failed launching `g-hub`: {err}"
                        )),
                    }
                } else {
                    self.push_system_notice(
                        "`g-hub` is not installed yet — run `/g-space` to install it.",
                    );
                }
            }
            "/setup" => {
                self.setup.open_with(&self.config, false);
                return Some(SubmitAction::OpenSetup);
            }
            "/help" => self.help.toggle(ScreenContext::Chat),
            "/usage" | "/tokens" => self.usage_open = !self.usage_open,
            "/settings" => {
                self.settings_open = !self.settings_open;
                self.settings_selected = 0;
            }
            "/ask" => self.set_permission_mode(PermissionMode::Ask),
            "/auto" => self.set_permission_mode(PermissionMode::Auto),
            "/yolo" => self.set_permission_mode(PermissionMode::Yolo),
            "/update" => return Some(SubmitAction::CheckForUpdates),
            "/whatsnew" | "/release" => {
                let saved = load_last_release_notes(&self.paths.last_release_notes_file());
                self.release_notes
                    .open_for_version(env!("CARGO_PKG_VERSION"), saved);
            }
            "/image" => match self.attach_image_from_path(arg) {
                Ok(msg) => self.push_system(msg),
                Err(err) => self.push_system(format!("Image attach error: {err}")),
            },
            "/model" => return self.handle_model_command(arg),
            other => {
                if let Ok((entry, body)) = self.skills.read_skill_body(other) {
                    let display = if arg.is_empty() {
                        format!("/{}", entry.name)
                    } else {
                        format!("/{} {arg}", entry.name)
                    };
                    let wire = if arg.is_empty() {
                        format!("Follow this loaded skill `{}`:\n\n{body}", entry.name)
                    } else {
                        format!(
                            "Follow this loaded skill `{}`:\n\n{body}\n\nUser request: {arg}",
                            entry.name
                        )
                    };
                    return self.submit_user_prompt(display, wire);
                }
                self.push_system(format!(
                    "Unknown command '{other}'. Press Ctrl+H or type /help for options."
                ));
            }
        }
        None
    }

    /// Restores workspace files + chat history directly to `undo_stack[stack_idx]`.
    pub fn rollback_to_checkpoint(&mut self, stack_idx: usize) {
        if self.is_streaming {
            self.push_system("Stop the active run first before rolling back a checkpoint.");
            return;
        }
        if stack_idx >= self.undo_stack.len() {
            self.push_system("Checkpoint not found.");
            return;
        }
        let current_tree = if !cfg!(test) && !self.secret_mode {
            self.snapshots.capture(Path::new(&self.current_cwd))
        } else {
            None
        };
        self.redo_stack.push(UndoCheckpoint {
            tree_sha: current_tree,
            history: self.history.clone(),
            entries: self.entries.clone(),
        });
        let target = self.undo_stack[stack_idx].clone();
        self.undo_stack.truncate(stack_idx);
        let mut msg = format!("Rolled back to checkpoint #{}.", stack_idx + 1);
        if let Some(sha) = target.tree_sha.as_deref() {
            match self.snapshots.restore_tree(Path::new(&self.current_cwd), sha) {
                Ok(()) => msg.push_str(" Workspace files restored from snapshot."),
                Err(err) => msg.push_str(&format!(" (snapshot restore warning: {err})")),
            }
        }
        self.history = target.history;
        self.entries = target.entries;
        self.render_cache.clear();
        self.thinking_scrolls.clear();
        self.usage_cache.invalidate_entries();
        self.checkpoints_modal.close();
        self.push_system(msg);
    }

    fn handle_undo_command(&mut self) {
        let Some(prev) = self.undo_stack.pop() else {
            self.push_system("Nothing to undo.");
            return;
        };
        let current_tree = if !cfg!(test) && !self.secret_mode {
            self.snapshots.capture(Path::new(&self.current_cwd))
        } else {
            None
        };
        self.redo_stack.push(UndoCheckpoint {
            tree_sha: current_tree,
            history: self.history.clone(),
            entries: self.entries.clone(),
        });
        let mut msg = "Undid last turn.".to_string();
        if let Some(sha) = prev.tree_sha.as_deref() {
            match self.snapshots.restore_tree(Path::new(&self.current_cwd), sha) {
                Ok(()) => msg.push_str(" Workspace files restored from snapshot."),
                Err(err) => msg.push_str(&format!(" (snapshot restore warning: {err})")),
            }
        }
        self.history = prev.history;
        self.entries = prev.entries;
        self.render_cache.clear();
        self.thinking_scrolls.clear();
        self.usage_cache.invalidate_entries();
        self.push_system(msg);
    }

    fn handle_redo_command(&mut self) {
        let Some(next) = self.redo_stack.pop() else {
            self.push_system("Nothing to redo.");
            return;
        };
        let current_tree = if !cfg!(test) && !self.secret_mode {
            self.snapshots.capture(Path::new(&self.current_cwd))
        } else {
            None
        };
        self.undo_stack.push(UndoCheckpoint {
            tree_sha: current_tree,
            history: self.history.clone(),
            entries: self.entries.clone(),
        });
        let mut msg = "Redid turn.".to_string();
        if let Some(sha) = next.tree_sha.as_deref() {
            match self.snapshots.restore_tree(Path::new(&self.current_cwd), sha) {
                Ok(()) => msg.push_str(" Workspace files restored."),
                Err(err) => msg.push_str(&format!(" (snapshot restore warning: {err})")),
            }
        }
        self.history = next.history;
        self.entries = next.entries;
        self.render_cache.clear();
        self.thinking_scrolls.clear();
        self.usage_cache.invalidate_entries();
        self.push_system(msg);
    }

    fn handle_sound_command(&mut self, arg: &str) {
        match arg.trim().to_ascii_lowercase().as_str() {
            "" | "toggle" => {
                self.config.sound.enabled = !self.config.sound.enabled;
                let _ = self.config.save_to_path(&self.paths.config_file());
                let state = if self.config.sound.enabled {
                    "on"
                } else {
                    "off"
                };
                self.push_system(format!("Notification sounds turned {state}."));
                if self.config.sound.enabled {
                    play_sound_force(&self.config.sound, SoundEvent::Complete);
                }
            }
            "on" | "enable" => {
                self.config.sound.enabled = true;
                let _ = self.config.save_to_path(&self.paths.config_file());
                self.push_system("Notification sounds turned on.");
                play_sound_force(&self.config.sound, SoundEvent::Complete);
            }
            "off" | "disable" => {
                self.config.sound.enabled = false;
                let _ = self.config.save_to_path(&self.paths.config_file());
                self.push_system("Notification sounds turned off.");
            }
            "test" => {
                play_sound_force(&self.config.sound, SoundEvent::Complete);
                self.push_system("Played completion notification sound.");
            }
            "status" => {
                let s = &self.config.sound;
                self.push_system(format!(
                    "Sounds: {} (startup={}, permission={}, complete={}, error={}, tool={})",
                    if s.enabled { "on" } else { "off" },
                    s.startup,
                    s.permission,
                    s.complete,
                    s.error,
                    s.tool
                ));
            }
            arg if arg.starts_with("test ") => {
                let kind = arg.trim_start_matches("test ").trim();
                let ev = match kind {
                    "startup" => Some(SoundEvent::Startup),
                    "permission" => Some(SoundEvent::Permission),
                    "complete" => Some(SoundEvent::Complete),
                    "error" => Some(SoundEvent::Error),
                    "tool" => Some(SoundEvent::Tool),
                    _ => None,
                };
                if let Some(e) = ev {
                    play_sound_force(&self.config.sound, e);
                    self.push_system(format!("Played {} sci-fi sound.", e.as_str()));
                } else {
                    self.push_system("Usage: /sound test [startup|complete|permission|error|tool]");
                }
            }
            other => {
                self.push_system(format!(
                    "Unknown /sound option `{other}`. Use: /sound, /sound on, /sound off, /sound status, or /sound test."
                ));
            }
        }
    }

    fn handle_compact_command(&mut self, arg: &str) -> Option<SubmitAction> {
        if self.is_streaming {
            self.push_system("Cannot run /compact while a response is streaming.");
            return None;
        }
        let focus = (!arg.trim().is_empty()).then(|| arg.trim().to_string());
        let target_spec = format!("{}:{}", self.active_profile, self.active_model);
        let (profile_name, profile, model) = match self.config.resolve_target(Some(&target_spec)) {
            Ok((name, prof, model)) => (name.to_string(), prof.clone(), model),
            Err(err) => {
                self.push_system(format!("Error: {err}"));
                return None;
            }
        };
        let api_key =
            match profile.resolve_api_key_with_sources(&profile_name, &self.dotenv, &self.auth) {
                Ok((key, _)) => key,
                Err(err) => {
                    self.push_system(format!("Error: {err} (run /setup to configure)"));
                    return None;
                }
            };
        Some(SubmitAction::Compact {
            profile_name,
            profile,
            api_key,
            model,
            cwd: PathBuf::from(&self.current_cwd),
            system_prompt: self.cached_system_prompt.clone(),
            history: self.history.clone(),
            focus,
        })
    }

    fn handle_model_command(&mut self, arg: &str) -> Option<SubmitAction> {
        if arg.is_empty() {
            let profile = self.active_profile.clone();
            self.open_model_picker(&profile, "");
            let resolved = self.picker.active_provider().to_string();
            return Some(SubmitAction::OpenModelPicker { profile: resolved });
        }

        if arg.contains(':') {
            if let Ok((name, _profile, model)) = self.config.resolve_target(Some(arg)) {
                let profile_name = name.to_string();
                self.apply_model_selection(&profile_name, model);
                return None;
            }
        }

        if self.config.profiles.contains_key(arg) {
            let target_profile = arg.to_string();
            self.open_model_picker(&target_profile, "");
            return Some(SubmitAction::OpenModelPicker {
                profile: target_profile,
            });
        }

        let target_profile = self.active_profile.clone();
        self.open_model_picker(&target_profile, arg);
        let resolved = self.picker.active_provider().to_string();
        Some(SubmitAction::OpenModelPicker { profile: resolved })
    }

    pub fn push_system_notice(&mut self, text: impl Into<String>) {
        self.push_system(text);
    }

    fn push_system(&mut self, text: impl Into<String>) {
        self.entries.push(ChatEntry {
            role: ChatRole::System,
            thinking: String::new(),
            content: text.into(),
            tool_calls: Vec::new(),
        });
        self.scroll_from_bottom = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> AppState {
        let mut dotenv = BTreeMap::new();
        dotenv.insert("NVIDIA_API_KEY".into(), "nvapi-test".into());
        dotenv.insert("OPENROUTER_API_KEY".into(), "sk-or-test".into());
        let paths = AppPaths::detect();
        let mut config = AppConfig::default();
        // Fresh installs keep the active profile empty until /setup runs; these
        // tests exercise chat flows, so pin an explicit working target whose
        // key exists in `dotenv`.
        config.default_profile = "nvidia".into();
        AppState::new(
            config,
            dotenv,
            AuthStore::default(),
            paths,
            r"C:\Github\g-code".into(),
            false,
            &TuiLaunchOptions::default(),
        )
    }

    #[test]
    fn slash_commands_and_autocomplete_work_cleanly() {
        let mut state = test_state();

        state.composer.set("/mod");
        let matches = state.matching_commands();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].0, "/model");

        state.autocomplete_command();
        assert_eq!(state.composer.text, "/model");

        state
            .composer
            .set("/model openrouter:nvidia/nemotron-3.5-super-vl:free");
        assert!(state.submit_input().is_none());
        assert_eq!(state.active_profile, "openrouter");
        assert_eq!(state.active_model, "nvidia/nemotron-3.5-super-vl:free");

        state.composer.set("/secret");
        assert!(state.submit_input().is_none());
        assert!(state.secret_mode);

        state.composer.set("/normal");
        assert!(state.submit_input().is_none());
        assert!(!state.secret_mode);

        state.composer.set("/thinking");
        assert!(state.submit_input().is_none());
        assert!(state.show_thinking);

        state.composer.set("/clear");
        assert!(state.submit_input().is_none());
        assert!(state.history.is_empty());
        assert!(state.entries.is_empty());

        state.composer.set("/ne");
        assert_eq!(state.matching_commands()[0].0, "/new");
        state.autocomplete_command();
        assert_eq!(state.composer.text, "/new");
        assert!(state.submit_input().is_none());
        assert!(state.history.is_empty());
        assert!(state.entries.is_empty());

        state.composer.set("/ex");
        assert_eq!(state.matching_commands()[0].0, "/exit");
        state.autocomplete_command();
        assert_eq!(state.composer.text, "/exit");
        assert!(matches!(state.submit_input(), Some(SubmitAction::Quit)));

        state.composer.set("/quit");
        assert!(matches!(state.submit_input(), Some(SubmitAction::Quit)));
    }

    #[test]
    fn secret_mode_suppresses_disk_session_persistence() {
        let dir = std::env::temp_dir().join(format!("g_code_secret_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let mut dotenv = BTreeMap::new();
        dotenv.insert("NVIDIA_API_KEY".into(), "nvapi-test".into());
        let paths = AppPaths {
            config_dir: dir.join("cfg"),
            data_dir: dir.join("data"),
            install_dir: dir.join("bin"),
        };
        let opts = TuiLaunchOptions {
            secret_mode: true,
            ..Default::default()
        };

        let mut config = AppConfig::default();
        // Pin an explicit working target (fresh installs keep the active
        // profile empty until /setup runs).
        config.default_profile = "nvidia".into();
        let mut state = AppState::new(
            config,
            dotenv,
            AuthStore::default(),
            paths,
            r"C:\Github\g-code".into(),
            true,
            &opts,
        );
        state.composer.set("Secret question");
        assert!(state.submit_input().is_some());
        state.on_provider_event(ProviderEvent::TextDelta("Secret answer".into()));
        state.on_provider_event(ProviderEvent::Done(StopReason::EndTurn));

        assert!(state.active_session_id.is_none());
        assert!(
            state
                .session_store
                .as_ref()
                .unwrap()
                .list_sessions()
                .unwrap()
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mouse_clicks_hit_badges_thinking_rows_composer_and_picker_tabs() {
        let mut state = test_state();
        state.hitboxes.model_badge = Some(Rect::new(15, 0, 20, 1));
        state.hitboxes.thinking_rows.push(Rect::new(2, 5, 40, 1));
        state.hitboxes.composer_text_area = Some(Rect::new(5, 20, 40, 1));
        state.composer.set("hello");

        assert_eq!(state.handle_left_click(7, 20), Some(ClickAction::Redraw));
        assert_eq!(state.composer.cursor, 2);

        assert!(!state.show_thinking);
        assert_eq!(state.handle_left_click(10, 5), Some(ClickAction::Redraw));
        assert!(state.show_thinking);

        assert_eq!(state.handle_left_click(10, 5), Some(ClickAction::Redraw));
        assert!(!state.show_thinking);

        assert_eq!(
            state.handle_left_click(20, 0),
            Some(ClickAction::OpenModelPicker("nvidia".into()))
        );
        assert!(state.picker.open);

        state.hitboxes.picker_modal = Some(Rect::new(10, 2, 60, 18));
        state.hitboxes.picker_provider_tabs = vec![
            (Rect::new(12, 4, 8, 1), "nvidia".into()),
            (Rect::new(12, 5, 8, 1), "openai".into()),
            (Rect::new(12, 6, 12, 1), "openrouter".into()),
        ];
        assert_eq!(
            state.handle_left_click(14, 6),
            Some(ClickAction::FetchCatalog("openrouter".into()))
        );
        assert_eq!(state.picker.active_provider(), "openrouter");

        assert_eq!(state.handle_left_click(0, 0), Some(ClickAction::Redraw));
        assert!(!state.picker.open);
    }

    #[test]
    fn default_model_picker_updates_profile_default_and_returns_to_setup() {
        let dir = std::env::temp_dir().join(format!(
            "g-code-default-pick-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = AppPaths {
            config_dir: dir.join("cfg"),
            data_dir: dir.join("data"),
            install_dir: dir.join("bin"),
        };
        let mut dotenv = BTreeMap::new();
        dotenv.insert("OPENROUTER_API_KEY".into(), "sk-or-test".into());

        let mut state = AppState::new(
            AppConfig::default(),
            dotenv,
            AuthStore::default(),
            paths,
            r"C:\Github\g-code".into(),
            false,
            &TuiLaunchOptions::default(),
        );

        state.setup.open_with(&state.config, true);
        state.setup.open = false;
        state.open_default_model_picker("openrouter", true);
        assert!(state.picker.pick_default_mode);
        assert!(state.picker.return_to_setup);

        state.picker.set_loaded(
            "openrouter",
            vec![g_code_core::ModelInfo {
                id: "qwen/qwen3-coder:free".into(),
                name: Some("Qwen 3 Coder".into()),
                is_free: true,
            }],
        );
        state.confirm_picker_selection();

        assert!(!state.picker.open);
        assert!(!state.picker.pick_default_mode);
        assert!(state.setup.open);
        assert!(state.setup.default_explicitly_chosen);
        assert_eq!(state.config.default_profile, "openrouter");
        assert_eq!(
            state.config.profiles["openrouter"].default_model,
            "qwen/qwen3-coder:free"
        );
        assert_eq!(state.active_profile, "openrouter");
        assert_eq!(state.active_model, "qwen/qwen3-coder:free");

        let saved = AppConfig::load_from_paths(&state.paths).unwrap();
        assert_eq!(saved.default_profile, "openrouter");
        assert_eq!(
            saved.profiles["openrouter"].default_model,
            "qwen/qwen3-coder:free"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_switch_stays_scoped_to_resumed_chat_and_new_chat_resets_to_default() {
        let dir = std::env::temp_dir().join(format!(
            "g-code-chat-scoped-model-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = AppPaths {
            config_dir: dir.join("cfg"),
            data_dir: dir.join("data"),
            install_dir: dir.join("bin"),
        };
        let mut dotenv = BTreeMap::new();
        dotenv.insert("NVIDIA_API_KEY".into(), "nvapi-test".into());
        dotenv.insert("OPENROUTER_API_KEY".into(), "sk-or-test".into());

        let mut config = AppConfig::default();
        // Pin an explicit working target (fresh installs keep the active
        // profile empty until /setup runs).
        config.default_profile = "nvidia".into();
        let mut state = AppState::new(
            config,
            dotenv.clone(),
            AuthStore::default(),
            paths.clone(),
            r"C:\Github\g-code".into(),
            true,
            &TuiLaunchOptions::default(),
        );
        // Chat 1 starts on default (nvidia), sends a turn, then switches model to openrouter.
        state.composer.set("Chat 1 message");
        assert!(state.submit_input().is_some());
        state.on_provider_event(ProviderEvent::TextDelta("Reply".into()));
        state.on_provider_event(ProviderEvent::Done(StopReason::EndTurn));
        let chat1_id = state.active_session_id.clone().unwrap();

        state.apply_model_selection("openrouter", "z-ai/glm-4.5-air:free".into());
        assert_eq!(state.active_profile, "openrouter");
        assert_eq!(state.active_model, "z-ai/glm-4.5-air:free");

        // Starting a new chat resets back to configured global default, NOT openrouter.
        state.clear_chat();
        assert_eq!(state.active_profile, "nvidia");
        assert_eq!(
            state.active_model,
            state.config.profiles["nvidia"].default_model
        );

        // Fresh startup also uses global default rather than leaking Chat 1's switch.
        let mut fresh_config = AppConfig::default();
        fresh_config.default_profile = "nvidia".into();
        let fresh = AppState::new(
            fresh_config,
            dotenv,
            AuthStore::default(),
            paths,
            r"C:\Github\g-code".into(),
            true,
            &TuiLaunchOptions::default(),
        );
        assert_eq!(fresh.active_profile, "nvidia");

        // Resuming Chat 1 restores Chat 1's own switched provider & model.
        let mut resumed = fresh;
        resumed.resume_session(&chat1_id);
        assert_eq!(resumed.active_profile, "openrouter");
        assert_eq!(resumed.active_model, "z-ai/glm-4.5-air:free");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entering_and_exiting_secret_mode_clears_chat_and_resets_session() {
        let mut state = test_state();
        state.composer.set("Normal question");
        assert!(state.submit_input().is_some());
        state.on_provider_event(ProviderEvent::TextDelta("Normal answer".into()));
        state.on_provider_event(ProviderEvent::Done(StopReason::EndTurn));
        state.apply_model_selection("openrouter", "z-ai/glm-4.5-air:free".into());
        assert!(!state.entries.is_empty());
        assert!(!state.history.is_empty());

        state.toggle_secret_mode();
        assert!(state.secret_mode);
        assert!(state.entries.is_empty());
        assert!(state.history.is_empty());
        assert!(state.active_session_id.is_none());
        assert_eq!(state.active_profile, "nvidia");
        assert_eq!(state.status_notice, "Secret Mode (no disk history)");

        state.composer.set("Secret question 🚀");
        assert!(state.submit_input().is_some());
        state.on_provider_event(ProviderEvent::TextDelta("Secret answer".into()));
        state.on_provider_event(ProviderEvent::Done(StopReason::EndTurn));
        assert!(!state.entries.is_empty());

        state.toggle_secret_mode();
        assert!(!state.secret_mode);
        assert!(state.entries.is_empty());
        assert!(state.history.is_empty());
        assert_eq!(state.status_notice, "Ready");
    }

    #[test]
    fn permission_mode_commands_and_tool_card_lifecycle_work() {
        let mut state = test_state();
        assert_eq!(state.permission_mode, PermissionMode::Auto);

        state.composer.set("/ask");
        assert!(state.submit_input().is_none());
        assert_eq!(state.permission_mode, PermissionMode::Ask);
        assert_eq!(state.policy.lock().unwrap().mode, PermissionMode::Ask);

        state.composer.set("/auto");
        assert!(state.submit_input().is_none());
        assert_eq!(state.permission_mode, PermissionMode::Auto);
        assert_eq!(state.policy.lock().unwrap().mode, PermissionMode::Auto);

        state.composer.set("/yolo");
        assert!(state.submit_input().is_none());
        assert_eq!(state.permission_mode, PermissionMode::Yolo);

        state.composer.set("/ask");
        assert!(state.submit_input().is_none());
        assert_eq!(state.permission_mode, PermissionMode::Ask);

        // Drive an assistant turn with a tool call & diff card toggle.
        state.composer.set("Update readme");
        assert!(matches!(
            state.submit_input(),
            Some(SubmitAction::StartAgent { .. })
        ));
        state.on_agent_event(AgentUiEvent::ToolStarted {
            id: "t1".into(),
            name: "edit_file".into(),
            target: "README.md".into(),
        });
        assert_eq!(state.entries.last().unwrap().tool_calls.len(), 1);
        assert_eq!(
            state.entries.last().unwrap().tool_calls[0].status,
            ToolCardStatus::Running
        );

        state.on_agent_event(AgentUiEvent::ToolFinished {
            id: "t1".into(),
            name: "edit_file".into(),
            summary: "edit_file README.md".into(),
            output: "Applied edit".into(),
            diff: Some("--- a/README.md\n+++ b/README.md\n-old\n+new".into()),
            is_error: false,
        });
        let card = &state.entries.last().unwrap().tool_calls[0];
        assert_eq!(card.status, ToolCardStatus::Done);
        assert!(card.expanded);

        let entry_idx = state.entries.len() - 1;
        state.toggle_tool_card(entry_idx, 0);
        assert!(!state.entries[entry_idx].tool_calls[0].expanded);
    }

    #[test]
    fn command_palette_navigation_selects_and_runs_highlighted_item() {
        let mut state = test_state();
        state.composer.set("/s");
        let matches = state.matching_commands();
        assert!(matches.len() >= 3);
        assert_eq!(state.selected_command(), Some("/sessions"));

        state.move_command_down();
        assert_eq!(state.selected_command(), Some("/services"));

        state.move_command_up();
        assert_eq!(state.selected_command(), Some("/sessions"));

        // `/settings` and other `/s*` commands sit between the early items and
        // `/setup`; jump to it by index instead of counting navigation hops.
        let setup_idx = state
            .matching_commands()
            .iter()
            .position(|(c, _)| *c == "/setup")
            .expect("/setup present in palette matches");
        state.command_selected_idx = setup_idx;
        assert_eq!(state.selected_command(), Some("/setup"));
        assert!(matches!(
            state.submit_input(),
            Some(SubmitAction::OpenSetup)
        ));
    }

    #[test]
    fn resume_session_locks_to_original_cwd_and_new_chat_restores_launch_cwd() {
        let mut state = test_state();
        let temp_dir = std::env::temp_dir().join(format!(
            "g_code_app_resume_cwd_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let store = SessionStore::new(temp_dir.clone());
        let meta = store
            .create_session("Work in Repo A", r"C:\Work\RepoA", "nvidia", "m1")
            .unwrap();
        store
            .append_turn(&meta.id, Role::User, "", "hello A")
            .unwrap();
        state.session_store = Some(store);

        assert_eq!(state.current_cwd, r"C:\Github\g-code");
        state.resume_session(&meta.id);
        assert_eq!(state.current_cwd, r"C:\Work\RepoA");

        state.toggle_thinking();
        assert!(!state.status_notice.contains("Thinking minimized"));

        state.clear_chat();
        assert_eq!(state.current_cwd, r"C:\Github\g-code");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn resumed_session_evaluates_permissions_against_session_cwd_not_launch_cwd() {
        let base = std::env::temp_dir().join(format!(
            "g_code_perm_resume_cwd_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let folder_a = base.join("folder_a");
        let folder_b = base.join("folder_b");
        std::fs::create_dir_all(&folder_a).unwrap();
        std::fs::create_dir_all(&folder_b).unwrap();
        let file_a = folder_a.join("a.txt");
        let file_b = folder_b.join("b.txt");
        std::fs::write(&file_a, "session file").unwrap();
        std::fs::write(&file_b, "launch file").unwrap();

        let store = SessionStore::new(base.join("sessions"));
        let folder_a_str = folder_a.to_string_lossy().to_string();
        let meta = store
            .create_session("Work in A", &folder_a_str, "nvidia", "m1")
            .unwrap();
        store
            .append_turn(&meta.id, Role::User, "", "hello A")
            .unwrap();

        let mut opts = TuiLaunchOptions::default();
        opts.secret_mode = true;
        let mut cfg = AppConfig::default();
        cfg.default_profile = "nvidia".into();
        let mut auth = AuthStore::default();
        auth.set_key("nvidia", "nvapi-test");
        let mut state = AppState::new(
            cfg,
            BTreeMap::new(),
            auth,
            AppPaths {
                config_dir: base.join("cfg"),
                data_dir: base.join("data"),
                install_dir: base.join("bin"),
            },
            folder_b.to_string_lossy().to_string(),
            false,
            &opts,
        );
        state.secret_mode = false;
        state.session_store = Some(store);

        // Simulate an earlier outside grant while operating in launch folder_b.
        state
            .policy
            .lock()
            .unwrap()
            .allow_for_session("outside:read_file");
        assert_eq!(state.policy.lock().unwrap().session_grant_count(), 1);

        // Resume session created in folder_a.
        state.resume_session(&meta.id);
        assert_eq!(state.policy.lock().unwrap().session_grant_count(), 0);
        state.composer.set("Check files");
        let Some(SubmitAction::StartAgent { cwd, .. }) = state.submit_input() else {
            panic!("expected StartAgent");
        };
        assert_eq!(cwd, folder_a);

        // Policy evaluates inside_workspace against session folder_a, not launch folder_b.
        assert!(
            g_code_core::resolve_workspace_path(&cwd, &file_a.to_string_lossy()).inside_workspace
        );
        assert!(
            !g_code_core::resolve_workspace_path(&cwd, &file_b.to_string_lossy()).inside_workspace
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cancel_stream_resolves_dangling_tool_calls_and_stops_running_cards() {
        let mut state = test_state();
        state.composer.set("Run check");
        assert!(state.submit_input().is_some());

        let assistant_tool_msg = Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolCall {
                id: "call_1".into(),
                name: "read_file".into(),
                arguments: Default::default(),
            }],
        };
        state.on_agent_event(AgentUiEvent::MessageProduced(assistant_tool_msg));
        state.on_agent_event(AgentUiEvent::ToolStarted {
            id: "call_1".into(),
            name: "read_file".into(),
            target: "Cargo.toml".into(),
        });

        state.cancel_stream();
        assert!(!state.is_streaming);

        // Running tool card transitions to Error so spinner never stays stuck.
        let card = &state.entries.last().unwrap().tool_calls[0];
        assert_eq!(card.status, ToolCardStatus::Error);

        // History ends with a matching ToolResult for call_1.
        let last_msg = state.history.last().unwrap();
        assert_eq!(last_msg.role, Role::Tool);
        assert!(matches!(
            &last_msg.content[0],
            ContentBlock::ToolResult { tool_call_id, is_error: true, .. } if tool_call_id == "call_1"
        ));
    }

    #[test]
    fn usage_modal_blocks_clicks_on_header_model_badge_underneath() {
        let mut state = test_state();
        state.usage_open = true;
        state.hitboxes.usage_modal = Some(Rect::new(10, 4, 60, 14));
        state.hitboxes.model_badge = Some(Rect::new(20, 0, 30, 1));

        let action = state.handle_left_click(25, 0);
        assert_eq!(action, Some(ClickAction::Redraw));
        assert!(!state.usage_open);
        assert!(!state.picker.open);
    }

    #[test]
    fn resume_pages_long_history_and_loads_older_pages_on_demand() {
        let dir =
            std::env::temp_dir().join(format!("g_code_paging_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::new(dir.clone());
        let meta = store
            .create_session("Long history", &dir.display().to_string(), "nvidia", "m1")
            .unwrap();
        for i in 0..95 {
            store
                .append_turn(&meta.id, Role::User, "", &format!("msg {i}"))
                .unwrap();
        }

        let mut opts = TuiLaunchOptions::default();
        opts.resume_session_id = Some(meta.id.clone());
        let paths = AppPaths {
            config_dir: dir.clone(),
            data_dir: dir.clone(),
            install_dir: dir.clone(),
        };
        let mut state = AppState::new(
            AppConfig::default(),
            BTreeMap::new(),
            AuthStore::default(),
            paths,
            dir.display().to_string(),
            true,
            &opts,
        );
        state.session_store = Some(store);
        state.resume_session(&meta.id);

        assert_eq!(state.entries.len(), HISTORY_PAGE_SIZE);
        assert_eq!(state.hidden_older_entries.len(), 95 - HISTORY_PAGE_SIZE);
        assert_eq!(state.entries.first().unwrap().content, "msg 55");

        // Scroll up at top automatically pages older entries in cleanly
        state.max_scroll = 10;
        state.scroll_from_bottom = 10;
        state.scroll_up(3);
        assert_eq!(state.entries.len(), HISTORY_PAGE_SIZE * 2);
        assert_eq!(state.hidden_older_entries.len(), 15);
        assert_eq!(state.entries.first().unwrap().content, "msg 15");

        // Loading remaining older entries clears hidden pool
        assert!(state.load_older_history_page());
        assert_eq!(state.entries.len(), 95);
        assert!(state.hidden_older_entries.is_empty());
        assert_eq!(state.entries.first().unwrap().content, "msg 0");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn context_compacted_event_updates_history_and_usage_and_persists() {
        let dir =
            std::env::temp_dir().join(format!("g_code_tui_compact_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::new(dir.clone());
        let meta = store
            .create_session("Compact UI", &dir.display().to_string(), "nvidia", "m1")
            .unwrap();
        for i in 0..8 {
            store
                .append_turn(&meta.id, Role::User, "", &format!("turn {i}"))
                .unwrap();
        }

        let mut state = test_state();
        state.session_store = Some(store.clone());
        state.active_session_id = Some(meta.id.clone());
        state.persisted_turn_count = 8;

        let seed = Message::user("[Compacted Earlier Context]\nSummary here");
        let tail = vec![Message::user("turn 6"), Message::user("turn 7")];
        let mut compacted_msgs = vec![seed];
        compacted_msgs.extend(tail);

        state.on_agent_event(AgentUiEvent::ContextCompacted {
            summary: "Summary here".into(),
            compacted_messages: compacted_msgs,
            dropped_count: 6,
            kept_count: 2,
        });

        assert_eq!(state.history.len(), 3);
        assert!(state
            .entries
            .last()
            .unwrap()
            .content
            .contains("Context compacted"));

        let reloaded = store.load_session(&meta.id).unwrap();
        assert_eq!(reloaded.turns.len(), 8);
        let loaded_msgs = reloaded.to_messages();
        assert_eq!(loaded_msgs.len(), 3);
        assert!(loaded_msgs[0].text().contains("Summary here"));
        assert_eq!(loaded_msgs[1].text(), "turn 6");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_attachment_renders_chip_and_sends_multimodal_user_message() {
        let mut state = test_state();
        state
            .attach_image(EncodedImage {
                media_type: "image/png".into(),
                data_base64: "AAAA".into(),
                label: "shot.png".into(),
                width: 640,
                height: 480,
                encoded_bytes: 3,
            })
            .unwrap();
        assert_eq!(state.pending_images.len(), 1);

        // Empty composer + attached image submits default vision prompt cleanly
        let action = state.submit_input();
        assert!(matches!(action, Some(SubmitAction::StartAgent { .. })));
        assert!(state.pending_images.is_empty());
        let last_user = state
            .history
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .unwrap();
        assert!(last_user
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::Image { media_type, .. } if media_type == "image/png")));
    }

    #[test]
    fn pending_release_notes_auto_opens_modal_on_boot_and_consumes_file() {
        let dir =
            std::env::temp_dir().join(format!("g_code_boot_notes_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = AppPaths {
            config_dir: dir.clone(),
            data_dir: dir.clone(),
            install_dir: dir.clone(),
        };
        let rel = g_code_core::updater::ReleaseInfo {
            tag_name: "v0.3.0".into(),
            version: g_code_core::updater::SemVer::parse("0.3.0").unwrap(),
            html_url: "https://example.invalid/v0.3.0".into(),
            asset_name: "g-code.exe".into(),
            asset_url: "https://example.invalid/g-code.exe".into(),
            asset_size: 100,
            sha256_url: None,
            name: "v0.3.0 Release".into(),
            body: "## Added\n- MCP\n- Image paste".into(),
        };
        g_code_core::save_release_notes_after_update(
            &paths.pending_release_notes_file(),
            &paths.last_release_notes_file(),
            "0.2.1",
            &rel,
        )
        .unwrap();

        let state = AppState::new(
            AppConfig::default(),
            BTreeMap::new(),
            AuthStore::default(),
            paths.clone(),
            dir.display().to_string(),
            false,
            &TuiLaunchOptions::default(),
        );
        assert!(state.release_notes.open);
        assert_eq!(
            state.release_notes.notes.as_ref().unwrap().from_version,
            "0.2.1"
        );
        assert!(!paths.pending_release_notes_file().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
