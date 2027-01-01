#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cosmos;
mod daemon;
mod markdown;
mod theme;

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use cosmos::{
    BannerCanvas, CosmicDivider, CosmosCanvas, DiamondGlyph, NavIcon, NavIconCanvas, SplashCanvas,
    Star,
};
use daemon::{
    DaemonClient, DaemonEvent, ModelInfo, ModuleSummary, SessionSummary, SettingsSnapshot,
    SettingsUpdate,
};
use iced::keyboard::{self, Key, key::Named};
use iced::mouse;
use iced::widget::{
    Column, Space, button, canvas, column, container, row, scrollable, stack, text, text_input,
};
use iced::window;
use iced::{
    Alignment, Background, Border, Color, Element, Length, Padding, Point, Size, Subscription,
    Theme,
};
use serde_json::Value;
use theme::{
    GTheme, MONO, MONO_BOLD, PROSE, R_CRISP, THEME_COSMIC, THEME_SECRET, cosmic_scroll_style, dot,
    hairline, input_style, input_style_bare, panel_style, pill, solid_btn, transparent_btn,
};

const SPLASH_DURATION: f32 = 3.4;
const PULSE_SEQ: [&str; 4] = ["●○○", "○●○", "○○●", "○●○"];
const PERMISSION_MODES: [&str; 3] = ["Ask", "Auto", "Yolo"];
const SLASH_CMDS: &[(&str, &str)] = &[
    ("/new", "start a fresh session"),
    ("/code", "switch to G-CODE workspace"),
    ("/chat", "switch to G-CHAT mode"),
    ("/model", "open live provider & model picker"),
    ("/gspace", "browse & install modules"),
    ("/settings", "edit config.toml & auth.json"),
    ("/secret", "toggle stealth plum secret mode"),
    ("/clear", "clear visible transcript"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    GCode,
    GChat,
    GSpace,
    Settings,
}

#[derive(Debug, Clone)]
struct ToolRow {
    id: String,
    name: String,
    target: String,
    done: bool,
    is_error: bool,
    summary: String,
    diff: Option<String>,
}

#[derive(Debug, Clone)]
struct ChatTurn {
    role: &'static str,
    thinking: String,
    body: String,
    tools: Vec<ToolRow>,
    expanded_thinking: bool,
    /// Pre-parsed Markdown blocks for `body`; parsed once per message change
    /// so the transcript is not re-parsed on every UI frame.
    md: Arc<Vec<markdown::MdBlock>>,
}

#[derive(Debug, Clone)]
struct PendingApproval {
    id: String,
    tool: String,
    detail: String,
}

#[derive(Debug, Clone)]
enum Message {
    Tick(Instant),
    CursorMoved(Point),
    KeyPressed(Key, keyboard::Modifiers),
    SwitchView(View),
    ToggleSidebar,
    ToggleSecret,
    SkipSplash,
    CyclePermissionMode,
    NewSession,
    SelectSession(String),
    AskDeleteSession(String),
    CancelDeleteSession,
    DeleteSession(String),
    PickFolder,
    InputChanged(String),
    SubmitPrompt,
    CancelStream,
    RunSlash(&'static str),
    FillPrompt(&'static str),
    ToggleThinking(usize),
    ApprovalDecision(bool),
    ToggleModelModal,
    ModelFilterChanged(String),
    LoadProfileModels(String),
    PickModel(String, String),
    ModuleAction(String, bool),
    StepsDelta(isize),
    ToggleSoundEnabled,
    ToggleSoundComplete,
    ToggleSoundError,
    ToggleSoundPermission,
    CycleSearchProvider(i32),
    ApiKeyInput(String),
    SaveApiKey,
}

struct GHubApp {
    daemon: Arc<DaemonClient>,
    start: Instant,
    t: f32,
    cam_x: f32,
    cam_y: f32,
    target_cam_x: f32,
    target_cam_y: f32,
    stars: Vec<Star>,

    // Navigation & UI flags
    view: View,
    sidebar_open: bool,
    secret_mode: bool,
    splash_done: bool,
    splash_started: Option<Instant>,
    splash_t: f32,
    confirm_delete: Option<String>,
    permission_mode: &'static str,
    input: String,
    streaming: bool,
    toast: Option<(String, f32)>,

    // Live daemon state
    connected: bool,
    daemon_version: String,
    conn_error: Option<String>,
    cwd: String,
    active_profile: String,
    active_model: String,
    context_window: u64,
    used_tokens: u64,
    sessions: Vec<SessionSummary>,
    active_session_id: String,
    turns: Vec<ChatTurn>,
    modules: Vec<ModuleSummary>,
    pending_approvals: VecDeque<PendingApproval>,
    /// Set when a streaming delta changed the last assistant body; the
    /// Markdown cache for that turn is refreshed on the next tick.
    md_dirty: bool,

    // Model picker modal
    model_modal: bool,
    model_filter: String,
    picker_profile: String,
    picker_models: Vec<ModelInfo>,
    picker_loading: bool,
    picker_error: Option<String>,

    // Settings
    settings: SettingsSnapshot,
    api_key_draft: String,
}

impl Default for GHubApp {
    fn default() -> Self {
        let daemon = Arc::new(DaemonClient::default());
        daemon.spawn_boot();

        Self {
            daemon,
            start: Instant::now(),
            t: 0.0,
            cam_x: 0.0,
            cam_y: 0.0,
            target_cam_x: 0.0,
            target_cam_y: 0.0,
            stars: Star::generate(110),
            view: View::GCode,
            sidebar_open: true,
            secret_mode: false,
            splash_done: false,
            splash_started: None,
            splash_t: 0.0,
            confirm_delete: None,
            permission_mode: "Auto",
            input: String::new(),
            streaming: false,
            toast: None,
            connected: false,
            daemon_version: String::new(),
            conn_error: None,
            cwd: std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into()),
            active_profile: String::new(),
            active_model: String::new(),
            context_window: 0,
            used_tokens: 0,
            sessions: Vec::new(),
            active_session_id: String::new(),
            turns: Vec::new(),
            modules: Vec::new(),
            pending_approvals: VecDeque::new(),
            md_dirty: false,
            model_modal: false,
            model_filter: String::new(),
            picker_profile: String::new(),
            picker_models: Vec::new(),
            picker_loading: false,
            picker_error: None,
            settings: SettingsSnapshot::default(),
            api_key_draft: String::new(),
        }
    }
}

impl Drop for GHubApp {
    fn drop(&mut self) {
        // Never block the iced UI thread on the shutdown POST at close; the
        // daemon's `--auto-exit` covers a request cut off by process exit.
        let daemon = Arc::clone(&self.daemon);
        std::thread::spawn(move || daemon.shutdown_if_spawned());
    }
}

impl GHubApp {
    fn th(&self) -> GTheme {
        if self.secret_mode {
            THEME_SECRET
        } else {
            THEME_COSMIC
        }
    }

    fn title(&self) -> String {
        "G-HUB".into()
    }

    fn app_theme(&self) -> Theme {
        Theme::Dark
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            window::frames().map(Message::Tick),
            keyboard::on_key_press(|key, mods| Some(Message::KeyPressed(key, mods))),
            iced::event::listen_with(|ev, _, _| match ev {
                iced::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                    Some(Message::CursorMoved(position))
                }
                _ => None,
            }),
        ])
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), self.t + 2.6));
    }

    fn ensure_assistant_turn(&mut self) -> &mut ChatTurn {
        let needs_new = self
            .turns
            .last()
            .is_none_or(|t| t.role != "assistant");
        if needs_new {
            self.turns.push(ChatTurn {
                role: "assistant",
                thinking: String::new(),
                body: String::new(),
                tools: Vec::new(),
                expanded_thinking: false,
                md: Arc::new(Vec::new()),
            });
        }
        self.turns.last_mut().unwrap()
    }

    fn handle_daemon_event(&mut self, ev: DaemonEvent) {
        match ev {
            DaemonEvent::Connected { version } => {
                self.connected = true;
                self.daemon_version = version;
                self.conn_error = None;
            }
            DaemonEvent::ConnectionError(err) => {
                self.connected = false;
                self.conn_error = Some(err.clone());
                self.toast(err);
            }
            DaemonEvent::StateLoaded(v) => self.apply_state_json(&v),
            DaemonEvent::SessionLoaded(res) => match res {
                Ok(loaded) => {
                    self.active_session_id = loaded.id;
                    if !loaded.cwd.is_empty() {
                        self.cwd = loaded.cwd.clone();
                    }
                    if !loaded.profile.is_empty() {
                        self.active_profile = loaded.profile;
                    }
                    if !loaded.model.is_empty() {
                        self.active_model = loaded.model;
                    }
                    self.context_window = loaded.context_window;
                    self.used_tokens = 0;
                    self.turns = loaded
                        .messages
                        .into_iter()
                        .map(|m| {
                            let md = Arc::new(markdown::parse_markdown(&m.content));
                            ChatTurn {
                                role: if m.role == "user" { "user" } else { "assistant" },
                                thinking: m.thinking,
                                body: m.content,
                                tools: Vec::new(),
                                expanded_thinking: false,
                                md,
                            }
                        })
                        .collect();
                    self.pending_approvals.clear();
                    self.streaming = false;
                    self.view = if loaded.cwd.trim().is_empty() {
                        View::GChat
                    } else {
                        View::GCode
                    };
                }
                Err(e) => self.toast(format!("Load failed: {e}")),
            },
            DaemonEvent::SessionDeleted(res) => match res {
                Ok(id) => {
                    if self.active_session_id == id {
                        self.active_session_id.clear();
                        self.turns.clear();
                    }
                    self.toast("Session deleted");
                }
                Err(e) => self.toast(format!("Delete failed: {e}")),
            },
            DaemonEvent::Usage { input_tokens, output_tokens } => {
                self.used_tokens = input_tokens + output_tokens;
            }
            DaemonEvent::StatusNotice(msg) => self.toast(msg),
            DaemonEvent::SettingsLoaded(snap) => {
                if self.picker_profile.is_empty() && !snap.default_profile.is_empty() {
                    self.picker_profile = snap.default_profile.clone();
                }
                self.settings = snap;
            }
            DaemonEvent::SettingsSaved(res) => match res {
                Ok(()) => self.toast("Saved settings"),
                Err(e) => self.toast(format!("Save failed: {e}")),
            },
            DaemonEvent::ModelsLoaded { profile, models } => {
                if profile == self.picker_profile {
                    self.picker_loading = false;
                    match models {
                        Ok(list) => {
                            self.picker_models = list;
                            self.picker_error = None;
                        }
                        Err(e) => {
                            self.picker_models.clear();
                            self.picker_error = Some(e);
                        }
                    }
                }
            }
            DaemonEvent::ModelSwitched(res) => match res {
                Ok((p, m)) => {
                    self.active_profile = p;
                    self.active_model = m.clone();
                    self.model_modal = false;
                    self.toast(format!("Model: {m}"));
                }
                Err(e) => self.toast(format!("Switch failed: {e}")),
            },
            DaemonEvent::ModuleActionDone(res) => match res {
                Ok(msg) => self.toast(msg),
                Err(e) => self.toast(format!("Module error: {e}")),
            },
            DaemonEvent::FolderPicked(path) => {
                self.cwd = path.clone();
                self.daemon.set_workspace(path.clone());
                self.toast(format!("Workspace: {path}"));
            }
            DaemonEvent::SessionStarted { id, cwd } => {
                self.active_session_id = id;
                if !cwd.is_empty() {
                    self.cwd = cwd;
                }
                self.daemon.refresh_state();
            }
            DaemonEvent::SessionDeletedEvent { session_id } => {
                self.sessions.retain(|s| s.id != session_id);
                if self.active_session_id == session_id {
                    self.active_session_id.clear();
                    self.turns.clear();
                    self.streaming = false;
                }
            }
            DaemonEvent::UserMessage { session_id, prompt } => {
                if (session_id.is_empty() || session_id == self.active_session_id)
                    && self.turns.last().is_none_or(|t| !(t.role == "user" && t.body == prompt))
                {
                    self.turns.push(ChatTurn {
                        role: "user",
                        thinking: String::new(),
                        body: prompt,
                        tools: Vec::new(),
                        expanded_thinking: false,
                        md: Arc::new(Vec::new()),
                    });
                    self.streaming = true;
                }
            }
            DaemonEvent::ThinkingDelta { session_id, text } => {
                if session_id.is_empty() || session_id == self.active_session_id {
                    self.ensure_assistant_turn().thinking.push_str(&text);
                }
            }
            DaemonEvent::TextDelta { session_id, text } => {
                if session_id.is_empty() || session_id == self.active_session_id {
                    self.ensure_assistant_turn().body.push_str(&text);
                    self.md_dirty = true;
                }
            }
            DaemonEvent::ToolStarted { session_id, id, name, target } => {
                if session_id.is_empty() || session_id == self.active_session_id {
                    self.ensure_assistant_turn().tools.push(ToolRow {
                        id,
                        name,
                        target,
                        done: false,
                        is_error: false,
                        summary: String::new(),
                        diff: None,
                    });
                }
            }
            DaemonEvent::ToolFinished { session_id, id, summary, is_error, diff } => {
                if session_id.is_empty() || session_id == self.active_session_id {
                    let turn = self.ensure_assistant_turn();
                    if let Some(tc) = turn.tools.iter_mut().find(|t| t.id == id) {
                        tc.done = true;
                        tc.is_error = is_error;
                        tc.summary = summary;
                        tc.diff = diff;
                    }
                }
            }
            DaemonEvent::ApprovalRequested { session_id, id, tool, detail } => {
                if session_id.is_empty() || session_id == self.active_session_id {
                    // Queue rather than overwrite: the daemon waits on each
                    // approval, so the earlier request must stay resolvable.
                    self.pending_approvals.push_back(PendingApproval { id, tool, detail });
                }
            }
            DaemonEvent::ApprovalResolved { id } => {
                self.pending_approvals.retain(|a| a.id != id);
            }
            DaemonEvent::ModelSwitchedEvent { profile, model, context_window } => {
                self.active_profile = profile;
                self.active_model = model;
                self.context_window = context_window;
            }
            DaemonEvent::SettingsUpdatedEvent => {
                self.daemon.refresh_state();
            }
            DaemonEvent::WorkspaceChangedEvent { cwd } => {
                if !cwd.is_empty() {
                    self.cwd = cwd;
                }
            }
            DaemonEvent::Completed { session_id } => {
                if session_id.is_empty() || session_id == self.active_session_id {
                    self.streaming = false;
                    self.pending_approvals.clear();
                }
                self.daemon.refresh_state();
            }
            DaemonEvent::Cancelled { session_id } => {
                if session_id.is_empty() || session_id == self.active_session_id {
                    self.streaming = false;
                    self.pending_approvals.clear();
                    self.toast("Cancelled");
                }
            }
            DaemonEvent::Failed { session_id, error } => {
                if session_id.is_empty() || session_id == self.active_session_id {
                    self.streaming = false;
                    self.pending_approvals.clear();
                }
                self.toast(format!("Error: {error}"));
            }
        }
    }

    fn apply_state_json(&mut self, v: &Value) {
        if let Some(s) = v.get("cwd").and_then(Value::as_str)
            && !s.is_empty()
        {
            self.cwd = s.to_string();
        }
        if let Some(s) = v.get("profile").and_then(Value::as_str) {
            self.active_profile = s.to_string();
        }
        if let Some(s) = v.get("model").and_then(Value::as_str) {
            self.active_model = s.to_string();
        }
        if let Some(slot) = v.get("active_session_id") {
            self.active_session_id = slot.as_str().unwrap_or("").to_string();
        }
        if let Some(n) = v.get("context_window").and_then(Value::as_u64) {
            self.context_window = n;
        }
        if let Some(arr) = v.get("sessions")
            && let Ok(list) = serde_json::from_value::<Vec<SessionSummary>>(arr.clone())
        {
            self.sessions = list;
        }
        if let Some(arr) = v.get("modules")
            && let Ok(list) = serde_json::from_value::<Vec<ModuleSummary>>(arr.clone())
        {
            self.modules = list;
        }
    }

    fn update(&mut self, msg: Message) {
        match msg {
            Message::Tick(now) => {
                self.t = now.duration_since(self.start).as_secs_f32();
                if !self.splash_done {
                    let s0 = *self.splash_started.get_or_insert(now);
                    self.splash_t = now.duration_since(s0).as_secs_f32();
                    if self.splash_t >= SPLASH_DURATION {
                        self.splash_done = true;
                    }
                }
                let gx = self.target_cam_x + (self.t * 0.25).sin() * 0.08;
                let gy = self.target_cam_y + (self.t * 0.19).cos() * 0.06;
                self.cam_x += (gx - self.cam_x) * 0.08;
                self.cam_y += (gy - self.cam_y) * 0.08;

                for ev in self.daemon.drain_events() {
                    self.handle_daemon_event(ev);
                }
                // Re-parse only the streaming turn when its body changed,
                // instead of re-parsing every transcript body each frame.
                if self.md_dirty {
                    self.md_dirty = false;
                    if let Some(turn) = self.turns.last_mut()
                        && turn.role == "assistant"
                    {
                        turn.md = Arc::new(markdown::parse_markdown(&turn.body));
                    }
                }
                if let Some((_, until)) = &self.toast
                    && self.t > *until
                {
                    self.toast = None;
                }
            }
            Message::CursorMoved(pos) => {
                self.target_cam_x = ((pos.x / 1120.0) * 2.0 - 1.0).clamp(-1.0, 1.0);
                self.target_cam_y = ((pos.y / 680.0) * 2.0 - 1.0).clamp(-1.0, 1.0);
            }
            Message::KeyPressed(key, mods) => {
                if !self.splash_done {
                    self.splash_done = true;
                    return;
                }
                if key == Key::Named(Named::Escape) {
                    if self.confirm_delete.is_some() {
                        self.confirm_delete = None;
                    } else if self.model_modal {
                        self.model_modal = false;
                    } else if !self.input.is_empty() {
                        self.input.clear();
                    }
                } else if mods.control()
                    && let Key::Character(c) = &key
                {
                    if c.eq_ignore_ascii_case("k") {
                        self.update(Message::ToggleModelModal);
                    } else if c.eq_ignore_ascii_case("s") {
                        self.update(Message::ToggleSecret);
                    }
                }
            }
            Message::SwitchView(v) => {
                self.view = v;
                self.model_modal = false;
            }
            Message::ToggleSidebar => self.sidebar_open = !self.sidebar_open,
            Message::ToggleSecret => {
                self.secret_mode = !self.secret_mode;
                self.toast(if self.secret_mode { "stealth plum" } else { "cosmic theme" });
            }
            Message::SkipSplash => self.splash_done = true,
            Message::CyclePermissionMode => {
                let idx = PERMISSION_MODES
                    .iter()
                    .position(|m| *m == self.permission_mode)
                    .unwrap_or(1);
                self.permission_mode = PERMISSION_MODES[(idx + 1) % PERMISSION_MODES.len()];
                self.toast(format!("Permission mode: {}", self.permission_mode));
            }
            Message::NewSession => {
                self.turns.clear();
                self.active_session_id.clear();
                self.used_tokens = 0;
                self.pending_approvals.clear();
                self.streaming = false;
                if self.view != View::GChat {
                    self.view = View::GCode;
                }
                self.daemon.new_session();
            }
            Message::SelectSession(id) => {
                self.daemon.load_session(id);
            }
            Message::AskDeleteSession(id) => {
                self.confirm_delete = Some(id);
            }
            Message::CancelDeleteSession => {
                self.confirm_delete = None;
            }
            Message::DeleteSession(id) => {
                self.confirm_delete = None;
                self.daemon.delete_session(id);
            }
            Message::PickFolder => self.daemon.pick_folder(),
            Message::InputChanged(s) => self.input = s,
            Message::SubmitPrompt => {
                let text_val = self.input.trim().to_string();
                if text_val.is_empty() || self.streaming {
                    return;
                }
                if let Some((cmd, _)) = SLASH_CMDS.iter().find(|(c, _)| *c == text_val) {
                    self.update(Message::RunSlash(cmd));
                    return;
                }
                let chat_only = self.view == View::GChat;
                if !chat_only {
                    self.view = View::GCode;
                }
                self.input.clear();
                self.turns.push(ChatTurn {
                    role: "user",
                    thinking: String::new(),
                    body: text_val.clone(),
                    tools: Vec::new(),
                    expanded_thinking: false,
                    md: Arc::new(Vec::new()),
                });
                self.streaming = true;
                let cwd = if chat_only { String::new() } else { self.cwd.clone() };
                self.daemon.send_prompt(
                    text_val,
                    (!self.active_session_id.is_empty()).then(|| self.active_session_id.clone()),
                    self.permission_mode.into(),
                    chat_only,
                    self.secret_mode,
                    cwd,
                    Some(self.active_profile.clone()),
                    Some(self.active_model.clone()),
                );
            }
            Message::CancelStream => self
                .daemon
                .cancel((!self.active_session_id.is_empty()).then(|| self.active_session_id.clone())),
            Message::RunSlash(cmd) => {
                self.input.clear();
                match cmd {
                    "/new" => self.update(Message::NewSession),
                    "/code" => self.update(Message::SwitchView(View::GCode)),
                    "/chat" => self.update(Message::SwitchView(View::GChat)),
                    "/model" => self.update(Message::ToggleModelModal),
                    "/gspace" => self.view = View::GSpace,
                    "/settings" => self.view = View::Settings,
                    "/secret" => self.update(Message::ToggleSecret),
                    "/clear" => self.turns.clear(),
                    _ => {}
                }
            }
            Message::FillPrompt(p) => self.input = p.into(),
            Message::ToggleThinking(idx) => {
                if let Some(t) = self.turns.get_mut(idx) {
                    t.expanded_thinking = !t.expanded_thinking;
                }
            }
            Message::ApprovalDecision(allow) => {
                if let Some(ap) = self.pending_approvals.pop_front() {
                    self.daemon.approve(ap.id, allow);
                }
            }
            Message::ToggleModelModal => {
                self.model_modal = !self.model_modal;
                if self.model_modal {
                    let target = if !self.active_profile.is_empty() {
                        self.active_profile.clone()
                    } else {
                        self.settings.default_profile.clone()
                    };
                    if !target.is_empty() {
                        self.update(Message::LoadProfileModels(target));
                    }
                }
            }
            Message::ModelFilterChanged(s) => self.model_filter = s,
            Message::LoadProfileModels(profile) => {
                self.picker_profile = profile.clone();
                self.picker_loading = true;
                self.picker_error = None;
                self.daemon.list_models(profile);
            }
            Message::PickModel(profile, model) => {
                self.daemon.switch_model(profile, model);
            }
            Message::ModuleAction(name, install) => {
                self.toast(format!("{} {name}…", if install { "Installing" } else { "Removing" }));
                self.daemon.module_action(name, install);
            }
            Message::StepsDelta(delta) => {
                let next = (self.settings.max_steps as isize + delta).clamp(1, 200) as usize;
                self.settings.max_steps = next;
                self.daemon.save_settings(SettingsUpdate {
                    max_steps: Some(next),
                    sound_enabled: None,
                    sound_complete: None,
                    sound_error: None,
                    sound_permission: None,
                    web_search_provider: None,
                    provider_key_profile: None,
                    provider_key_value: None,
                });
            }
            Message::ToggleSoundEnabled => {
                let next = !self.settings.sound_enabled;
                self.settings.sound_enabled = next;
                self.daemon.save_settings(SettingsUpdate {
                    max_steps: None, sound_enabled: Some(next), sound_complete: None,
                    sound_error: None, sound_permission: None, web_search_provider: None,
                    provider_key_profile: None, provider_key_value: None,
                });
            }
            Message::ToggleSoundComplete => {
                let next = !self.settings.sound_complete;
                self.settings.sound_complete = next;
                self.daemon.save_settings(SettingsUpdate {
                    max_steps: None, sound_enabled: None, sound_complete: Some(next),
                    sound_error: None, sound_permission: None, web_search_provider: None,
                    provider_key_profile: None, provider_key_value: None,
                });
            }
            Message::ToggleSoundError => {
                let next = !self.settings.sound_error;
                self.settings.sound_error = next;
                self.daemon.save_settings(SettingsUpdate {
                    max_steps: None, sound_enabled: None, sound_complete: None,
                    sound_error: Some(next), sound_permission: None, web_search_provider: None,
                    provider_key_profile: None, provider_key_value: None,
                });
            }
            Message::ToggleSoundPermission => {
                let next = !self.settings.sound_permission;
                self.settings.sound_permission = next;
                self.daemon.save_settings(SettingsUpdate {
                    max_steps: None, sound_enabled: None, sound_complete: None,
                    sound_error: None, sound_permission: Some(next), web_search_provider: None,
                    provider_key_profile: None, provider_key_value: None,
                });
            }
            Message::CycleSearchProvider(dir) => {
                let list = ["auto", "duckduckgo", "tavily", "brave", "exa"];
                let idx = list.iter().position(|p| *p == self.settings.web_search_provider).unwrap_or(0) as i32;
                let next = list[(idx + dir).rem_euclid(list.len() as i32) as usize].to_string();
                self.settings.web_search_provider = next.clone();
                self.daemon.save_settings(SettingsUpdate {
                    max_steps: None, sound_enabled: None, sound_complete: None,
                    sound_error: None, sound_permission: None, web_search_provider: Some(next),
                    provider_key_profile: None, provider_key_value: None,
                });
            }
            Message::ApiKeyInput(s) => self.api_key_draft = s,
            Message::SaveApiKey => {
                let key = self.api_key_draft.trim().to_string();
                let prof = if !self.active_profile.is_empty() {
                    self.active_profile.clone()
                } else {
                    self.settings.default_profile.clone()
                };
                if key.is_empty() {
                    self.toast("Paste an API key first");
                } else if prof.is_empty() {
                    self.toast("Select a provider model first (Ctrl+K)");
                } else {
                    self.api_key_draft.clear();
                    self.daemon.save_settings(SettingsUpdate {
                        max_steps: None, sound_enabled: None, sound_complete: None,
                        sound_error: None, sound_permission: None, web_search_provider: None,
                        provider_key_profile: Some(prof), provider_key_value: Some(key),
                    });
                }
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let th = self.th();
        let backdrop = canvas(CosmosCanvas {
            stars: &self.stars,
            t: self.t,
            cam_x: self.cam_x,
            cam_y: self.cam_y,
            theme: th,
            show_planet: (self.view == View::GCode && self.turns.is_empty()) || self.view == View::GSpace,
            dim_for_reading: self.view != View::GCode || !self.turns.is_empty(),
        })
        .width(Length::Fill)
        .height(Length::Fill);

        let main_view: Element<'_, Message> = match self.view {
            View::GCode => self.view_gcode(th),
            View::GChat => self.view_gchat(th),
            View::GSpace => self.view_gspace(th),
            View::Settings => self.view_settings(th),
        };

        let right_pane = column![
            container(main_view).width(Length::Fill).height(Length::Fill),
            self.view_approval_banner(th),
            self.view_composer_dock(th),
            self.view_footer(th),
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        let body: Element<'_, Message> = if self.sidebar_open {
            let v_sep = container(Space::new(1, Length::Fill))
                .width(Length::Fixed(1.0))
                .height(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color { a: 0.30, ..th.muted })),
                    ..Default::default()
                });
            row![self.view_sidebar(th), v_sep, right_pane]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            right_pane.into()
        };

        let chrome: Element<'_, Message> = column![self.view_header(th), body]
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

        let mut layers = vec![backdrop.into(), chrome];
        if let Some((msg, _)) = &self.toast {
            layers.push(
                container(
                    container(
                        row![dot(6.0, th.success), text(msg).font(MONO).size(11.5).color(th.text)]
                            .spacing(8)
                            .align_y(Alignment::Center),
                    )
                    .padding([6, 12])
                    .style(panel_style(th.surface, th.accent)),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End)
                .align_y(Alignment::End)
                .padding(Padding { top: 0.0, right: 18.0, bottom: 38.0, left: 0.0 })
                .into(),
            );
        }
        if self.model_modal {
            layers.push(self.view_model_modal(th));
        }
        if !self.splash_done {
            let splash = canvas(SplashCanvas {
                t: self.splash_t,
                duration: SPLASH_DURATION,
                theme: th,
            })
            .width(Length::Fill)
            .height(Length::Fill);
            layers.push(
                button(splash)
                    .padding(0)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(|_, _| button::Style::default())
                    .on_press(Message::SkipSplash)
                    .into(),
            );
        }

        container(stack(layers))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_sidebar(&self, th: GTheme) -> Element<'_, Message> {
        let nav_defs = [
            (View::GCode, "G-CODE", NavIcon::Code),
            (View::GChat, "G-CHAT", NavIcon::Chat),
            (View::GSpace, "g-space", NavIcon::Space),
            (View::Settings, "Settings", NavIcon::Settings),
        ];
        let mut nav_col = Column::new().spacing(4);
        for (v, label, icon) in nav_defs {
            let active = self.view == v;
            let bar_col = if active { th.accent } else { Color::TRANSPARENT };
            let ic_col = if active { th.text } else { th.text_dim };
            let ic_acc = if active { th.accent_soft } else { th.muted };
            let row_bg = if active {
                Color { a: 0.16, ..th.accent }
            } else {
                Color::TRANSPARENT
            };
            nav_col = nav_col.push(
                button(
                    row![
                        container(Space::new(2.5, 16)).style(move |_| container::Style {
                            background: Some(Background::Color(bar_col)),
                            border: Border { radius: 2.0.into(), ..Default::default() },
                            ..Default::default()
                        }),
                        canvas(NavIconCanvas { icon, color: ic_col, accent: ic_acc })
                            .width(Length::Fixed(14.0))
                            .height(Length::Fixed(14.0)),
                        text(label)
                            .font(if active { MONO_BOLD } else { MONO })
                            .size(11.5)
                            .color(if active { th.text } else { th.text_dim }),
                        Space::with_width(Length::Fill),
                    ]
                    .spacing(9)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([7, 8])
                .style(move |_, status| {
                    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                    button::Style {
                        background: Some(Background::Color(if hovered {
                            Color { a: 0.55, ..th.surface_alt }
                        } else {
                            row_bg
                        })),
                        text_color: if active { th.text } else { th.text_dim },
                        border: Border {
                            color: if active {
                                Color { a: 0.42, ..th.accent }
                            } else {
                                Color::TRANSPARENT
                            },
                            width: 1.0,
                            radius: R_CRISP.into(),
                        },
                        ..Default::default()
                    }
                })
                .on_press(Message::SwitchView(v)),
            );
        }

        let ws_name = std::path::Path::new(&self.cwd)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.cwd);
        let workspace_card = button(
            row![
                canvas(NavIconCanvas {
                    icon: NavIcon::Folder,
                    color: th.accent_soft,
                    accent: th.accent,
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
                column![
                    text("WORKSPACE").font(MONO_BOLD).size(8.5).color(th.muted),
                    text(ws_name).font(MONO_BOLD).size(11.0).color(th.text),
                ]
                .spacing(1),
                Space::with_width(Length::Fill),
            ]
            .spacing(9)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([7, 10])
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(Background::Color(Color {
                    a: if hovered { 0.85 } else { 0.55 },
                    ..th.bg_void
                })),
                text_color: th.text,
                border: Border {
                    color: if hovered {
                        th.accent_soft
                    } else {
                        Color { a: 0.32, ..th.muted }
                    },
                    width: 1.0,
                    radius: R_CRISP.into(),
                },
                ..Default::default()
            }
        })
        .on_press(Message::PickFolder);

        let show_sessions = matches!(self.view, View::GCode | View::GChat);
        let sessions_section: Element<'_, Message> = if show_sessions {
            let is_chat_view = self.view == View::GChat;
            let filtered_sessions: Vec<&SessionSummary> = self
                .sessions
                .iter()
                .filter(|s| {
                    let is_chat = s.cwd.trim().is_empty();
                    if is_chat_view { is_chat } else { !is_chat }
                })
                .collect();
            let count = filtered_sessions.len();
            let section_hdr = if is_chat_view { "CHATS" } else { "SESSIONS" };

            let mut sess_col = Column::new().spacing(3);
            if filtered_sessions.is_empty() {
                let empty_lbl = if is_chat_view { "No chat sessions" } else { "No coding sessions" };
                sess_col = sess_col.push(
                    container(text(empty_lbl).font(MONO).size(10.5).color(th.muted))
                        .padding([6, 8]),
                );
            } else {
                for s in filtered_sessions {
                    let active = s.id == self.active_session_id;
                    let confirming = self.confirm_delete.as_deref() == Some(s.id.as_str());
                    if confirming {
                        sess_col = sess_col.push(
                            container(
                                row![
                                    text("delete?").font(MONO_BOLD).size(10.5).color(th.error),
                                    Space::with_width(Length::Fill),
                                    button(text("yes").font(MONO_BOLD).size(10.0).color(th.badge_fg))
                                        .padding([3, 8])
                                        .style(solid_btn(th.error, th.badge_fg))
                                        .on_press(Message::DeleteSession(s.id.clone())),
                                    button(text("no").font(MONO).size(10.0).color(th.text_dim))
                                        .padding([3, 7])
                                        .style(transparent_btn(th.surface_alt, th.muted))
                                        .on_press(Message::CancelDeleteSession),
                                ]
                                .spacing(4)
                                .align_y(Alignment::Center),
                            )
                            .padding([4, 6])
                            .width(Length::Fill)
                            .style(panel_style(Color { a: 0.72, ..th.bg_void }, th.error)),
                        );
                        continue;
                    }
                    let title = if s.title.trim().is_empty() { "Untitled" } else { s.title.as_str() };
                    let short_title: String = if title.chars().count() > 20 {
                        format!("{}…", title.chars().take(19).collect::<String>())
                    } else {
                        title.to_string()
                    };
                    sess_col = sess_col.push(
                        row![
                            button(
                                row![
                                    dot(5.0, if active { th.accent } else { Color { a: 0.35, ..th.muted } }),
                                    text(short_title)
                                        .font(if active { MONO_BOLD } else { MONO })
                                        .size(11.0)
                                        .color(if active { th.text } else { th.text_dim }),
                                ]
                                .spacing(7)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([6, 8])
                            .style(move |_, status| {
                                let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                                button::Style {
                                    background: Some(Background::Color(if active {
                                        Color { a: 0.16, ..th.accent }
                                    } else if hovered {
                                        Color { a: 0.45, ..th.surface_alt }
                                    } else {
                                        Color::TRANSPARENT
                                    })),
                                    text_color: if active { th.text } else { th.text_dim },
                                    border: Border {
                                        color: if active {
                                            Color { a: 0.38, ..th.accent_soft }
                                        } else {
                                            Color::TRANSPARENT
                                        },
                                        width: 1.0,
                                        radius: R_CRISP.into(),
                                    },
                                    ..Default::default()
                                }
                            })
                            .on_press(Message::SelectSession(s.id.clone())),
                            button(text("x").font(MONO_BOLD).size(10.0).color(th.muted))
                                .padding([5, 7])
                                .style(transparent_btn(th.surface_alt, th.error))
                                .on_press(Message::AskDeleteSession(s.id.clone())),
                        ]
                        .spacing(3)
                        .align_y(Alignment::Center),
                    );
                }
            }
            column![
                Space::with_height(4),
                hairline(th.muted),
                row![
                    text(section_hdr).font(MONO_BOLD).size(9.5).color(th.accent_soft),
                    Space::with_width(Length::Fill),
                    container(text(count.to_string()).font(MONO_BOLD).size(9.0).color(th.text_dim))
                        .padding([1, 6])
                        .style(move |_| container::Style {
                            background: Some(Background::Color(Color { a: 0.6, ..th.bg_void })),
                            border: Border { color: Color { a: 0.35, ..th.muted }, width: 1.0, radius: 6.0.into() },
                            ..Default::default()
                        }),
                ]
                .align_y(Alignment::Center),
                scrollable(
                    container(sess_col)
                        .padding(Padding { top: 0.0, right: 12.0, bottom: 0.0, left: 0.0 })
                        .width(Length::Fill),
                )
                .height(Length::Fill)
                .style(cosmic_scroll_style(th)),
            ]
            .spacing(8)
            .height(Length::Fill)
            .into()
        } else {
            Space::with_height(Length::Fill).into()
        };

        let status_dot_col = if self.connected { th.success } else { th.warning };
        let status_label = if !self.active_profile.is_empty() {
            self.active_profile.as_str()
        } else if self.connected {
            "no provider"
        } else {
            "connecting…"
        };
        let status_strip = button(
            row![
                dot(7.0, status_dot_col),
                column![
                    text(status_label).font(MONO_BOLD).size(10.5).color(th.text),
                    text(if self.connected { "daemon online" } else { "starting daemon" })
                        .font(MONO)
                        .size(9.0)
                        .color(th.muted),
                ]
                .spacing(1),
                Space::with_width(Length::Fill),
                text(if self.connected { &self.daemon_version } else { "" }).font(MONO).size(9.5).color(th.accent_soft),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([8, 10])
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(Background::Color(Color {
                    a: if hovered { 0.85 } else { 0.55 },
                    ..th.bg_void
                })),
                text_color: th.text,
                border: Border {
                    color: if hovered {
                        th.accent
                    } else {
                        Color { a: 0.35, ..th.muted }
                    },
                    width: 1.0,
                    radius: R_CRISP.into(),
                },
                ..Default::default()
            }
        })
        .on_press(Message::ToggleModelModal);

        container(
            column![
                button(
                    row![
                        canvas(NavIconCanvas {
                            icon: NavIcon::Plus,
                            color: th.badge_fg,
                            accent: th.badge_fg,
                        })
                        .width(Length::Fixed(13.0))
                        .height(Length::Fixed(13.0)),
                        text("new session").font(MONO_BOLD).size(11.5).color(th.badge_fg),
                    ]
                    .spacing(7)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([8, 12])
                .style(solid_btn(th.accent, th.badge_fg))
                .on_press(Message::NewSession),
                workspace_card,
                text("NAVIGATE").font(MONO_BOLD).size(9.0).color(th.muted),
                nav_col,
                sessions_section,
                status_strip,
            ]
            .spacing(10)
            .height(Length::Fill),
        )
        .padding(12)
        .width(232)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color { a: 0.90, ..th.surface })),
            ..Default::default()
        })
        .into()
    }

    fn view_header(&self, th: GTheme) -> Element<'_, Message> {
        let pulse = PULSE_SEQ[(self.t * 4.0) as usize % PULSE_SEQ.len()];
        let model_raw = if self.active_model.is_empty() {
            "select model"
        } else {
            self.active_model.as_str()
        };
        let short_model: String = {
            let base = model_raw.split('/').next_back().unwrap_or(model_raw);
            if base.chars().count() > 26 {
                format!("{}…", base.chars().take(25).collect::<String>())
            } else {
                base.to_string()
            }
        };
        let cwd_short = std::path::Path::new(&self.cwd)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.cwd);

        let brand = row![
            pill("G-HUB", th.accent, th.badge_fg),
            text(concat!("v", env!("CARGO_PKG_VERSION"))).font(MONO).size(10.0).color(th.muted),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let left_slot: Element<'_, Message> = if self.sidebar_open {
            container(brand)
                .width(Length::Fixed(220.0))
                .align_y(Alignment::Center)
                .into()
        } else {
            brand.into()
        };

        let top_bar = container(
            row![
                left_slot,
                button(text(if self.sidebar_open { "[-]" } else { "[+]" }).font(MONO).size(10.5).color(th.muted))
                    .padding([2, 5])
                    .style(transparent_btn(th.surface_alt, th.muted))
                    .on_press(Message::ToggleSidebar),
                button(text(cwd_short).font(MONO).size(11.0).color(th.text_dim))
                    .padding([2, 5])
                    .style(transparent_btn(th.surface_alt, th.muted))
                    .on_press(Message::PickFolder),
                text("·").font(MONO).size(11.0).color(th.muted),
                button(text(short_model).font(MONO).size(11.0).color(th.text))
                    .padding([2, 6])
                    .style(transparent_btn(th.surface_alt, th.muted))
                    .on_press(Message::ToggleModelModal),
                if self.streaming {
                    text(pulse).font(MONO).size(10.0).color(th.success)
                } else {
                    text("").size(10.0)
                },
                Space::with_width(Length::Fill),
                button(
                    text(self.permission_mode.to_ascii_uppercase())
                        .font(MONO_BOLD)
                        .size(10.0)
                        .color(th.badge_fg),
                )
                .padding([3, 8])
                .style(solid_btn(
                    match self.permission_mode {
                        "Ask" => th.accent_soft,
                        "Yolo" => th.error,
                        _ => th.warning,
                    },
                    th.badge_fg,
                ))
                .on_press(Message::CyclePermissionMode),
                button(text(if self.secret_mode { "plum" } else { "cosmic" }).font(MONO).size(10.5).color(th.text_dim))
                    .padding([2, 7])
                    .style(transparent_btn(th.surface_alt, th.muted))
                    .on_press(Message::ToggleSecret),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .height(Length::Fixed(42.0))
        .align_y(Alignment::Center)
        .padding([0, 16])
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color { a: 0.88, ..th.surface })),
            ..Default::default()
        });

        column![
            top_bar,
            canvas(CosmicDivider { t: self.t, theme: th })
                .width(Length::Fill)
                .height(Length::Fixed(2.0)),
        ]
        .into()
    }

    fn view_gcode(&self, th: GTheme) -> Element<'_, Message> {
        if !self.turns.is_empty() {
            return self.view_gchat(th);
        }
        let banner = canvas(BannerCanvas { t: self.t, cam_x: self.cam_x, cam_y: self.cam_y, theme: th })
            .width(Length::Fixed(520.0))
            .height(Length::Fixed(92.0));

        let chips = row![
            hero_chip("review git diff", "Review git diff", th),
            hero_chip("explain repo", "Explain repo", th),
            hero_chip("fix a bug", "Fix a bug", th),
            hero_chip("/gspace", "/gspace", th),
        ]
        .spacing(10);

        let sub = if let Some(err) = &self.conn_error {
            text(err).font(MONO).size(11.0).color(th.error)
        } else if !self.connected {
            text("connecting to g-code daemon…").font(MONO).size(11.0).color(th.muted)
        } else if self.active_profile.trim().is_empty() && self.active_model.trim().is_empty() {
            text(format!("{} · no provider configured", self.daemon_version))
                .font(MONO)
                .size(11.0)
                .color(th.muted)
        } else {
            text(format!("{} · {}:{}", self.daemon_version, self.active_profile, self.active_model))
                .font(MONO)
                .size(11.0)
                .color(th.muted)
        };

        column![
            Space::with_height(Length::FillPortion(2)),
            banner,
            text("lightweight rust-based coding harness").font(MONO_BOLD).size(13.5).color(th.accent_soft),
            sub,
            Space::with_height(20),
            chips,
            Space::with_height(Length::FillPortion(3)),
        ]
        .spacing(8)
        .align_x(Alignment::Center)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_gchat(&self, th: GTheme) -> Element<'_, Message> {
        let mut feed = Column::new().spacing(16).width(Length::Fill);
        if self.turns.is_empty() {
            feed = feed.push(
                container(text("no messages yet — start typing below").font(MONO).size(12).color(th.muted))
                    .padding([60, 0])
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            );
        } else {
            for (idx, turn) in self.turns.iter().enumerate() {
                if turn.role == "user" {
                    feed = feed.push(
                        container(
                            row![
                                container(Space::new(3, 30)).style(move |_| container::Style {
                                    background: Some(Background::Color(th.accent)),
                                    ..Default::default()
                                }),
                                column![
                                    text("You").font(MONO_BOLD).size(11.0).color(th.accent),
                                    text(&turn.body).font(PROSE).size(13.5).line_height(1.45).color(th.text),
                                ]
                                .spacing(3),
                            ]
                            .spacing(12)
                            .align_y(Alignment::Center),
                        )
                        .padding([8, 12])
                        .width(Length::Fill)
                        .style(panel_style(Color { a: 0.84, ..th.surface }, Color { a: 0.25, ..th.accent })),
                    );
                } else {
                    let mut inner = Column::new().spacing(8);
                    inner = inner.push(
                        row![
                            canvas(DiamondGlyph { color: th.success }).width(Length::Fixed(10.0)).height(Length::Fixed(10.0)),
                            text("g-code").font(MONO_BOLD).size(11.5).color(th.success),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    );
                    if !turn.thinking.is_empty() {
                        let line_cnt = turn.thinking.lines().count().max(1);
                        let mk = if turn.expanded_thinking { "v" } else { ">" };
                        inner = inner.push(
                            button(text(format!("{mk} thinking · {line_cnt} lines")).font(MONO).size(10.5).color(th.text_dim))
                                .padding([2, 0])
                                .style(transparent_btn(Color::TRANSPARENT, Color::TRANSPARENT))
                                .on_press(Message::ToggleThinking(idx)),
                        );
                        if turn.expanded_thinking {
                            inner = inner.push(
                                container(text(&turn.thinking).font(MONO).size(11.0).color(th.text_dim))
                                    .padding([6, 10])
                                    .width(Length::Fill)
                                    .style(panel_style(Color { a: 0.82, ..th.surface }, Color { a: 0.35, ..th.muted })),
                            );
                        }
                    }
                    for tc in &turn.tools {
                        let col = if !tc.done { th.accent } else if tc.is_error { th.error } else { th.success };
                        inner = inner.push(
                            container(
                                row![
                                    dot(6.0, col),
                                    text(&tc.name).font(MONO_BOLD).size(11.0).color(th.accent_soft),
                                    text(&tc.target).font(MONO).size(11.0).color(th.text_dim),
                                    Space::with_width(Length::Fill),
                                    text(&tc.summary).font(MONO).size(10.0).color(th.muted),
                                ]
                                .spacing(8)
                                .align_y(Alignment::Center),
                            )
                            .padding([4, 10])
                            .width(Length::Fill)
                            .style(panel_style(Color { a: 0.86, ..th.surface }, Color { a: 0.35, ..th.muted })),
                        );
                        if let Some(diff) = &tc.diff {
                            let mut dcol = Column::new().spacing(0).width(Length::Shrink);
                            for line in diff.lines().take(60) {
                                let (bg, fg) = if line.starts_with('+') && !line.starts_with("+++") {
                                    (th.diff_add_bg, th.success)
                                } else if line.starts_with('-') && !line.starts_with("---") {
                                    (th.diff_del_bg, th.error)
                                } else {
                                    (Color::TRANSPARENT, th.text_dim)
                                };
                                dcol = dcol.push(
                                    container(text(line).font(MONO).size(11.0).color(fg))
                                        .padding([1, 10])
                                        .width(Length::Shrink)
                                        .style(move |_| container::Style {
                                            background: Some(Background::Color(bg)),
                                            ..Default::default()
                                        }),
                                );
                            }
                            inner = inner.push(
                                container(
                                    scrollable(dcol)
                                        .style(cosmic_scroll_style(th))
                                        .direction(scrollable::Direction::Horizontal(
                                            scrollable::Scrollbar::new().width(4).scroller_width(4),
                                        ))
                                        .width(Length::Fill),
                                )
                                .width(Length::Fill)
                                .style(panel_style(Color { a: 0.90, ..th.bg_void }, Color { a: 0.40, ..th.muted })),
                            );
                        }
                    }
                    if !turn.body.is_empty() {
                        inner = inner.push(markdown::render_blocks(turn.md.as_slice(), th));
                    }
                    feed = feed.push(container(inner).padding([2, 4]).width(Length::Fill));
                }
            }
        }

        container(
            scrollable(
                container(feed)
                    .max_width(820)
                    .width(Length::Fill)
                    .padding(Padding { top: 18.0, right: 24.0, bottom: 18.0, left: 24.0 }),
            )
            .style(cosmic_scroll_style(th))
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .into()
    }

    fn view_gspace(&self, th: GTheme) -> Element<'_, Message> {
        let mut rows = Column::new().spacing(10).width(Length::Fill);
        if self.modules.is_empty() {
            rows = rows.push(text("No modules reported by daemon yet.").font(MONO).size(11.5).color(th.muted));
        } else {
            for m in &self.modules {
                let action: Element<'_, Message> = if m.installed {
                    row![
                        pill("INSTALLED", th.success, th.badge_fg),
                        button(text("uninstall").font(MONO_BOLD).size(11.0).color(th.error))
                            .padding([4, 10])
                            .style(transparent_btn(th.surface_alt, th.error))
                            .on_press(Message::ModuleAction(m.name.clone(), false)),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center)
                    .into()
                } else {
                    button(text("+ install").font(MONO_BOLD).size(11.0).color(th.badge_fg))
                        .padding([5, 12])
                        .style(solid_btn(th.accent_soft, th.badge_fg))
                        .on_press(Message::ModuleAction(m.name.clone(), true))
                        .into()
                };
                rows = rows.push(
                    container(
                        row![
                            column![
                                row![
                                    text(&m.name).font(MONO_BOLD).size(13.5).color(th.text),
                                    text(&m.version).font(MONO).size(11.0).color(th.accent_soft),
                                    if m.mcp_enabled { text("[MCP]").font(MONO_BOLD).size(10.0).color(th.accent) } else { text("").size(10.0) },
                                ]
                                .spacing(8)
                                .align_y(Alignment::Center),
                                text(&m.description).font(PROSE).size(12.5).color(th.text_dim),
                            ]
                            .spacing(4),
                            Space::with_width(Length::Fill),
                            action,
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([14, 16])
                    .width(Length::Fill)
                    .style(panel_style(Color { a: 0.88, ..th.surface }, Color { a: 0.55, ..th.muted })),
                );
            }
        }

        container(
            column![
                Space::with_height(20),
                row![pill("g-space", th.accent, th.badge_fg), text("optional extensions · shared with TUI & G-HUB").font(MONO).size(12.0).color(th.text_dim)]
                    .spacing(12)
                    .align_y(Alignment::Center),
                hairline(th.muted),
                rows,
            ]
            .spacing(12)
            .max_width(820)
            .width(Length::Fill),
        )
        .padding([0, 24])
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .into()
    }

    fn view_settings(&self, th: GTheme) -> Element<'_, Message> {
        let s = &self.settings;
        let step_btn = |lbl: &'static str, msg: Message| {
            button(text(lbl).font(MONO_BOLD).size(12.5).color(th.text))
                .padding([3, 10])
                .style(transparent_btn(th.surface_alt, th.muted))
                .on_press(msg)
        };
        let toggle = |on: bool, col: Color, msg: Message| {
            button(text(if on { " ON " } else { " OFF " }).font(MONO_BOLD).size(10.5).color(if on { th.badge_fg } else { th.muted }))
                .padding([4, 10])
                .style(solid_btn(if on { col } else { th.bg_void }, if on { th.badge_fg } else { th.muted }))
                .on_press(msg)
        };

        scrollable(
            container(
                column![
                    Space::with_height(18),
                    row![pill("/settings", th.accent, th.badge_fg), text("shared config.toml & auth.json").font(MONO).size(11.5).color(th.text_dim)]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    hairline(th.muted),
                    setting_row(th, "max agent steps", "tool-calling loop limit per prompt (1–200)", row![
                        step_btn("-", Message::StepsDelta(-5)),
                        text(format!("{:>3}", s.max_steps)).font(MONO_BOLD).size(13).color(th.accent_soft).width(38).align_x(Alignment::Center),
                        step_btn("+", Message::StepsDelta(5)),
                    ].spacing(6).align_y(Alignment::Center).into()),
                    setting_row(th, "web search provider", "backend used by web_search", row![
                        step_btn("<", Message::CycleSearchProvider(-1)),
                        text(&s.web_search_provider).font(MONO_BOLD).size(11.5).color(th.accent_soft).width(96).align_x(Alignment::Center),
                        step_btn(">", Message::CycleSearchProvider(1)),
                    ].spacing(6).align_y(Alignment::Center).into()),
                    setting_row(th, "sound notifications", "master toggle for sci-fi chimes", toggle(s.sound_enabled, th.success, Message::ToggleSoundEnabled).into()),
                    setting_row(th, "sound on complete", "play chime when turn finishes", toggle(s.sound_complete, th.success, Message::ToggleSoundComplete).into()),
                    setting_row(th, "sound on error", "play chime on failure", toggle(s.sound_error, th.warning, Message::ToggleSoundError).into()),
                    setting_row(th, "sound on permission", "play chime when awaiting approval", toggle(s.sound_permission, th.accent_soft, Message::ToggleSoundPermission).into()),
                    setting_row(th, "update active provider key", "saved securely into auth.json", row![
                        text_input("paste new API key…", &self.api_key_draft)
                            .font(MONO).size(11.5).secure(true).width(220).padding([5, 8]).style(input_style(th))
                            .on_input(Message::ApiKeyInput),
                        button(text("save").font(MONO_BOLD).size(11.0).color(th.badge_fg))
                            .padding([5, 12]).style(solid_btn(th.accent_soft, th.badge_fg)).on_press(Message::SaveApiKey),
                    ].spacing(8).align_y(Alignment::Center).into()),
                ]
                .spacing(10)
                .max_width(780)
                .width(Length::Fill),
            )
            .padding([0, 24])
            .width(Length::Fill)
            .align_x(Alignment::Center),
        )
        .style(cosmic_scroll_style(th))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_approval_banner(&self, th: GTheme) -> Element<'_, Message> {
        let Some(ap) = self.pending_approvals.front() else {
            return Space::new(0, 0).into();
        };
        container(
            container(
                row![
                    pill("APPROVAL", th.warning, th.badge_fg),
                    text(&ap.tool).font(MONO_BOLD).size(11.5).color(th.accent_soft),
                    text(&ap.detail).font(MONO).size(11.0).color(th.text),
                    if self.pending_approvals.len() > 1 {
                        text(format!("+{} queued", self.pending_approvals.len() - 1))
                            .font(MONO)
                            .size(10.0)
                            .color(th.muted)
                    } else {
                        text("").size(10.0)
                    },
                    Space::with_width(Length::Fill),
                    button(text("allow").font(MONO_BOLD).size(11.0).color(th.badge_fg))
                        .padding([4, 12]).style(solid_btn(th.success, th.badge_fg))
                        .on_press(Message::ApprovalDecision(true)),
                    button(text("deny").font(MONO_BOLD).size(11.0).color(th.badge_fg))
                        .padding([4, 12]).style(solid_btn(th.error, th.badge_fg))
                        .on_press(Message::ApprovalDecision(false)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([8, 12])
            .width(Length::Fill)
            .style(panel_style(Color { a: 0.94, ..th.surface }, th.warning)),
        )
        .padding(Padding { top: 4.0, right: 16.0, bottom: 0.0, left: 16.0 })
        .width(Length::Fill)
        .into()
    }

    fn view_composer_dock(&self, th: GTheme) -> Element<'_, Message> {
        let mut slash_menu: Element<'_, Message> = Space::new(0, 0).into();
        if self.input.starts_with('/') && !self.input.contains(' ') {
            let needle = self.input.to_lowercase();
            let mut rows = Column::new().spacing(1);
            for (cmd, desc) in SLASH_CMDS.iter().filter(|(c, _)| c.starts_with(&needle)) {
                rows = rows.push(
                    button(
                        row![
                            text(*cmd).font(MONO_BOLD).size(11.5).color(th.accent_soft).width(96),
                            text(*desc).font(MONO).size(11.0).color(th.text_dim),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([5, 10])
                    .style(transparent_btn(th.surface_alt, Color::TRANSPARENT))
                    .on_press(Message::RunSlash(cmd)),
                );
            }
            slash_menu = container(rows)
                .padding(4)
                .max_width(520)
                .width(Length::Fill)
                .style(panel_style(Color { a: 0.96, ..th.surface }, th.accent))
                .into();
        }

        let action_btn = if self.streaming {
            button(text("stop").font(MONO_BOLD).size(11.0).color(th.badge_fg))
                .padding([5, 12])
                .style(solid_btn(th.error, th.badge_fg))
                .on_press(Message::CancelStream)
        } else {
            button(text("send").font(MONO_BOLD).size(11.0).color(th.badge_fg))
                .padding([5, 12])
                .style(solid_btn(th.accent, th.badge_fg))
                .on_press(Message::SubmitPrompt)
        };

        let placeholder = if self.view == View::GChat {
            "ask G-CHAT or type / for commands…"
        } else {
            "ask G-CODE or type / for commands…"
        };
        let composer = container(
            row![
                text(">").font(MONO_BOLD).size(14).color(th.accent),
                text_input(placeholder, &self.input)
                    .font(MONO).size(13).padding([6, 4]).style(input_style_bare(th))
                    .on_input(Message::InputChanged)
                    .on_submit(Message::SubmitPrompt),
                action_btn,
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([6, 12])
        .width(Length::Fill)
        .style(panel_style(Color { a: 0.92, ..th.surface }, th.accent));

        container(column![slash_menu, composer].spacing(6))
            .padding(Padding { top: 4.0, right: 16.0, bottom: 4.0, left: 16.0 })
            .width(Length::Fill)
            .into()
    }

    fn view_footer(&self, th: GTheme) -> Element<'_, Message> {
        let hint = |k: &'static str, d: &'static str| {
            row![
                text(k).font(MONO_BOLD).size(10).color(th.accent_soft),
                text(d).font(MONO).size(10).color(th.muted),
            ]
            .spacing(4)
        };
        container(
            row![
                hint("Enter", "send"),
                hint("/", "commands"),
                hint("Ctrl+K", "models"),
                hint("Ctrl+S", "secret"),
                hint("Esc", "clear"),
                Space::with_width(Length::Fill),
                text("iced · 0 WebView2").font(MONO).size(10).color(th.success),
            ]
            .spacing(16)
            .align_y(Alignment::Center),
        )
        .padding([4, 18])
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color { a: 0.88, ..th.bg_void })),
            ..Default::default()
        })
        .into()
    }

    fn view_model_modal(&self, th: GTheme) -> Element<'_, Message> {
        let mut prof_col = Column::new().spacing(4).width(150);
        for p in &self.settings.profiles {
            let active = p.profile == self.picker_profile;
            prof_col = prof_col.push(
                button(
                    row![
                        dot(6.0, if p.has_key { th.success } else { th.muted }),
                        text(&p.profile).font(if active { MONO_BOLD } else { MONO }).size(11.5).color(if active { th.text } else { th.text_dim }),
                    ]
                    .spacing(7)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([6, 8])
                .style(transparent_btn(th.surface_alt, if active { th.accent } else { Color::TRANSPARENT }))
                .on_press(Message::LoadProfileModels(p.profile.clone())),
            );
        }

        let needle = self.model_filter.to_lowercase();
        let mut model_col = Column::new().spacing(3);
        if self.picker_loading {
            model_col = model_col.push(text("loading live catalog…").font(MONO).size(11.5).color(th.muted));
        } else if let Some(err) = &self.picker_error {
            model_col = model_col.push(text(err).font(MONO).size(11.0).color(th.error));
        } else {
            for m in self.picker_models.iter().filter(|m| needle.is_empty() || m.id.to_lowercase().contains(&needle)) {
                let selected = m.id == self.active_model && self.picker_profile == self.active_profile;
                model_col = model_col.push(
                    button(
                        row![
                            text(&m.id).font(MONO).size(11.5).color(if selected { th.accent_soft } else { th.text }),
                            Space::with_width(Length::Fill),
                            if m.is_free { text("FREE").font(MONO_BOLD).size(9.5).color(th.success) } else { text("").size(9.5) },
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([6, 10])
                    .style(transparent_btn(th.surface_alt, if selected { th.accent_soft } else { Color::TRANSPARENT }))
                    .on_press(Message::PickModel(self.picker_profile.clone(), m.id.clone())),
                );
            }
        }

        let card = container(
            column![
                row![
                    pill("/model", th.accent, th.badge_fg),
                    text("live provider catalog").font(MONO).size(12).color(th.text),
                    Space::with_width(Length::Fill),
                    button(text("esc").font(MONO).size(10.5).color(th.muted))
                        .padding([2, 8]).style(transparent_btn(th.surface_alt, th.muted))
                        .on_press(Message::ToggleModelModal),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                text_input("filter models…", &self.model_filter)
                    .font(MONO).size(12).padding([7, 10]).style(input_style(th))
                    .on_input(Message::ModelFilterChanged),
                row![
                    scrollable(prof_col).height(300).style(cosmic_scroll_style(th)),
                    container(Space::new(1, 300)).style(move |_| container::Style {
                        background: Some(Background::Color(Color { a: 0.35, ..th.muted })),
                        ..Default::default()
                    }),
                    scrollable(model_col).height(300).width(Length::Fill).style(cosmic_scroll_style(th)),
                ]
                .spacing(12),
            ]
            .spacing(10),
        )
        .padding(16)
        .width(680)
        .style(panel_style(Color { a: 0.96, ..th.surface }, th.accent));

        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.02, 0.02, 0.06, 0.72))),
                ..Default::default()
            })
            .into()
    }
}

