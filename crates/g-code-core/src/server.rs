//! Localhost HTTP/1.1 + SSE daemon for `g-code` (Option B).
//!
//! Runs a single shared `g-code-core` runtime on `127.0.0.1:<port>` (ephemeral port by default),
//! writes discovery metadata + bearer token to `<data_dir>/server.json`, and fans out live
//! agent events to every connected client (`g-code` TUI, `g-hub`, scripts) via SSE.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::agent::{AgentConfig, AgentUiEvent, ApprovalDecision, infer_context_window, run_agent_loop};
use crate::compact::{
    COMPACT_KEEP_RECENT_MESSAGES, compact_messages_with_provider, estimate_history_tokens,
};
use crate::config::{
    AppConfig, AuthStore, McpServerConfig, McpTrustStore, WebSearchProvider, load_dotenv_file,
};
use crate::gspace::{
    GModuleUpdateInfo, GSpaceInstallStage, auto_update_installed_gmodules,
    install_gmodule_from_github, load_gmodule_manifest,
};
use crate::mcp::{McpManager, McpServerStatus};
use crate::model::{ContentBlock, Message, Role};
use crate::openai_compat::HttpPool;
use crate::paths::AppPaths;
use crate::policy::{PermissionMode, PolicyEngine};
use crate::provider::LlmProvider;
use crate::services::ServiceManager;
use crate::skills::SkillCatalog;
use crate::snapshot::SnapshotStore;
use crate::storage::SessionStore;
use crate::updater::DEFAULT_RELEASE_REPO;
use crate::workspace::build_agent_system_prompt_with_extras;

/// Discovery metadata written to `<data_dir>/server.json` while the daemon is running.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerInfo {
    pub url: String,
    pub port: u16,
    pub token: String,
    pub pid: u32,
    pub version: String,
}

/// Path to `<data_dir>/server.json`.
pub fn server_info_path(paths: &AppPaths) -> PathBuf {
    paths.data_dir.join("server.json")
}

