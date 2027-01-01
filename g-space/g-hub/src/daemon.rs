//! Decoupled localhost HTTP + SSE client for the `g-code serve` daemon.
//! Zero compile-time dependency on `g-code-core`.

use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Cap for the shared event queue: the UI drains per frame, so a minimized
/// window during a long agent run must not grow memory without bound.
const EVENT_QUEUE_CAP: usize = 10_000;

#[derive(Debug, Clone, Deserialize)]
pub struct ServerInfo {
    pub url: String,
    pub token: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProfileOption {
    pub profile: String,
    #[serde(default)]
    pub has_key: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default)]
    pub is_free: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub cwd: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoadedMessage {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub thinking: String,
    #[serde(default)]
    pub content: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoadedSession {
    pub id: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub context_window: u64,
    #[serde(default)]
    pub messages: Vec<LoadedMessage>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModuleSummary {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub mcp_enabled: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SettingsSnapshot {
    #[serde(default)]
    pub default_profile: String,
    #[serde(default)]
    pub max_steps: usize,
    #[serde(default)]
    pub sound_enabled: bool,
    #[serde(default)]
    pub sound_complete: bool,
    #[serde(default)]
    pub sound_error: bool,
    #[serde(default)]
    pub sound_permission: bool,
    #[serde(default)]
    pub web_search_provider: String,
    #[serde(default)]
    pub profiles: Vec<ProfileOption>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SettingsUpdate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound_complete: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound_error: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound_permission: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_search_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_key_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_key_value: Option<String>,
}

#[derive(Debug, Clone)]
pub enum DaemonEvent {
    Connected { version: String },
    ConnectionError(String),
    StateLoaded(Value),
    SessionLoaded(Result<LoadedSession, String>),
    SessionDeleted(Result<String, String>),
    SettingsLoaded(SettingsSnapshot),
    SettingsSaved(Result<(), String>),
    ModelsLoaded { profile: String, models: Result<Vec<ModelInfo>, String> },
    ModelSwitched(Result<(String, String), String>),
    ModuleActionDone(Result<String, String>),
    FolderPicked(String),
    SessionStarted { id: String, cwd: String },
    SessionDeletedEvent { session_id: String },
    UserMessage { session_id: String, prompt: String },
    ThinkingDelta { session_id: String, text: String },
    TextDelta { session_id: String, text: String },
    ToolStarted { session_id: String, id: String, name: String, target: String },
    ToolFinished { session_id: String, id: String, summary: String, is_error: bool, diff: Option<String> },
    ApprovalRequested { session_id: String, id: String, tool: String, detail: String },
    ApprovalResolved { id: String },
    ModelSwitchedEvent { profile: String, model: String, context_window: u64 },
    SettingsUpdatedEvent,
    WorkspaceChangedEvent { cwd: String },
    Usage { input_tokens: u64, output_tokens: u64 },
    StatusNotice(String),
    Completed { session_id: String },
    Cancelled { session_id: String },
    Failed { session_id: String, error: String },
}

pub struct DaemonClient {
    http: reqwest::blocking::Client,
    active: Mutex<Option<ServerInfo>>,
    spawned_by_us: AtomicBool,
    /// Held for the whole probe+spawn sequence so exactly one daemon spawns.
    connecting: Mutex<()>,
    sse_running: AtomicBool,
    pub events: Arc<Mutex<VecDeque<DaemonEvent>>>,
}

impl Default for DaemonClient {
    fn default() -> Self {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Self {
            http,
            active: Mutex::new(None),
            spawned_by_us: AtomicBool::new(false),
            connecting: Mutex::new(()),
            sse_running: AtomicBool::new(false),
            events: Arc::new(Mutex::new(VecDeque::new())),
        }
    }
}

pub fn data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
        let local = std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(home).join("AppData").join("Local"));
        local.join("g-code")
    }
    #[cfg(not(target_os = "windows"))]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        PathBuf::from(home).join(".local").join("share").join("g-code")
    }
}

fn find_gcode_binary() -> PathBuf {
    let name = if cfg!(windows) { "g-code.exe" } else { "g-code" };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sib = dir.join(name);
        if sib.is_file() {
            return sib;
        }
    }
    #[cfg(target_os = "windows")]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let installed = PathBuf::from(local).join("Programs").join("g-code").join("bin").join(name);
        if installed.is_file() {
            return installed;
        }
    }
    PathBuf::from(name)
}