fn setting_row<'a>(
    th: GTheme,
    title: &'static str,
    desc: &'static str,
    ctrl: Element<'a, Message>,
) -> Element<'a, Message> {
    container(
        row![
            column![
                text(title).font(MONO_BOLD).size(12.5).color(th.text),
                text(desc).font(PROSE).size(11.5).color(th.text_dim),
            ]
            .spacing(2),
            Space::with_width(Length::Fill),
            ctrl,
        ]
        .align_y(Alignment::Center),
    )
    .padding([11, 14])
    .width(Length::Fill)
    .style(panel_style(Color { a: 0.86, ..th.surface }, Color { a: 0.45, ..th.muted }))
    .into()
}

fn hero_chip(label: &'static str, prompt: &'static str, th: GTheme) -> Element<'static, Message> {
    button(text(label).font(MONO).size(11.5).color(th.accent_soft))
        .padding([6, 13])
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(Background::Color(Color { a: if hovered { 0.90 } else { 0.62 }, ..th.surface })),
                text_color: th.accent_soft,
                border: Border {
                    color: if hovered { th.accent_soft } else { Color { a: 0.45, ..th.accent } },
                    width: 1.0,
                    radius: R_CRISP.into(),
                },
                ..Default::default()
            }
        })
        .on_press(Message::FillPrompt(prompt))
        .into()
}

fn main() -> iced::Result {
    iced::application(GHubApp::title, GHubApp::update, GHubApp::view)
        .default_font(MONO)
        .subscription(GHubApp::subscription)
        .theme(GHubApp::app_theme)
        .window(window::Settings {
            size: Size::new(1120.0, 680.0),
            min_size: Some(Size::new(820.0, 520.0)),
            ..Default::default()
        })
        .run()
}