/// Reads `<data_dir>/server.json` if present and valid.
pub fn load_server_info(paths: &AppPaths) -> Option<ServerInfo> {
    let raw = fs::read_to_string(server_info_path(paths)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_server_info(paths: &AppPaths, info: &ServerInfo) -> Result<(), String> {
    let path = server_info_path(paths);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating data dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(info)
        .map_err(|e| format!("Failed serializing server.json: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("Failed writing server.json: {e}"))?;
    Ok(())
}

/// Removes `<data_dir>/server.json` on clean shutdown.
pub fn remove_server_info(paths: &AppPaths) {
    let _ = fs::remove_file(server_info_path(paths));
}

fn generate_token() -> String {
    let mut hasher = Sha256::new();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    hasher.update(now.to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    for _ in 0..4 {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(now);
        hasher.update(h.finish().to_le_bytes());
    }
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Live events broadcast over `GET /v1/events` (SSE).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    SessionStarted {
        id: String,
        cwd: String,
    },
    SessionDeleted {
        session_id: String,
    },
    UserMessage {
        #[serde(default)]
        session_id: String,
        prompt: String,
        #[serde(default)]
        chat_only: bool,
    },
    ThinkingDelta {
        #[serde(default)]
        session_id: String,
        text: String,
    },
    TextDelta {
        #[serde(default)]
        session_id: String,
        text: String,
    },
    ToolStarted {
        #[serde(default)]
        session_id: String,
        id: String,
        name: String,
        target: String,
    },
    ToolFinished {
        #[serde(default)]
        session_id: String,
        id: String,
        name: String,
        summary: String,
        is_error: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        diff: Option<String>,
    },
    SubagentUpdated {
        id: String,
        role: String,
        label: String,
        step: usize,
        max_steps: usize,
        running: bool,
        is_error: bool,
        last_tool: String,
        summary: String,
        activity_log: Vec<String>,
        output_preview: String,
    },
    ApprovalNeeded {
        #[serde(default)]
        session_id: String,
        id: String,
        tool_name: String,
        summary: String,
    },
    ApprovalResolved {
        #[serde(default)]
        session_id: String,
        id: String,
        allowed: bool,
    },
    Usage {
        #[serde(default)]
        session_id: String,
        input_tokens: u64,
        output_tokens: u64,
        cached_tokens: u64,
        reasoning_tokens: u64,
    },
    GSpaceStage {
        module: String,
        stage: String,
    },
    ModelSwitched {
        profile: String,
        model: String,
        context_window: u64,
    },
    SettingsUpdated,
    WorkspaceChanged {
        cwd: String,
    },
    Completed {
        #[serde(default)]
        session_id: String,
        steps: usize,
    },
    Cancelled {
        #[serde(default)]
        session_id: String,
        steps: usize,
    },
    Failed {
        #[serde(default)]
        session_id: String,
        error: String,
    },
    StatusNotice {
        text: String,
    },
}

#[derive(Debug, Serialize)]
struct ServerModuleInfo {
    name: String,
    version: String,
    description: String,
    installed: bool,
    mcp_enabled: bool,
}

#[derive(Debug, Serialize)]
struct ServerSessionInfo {
    id: String,
    title: String,
    cwd: String,
    profile: String,
    model: String,
    turn_count: usize,
    updated_at: u64,
}

#[derive(Debug, Serialize)]
struct ServerProfileOption {
    profile: String,
    model: String,
    has_key: bool,
}

#[derive(Debug, Deserialize)]
struct SettingsUpdateRequest {
    #[serde(default)]
    max_steps: Option<usize>,
    #[serde(default)]
    sound_enabled: Option<bool>,
    #[serde(default)]
    sound_complete: Option<bool>,
    #[serde(default)]
    sound_error: Option<bool>,
    #[serde(default)]
    sound_permission: Option<bool>,
    #[serde(default)]
    web_search_provider: Option<String>,
    #[serde(default)]
    provider_key_profile: Option<String>,
    #[serde(default)]
    provider_key_value: Option<String>,
    #[serde(default)]
    web_search_key_name: Option<String>,
    #[serde(default)]
    web_search_key_value: Option<String>,
}

#[derive(Debug, Serialize)]
struct ServerSettingsSnapshot {
    default_profile: String,
    max_steps: usize,
    sound_enabled: bool,
    sound_complete: bool,
    sound_error: bool,
    sound_permission: bool,
    web_search_provider: String,
    has_tavily_key: bool,
    has_brave_key: bool,
    has_exa_key: bool,
    config_file: String,
    auth_file: String,
    sessions_dir: String,
    gspace_dir: String,
    profiles: Vec<ServerProfileOption>,
}

#[derive(Debug, Serialize)]
struct ServerStateSnapshot {
    profile: String,
    model: String,
    context_window: u64,
    cwd: String,
    active_session_id: Option<String>,
    running_sessions: Vec<String>,
    active_clients: usize,
    profiles: Vec<ServerProfileOption>,
    modules: Vec<ServerModuleInfo>,
    sessions: Vec<ServerSessionInfo>,
}

#[derive(Debug, Serialize)]
struct ServerLoadedMessage {
    role: String,
    thinking: String,
    content: String,
}

#[derive(Debug, Serialize)]
struct ServerCheckpointInfo {
    index: usize,
    tree_sha: Option<String>,
    history_len: usize,
    entries_len: usize,
}

#[derive(Debug, Serialize)]
struct ServerLoadedSession {
    id: String,
    title: String,
    cwd: String,
    profile: String,
    model: String,
    context_window: u64,
    messages: Vec<ServerLoadedMessage>,
    checkpoints: Vec<ServerCheckpointInfo>,
}

#[derive(Debug, Deserialize)]
struct PromptImage {
    media_type: String,
    data_base64: String,
    #[serde(default)]
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PromptRequest {
    prompt: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    chat_only: bool,
    #[serde(default)]
    secret_mode: bool,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    images: Vec<PromptImage>,
}

#[derive(Debug, Default, Deserialize)]
struct CancelRequest {
    #[serde(default)]
    session_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ShutdownRequest {
    #[serde(default)]
    if_idle: bool,
}

#[derive(Debug, Deserialize)]
struct CompactRequest {
    #[serde(default)]
    focus: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ServiceNameRequest {
    name: String,
}

#[derive(Debug, Serialize)]
struct ServerMcpInfo {
    name: String,
    status: String,
    source: String,
    tool_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct ServerServiceInfo {
    name: String,
    command: String,
    status: String,
    running: bool,
}

#[derive(Debug, Serialize)]
struct ServerSkillInfo {
    name: String,
    description: String,
    scope: String,
}

#[derive(Debug, Deserialize)]
struct ListModelsRequest {
    profile: String,
}

#[derive(Debug, Deserialize)]
struct ModelSwitchRequest {
    profile: String,
    model: String,
}

#[derive(Debug, Deserialize)]
struct ApproveRequest {
    id: String,
    decision: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SessionIdRequest {
    session_id: String,
}

#[derive(Debug, Deserialize)]
struct WorkspaceRequest {
    cwd: String,
}

#[derive(Debug, Deserialize)]
struct RollbackRequest {
    checkpoint_index: usize,
}

#[derive(Debug, Deserialize)]
struct ModuleRequest {
    module_name: String,
}

struct SessionRuntime {
    history: Vec<Message>,
    cancel_tx: Option<watch::Sender<bool>>,
    running: bool,
}

impl Default for SessionRuntime {
    fn default() -> Self {
        Self {
            history: Vec::new(),
            cancel_tx: None,
            running: false,
        }
    }
}

/// Shared runtime owned by the `g-code serve` daemon process.
pub struct DaemonState {
    pub paths: AppPaths,
    pub token: String,
    http_pool: HttpPool,
    services: Arc<ServiceManager>,
    mcp: Arc<McpManager>,
    mcp_configured_cwd: Mutex<String>,
    snapshots: SnapshotStore,
    sessions: SessionStore,
    cancel_tx: Mutex<Option<watch::Sender<bool>>>,
    shutdown_tx: watch::Sender<bool>,
    pending_approvals: Mutex<HashMap<String, (String, oneshot::Sender<ApprovalDecision>)>>,
    history: Mutex<Vec<Message>>,
    running_sessions: Mutex<HashSet<String>>,
    runtimes: Mutex<HashMap<String, SessionRuntime>>,
    active_sse_clients: Arc<AtomicUsize>,
    ever_had_client: Arc<AtomicBool>,
    active_session_id: Mutex<Option<String>>,
    active_cwd: Mutex<String>,
    events_tx: broadcast::Sender<ServerEvent>,
}

impl DaemonState {
    pub fn new(paths: AppPaths, token: String) -> Self {
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let (events_tx, _) = broadcast::channel(512);
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            http_pool: HttpPool::new(),
            services: Arc::new(ServiceManager::new()),
            mcp: Arc::new(McpManager::new()),
            mcp_configured_cwd: Mutex::new(String::new()),
            snapshots: SnapshotStore::new(paths.data_dir.join("snapshots")),
            sessions: SessionStore::new(paths.sessions_dir()),
            cancel_tx: Mutex::new(None),
            shutdown_tx,
            pending_approvals: Mutex::new(HashMap::new()),
            history: Mutex::new(Vec::new()),
            running_sessions: Mutex::new(HashSet::new()),
            runtimes: Mutex::new(HashMap::new()),
            active_sse_clients: Arc::new(AtomicUsize::new(0)),
            ever_had_client: Arc::new(AtomicBool::new(false)),
            active_session_id: Mutex::new(None),
            active_cwd: Mutex::new(cwd),
            events_tx,
            paths,
            token,
        }
    }

    fn emit(&self, ev: ServerEvent) {
        let _ = self.events_tx.send(ev);
    }

    fn state_snapshot(&self) -> ServerStateSnapshot {
        let config = AppConfig::load_from_paths(&self.paths).unwrap_or_default();
        let auth = AuthStore::load(&self.paths.auth_file()).unwrap_or_default();
        let dotenv = load_dotenv_file(&self.paths.config_dir.join(".env"));
        let profile = config
            .effective_default_profile(&dotenv, &auth)
            .unwrap_or_default();
        let model = config
            .profiles
            .get(&profile)
            .map(|p| p.default_model.clone())
            .unwrap_or_default();
        let context_window = infer_context_window(&model);
        let cwd = self
            .active_cwd
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let active_session_id = self
            .active_session_id
            .lock()
            .ok()
            .and_then(|g| g.clone());

        let browser_bin = self.paths.gspace_module_bin("g-code-browser");
        let browser_version = load_gmodule_manifest(&self.paths, "g-code-browser")
            .map(|m| m.tag.trim_start_matches('v').to_string())
            .unwrap_or_else(|| "0.1.0".into());

        let modules = vec![ServerModuleInfo {
            name: "g-code-browser".into(),
            version: browser_version,
            description:
                "Lets the agent open websites, click buttons, check console errors, and take screenshots."
                    .into(),
            installed: browser_bin.exists(),
            mcp_enabled: config.mcp.servers.contains_key("g-code-browser"),
        }];

        let sessions = self
            .sessions
            .list_sessions()
            .unwrap_or_default()
            .into_iter()
            .take(50)
            .map(|s| ServerSessionInfo {
                id: s.id,
                title: s.title,
                cwd: s.cwd,
                profile: s.profile,
                model: s.model,
                turn_count: s.turn_count,
                updated_at: s.updated_at,
            })
            .collect();

        let auth = AuthStore::load(&self.paths.auth_file()).unwrap_or_default();
        let dotenv = load_dotenv_file(&self.paths.config_dir.join(".env"));
        let profiles = config
            .profiles
            .iter()
            .map(|(name, p)| ServerProfileOption {
                profile: name.clone(),
                model: p.default_model.clone(),
                has_key: p.resolve_api_key_with_sources(name, &dotenv, &auth).is_ok(),
            })
            .collect();

        let running_sessions: Vec<String> = self
            .running_sessions
            .lock()
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        let active_clients = self.active_sse_clients.load(Ordering::SeqCst);

        ServerStateSnapshot {
            profile,
            model,
            context_window,
            cwd,
            active_session_id,
            running_sessions,
            active_clients,
            profiles,
            modules,
            sessions,
        }
    }

    fn load_session(&self, session_id: &str) -> Result<ServerLoadedSession, String> {
        let loaded = self
            .sessions
            .load_session(session_id)
            .map_err(|e| format!("Failed loading session `{session_id}`: {e}"))?;

        let messages = loaded
            .turns
            .iter()
            .filter_map(|t| match t.role {
                Role::User => (!t.content.is_empty()).then(|| ServerLoadedMessage {
                    role: "user".into(),
                    thinking: String::new(),
                    content: t.content.clone(),
                }),
                Role::Assistant => {
                    if t.content.is_empty() && t.thinking.is_empty() {
                        None
                    } else {
                        Some(ServerLoadedMessage {
                            role: "assistant".into(),
                            thinking: t.thinking.clone(),
                            content: t.content.clone(),
                        })
                    }
                }
                Role::System | Role::Tool => None,
            })
            .collect();

        let checkpoints = loaded
            .checkpoints
            .iter()
            .enumerate()
            .map(|(i, (tree_sha, history_len, entries_len))| ServerCheckpointInfo {
                index: i,
                tree_sha: tree_sha.clone(),
                history_len: *history_len,
                entries_len: *entries_len,
            })
            .collect();

        let wire_history = loaded.to_messages();
        if let Ok(mut rt) = self.runtimes.lock() {
            let entry = rt.entry(loaded.meta.id.clone()).or_default();
            if !entry.running {
                entry.history = wire_history.clone();
            }
        }
        if let Ok(mut h) = self.history.lock() {
            *h = wire_history;
        }
        if let Ok(mut sid) = self.active_session_id.lock() {
            *sid = Some(loaded.meta.id.clone());
        }
        if !loaded.meta.cwd.is_empty()
            && let Ok(mut c) = self.active_cwd.lock()
        {
            *c = loaded.meta.cwd.clone();
        }

        let context_window = infer_context_window(&loaded.meta.model);
        Ok(ServerLoadedSession {
            id: loaded.meta.id,
            title: loaded.meta.title,
            cwd: loaded.meta.cwd,
            profile: loaded.meta.profile,
            model: loaded.meta.model,
            context_window,
            messages,
            checkpoints,
        })
    }

    async fn ensure_mcp_configured(
        &self,
        cwd: &Path,
        config: &AppConfig,
        dotenv: &BTreeMap<String, String>,
        force: bool,
    ) {
        let cwd_key = cwd.to_string_lossy().to_string();
        if !force
            && let Ok(prev) = self.mcp_configured_cwd.lock()
            && *prev == cwd_key
        {
            return;
        }
        let trust = McpTrustStore::load(&self.paths.trusted_mcp_file());
        self.mcp
            .configure_and_connect(cwd, config, dotenv, &trust)
            .await;
        if let Ok(mut prev) = self.mcp_configured_cwd.lock() {
            *prev = cwd_key;
        }
    }

    async fn spawn_prompt(self: &Arc<Self>, req: PromptRequest) -> Result<(), (u16, String)> {
        let config = AppConfig::load_from_paths(&self.paths).unwrap_or_default();
        let auth = AuthStore::load(&self.paths.auth_file()).unwrap_or_default();
        let dotenv = load_dotenv_file(&self.paths.config_dir.join(".env"));
        let profile_name = req
            .profile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| config.effective_default_profile(&dotenv, &auth))
            .ok_or_else(|| {
                (400u16, "No provider configured. Run `g-code setup` or select a model.".to_string())
            })?;
        let profile = config
            .profiles
            .get(&profile_name)
            .ok_or_else(|| (400u16, format!("Profile `{profile_name}` not found in config.")))?;
        let (api_key, _) = profile
            .resolve_api_key_with_sources(&profile_name, &dotenv, &auth)
            .map_err(|_| {
                (400u16, format!("No API key configured for profile `{profile_name}`. Run `g-code setup`."))
            })?;
        let model = req
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| profile.default_model.clone());
        let provider: Arc<dyn LlmProvider> = match profile.kind {
            crate::config::ProviderKind::Anthropic => Arc::new(
                crate::anthropic::AnthropicProvider::with_pool(
                    profile_name.clone(),
                    &self.http_pool,
                    profile.clone(),
                    api_key,
                ),
            ),
            crate::config::ProviderKind::OpenAiCompat => Arc::new(
                crate::openai_compat::OpenAiCompatProvider::with_pool(
                    profile_name.clone(),
                    &self.http_pool,
                    profile.clone(),
                    api_key,
                ),
            ),
        };

        let perm_mode = match req.mode.as_str() {
            "Ask" => PermissionMode::Ask,
            "Yolo" => PermissionMode::Yolo,
            _ => PermissionMode::Auto,
        };

        let ws_cwd = if req.chat_only {
            PathBuf::new()
        } else {
            let candidate = if req.cwd.trim().is_empty() {
                self.active_cwd
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_default()
            } else {
                req.cwd.trim().to_string()
            };
            PathBuf::from(candidate)
        };
        let cwd_str = if req.chat_only {
            String::new()
        } else {
            ws_cwd.to_string_lossy().to_string()
        };

        let secret_mode = req.secret_mode;
        let session_id = if secret_mode {
            "__secret__".to_string()
        } else {
            let requested = req
                .session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let existing = requested.or_else(|| {
                self.active_session_id.lock().ok().and_then(|g| g.clone())
            });
            match existing {
                Some(id) => id,
                None => {
                    let meta = self
                        .sessions
                        .create_session(&req.prompt, &cwd_str, &profile_name, &model)
                        .map_err(|e| (500u16, format!("Failed creating session: {e}")))?;
                    if let Ok(mut sid) = self.active_session_id.lock() {
                        *sid = Some(meta.id.clone());
                    }
                    self.emit(ServerEvent::SessionStarted {
                        id: meta.id.clone(),
                        cwd: cwd_str.clone(),
                    });
                    meta.id
                }
            }
        };

        // Per-session concurrency lock: return 409 Conflict if this session is already streaming.
        {
            let mut running = self
                .running_sessions
                .lock()
                .map_err(|_| (500u16, "Runtime lock poisoned".to_string()))?;
            if running.contains(&session_id) {
                return Err((
                    409u16,
                    "This session is currently streaming in another window — stop it first."
                        .to_string(),
                ));
            }
            running.insert(session_id.clone());
        }

        let user_msg = if req.images.is_empty() {
            Message::user(req.prompt.clone())
        } else {
            let mut blocks = vec![ContentBlock::Text {
                text: req.prompt.clone(),
            }];
            for img in req.images {
                blocks.push(ContentBlock::Image {
                    media_type: img.media_type,
                    data_base64: img.data_base64,
                    label: img.label,
                });
            }
            Message {
                role: Role::User,
                content: blocks,
            }
        };
        if !secret_mode && !session_id.is_empty() && session_id != "__secret__" {
            let _ = self.sessions.append_message(&session_id, &user_msg);
        }
        let (pre_turn_len, history_snapshot) = {
            let mut rt_map = self
                .runtimes
                .lock()
                .map_err(|_| (500u16, "Runtime lock poisoned".to_string()))?;
            let rt = rt_map.entry(session_id.clone()).or_default();
            if rt.history.is_empty()
                && !secret_mode
                && session_id != "__secret__"
                && let Ok(loaded) = self.sessions.load_session(&session_id)
            {
                let mut h = loaded.to_messages();
                // Avoid duplicating the user message we just appended
                if h.last().is_some_and(|m| m.role == Role::User) {
                    h.pop();
                }
                rt.history = h;
            }
            rt.running = true;
            let before = rt.history.len();
            rt.history.push(user_msg.clone());
            let snap = rt.history.clone();
            (before, snap)
        };
        if let Ok(mut h) = self.history.lock() {
            *h = history_snapshot.clone();
        }
        self.emit(ServerEvent::UserMessage {
            session_id: if secret_mode { String::new() } else { session_id.clone() },
            prompt: req.prompt.clone(),
            chat_only: req.chat_only,
        });

        // Capture shadow-git checkpoint in coding mode so g-hub sessions support rollback.
        if !secret_mode && !req.chat_only && !cwd_str.is_empty() && !session_id.is_empty() {
            // `git add -A` + write-tree over the whole workspace is blocking — keep it off
            // the tokio worker so concurrent connections don't stall behind the snapshot.
            let snapshots = self.snapshots.clone();
            let capture_cwd = PathBuf::from(cwd_str.clone());
            let tree_sha = tokio::task::spawn_blocking(move || snapshots.capture(&capture_cwd))
                .await
                .ok()
                .flatten();
            let _ = self.sessions.append_checkpoint(
                &session_id,
                tree_sha,
                pre_turn_len,
                pre_turn_len,
            );
        }

        let (cancel_tx, cancel_rx) = watch::channel(false);
        if let Ok(mut rt_map) = self.runtimes.lock() {
            rt_map.entry(session_id.clone()).or_default().cancel_tx = Some(cancel_tx.clone());
        }
        if let Ok(mut slot) = self.cancel_tx.lock() {
            *slot = Some(cancel_tx);
        }

        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AgentUiEvent>();
        let state_run = Arc::clone(self);
        let model_run = model.clone();
        let ws_run = ws_cwd.clone();
        let chat_only = req.chat_only;
        let max_steps = config.max_steps;
        let hooks = config.hooks.clone();
        let http_pool_run = self.http_pool.clone();
        let skills_dir = self.paths.skills_dir();
        let services_run = Arc::clone(&self.services);
        let config_mcp = config.clone();
        let dotenv_mcp = dotenv.clone();
        let web_search_cfg = crate::web::WebSearchConfig::resolve_with_settings(
            &config.web_search,
            &dotenv,
            &auth,
        );
        let system_prompt = if chat_only {
            "You are g-code in simple chat mode. Answer concisely and clearly. Only web search/fetch tools are available.".to_string()
        } else {
            // git status + reading up to 80 workspace files is blocking work.
            let prompt_cwd = ws_cwd.clone();
            tokio::task::spawn_blocking(move || {
                build_agent_system_prompt_with_extras(&prompt_cwd, None, None)
            })
            .await
            .unwrap_or_else(|_| build_agent_system_prompt_with_extras(&ws_cwd, None, None))
        };

        let state_mcp = Arc::clone(self);
        tokio::spawn(async move {
            let policy = Arc::new(Mutex::new(PolicyEngine::new(perm_mode)));
            let mut agent_cfg = AgentConfig::new(model_run, system_prompt);
            agent_cfg.max_steps = max_steps;
            agent_cfg.chat_only = chat_only;
            agent_cfg.http_pool = Some(http_pool_run);
            agent_cfg.web_search = web_search_cfg;
            agent_cfg.global_skills_dir = Some(skills_dir);
            agent_cfg.hooks = hooks;
            if !chat_only && !ws_run.as_os_str().is_empty() {
                state_mcp
                    .ensure_mcp_configured(&ws_run, &config_mcp, &dotenv_mcp, false)
                    .await;
                agent_cfg.mcp_manager = Some(Arc::clone(&state_mcp.mcp));
                agent_cfg.deferred_tools = state_mcp.mcp.deferred_tools().await;
            }
            run_agent_loop(
                provider,
                ws_run,
                agent_cfg,
                history_snapshot,
                policy,
                services_run,
                ev_tx,
                cancel_rx,
            )
            .await;
        });

        let state_ev = Arc::clone(self);
        let ev_sid = if secret_mode { String::new() } else { session_id.clone() };
        tokio::spawn(async move {
            let mut approval_seq = 0u64;
            while let Some(ev) = ev_rx.recv().await {
                let mapped = match ev {
                    AgentUiEvent::ThinkingDelta(text) => Some(ServerEvent::ThinkingDelta {
                        session_id: ev_sid.clone(),
                        text,
                    }),
                    AgentUiEvent::TextDelta(text) => Some(ServerEvent::TextDelta {
                        session_id: ev_sid.clone(),
                        text,
                    }),
                    AgentUiEvent::MessageProduced(msg) => {
                        if !secret_mode && !session_id.is_empty() && session_id != "__secret__" {
                            let _ = state_ev.sessions.append_message(&session_id, &msg);
                        }
                        if let Ok(mut rt_map) = state_ev.runtimes.lock() {
                            rt_map.entry(session_id.clone()).or_default().history.push(msg.clone());
                        }
                        if let Ok(mut h) = state_ev.history.lock() {
                            h.push(msg);
                        }
                        None
                    }
                    AgentUiEvent::Usage(u) => Some(ServerEvent::Usage {
                        session_id: ev_sid.clone(),
                        input_tokens: u.input_tokens,
                        output_tokens: u.output_tokens,
                        cached_tokens: u.cached_tokens,
                        reasoning_tokens: u.reasoning_tokens,
                    }),
                    AgentUiEvent::ToolStarted { id, name, target } => {
                        Some(ServerEvent::ToolStarted {
                            session_id: ev_sid.clone(),
                            id,
                            name,
                            target,
                        })
                    }
                    AgentUiEvent::ToolFinished {
                        id,
                        name,
                        summary,
                        is_error,
                        diff,
                        ..
                    } => Some(ServerEvent::ToolFinished {
                        session_id: ev_sid.clone(),
                        id,
                        name,
                        summary,
                        is_error,
                        diff,
                    }),
                    AgentUiEvent::SubagentUpdated(s) => Some(ServerEvent::SubagentUpdated {
                        id: s.id,
                        role: s.role,
                        label: s.label,
                        step: s.step,
                        max_steps: s.max_steps,
                        running: s.running,
                        is_error: s.is_error,
                        last_tool: s.last_tool,
                        summary: s.summary,
                        activity_log: s.activity_log,
                        output_preview: s.output_preview,
                    }),
                    AgentUiEvent::ApprovalNeeded(req) => {
                        approval_seq += 1;
                        // Session-qualified ID: the map is shared across concurrent sessions,
                        // so a bare counter would collide and overwrite another session's
                        // pending approval (auto-denying it).
                        let id = format!("apr-{session_id}-{approval_seq}");
                        let (tx, rx) = oneshot::channel::<ApprovalDecision>();
                        if let Ok(mut map) = state_ev.pending_approvals.lock() {
                            map.insert(id.clone(), (session_id.clone(), tx));
                        }
                        let tool_name = req.preview.tool_name.clone();
                        let summary = req.preview.summary.clone();
                        let reply_tx = req.reply_tx;
                        tokio::spawn(async move {
                            let decision = match rx.await {
                                Ok(d) => d,
                                Err(_) => ApprovalDecision::Deny("Approval cancelled".into()),
                            };
                            let _ = reply_tx.send(decision);
                        });
                        Some(ServerEvent::ApprovalNeeded {
                            session_id: ev_sid.clone(),
                            id,
                            tool_name,
                            summary,
                        })
                    }
                    AgentUiEvent::Completed { steps, .. } => Some(ServerEvent::Completed {
                        session_id: ev_sid.clone(),
                        steps,
                    }),
                    AgentUiEvent::Cancelled { steps } => Some(ServerEvent::Cancelled {
                        session_id: ev_sid.clone(),
                        steps,
                    }),
                    AgentUiEvent::Failed(error) => Some(ServerEvent::Failed {
                        session_id: ev_sid.clone(),
                        error,
                    }),
                    AgentUiEvent::StatusNotice(text) => Some(ServerEvent::StatusNotice { text }),
                    _ => None,
                };
                if let Some(payload) = mapped {
                    state_ev.emit(payload);
                }
            }
            if let Ok(mut map) = state_ev.pending_approvals.lock() {
                map.retain(|_, (sid, _)| sid != &session_id);
            }
            if let Ok(mut running) = state_ev.running_sessions.lock() {
                running.remove(&session_id);
            }
            if let Ok(mut rt_map) = state_ev.runtimes.lock()
                && let Some(rt) = rt_map.get_mut(&session_id)
            {
                rt.running = false;
                rt.cancel_tx = None;
            }
            let _ = state_run;
        });

        Ok(())
    }

    async fn install_module(self: &Arc<Self>, module_name: String) -> Result<String, String> {
        let state_stage = Arc::clone(self);
        let mod_stage = module_name.clone();
        let bin = install_gmodule_from_github(
            &self.http_pool,
            &self.paths,
            &module_name,
            Some(DEFAULT_RELEASE_REPO),
            move |stage| {
                let label = match stage {
                    GSpaceInstallStage::Connecting => "connecting",
                    GSpaceInstallStage::Downloading { .. } => "downloading",
                    GSpaceInstallStage::Installing => "installing",
                    GSpaceInstallStage::EnablingMcp => "enabling_mcp",
                    GSpaceInstallStage::Done { .. } => "done",
                    GSpaceInstallStage::Failed(_) => "failed",
                };
                state_stage.emit(ServerEvent::GSpaceStage {
                    module: mod_stage.clone(),
                    stage: label.into(),
                });
            },
        )
        .await?;

        let mut config = AppConfig::load_from_paths(&self.paths).unwrap_or_default();
        config.mcp.servers.insert(
            module_name.clone(),
            McpServerConfig {
                command: Some(bin.to_string_lossy().to_string()),
                args: vec![],
                env: BTreeMap::new(),
                enabled: true,
                ..McpServerConfig::default()
            },
        );
        let _ = config.save_to_path(&self.paths.config_file());
        let cwd = self
            .active_cwd
            .lock()
            .map(|g| PathBuf::from(g.clone()))
            .unwrap_or_default();
        if !cwd.as_os_str().is_empty() {
            let dotenv = load_dotenv_file(&self.paths.config_dir.join(".env"));
            self.ensure_mcp_configured(&cwd, &config, &dotenv, true).await;
        }
        Ok(bin.to_string_lossy().to_string())
    }

    async fn uninstall_module(&self, module_name: &str) -> Result<(), String> {
        // Disconnect running MCP child first so Windows releases the lock on `<name>.exe`.
        let mut config = AppConfig::load_from_paths(&self.paths).unwrap_or_default();
        config.mcp.servers.remove(module_name);
        let _ = config.save_to_path(&self.paths.config_file());
        self.mcp.shutdown_all().await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;

        let dir = self.paths.gspace_module_dir(module_name);
        if dir.exists() {
            fs::remove_dir_all(&dir)
                .map_err(|e| format!("Failed removing `{module_name}`: {e}"))?;
        }
        let cwd = self
            .active_cwd
            .lock()
            .map(|g| PathBuf::from(g.clone()))
            .unwrap_or_default();
        if !cwd.as_os_str().is_empty() {
            let dotenv = load_dotenv_file(&self.paths.config_dir.join(".env"));
            self.ensure_mcp_configured(&cwd, &config, &dotenv, true).await;
        }
        Ok(())
    }

    async fn auto_update_modules(&self) -> Result<Vec<GModuleUpdateInfo>, String> {
        // Stop running MCP children first so Windows releases the lock on the module
        // binaries being replaced (mirrors uninstall_module).
        self.mcp.shutdown_all().await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let updated = auto_update_installed_gmodules(
            &self.http_pool,
            &self.paths,
            &["g-code-browser"],
            Some(DEFAULT_RELEASE_REPO),
        )
        .await?;

        // Reconnect MCP against the freshly installed binaries.
        let cwd = self
            .active_cwd
            .lock()
            .map(|g| PathBuf::from(g.clone()))
            .unwrap_or_default();
        if !cwd.as_os_str().is_empty() {
            let config = AppConfig::load_from_paths(&self.paths).unwrap_or_default();
            let dotenv = load_dotenv_file(&self.paths.config_dir.join(".env"));
            self.ensure_mcp_configured(&cwd, &config, &dotenv, true)
                .await;
        }
        Ok(updated)
    }
}

/// Starts the `g-code` localhost HTTP + SSE daemon on `127.0.0.1:<port>` (stays alive until stopped).
pub async fn run_server(port: u16) -> Result<(), String> {
    run_server_with_options(port, false).await
}

/// Starts the `g-code` localhost HTTP + SSE daemon with optional `--auto-exit`.
/// When `auto_exit` is true, the daemon exits cleanly ~5 seconds after the last SSE client
/// disconnects and no session is actively running.
pub async fn run_server_with_options(port: u16, auto_exit: bool) -> Result<(), String> {
    let paths = AppPaths::detect();
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| format!("Failed binding 127.0.0.1:{port}: {e}"))?;
    let bound_port = listener
        .local_addr()
        .map_err(|e| format!("Failed reading bound address: {e}"))?
        .port();

    let token = generate_token();
    let info = ServerInfo {
        url: format!("http://127.0.0.1:{bound_port}"),
        port: bound_port,
        token: token.clone(),
        pid: std::process::id(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    };
    save_server_info(&paths, &info)?;
    println!("g-code server listening on {} (pid {})", info.url, info.pid);
    println!("Discovery file: {}", server_info_path(&paths).display());

    let state = Arc::new(DaemonState::new(paths.clone(), token));
    let mut shutdown_rx = state.shutdown_tx.subscribe();

    if auto_exit {
        let wd = Arc::clone(&state);
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let mut idle_since: Option<std::time::Instant> = None;
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let clients = wd.active_sse_clients.load(Ordering::SeqCst);
                let running = wd.running_sessions.lock().map(|s| !s.is_empty()).unwrap_or(false);
                let ever = wd.ever_had_client.load(Ordering::SeqCst);
                let idle_limit = if ever {
                    Duration::from_secs(5)
                } else {
                    Duration::from_secs(20)
                };
                if clients == 0 && !running {
                    let since = *idle_since.get_or_insert_with(std::time::Instant::now);
                    if since.elapsed() >= idle_limit && (ever || started.elapsed() >= idle_limit) {
                        let _ = wd.shutdown_tx.send(true);
                        break;
                    }
                } else {
                    idle_since = None;
                }
            }
        });
    }

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let st = Arc::clone(&state);
                        tokio::spawn(async move {
                            let _ = handle_connection(stream, st).await;
                        });
                    }
                    Err(e) => {
                        eprintln!("accept error: {e}");
                    }
                }
            }
        }
    }

    state.services.stop_all_sync();
    state.mcp.shutdown_all().await;
    remove_server_info(&paths);
    Ok(())
}