fn read_server_info() -> Option<ServerInfo> {
    let raw = fs::read_to_string(data_dir().join("server.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

fn extract_error_msg(resp: reqwest::blocking::Response) -> Result<Value, String> {
    let status = resp.status();
    let text = resp.text().unwrap_or_default();
    if status.is_success() {
        serde_json::from_str(&text).map_err(|e| format!("Invalid JSON response: {e}"))
    } else if let Ok(v) = serde_json::from_str::<Value>(&text)
        && let Some(err) = v.get("error").and_then(Value::as_str)
    {
        Err(err.to_string())
    } else {
        Err(format!("HTTP {status}: {}", text.trim()))
    }
}

impl DaemonClient {
    fn push(&self, ev: DaemonEvent) {
        if let Ok(mut q) = self.events.lock() {
            if q.len() >= EVENT_QUEUE_CAP {
                // Drop the oldest streaming delta first — the newest state
                // matters more than early text — falling back to the oldest
                // entry when the queue holds no deltas.
                let oldest_delta = q.iter().position(|e| {
                    matches!(
                        e,
                        DaemonEvent::ThinkingDelta { .. } | DaemonEvent::TextDelta { .. }
                    )
                });
                match oldest_delta {
                    Some(i) => {
                        q.remove(i);
                    }
                    None => {
                        q.pop_front();
                    }
                }
            }
            q.push_back(ev);
        }
    }

    pub fn drain_events(&self) -> Vec<DaemonEvent> {
        let Ok(mut q) = self.events.lock() else {
            return Vec::new();
        };
        q.drain(..).collect()
    }

    fn probe(&self, info: &ServerInfo) -> Option<String> {
        let resp = self
            .http
            .get(format!("{}/v1/health", info.url))
            .timeout(Duration::from_millis(900))
            .send()
            .ok()?;
        let val: Value = resp.json().ok()?;
        Some(val.get("version").and_then(Value::as_str).unwrap_or("?").to_string())
    }

    fn ensure_connected(self: &Arc<Self>) -> Result<(ServerInfo, String), String> {
        if let Ok(g) = self.active.lock()
            && let Some(info) = g.clone()
        {
            return Ok((info, String::new()));
        }

        // Serialize the whole probe+spawn sequence: the boot thread plus a
        // user action inside the startup window must not spawn two daemons.
        let _connecting = self.connecting.lock().unwrap_or_else(|p| p.into_inner());
        if let Ok(g) = self.active.lock()
            && let Some(info) = g.clone()
        {
            return Ok((info, String::new()));
        }

        if let Some(info) = read_server_info()
            && let Some(ver) = self.probe(&info)
        {
            if let Ok(mut g) = self.active.lock() {
                *g = Some(info.clone());
            }
            self.start_sse_loop_if_needed(&info);
            return Ok((info, ver));
        }

        // Auto-spawn `g-code serve --auto-exit` silently in background
        let bin = find_gcode_binary();
        let mut cmd = Command::new(&bin);
        cmd.args(["serve", "--auto-exit"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|e| format!("Could not start `{}` serve: {e}", bin.display()))?;
        self.spawned_by_us.store(true, Ordering::SeqCst);

        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(info) = read_server_info()
                && let Some(ver) = self.probe(&info)
            {
                if let Ok(mut g) = self.active.lock() {
                    *g = Some(info.clone());
                }
                self.start_sse_loop_if_needed(&info);
                return Ok((info, ver));
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        Err("Timed out waiting for `g-code serve` daemon.".into())
    }

    /// Starts the SSE event loop once, on any successful connect — not just
    /// the boot success path — so reconnects after a boot ConnectionError
    /// still receive deltas. The loop itself reconnects with a short backoff.
    fn start_sse_loop_if_needed(self: &Arc<Self>, info: &ServerInfo) {
        if self.sse_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::clone(self);
        let info = info.clone();
        std::thread::spawn(move || me.run_sse_loop(&info));
    }

    fn get_json(self: &Arc<Self>, path: &str) -> Result<Value, String> {
        let (info, _) = self.ensure_connected()?;
        let resp = self
            .http
            .get(format!("{}{path}", info.url))
            .bearer_auth(&info.token)
            .send()
            .map_err(|e| e.to_string())?;
        extract_error_msg(resp)
    }

    fn post_json(self: &Arc<Self>, path: &str, body: &Value) -> Result<Value, String> {
        let (info, _) = self.ensure_connected()?;
        let resp = self
            .http
            .post(format!("{}{path}", info.url))
            .bearer_auth(&info.token)
            .json(body)
            .send()
            .map_err(|e| e.to_string())?;
        extract_error_msg(resp)
    }

    pub fn spawn_boot(self: &Arc<Self>) {
        let me = Arc::clone(self);
        std::thread::spawn(move || match me.ensure_connected() {
            Ok((_info, ver)) => {
                me.push(DaemonEvent::Connected { version: ver });
                if let Ok(st) = me.get_json("/v1/state") {
                    me.push(DaemonEvent::StateLoaded(st));
                }
                if let Ok(v) = me.get_json("/v1/settings")
                    && let Ok(snap) = serde_json::from_value::<SettingsSnapshot>(v)
                {
                    me.push(DaemonEvent::SettingsLoaded(snap));
                }
                // The SSE loop is (re)started by `ensure_connected` on every
                // successful connect, boot or later user-action reconnect.
            }
            Err(err) => me.push(DaemonEvent::ConnectionError(err)),
        });
    }

    fn run_sse_loop(&self, initial_info: &ServerInfo) {
        let sse_client = reqwest::blocking::Client::builder()
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        let mut info = initial_info.clone();
        loop {
            if let Some(fresh) = read_server_info()
                && (fresh.url != info.url || fresh.token != info.token)
            {
                info = fresh.clone();
                if let Ok(mut g) = self.active.lock() {
                    *g = Some(fresh);
                }
            }
            let resp = sse_client
                .get(format!("{}/v1/events", info.url))
                .bearer_auth(&info.token)
                .send();
            let Ok(resp) = resp else {
                std::thread::sleep(Duration::from_millis(800));
                continue;
            };
            let reader = BufReader::new(resp);
            for line in reader.lines().map_while(Result::ok) {
                let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                    continue;
                };
                if data.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(data) else {
                    continue;
                };
                let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
                let sid = v.get("session_id").and_then(Value::as_str).unwrap_or("").to_string();
                let ev = match kind {
                    "session_started" => Some(DaemonEvent::SessionStarted {
                        id: v.get("id").and_then(Value::as_str).unwrap_or("").into(),
                        cwd: v.get("cwd").and_then(Value::as_str).unwrap_or("").into(),
                    }),
                    "session_deleted" => Some(DaemonEvent::SessionDeletedEvent { session_id: sid }),
                    "user_message" => Some(DaemonEvent::UserMessage {
                        session_id: sid,
                        prompt: v.get("prompt").and_then(Value::as_str).unwrap_or("").into(),
                    }),
                    "thinking_delta" => Some(DaemonEvent::ThinkingDelta {
                        session_id: sid,
                        text: v.get("text").and_then(Value::as_str).unwrap_or("").into(),
                    }),
                    "text_delta" => Some(DaemonEvent::TextDelta {
                        session_id: sid,
                        text: v.get("text").and_then(Value::as_str).unwrap_or("").into(),
                    }),
                    "tool_started" => Some(DaemonEvent::ToolStarted {
                        session_id: sid,
                        id: v.get("id").and_then(Value::as_str).unwrap_or("").into(),
                        name: v.get("name").and_then(Value::as_str).unwrap_or("").into(),
                        target: v.get("target").and_then(Value::as_str).unwrap_or("").into(),
                    }),
                    "tool_finished" => Some(DaemonEvent::ToolFinished {
                        session_id: sid,
                        id: v.get("id").and_then(Value::as_str).unwrap_or("").into(),
                        summary: v.get("summary").and_then(Value::as_str).unwrap_or("").into(),
                        is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                        diff: v.get("diff").and_then(Value::as_str).map(ToOwned::to_owned),
                    }),
                    "approval_needed" => Some(DaemonEvent::ApprovalRequested {
                        session_id: sid,
                        id: v.get("id").and_then(Value::as_str).unwrap_or("").into(),
                        tool: v.get("tool_name").and_then(Value::as_str).unwrap_or("").into(),
                        detail: v.get("summary").and_then(Value::as_str).unwrap_or("").into(),
                    }),
                    "approval_resolved" => Some(DaemonEvent::ApprovalResolved {
                        id: v.get("id").and_then(Value::as_str).unwrap_or("").into(),
                    }),
                    "model_switched" => Some(DaemonEvent::ModelSwitchedEvent {
                        profile: v.get("profile").and_then(Value::as_str).unwrap_or("").into(),
                        model: v.get("model").and_then(Value::as_str).unwrap_or("").into(),
                        context_window: v.get("context_window").and_then(Value::as_u64).unwrap_or(0),
                    }),
                    "settings_updated" => Some(DaemonEvent::SettingsUpdatedEvent),
                    "workspace_changed" => Some(DaemonEvent::WorkspaceChangedEvent {
                        cwd: v.get("cwd").and_then(Value::as_str).unwrap_or("").into(),
                    }),
                    "usage" => Some(DaemonEvent::Usage {
                        input_tokens: v.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
                        output_tokens: v.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
                    }),
                    "status_notice" => Some(DaemonEvent::StatusNotice(
                        v.get("text").and_then(Value::as_str).unwrap_or("").into(),
                    )),
                    "completed" => Some(DaemonEvent::Completed { session_id: sid }),
                    "cancelled" => Some(DaemonEvent::Cancelled { session_id: sid }),
                    "failed" => Some(DaemonEvent::Failed {
                        session_id: sid,
                        error: v.get("error").and_then(Value::as_str).unwrap_or("Error").into(),
                    }),
                    _ => None,
                };
                if let Some(e) = ev {
                    self.push(e);
                }
            }
            std::thread::sleep(Duration::from_millis(600));
        }
    }

    pub fn refresh_state(self: &Arc<Self>) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            if let Ok(st) = me.get_json("/v1/state") {
                me.push(DaemonEvent::StateLoaded(st));
            }
        });
    }

    pub fn send_prompt(
        self: &Arc<Self>,
        prompt: String,
        session_id: Option<String>,
        mode: String,
        chat_only: bool,
        secret_mode: bool,
        cwd: String,
        profile: Option<String>,
        model: Option<String>,
    ) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let mut body = json!({
                "prompt": prompt,
                "mode": mode,
                "chat_only": chat_only,
                "secret_mode": secret_mode,
                "cwd": cwd,
            });
            if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
                body["session_id"] = Value::String(sid);
            }
            if let Some(p) = profile.filter(|s| !s.trim().is_empty()) {
                body["profile"] = Value::String(p);
            }
            if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
                body["model"] = Value::String(m);
            }
            if let Err(e) = me.post_json("/v1/prompt", &body) {
                me.push(DaemonEvent::Failed { session_id: String::new(), error: e });
            }
        });
    }

    pub fn cancel(self: &Arc<Self>, session_id: Option<String>) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let mut body = json!({});
            if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
                body["session_id"] = Value::String(sid);
            }
            if let Err(e) = me.post_json("/v1/cancel", &body) {
                me.push(DaemonEvent::Failed { session_id: String::new(), error: e });
            }
        });
    }

    pub fn approve(self: &Arc<Self>, id: String, allow: bool) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let decision = if allow { "allow" } else { "deny" };
            if let Err(e) = me.post_json("/v1/approve", &json!({ "id": id, "decision": decision })) {
                me.push(DaemonEvent::Failed { session_id: String::new(), error: e });
            }
        });
    }

    pub fn new_session(self: &Arc<Self>) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            if let Err(e) = me.post_json("/v1/session/new", &json!({})) {
                me.push(DaemonEvent::Failed { session_id: String::new(), error: e });
            }
            if let Ok(st) = me.get_json("/v1/state") {
                me.push(DaemonEvent::StateLoaded(st));
            }
        });
    }

    pub fn load_session(self: &Arc<Self>, session_id: String) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let res = me
                .post_json("/v1/session/load", &json!({ "session_id": session_id }))
                .and_then(|v| serde_json::from_value::<LoadedSession>(v).map_err(|e| e.to_string()));
            me.push(DaemonEvent::SessionLoaded(res));
        });
    }

    pub fn delete_session(self: &Arc<Self>, session_id: String) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let res = me
                .post_json("/v1/session/delete", &json!({ "session_id": session_id }))
                .map(|_| session_id);
            me.push(DaemonEvent::SessionDeleted(res));
            if let Ok(st) = me.get_json("/v1/state") {
                me.push(DaemonEvent::StateLoaded(st));
            }
        });
    }

    pub fn set_workspace(self: &Arc<Self>, path: String) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            if let Err(e) = me.post_json("/v1/workspace", &json!({ "cwd": path })) {
                me.push(DaemonEvent::Failed { session_id: String::new(), error: e });
            }
            if let Ok(st) = me.get_json("/v1/state") {
                me.push(DaemonEvent::StateLoaded(st));
            }
        });
    }

    pub fn save_settings(self: &Arc<Self>, upd: SettingsUpdate) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let body = serde_json::to_value(upd).unwrap_or_else(|_| json!({}));
            let res = me.post_json("/v1/settings", &body).map(|_| ());
            me.push(DaemonEvent::SettingsSaved(res));
            if let Ok(v) = me.get_json("/v1/settings")
                && let Ok(snap) = serde_json::from_value::<SettingsSnapshot>(v)
            {
                me.push(DaemonEvent::SettingsLoaded(snap));
            }
        });
    }

    pub fn list_models(self: &Arc<Self>, profile: String) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let res = me
                .post_json("/v1/models", &json!({ "profile": profile }))
                .and_then(|v| serde_json::from_value::<Vec<ModelInfo>>(v).map_err(|e| e.to_string()));
            me.push(DaemonEvent::ModelsLoaded { profile, models: res });
        });
    }

    pub fn switch_model(self: &Arc<Self>, profile: String, model: String) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let res = me
                .post_json("/v1/model", &json!({ "profile": profile, "model": model }))
                .map(|_| (profile, model));
            me.push(DaemonEvent::ModelSwitched(res));
        });
    }

    pub fn module_action(self: &Arc<Self>, name: String, install: bool) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let path = if install { "/v1/gspace/install" } else { "/v1/gspace/uninstall" };
            let res = me.ensure_connected().and_then(|(info, _)| {
                let resp = me
                    .http
                    .post(format!("{}{path}", info.url))
                    .bearer_auth(&info.token)
                    .timeout(Duration::from_secs(300))
                    .json(&json!({ "module_name": name }))
                    .send()
                    .map_err(|e| e.to_string())?;
                extract_error_msg(resp)
                    .map(|_| format!("{} {name}", if install { "Installed" } else { "Uninstalled" }))
            });
            me.push(DaemonEvent::ModuleActionDone(res));
            if let Ok(st) = me.get_json("/v1/state") {
                me.push(DaemonEvent::StateLoaded(st));
            }
        });
    }

    pub fn pick_folder(self: &Arc<Self>) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            #[cfg(target_os = "windows")]
            {
                // Fully-qualified so CreateProcess never searches the CWD — a bare
                // `powershell` would run a planted powershell.exe from the folder
                // g-hub was started in.
                let sys_ps = std::env::var("SystemRoot")
                    .map(|root| {
                        format!("{root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe")
                    })
                    .unwrap_or_else(|_| {
                        "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
                            .to_string()
                    });
                let mut cmd = Command::new(if Path::new(&sys_ps).is_file() {
                    sys_ps
                } else {
                    eprintln!("warning: `{sys_ps}` not found; falling back to bare `powershell`");
                    "powershell".to_string()
                });
                cmd.args([
                    "-NoProfile",
                    "-Sta",
                    "-Command",
                    "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; if ($d.ShowDialog() -eq 'OK') { $d.SelectedPath }",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
                cmd.creation_flags(CREATE_NO_WINDOW);
                if let Ok(out) = cmd.output() {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !s.is_empty() && Path::new(&s).is_dir() {
                        me.push(DaemonEvent::FolderPicked(s));
                    }
                }
            }
            // Honest failure instead of a silent no-op on other platforms.
            #[cfg(not(target_os = "windows"))]
            {
                me.push(DaemonEvent::StatusNotice(
                    "Folder picker is Windows-only for now.".into(),
                ));
            }
        });
    }

    pub fn shutdown_if_spawned(&self) {
        // Only take down a daemon G-HUB itself spawned; an externally started
        // daemon may be shared with the TUI and other clients.
        if !self.spawned_by_us.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(g) = self.active.lock()
            && let Some(info) = g.as_ref()
        {
            let _ = self
                .http
                .post(format!("{}/v1/shutdown", info.url))
                .bearer_auth(&info.token)
                .timeout(Duration::from_millis(700))
                .json(&json!({ "if_idle": true }))
                .send();
        }
    }
}