struct HttpRequest {
    method: String,
    path: String,
    auth: Option<String>,
    body: Vec<u8>,
}

const MAX_HTTP_BODY: usize = 8 * 1024 * 1024;

enum ReadHttpResult {
    Ok(HttpRequest),
    TooLarge,
    Eof,
}

async fn read_http_request(stream: &mut TcpStream) -> ReadHttpResult {
    const MAX_HEADER_LINE: usize = 16 * 1024;
    const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    let Ok(Ok(n)) = tokio::time::timeout(READ_TIMEOUT, reader.read_line(&mut request_line)).await
    else {
        return ReadHttpResult::Eof;
    };
    if n == 0 || request_line.len() > MAX_HEADER_LINE {
        return ReadHttpResult::Eof;
    }
    let mut parts = request_line.trim().split_whitespace();
    let Some(method) = parts.next().map(ToOwned::to_owned) else {
        return ReadHttpResult::Eof;
    };
    let Some(raw_path) = parts.next().map(ToOwned::to_owned) else {
        return ReadHttpResult::Eof;
    };
    let path = raw_path.split('?').next().unwrap_or(&raw_path).to_string();

    let mut content_len = 0usize;
    let mut auth = None;
    let mut header_count = 0usize;
    loop {
        let mut line = String::new();
        let Ok(Ok(n)) = tokio::time::timeout(READ_TIMEOUT, reader.read_line(&mut line)).await
        else {
            return ReadHttpResult::Eof;
        };
        header_count += 1;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if line.len() > MAX_HEADER_LINE || header_count > 128 {
            return ReadHttpResult::Eof;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "content-length" {
                let parsed = val.parse::<usize>().unwrap_or(0);
                if parsed > MAX_HTTP_BODY {
                    return ReadHttpResult::TooLarge;
                }
                content_len = parsed;
            } else if key == "authorization" {
                auth = Some(val.to_string());
            }
        }
    }

    let mut body = vec![0u8; content_len];
    if content_len > 0
        && !matches!(
            tokio::time::timeout(READ_TIMEOUT, reader.read_exact(&mut body)).await,
            Ok(Ok(_))
        )
    {
        return ReadHttpResult::Eof;
    }

    ReadHttpResult::Ok(HttpRequest {
        method,
        path,
        auth,
        body,
    })
}

fn is_authorized(auth_header: Option<&str>, expected_token: &str) -> bool {
    let Some(h) = auth_header else {
        return false;
    };
    let Some(tok) = h.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(tok.trim().as_bytes(), expected_token.as_bytes())
}

/// Byte-wise constant-time equality (no early exit), so probing the daemon cannot leak
/// the bearer token through comparison timing.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff: u8 = usize::from(a.len() != b.len()) as u8;
    let common = a.len().min(b.len());
    for i in 0..common {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

async fn write_json(stream: &mut TcpStream, status: &str, value: &impl Serialize) -> std::io::Result<()> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&body).await?;
    stream.flush().await
}

async fn write_empty(stream: &mut TcpStream, status: &str) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(header.as_bytes()).await?;
    stream.flush().await
}

struct SseClientGuard {
    count: Arc<AtomicUsize>,
}

impl Drop for SseClientGuard {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn handle_connection(mut stream: TcpStream, state: Arc<DaemonState>) -> std::io::Result<()> {
    let req = match read_http_request(&mut stream).await {
        ReadHttpResult::Ok(r) => r,
        ReadHttpResult::TooLarge => {
            return write_json(
                &mut stream,
                "413 Payload Too Large",
                &serde_json::json!({ "error": "Request body exceeds 8 MiB limit" }),
            )
            .await;
        }
        ReadHttpResult::Eof => return Ok(()),
    };

    if req.method == "OPTIONS" {
        return write_empty(&mut stream, "204 No Content").await;
    }

    if req.method == "GET" && req.path == "/v1/health" {
        return write_json(
            &mut stream,
            "200 OK",
            &serde_json::json!({
                "ok": true,
                "version": env!("CARGO_PKG_VERSION"),
                "pid": std::process::id(),
            }),
        )
        .await;
    }

    if !is_authorized(req.auth.as_deref(), &state.token) {
        return write_json(
            &mut stream,
            "401 Unauthorized",
            &serde_json::json!({ "error": "Unauthorized" }),
        )
        .await;
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/state") => write_json(&mut stream, "200 OK", &state.state_snapshot()).await,
        ("GET", "/v1/events") => {
            let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n";
            stream.write_all(header.as_bytes()).await?;
            stream.flush().await?;
            state.active_sse_clients.fetch_add(1, Ordering::SeqCst);
            state.ever_had_client.store(true, Ordering::SeqCst);
            let _guard = SseClientGuard {
                count: Arc::clone(&state.active_sse_clients),
            };
            let mut rx = state.events_tx.subscribe();
            loop {
                match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
                    Ok(Ok(ev)) => {
                        let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
                        let frame = format!("data: {data}\n\n");
                        if stream.write_all(frame.as_bytes()).await.is_err() {
                            break;
                        }
                        if stream.flush().await.is_err() {
                            break;
                        }
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    Ok(Err(broadcast::error::RecvError::Closed)) => break,
                    Err(_) => {
                        // SSE keepalive comment detects dropped/killed clients promptly.
                        if stream.write_all(b": keepalive\n\n").await.is_err() {
                            break;
                        }
                        if stream.flush().await.is_err() {
                            break;
                        }
                    }
                }
            }
            Ok(())
        }
        ("POST", "/v1/prompt") => match serde_json::from_slice::<PromptRequest>(&req.body) {
            Ok(body) => match state.spawn_prompt(body).await {
                Ok(()) => write_json(&mut stream, "202 Accepted", &serde_json::json!({ "ok": true })).await,
                Err((409, e)) => write_json(&mut stream, "409 Conflict", &serde_json::json!({ "error": e })).await,
                Err((500, e)) => write_json(&mut stream, "500 Internal Server Error", &serde_json::json!({ "error": e })).await,
                Err((_, e)) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e })).await,
            },
            Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
        },
        ("POST", "/v1/cancel") => {
            let target_sid = serde_json::from_slice::<CancelRequest>(&req.body)
                .ok()
                .and_then(|r| r.session_id)
                .filter(|s| !s.trim().is_empty());
            if let Some(sid) = target_sid {
                if let Ok(mut map) = state.pending_approvals.lock() {
                    map.retain(|_, (s, _)| s != &sid);
                }
                if let Ok(rt_map) = state.runtimes.lock()
                    && let Some(rt) = rt_map.get(&sid)
                    && let Some(tx) = rt.cancel_tx.as_ref()
                {
                    let _ = tx.send(true);
                }
            } else {
                if let Ok(mut map) = state.pending_approvals.lock() {
                    map.clear();
                }
                if let Ok(rt_map) = state.runtimes.lock() {
                    for rt in rt_map.values() {
                        if let Some(tx) = rt.cancel_tx.as_ref() {
                            let _ = tx.send(true);
                        }
                    }
                }
                if let Ok(guard) = state.cancel_tx.lock()
                    && let Some(tx) = guard.as_ref()
                {
                    let _ = tx.send(true);
                }
            }
            write_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true })).await
        }
        ("POST", "/v1/shutdown") => {
            let if_idle = serde_json::from_slice::<ShutdownRequest>(&req.body)
                .map(|r| r.if_idle)
                .unwrap_or(false);
            if if_idle {
                let clients = state.active_sse_clients.load(Ordering::SeqCst);
                let running = state
                    .running_sessions
                    .lock()
                    .map(|s| !s.is_empty())
                    .unwrap_or(false);
                if clients > 0 || running {
                    return write_json(
                        &mut stream,
                        "200 OK",
                        &serde_json::json!({ "ok": true, "shutting_down": false, "active_clients": clients }),
                    )
                    .await;
                }
            }
            let _ = state.shutdown_tx.send(true);
            write_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true, "shutting_down": true })).await
        }
        ("POST", "/v1/approve") => match serde_json::from_slice::<ApproveRequest>(&req.body) {
            Ok(body) => {
                let entry = state
                    .pending_approvals
                    .lock()
                    .ok()
                    .and_then(|mut map| map.remove(&body.id));
                if let Some((sid, tx)) = entry {
                    let allowed = body.decision.eq_ignore_ascii_case("allow");
                    let decision = if allowed {
                        ApprovalDecision::AllowOnce
                    } else {
                        ApprovalDecision::Deny(
                            body.reason.unwrap_or_else(|| "Denied by user".into()),
                        )
                    };
                    let _ = tx.send(decision);
                    state.emit(ServerEvent::ApprovalResolved {
                        session_id: if sid == "__secret__" { String::new() } else { sid },
                        id: body.id,
                        allowed,
                    });
                    write_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true })).await
                } else {
                    write_json(
                        &mut stream,
                        "404 Not Found",
                        &serde_json::json!({ "error": "Approval request not found" }),
                    )
                    .await
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
        },
        ("POST", "/v1/session/new") => {
            if let Ok(mut h) = state.history.lock() {
                h.clear();
            }
            if let Ok(mut sid) = state.active_session_id.lock() {
                *sid = None;
            }
            write_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true })).await
        }
        ("POST", "/v1/session/load") => match serde_json::from_slice::<SessionIdRequest>(&req.body) {
            Ok(body) => match state.load_session(&body.session_id) {
                Ok(loaded) => write_json(&mut stream, "200 OK", &loaded).await,
                Err(e) => write_json(&mut stream, "404 Not Found", &serde_json::json!({ "error": e })).await,
            },
            Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
        },
        ("POST", "/v1/session/delete") => match serde_json::from_slice::<SessionIdRequest>(&req.body) {
            Ok(body) => {
                match state.sessions.delete_session(&body.session_id) {
                    Ok(()) => {
                        if let Ok(mut rt) = state.runtimes.lock() {
                            rt.remove(&body.session_id);
                        }
                        if let Ok(mut sid) = state.active_session_id.lock()
                            && sid.as_deref() == Some(&body.session_id)
                        {
                            *sid = None;
                            if let Ok(mut h) = state.history.lock() {
                                h.clear();
                            }
                        }
                        state.emit(ServerEvent::SessionDeleted {
                            session_id: body.session_id,
                        });
                        write_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true })).await
                    }
                    Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
        },
        ("POST", "/v1/workspace") => match serde_json::from_slice::<WorkspaceRequest>(&req.body) {
            Ok(body) => {
                let p = Path::new(body.cwd.trim());
                if !p.exists() || !p.is_dir() {
                    write_json(
                        &mut stream,
                        "400 Bad Request",
                        &serde_json::json!({ "error": format!("Directory does not exist: {}", p.display()) }),
                    )
                    .await
                } else {
                    let canonical = p.to_string_lossy().to_string();
                    if let Ok(mut c) = state.active_cwd.lock() {
                        *c = canonical.clone();
                    }
                    state.emit(ServerEvent::WorkspaceChanged {
                        cwd: canonical.clone(),
                    });
                    write_json(&mut stream, "200 OK", &serde_json::json!({ "cwd": canonical })).await
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
        },
        ("POST", "/v1/checkpoint/rollback") => {
            match serde_json::from_slice::<RollbackRequest>(&req.body) {
                Ok(body) => {
                    let sid = state.active_session_id.lock().ok().and_then(|g| g.clone());
                    let Some(sid) = sid else {
                        return write_json(
                            &mut stream,
                            "400 Bad Request",
                            &serde_json::json!({ "error": "No active session to roll back." }),
                        )
                        .await;
                    };
                    match state.sessions.load_session(&sid) {
                        Ok(loaded) => {
                            let Some((tree_sha, history_len, _)) =
                                loaded.checkpoints.get(body.checkpoint_index).cloned()
                            else {
                                return write_json(
                                    &mut stream,
                                    "404 Not Found",
                                    &serde_json::json!({ "error": "Checkpoint not found." }),
                                )
                                .await;
                            };
                            let mut msg =
                                format!("Rolled back to checkpoint #{}.", body.checkpoint_index + 1);
                            if let Some(sha) = tree_sha.as_deref() {
                                let cwd = PathBuf::from(&loaded.meta.cwd);
                                state
                                    .snapshots
                                    .restore_tree(&cwd, sha)
                                    .map(|_| msg.push_str(" Workspace files restored."))
                                    .unwrap_or_else(|e| {
                                        msg.push_str(&format!(" (snapshot warning: {e})"))
                                    });
                            }
                            if let Ok(mut h) = state.history.lock() {
                                let keep = history_len.min(h.len());
                                h.truncate(keep);
                            }
                            write_json(&mut stream, "200 OK", &serde_json::json!({ "message": msg })).await
                        }
                        Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
                    }
                }
                Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
            }
        }
        ("POST", "/v1/gspace/install") => match serde_json::from_slice::<ModuleRequest>(&req.body) {
            Ok(body) => match state.install_module(body.module_name).await {
                Ok(path) => write_json(&mut stream, "200 OK", &serde_json::json!({ "path": path })).await,
                Err(e) => write_json(&mut stream, "500 Internal Server Error", &serde_json::json!({ "error": e })).await,
            },
            Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
        },
        ("POST", "/v1/gspace/uninstall") => match serde_json::from_slice::<ModuleRequest>(&req.body) {
            Ok(body) => match state.uninstall_module(&body.module_name).await {
                Ok(()) => write_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true })).await,
                Err(e) => write_json(&mut stream, "500 Internal Server Error", &serde_json::json!({ "error": e })).await,
            },
            Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
        },
        ("GET", "/v1/mcp") => {
            let snaps = state.mcp.snapshots().await;
            let list: Vec<ServerMcpInfo> = snaps
                .into_iter()
                .map(|s| {
                    let (status, error) = match s.status {
                        McpServerStatus::Connected { .. } => ("connected".into(), None),
                        McpServerStatus::Connecting => ("connecting".into(), None),
                        McpServerStatus::Disabled => ("disabled".into(), None),
                        McpServerStatus::NeedsTrust => ("needs_trust".into(), None),
                        McpServerStatus::Disconnected => ("disconnected".into(), None),
                        McpServerStatus::Failed(e) => ("failed".into(), Some(e)),
                    };
                    ServerMcpInfo {
                        name: s.name,
                        status,
                        source: format!("{:?}", s.source),
                        tool_count: s.tools.len(),
                        error,
                    }
                })
                .collect();
            write_json(&mut stream, "200 OK", &list).await
        }
        ("POST", "/v1/mcp/trust") => {
            let cwd = state
                .active_cwd
                .lock()
                .map(|g| PathBuf::from(g.clone()))
                .unwrap_or_default();
            let ws = crate::config::load_workspace_mcp_servers(&cwd);
            let mut trust = McpTrustStore::load(&state.paths.trusted_mcp_file());
            trust.trust_workspace_servers(&cwd, &ws);
            let dotenv = load_dotenv_file(&state.paths.config_dir.join(".env"));
            let _ = state
                .mcp
                .trust_and_connect_workspace(&cwd, &dotenv, &mut trust, &state.paths.trusted_mcp_file())
                .await;
            write_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true })).await
        }
        ("GET", "/v1/services") => {
            let list: Vec<ServerServiceInfo> = state
                .services
                .snapshots()
                .into_iter()
                .map(|s| ServerServiceInfo {
                    name: s.name,
                    command: s.command,
                    status: s.status.label(),
                    running: s.status.is_running(),
                })
                .collect();
            write_json(&mut stream, "200 OK", &list).await
        }
        ("POST", "/v1/services/stop") => match serde_json::from_slice::<ServiceNameRequest>(&req.body) {
            Ok(body) => match state.services.stop(&body.name).await {
                Ok(_) => write_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true })).await,
                Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e })).await,
            },
            Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
        },
        ("GET", "/v1/skills") => {
            let cwd = state
                .active_cwd
                .lock()
                .map(|g| PathBuf::from(g.clone()))
                .unwrap_or_default();
            let catalog = SkillCatalog::discover(&cwd, Some(&state.paths.skills_dir()));
            let list: Vec<ServerSkillInfo> = catalog
                .entries
                .into_iter()
                .map(|e| ServerSkillInfo {
                    name: e.name,
                    description: e.description,
                    scope: e.scope.label().to_string(),
                })
                .collect();
            write_json(&mut stream, "200 OK", &list).await
        }
        ("POST", "/v1/compact") => {
            let focus = serde_json::from_slice::<CompactRequest>(&req.body)
                .ok()
                .and_then(|r| r.focus);
            let config = AppConfig::load_from_paths(&state.paths).unwrap_or_default();
            let auth = AuthStore::load(&state.paths.auth_file()).unwrap_or_default();
            let dotenv = load_dotenv_file(&state.paths.config_dir.join(".env"));
            let Some(profile_name) = config.effective_default_profile(&dotenv, &auth) else {
                return write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": "No provider configured" })).await;
            };
            let Some(profile) = config.profiles.get(&profile_name) else {
                return write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": "Profile not found" })).await;
            };
            let Ok((api_key, _)) = profile.resolve_api_key_with_sources(&profile_name, &dotenv, &auth) else {
                return write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": "No API key configured" })).await;
            };
            let model = profile.default_model.clone();
            let provider: Arc<dyn LlmProvider> = match profile.kind {
                crate::config::ProviderKind::Anthropic => Arc::new(
                    crate::anthropic::AnthropicProvider::with_pool(
                        profile_name.clone(),
                        &state.http_pool,
                        profile.clone(),
                        api_key,
                    ),
                ),
                crate::config::ProviderKind::OpenAiCompat => Arc::new(
                    crate::openai_compat::OpenAiCompatProvider::with_pool(
                        profile_name.clone(),
                        &state.http_pool,
                        profile.clone(),
                        api_key,
                    ),
                ),
            };
            let snapshot = state.history.lock().map(|h| h.clone()).unwrap_or_default();
            let (_tx, rx) = watch::channel(false);
            match compact_messages_with_provider(
                provider.as_ref(),
                &model,
                None,
                &snapshot,
                focus.as_deref(),
                COMPACT_KEEP_RECENT_MESSAGES,
                &rx,
            )
            .await
            {
                Ok(outcome) => {
                    let before = estimate_history_tokens("", &snapshot);
                    let after = estimate_history_tokens("", &outcome.compacted_messages);
                    if let Ok(mut h) = state.history.lock() {
                        *h = outcome.compacted_messages;
                    }
                    state.emit(ServerEvent::StatusNotice {
                        text: format!("Compacted context ({before} → {after} tokens)."),
                    });
                    write_json(
                        &mut stream,
                        "200 OK",
                        &serde_json::json!({ "tokens_before": before, "tokens_after": after }),
                    )
                    .await
                }
                Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e })).await,
            }
        }
        ("GET", "/v1/settings") => {
            let config = AppConfig::load_from_paths(&state.paths).unwrap_or_default();
            let auth = AuthStore::load(&state.paths.auth_file()).unwrap_or_default();
            let dotenv = load_dotenv_file(&state.paths.config_dir.join(".env"));
            let profiles = config
                .profiles
                .iter()
                .map(|(name, p)| ServerProfileOption {
                    profile: name.clone(),
                    model: p.default_model.clone(),
                    has_key: p.resolve_api_key_with_sources(name, &dotenv, &auth).is_ok(),
                })
                .collect();
            let has_key = |k: &str, cfg_val: &Option<String>| {
                cfg_val.as_deref().is_some_and(|v| !v.trim().is_empty())
                    || auth.keys.get(k).is_some_and(|v| !v.trim().is_empty())
                    || dotenv.get(k).is_some_and(|v| !v.trim().is_empty())
            };
            let snap = ServerSettingsSnapshot {
                default_profile: config.default_profile,
                max_steps: config.max_steps,
                sound_enabled: config.sound.enabled,
                sound_complete: config.sound.complete,
                sound_error: config.sound.error,
                sound_permission: config.sound.permission,
                web_search_provider: config.web_search.provider.as_str().to_string(),
                has_tavily_key: has_key("TAVILY_API_KEY", &config.web_search.tavily_api_key),
                has_brave_key: has_key("BRAVE_API_KEY", &config.web_search.brave_api_key),
                has_exa_key: has_key("EXA_API_KEY", &config.web_search.exa_api_key),
                config_file: state.paths.config_file().to_string_lossy().to_string(),
                auth_file: state.paths.auth_file().to_string_lossy().to_string(),
                sessions_dir: state.paths.sessions_dir().to_string_lossy().to_string(),
                gspace_dir: state.paths.gspace_modules_dir().to_string_lossy().to_string(),
                profiles,
            };
            write_json(&mut stream, "200 OK", &snap).await
        }
        ("POST", "/v1/settings") => match serde_json::from_slice::<SettingsUpdateRequest>(&req.body) {
            Ok(body) => {
                let mut config = AppConfig::load_from_paths(&state.paths).unwrap_or_default();
                let mut auth = AuthStore::load(&state.paths.auth_file()).unwrap_or_default();
                let mut auth_dirty = false;

                if let Some(steps) = body.max_steps {
                    config.max_steps = steps.clamp(1, 200);
                }
                if let Some(v) = body.sound_enabled {
                    config.sound.enabled = v;
                }
                if let Some(v) = body.sound_complete {
                    config.sound.complete = v;
                }
                if let Some(v) = body.sound_error {
                    config.sound.error = v;
                }
                if let Some(v) = body.sound_permission {
                    config.sound.permission = v;
                }
                if let Some(prov) = body.web_search_provider.as_deref() {
                    config.web_search.provider = match prov.trim().to_ascii_lowercase().as_str() {
                        "tavily" => WebSearchProvider::Tavily,
                        "brave" => WebSearchProvider::Brave,
                        "exa" => WebSearchProvider::Exa,
                        "ddg" | "duckduckgo" => WebSearchProvider::DuckDuckGo,
                        _ => WebSearchProvider::Auto,
                    };
                }
                if let (Some(profile), Some(val)) =
                    (body.provider_key_profile.as_deref(), body.provider_key_value.as_deref())
                {
                    let trimmed = val.trim();
                    if let Some(prof) = config.profiles.get(profile) {
                        let env_name = prof.api_key_env.clone();
                        if trimmed.is_empty() {
                            auth.keys.remove(&env_name);
                            auth.keys.remove(profile);
                        } else {
                            auth.keys.insert(env_name, trimmed.to_string());
                        }
                        auth_dirty = true;
                    }
                }
                if let (Some(name), Some(val)) =
                    (body.web_search_key_name.as_deref(), body.web_search_key_value.as_deref())
                {
                    let trimmed = val.trim();
                    let target = match name.trim().to_ascii_lowercase().as_str() {
                        "tavily" => Some(&mut config.web_search.tavily_api_key),
                        "brave" => Some(&mut config.web_search.brave_api_key),
                        "exa" => Some(&mut config.web_search.exa_api_key),
                        _ => None,
                    };
                    if let Some(slot) = target {
                        *slot = (!trimmed.is_empty()).then(|| trimmed.to_string());
                    }
                }

                if auth_dirty
                    && let Err(e) = auth.save(&state.paths.auth_file())
                {
                    return write_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &serde_json::json!({ "error": format!("Failed saving auth.json: {e}") }),
                    )
                    .await;
                }
                if let Err(e) = config.save_to_path(&state.paths.config_file()) {
                    return write_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &serde_json::json!({ "error": format!("Failed saving config.toml: {e}") }),
                    )
                    .await;
                }
                state.emit(ServerEvent::SettingsUpdated);
                write_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true })).await
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
        },
        ("POST", "/v1/models") => match serde_json::from_slice::<ListModelsRequest>(&req.body) {
            Ok(body) => {
                let config = AppConfig::load_from_paths(&state.paths).unwrap_or_default();
                let Some(prof) = config.profiles.get(&body.profile).cloned() else {
                    return write_json(
                        &mut stream,
                        "404 Not Found",
                        &serde_json::json!({ "error": format!("Profile `{}` not found", body.profile) }),
                    )
                    .await;
                };
                let auth = AuthStore::load(&state.paths.auth_file()).unwrap_or_default();
                let dotenv = load_dotenv_file(&state.paths.config_dir.join(".env"));
                let Ok((api_key, _)) = prof.resolve_api_key_with_sources(&body.profile, &dotenv, &auth) else {
                    return write_json(
                        &mut stream,
                        "400 Bad Request",
                        &serde_json::json!({ "error": format!("No API key configured for `{}`. Run `g-code setup`.", body.profile) }),
                    )
                    .await;
                };
                match crate::list_provider_models(&body.profile, &state.http_pool, prof, api_key).await {
                    Ok(models) => write_json(&mut stream, "200 OK", &models).await,
                    Err(e) => write_json(
                        &mut stream,
                        "502 Bad Gateway",
                        &serde_json::json!({ "error": e.to_string() }),
                    )
                    .await,
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
        },
        ("POST", "/v1/model") => match serde_json::from_slice::<ModelSwitchRequest>(&req.body) {
            Ok(body) => {
                let mut config = AppConfig::load_from_paths(&state.paths).unwrap_or_default();
                let Some(prof) = config.profiles.get_mut(&body.profile) else {
                    return write_json(
                        &mut stream,
                        "404 Not Found",
                        &serde_json::json!({ "error": format!("Profile `{}` not found", body.profile) }),
                    )
                    .await;
                };
                config.default_profile = body.profile.clone();
                if !body.model.trim().is_empty() {
                    prof.default_model = body.model.trim().to_string();
                }
                let model = prof.default_model.clone();
                match config.save_to_path(&state.paths.config_file()) {
                    Ok(()) => {
                        let cw = infer_context_window(&model);
                        state.emit(ServerEvent::ModelSwitched {
                            profile: body.profile.clone(),
                            model: model.clone(),
                            context_window: cw,
                        });
                        write_json(
                            &mut stream,
                            "200 OK",
                            &serde_json::json!({
                                "profile": body.profile,
                                "model": model,
                                "context_window": cw,
                            }),
                        )
                        .await
                    }
                    Err(e) => write_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &serde_json::json!({ "error": e.to_string() }),
                    )
                    .await,
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &serde_json::json!({ "error": e.to_string() })).await,
        },
        ("POST", "/v1/gspace/auto-update") => match state.auto_update_modules().await {
            Ok(updated) => write_json(&mut stream, "200 OK", &updated).await,
            Err(e) => write_json(&mut stream, "500 Internal Server Error", &serde_json::json!({ "error": e })).await,
        },
        _ => write_json(
            &mut stream,
            "404 Not Found",
            &serde_json::json!({ "error": "Not found" }),
        )
        .await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_auth_validates_exact_token() {
        assert!(is_authorized(Some("Bearer abc123"), "abc123"));
        assert!(!is_authorized(Some("Bearer wrong"), "abc123"));
        assert!(!is_authorized(Some("Basic abc123"), "abc123"));
        assert!(!is_authorized(None, "abc123"));
    }

    #[tokio::test]
    async fn health_and_auth_endpoints_respond_over_loopback() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let tmp_dir = std::env::temp_dir().join(format!("g-code-srv-test-{}", std::process::id()));
        let paths = AppPaths {
            config_dir: tmp_dir.join("cfg"),
            data_dir: tmp_dir.join("data"),
            install_dir: tmp_dir.join("bin"),
        };
        let state = Arc::new(DaemonState::new(paths, "test-secret".into()));

        let st_srv = Arc::clone(&state);
        tokio::spawn(async move {
            for _ in 0..3 {
                if let Ok((stream, _)) = listener.accept().await {
                    let st = Arc::clone(&st_srv);
                    tokio::spawn(async move {
                        let _ = handle_connection(stream, st).await;
                    });
                }
            }
        });

        let client = reqwest::Client::new();
        let health = client
            .get(format!("http://{addr}/v1/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), 200);

        let unauth = client
            .get(format!("http://{addr}/v1/state"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        let authed = client
            .get(format!("http://{addr}/v1/state"))
            .header("Authorization", "Bearer test-secret")
            .send()
            .await
            .unwrap();
        assert_eq!(authed.status(), 200);
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn live_sync_broadcast_and_if_idle_shutdown() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let tmp_dir =
            std::env::temp_dir().join(format!("g-code-sync-test-{}", std::process::id()));
        let paths = AppPaths {
            config_dir: tmp_dir.join("cfg"),
            data_dir: tmp_dir.join("data"),
            install_dir: tmp_dir.join("bin"),
        };
        let state = Arc::new(DaemonState::new(paths, "sync-tok".into()));
        let mut rx_a = state.events_tx.subscribe();
        let mut rx_b = state.events_tx.subscribe();

        state.emit(ServerEvent::TextDelta {
            session_id: "sess-1".into(),
            text: "hi".into(),
        });
        let ev_a = rx_a.recv().await.unwrap();
        let ev_b = rx_b.recv().await.unwrap();
        let j_a = serde_json::to_value(&ev_a).unwrap();
        let j_b = serde_json::to_value(&ev_b).unwrap();
        assert_eq!(j_a, j_b);
        assert_eq!(j_a["session_id"], "sess-1");

        // Mark an active SSE client and verify shutdown {if_idle: true} refuses to exit.
        state.active_sse_clients.store(1, Ordering::SeqCst);
        let st_srv = Arc::clone(&state);
        tokio::spawn(async move {
            for _ in 0..2 {
                if let Ok((stream, _)) = listener.accept().await {
                    let st = Arc::clone(&st_srv);
                    tokio::spawn(async move {
                        let _ = handle_connection(stream, st).await;
                    });
                }
            }
        });

        let client = reqwest::Client::new();
        let resp: serde_json::Value = client
            .post(format!("http://{addr}/v1/shutdown"))
            .bearer_auth("sync-tok")
            .json(&serde_json::json!({ "if_idle": true }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(resp["shutting_down"], false);

        state.active_sse_clients.store(0, Ordering::SeqCst);
        let resp2: serde_json::Value = client
            .post(format!("http://{addr}/v1/shutdown"))
            .bearer_auth("sync-tok")
            .json(&serde_json::json!({ "if_idle": true }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(resp2["shutting_down"], true);
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
