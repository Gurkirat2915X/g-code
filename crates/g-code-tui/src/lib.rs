//! `ratatui` + `crossterm` Chat TUI runner for `g-code` v0.1.0.

pub mod app;
pub mod approval;
pub mod checkpoints_ui;
pub mod gspace_ui;
pub mod help;
pub mod markdown;
pub mod mcp_ui;
pub mod picker;
pub mod release_notes_ui;
pub mod services_ui;
pub mod sessions;
pub mod settings_ui;
pub mod setup;
pub mod skills_ui;
pub mod splash;
pub mod subagents_ui;
pub mod ui;
pub mod usage;
pub mod widgets;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::{mpsc, watch};

use g_code_core::daemon_client::DaemonClient;
use g_code_core::server::ServerEvent;
use g_code_core::storage::unix_now_secs;
use g_code_core::installer::{
    install_downloaded_binary, looks_like_dev_cargo_run, relaunch_and_wait,
};

static ACTIVE_DAEMON: std::sync::OnceLock<std::sync::Mutex<Option<DaemonClient>>> =
    std::sync::OnceLock::new();

fn active_daemon() -> Option<DaemonClient> {
    ACTIVE_DAEMON
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|g| g.clone())
}

fn set_active_daemon(client: Option<DaemonClient>) {
    let slot = ACTIVE_DAEMON.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut g) = slot.lock() {
        *g = client;
    }
}
use g_code_core::{GSpaceInstallStage, McpServerConfig, install_gmodule_from_github};
use g_code_core::updater::{
    DEFAULT_RELEASE_REPO, ReleaseInfo, UpdateCheckResult, check_for_update,
    download_and_verify_release, save_release_notes_after_update,
};
use g_code_core::{
    AgentConfig, AgentUiEvent, AppConfig, AppPaths, AuthStore, COMPACT_KEEP_RECENT_MESSAGES,
    HttpPool, McpServerSnapshot, ModelInfo, PermissionMode, SessionSummary, SkillCatalog,
    StopReason, WebSearchConfig, WebSearchProvider, build_agent_system_prompt_with_extras,
    build_provider, compact_messages_with_provider, encode_rgba_clipboard, is_image_extension,
    list_provider_models, load_global_instructions, resolve_web_key_with_source, run_agent_loop,
    test_search_provider_key, unquote_dragged_path,
};

pub use crate::app::TuiLaunchOptions;
use crate::app::{AppState, ClickAction, SubmitAction};
use crate::picker::{CatalogEntry, PickerFocus};
use crate::setup::{KeyTestStatus, SetupMode};
use crate::splash::SplashState;

/// Returns the crate version string for smoke checks and status banners.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Restores raw mode, alternate screen, and mouse capture unconditionally on exit or panic.
struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        let _ = execute!(
            stdout,
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
        let _ = stdout.flush();
        let _ = disable_raw_mode();
    }
}

struct ActiveAgent {
    rx: mpsc::UnboundedReceiver<AgentUiEvent>,
    cancel_tx: watch::Sender<bool>,
    is_compaction: bool,
}

enum UpdateEvent {
    Found {
        release: ReleaseInfo,
        manual: bool,
    },
    UpToDate {
        manual: bool,
    },
    CheckFailed {
        err: String,
        manual: bool,
    },
    Downloaded {
        release: ReleaseInfo,
        tmp_path: PathBuf,
    },
    DownloadFailed {
        tag: String,
        err: String,
    },
    /// Background install copy finished; the caller should restart.
    InstallReady {
        exe: PathBuf,
        tag: String,
        relaunch_args: Vec<OsString>,
    },
    /// Background install copy failed.
    InstallFailed {
        tag: String,
        err: String,
    },
}

/// Background g-space event: install progress stages or completed uninstalls
/// (directory removal runs on a blocking thread and reports back here).
enum GSpaceEvent {
    InstallStage(String, GSpaceInstallStage),
    Uninstalled(String, Result<(), String>),
}

/// Dedicated OS writer thread adapter so blocking Windows ConPTY stdout flushes
/// never stall the main tokio input/state event loop.
struct ChannelStdout {
    buf: Vec<u8>,
    tx: std::sync::mpsc::SyncSender<RenderMsg>,
}

enum RenderMsg {
    Chunk(Vec<u8>),
    Flush,
}

impl ChannelStdout {
    /// Spawns the writer thread and returns the writer plus a clone of its
    /// channel sender so raw escape sequences can be routed through the same
    /// queue as frame bytes (never written directly to stdout mid-frame).
    fn spawn() -> (Self, std::sync::mpsc::SyncSender<RenderMsg>) {
        let (tx, rx) = std::sync::mpsc::sync_channel::<RenderMsg>(32);
        std::thread::Builder::new()
            .name("g-code-render-out".into())
            .spawn(move || {
                let mut out = io::stdout();
                while let Ok(msg) = rx.recv() {
                    match msg {
                        RenderMsg::Chunk(bytes) => {
                            let _ = out.write_all(&bytes);
                        }
                        RenderMsg::Flush => {
                            let _ = out.flush();
                        }
                    }
                }
                let _ = out.flush();
            })
            .expect("spawn render writer thread");
        (
            Self {
                buf: Vec::with_capacity(16 * 1024),
                tx: tx.clone(),
            },
            tx,
        )
    }
}

impl io::Write for ChannelStdout {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            let chunk = std::mem::take(&mut self.buf);
            let _ = self.tx.send(RenderMsg::Chunk(chunk));
        }
        let _ = self.tx.send(RenderMsg::Flush);
        Ok(())
    }
}

/// Launches the opening `G-CODE` splash animation followed by the interactive Chat TUI.
pub async fn run_tui(
    config: AppConfig,
    dotenv: BTreeMap<String, String>,
    auth: AuthStore,
    paths: AppPaths,
    opts: TuiLaunchOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut relaunch_after_exit: Option<(PathBuf, String, Vec<OsString>)> = None;

    {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        )?;
        stdout.flush()?;
        let _guard = TerminalGuard;

        let (stdout_writer, render_tx) = ChannelStdout::spawn();
        let backend = CrosstermBackend::new(stdout_writer);
        let mut terminal = Terminal::new(backend)?;
        terminal.clear()?;

        let raw_cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| ".".into());
        let current_cwd = {
            let low = raw_cwd.to_ascii_lowercase();
            if low.contains(r"\programs\g-code\bin") || low.ends_with(r"\windows\system32") {
                std::env::var("USERPROFILE")
                    .or_else(|_| std::env::var("HOME"))
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or(raw_cwd)
            } else {
                raw_cwd
            }
        };

        let mut state = AppState::new(
            config,
            dotenv,
            auth,
            paths,
            current_cwd.clone(),
            true,
            &opts,
        );

        // Handle CLI launch modes (-c / -r / setup).
        if let Some(ref resume_id) = opts.resume_session_id {
            state.resume_session(resume_id);
        } else if opts.continue_latest {
            if let Some(store) = &state.session_store {
                if let Ok(Some(latest)) = store.latest_session() {
                    state.resume_session(&latest.id);
                }
            }
        }
        // Off-thread session listing channel: `open_session_picker` sends the
        // finished list here so the UI thread never reads session files itself.
        let (session_list_tx, mut session_list_rx) =
            mpsc::unbounded_channel::<Vec<SessionSummary>>();
        state.session_list_tx = Some(session_list_tx);
        if opts.open_sessions_on_start {
            state.open_session_picker();
        }
        let has_any_key = state.config.profiles.iter().any(|(name, profile)| {
            profile
                .resolve_api_key_with_sources(name, &state.dotenv, &state.auth)
                .is_ok()
        });
        let needs_setup = !has_any_key || state.active_profile.trim().is_empty();
        if opts.open_setup_on_start
            || (needs_setup && opts.resume_session_id.is_none() && !opts.continue_latest)
        {
            state.setup.open_with(&state.config, true);
        }

        let http_pool = HttpPool::new();
        let mut active_agent: Option<ActiveAgent> = None;
        let (catalog_tx, mut catalog_rx) =
            mpsc::unbounded_channel::<(String, Result<Vec<ModelInfo>, String>)>();
        let (key_test_tx, mut key_test_rx) =
            mpsc::unbounded_channel::<(String, Result<usize, String>)>();
        let (update_tx, mut update_rx) = mpsc::unbounded_channel::<UpdateEvent>();
        let (mcp_tx, mut mcp_rx) = mpsc::unbounded_channel::<Vec<McpServerSnapshot>>();
        let (gspace_tx, mut gspace_rx) = mpsc::unbounded_channel::<GSpaceEvent>();
        let (daemon_ev_tx, mut daemon_ev_rx) = mpsc::unbounded_channel::<ServerEvent>();
        let daemon_client: Option<DaemonClient> = if !opts.secret_mode {
            match DaemonClient::connect_or_spawn(&state.paths).await {
                Ok(client) => Some(client),
                Err(_) => None,
            }
        } else {
            None
        };
        set_active_daemon(daemon_client.clone());
        let daemon_sse_task = daemon_client
            .as_ref()
            .map(|c| c.spawn_sse_reader(state.paths.clone(), daemon_ev_tx));
        let mut deferred_update: Option<(ReleaseInfo, PathBuf)> = None;
        let mut update_install_pending = false;
        let mut last_mcp_cwd = state.current_cwd.clone();
        let mut last_mouse_capture = state.mouse_capture_enabled;
        spawn_mcp_configure(&state, &mcp_tx);

        if !opts.disable_update_check {
            spawn_update_check(&http_pool, &update_tx, false);
            // Replacing installed module binaries is a mutating action: only do
            // it when the user explicitly opted in via config.toml
            // (`auto_update_modules = true`, top level). Default is disabled.
            if gspace_auto_updates_enabled(&state.paths) {
                spawn_gspace_auto_update(&http_pool, state.paths.clone());
            }
        }

        let (term_tx, mut term_rx) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            while let Ok(ev) = read_next_terminal_event() {
                if term_tx.send(ev).is_err() {
                    break;
                }
            }
        });

        if !opts.open_setup_on_start
            && run_splash_intro(&mut terminal, &mut term_rx, &state).await?
        {
            return Ok(());
        }

        terminal.draw(|frame| ui::render(frame, &mut state))?;
        let mut dirty_render = false;
        let mut last_draw = tokio::time::Instant::now();
        let mut spinner_tick = tokio::time::interval(Duration::from_millis(55));
        spinner_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut frame_flush = tokio::time::interval(Duration::from_millis(33));
        frame_flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        let mut burst_chars: usize = 0;
        let mut last_char_at: Option<tokio::time::Instant> = None;

        loop {
            let is_loading = state.is_streaming
                || state.entries.is_empty()
                || state.gspace_modal.open
                || state.subagents.iter().any(|s| s.running)
                || (state.services_modal.open && state.services.running_count() > 0)
                || (state.picker.open
                    && matches!(
                        state.picker.cache.get(state.picker.active_provider()),
                        Some(CatalogEntry::Loading)
                    ))
                || (state.setup.open
                    && state
                        .setup
                        .test_results
                        .values()
                        .any(|v| matches!(v, KeyTestStatus::Testing)));

            tokio::select! {
                maybe_ev = term_rx.recv() => {
                    let Some(first_ev) = maybe_ev else {
                        break;
                    };
                    let mut raw_batch = vec![first_ev];
                    while let Ok(queued) = term_rx.try_recv() {
                        raw_batch.push(queued);
                    }

                    let mut quit = false;
                    let mut redraw = false;
                    let now = tokio::time::Instant::now();
                    for idx in 0..raw_batch.len() {
                        let ev = sanitize_burst_event(
                            &raw_batch[idx],
                            &raw_batch[idx + 1..],
                            &mut burst_chars,
                            &mut last_char_at,
                            now,
                        );
                        let (q, r) = handle_terminal_event(
                            ev,
                            &mut state,
                            &mut active_agent,
                            &http_pool,
                            &catalog_tx,
                            &key_test_tx,
                            &update_tx,
                            &mcp_tx,
                            &gspace_tx,
                        ).await;
                        quit |= q;
                        redraw |= r;
                        if state.current_cwd != last_mcp_cwd {
                            last_mcp_cwd = state.current_cwd.clone();
                            spawn_mcp_configure(&state, &mcp_tx);
                        }
                        if quit {
                            break;
                        }
                    }

                    if quit {
                        break;
                    }
                    if redraw {
                        terminal.draw(|frame| ui::render(frame, &mut state))?;
                        dirty_render = false;
                        last_draw = tokio::time::Instant::now();
                    }
                }
                maybe_catalog = catalog_rx.recv() => {
                    if let Some((profile_name, res)) = maybe_catalog {
                        match res {
                            Ok(models) => state.picker.set_loaded(&profile_name, models),
                            Err(err) => state.picker.set_error(&profile_name, err),
                        }
                        terminal.draw(|frame| ui::render(frame, &mut state))?;
                        dirty_render = false;
                        last_draw = tokio::time::Instant::now();
                    }
                }
                maybe_test = key_test_rx.recv() => {
                    if let Some((profile_name, res)) = maybe_test {
                        state.setup.set_test_result(&profile_name, res);
                        terminal.draw(|frame| ui::render(frame, &mut state))?;
                        dirty_render = false;
                        last_draw = tokio::time::Instant::now();
                    }
                }
                maybe_mcp = mcp_rx.recv() => {
                    if let Some(snaps) = maybe_mcp {
                        state.mcp_modal.snapshots = snaps;
                        state.mcp_modal.clamp();
                        terminal.draw(|frame| ui::render(frame, &mut state))?;
                        dirty_render = false;
                        last_draw = tokio::time::Instant::now();
                    }
                }
                maybe_sessions = session_list_rx.recv() => {
                    if let Some(sessions) = maybe_sessions {
                        state.sessions_picker.open_with(
                            sessions,
                            state.current_cwd.clone(),
                            unix_now_secs(),
                        );
                        terminal.draw(|frame| ui::render(frame, &mut state))?;
                        dirty_render = false;
                        last_draw = tokio::time::Instant::now();
                    }
                }
                maybe_gspace = gspace_rx.recv() => {
                    if let Some(ev) = maybe_gspace {
                        match ev {
                            GSpaceEvent::InstallStage(module_name, stage) => {
                                let done_bin = match &stage {
                                    GSpaceInstallStage::Done { bin_path } => Some(bin_path.clone()),
                                    _ => None,
                                };
                                if let Some(inst) = state.gspace_modal.installing.as_mut()
                                    && inst.module_name == module_name
                                {
                                    inst.stage = stage.clone();
                                }
                                if let Some(bin_path) = done_bin {
                                    match enable_gmodule_mcp(
                                        &module_name,
                                        &bin_path,
                                        &mut state,
                                        &mcp_tx,
                                    ) {
                                        Ok(()) => {
                                            if let Some(inst) =
                                                state.gspace_modal.installing.as_mut()
                                                && inst.module_name == module_name
                                            {
                                                inst.stage = GSpaceInstallStage::Done { bin_path };
                                            }
                                        }
                                        Err(err) => {
                                            if let Some(inst) =
                                                state.gspace_modal.installing.as_mut()
                                                && inst.module_name == module_name
                                            {
                                                inst.stage = GSpaceInstallStage::Failed(err);
                                            }
                                        }
                                    }
                                    // Installed state/version changed on disk.
                                    state.gspace_modal.module_cache.clear();
                                }
                            }
                            GSpaceEvent::Uninstalled(module_name, res) => match res {
                                Ok(()) => {
                                    if let Some(spec) = gspace_ui::GSPACE_MODULES
                                        .iter()
                                        .find(|m| m.name == module_name)
                                    {
                                        if spec.is_mcp
                                            && state
                                                .config
                                                .mcp
                                                .servers
                                                .remove(module_name.as_str())
                                                .is_some()
                                        {
                                            let _ =
                                                state.config.save_to_path(&state.paths.config_file());
                                            spawn_mcp_configure(&state, &mcp_tx);
                                        }
                                        if spec.name == "g-hub" {
                                            tokio::task::spawn_blocking(|| {
                                                remove_desktop_shortcut("g-hub")
                                            });
                                        }
                                    }
                                    state.push_system_notice(format!(
                                        "Uninstalled `{module_name}` from g-space."
                                    ));
                                    state.gspace_modal.module_cache.clear();
                                }
                                Err(err) => {
                                    state.push_system_notice(format!(
                                        "Failed uninstalling `{module_name}`: {err}"
                                    ));
                                }
                            },
                        }
                        terminal.draw(|frame| ui::render(frame, &mut state))?;
                        dirty_render = false;
                        last_draw = tokio::time::Instant::now();
                    }
                }
                maybe_update = update_rx.recv() => {
                    if let Some(ev) = maybe_update {
                        match ev {
                            UpdateEvent::Found { release, manual } => {
                                let is_dev = std::env::current_exe()
                                    .ok()
                                    .is_some_and(|p| looks_like_dev_cargo_run(&p));
                                if !manual && is_dev {
                                    state.push_system_notice(format!(
                                        "New release {} available (current v{}). Dev build detected — run `/update` or `g-code update` to install.",
                                        release.tag_name,
                                        version(),
                                    ));
                                    terminal.draw(|frame| ui::render(frame, &mut state))?;
                                    dirty_render = false;
                                    last_draw = tokio::time::Instant::now();
                                } else {
                                    state.status_notice = format!("Updating to {}...", release.tag_name);
                                    state.push_system_notice(format!(
                                        "New release {} available (current v{}). Downloading & installing update...",
                                        release.tag_name,
                                        version(),
                                    ));
                                    terminal.draw(|frame| ui::render(frame, &mut state))?;
                                    dirty_render = false;
                                    last_draw = tokio::time::Instant::now();
                                    spawn_update_download(&http_pool, release, &update_tx);
                                }
                            }
                            UpdateEvent::UpToDate { manual } => {
                                if manual {
                                    state.push_system_notice(format!(
                                        "g-code v{} is already up to date.",
                                        version()
                                    ));
                                    terminal.draw(|frame| ui::render(frame, &mut state))?;
                                    dirty_render = false;
                                    last_draw = tokio::time::Instant::now();
                                }
                            }
                            UpdateEvent::CheckFailed { err, manual } => {
                                if manual {
                                    state.push_system_notice(format!("Update check failed: {err}"));
                                    terminal.draw(|frame| ui::render(frame, &mut state))?;
                                    dirty_render = false;
                                    last_draw = tokio::time::Instant::now();
                                }
                            }
                            UpdateEvent::Downloaded { release, tmp_path } => {
                                if state.is_streaming {
                                    state.push_system_notice(format!(
                                        "Update {} downloaded & verified — restarting once stream finishes...",
                                        release.tag_name
                                    ));
                                    deferred_update = Some((release, tmp_path));
                                    terminal.draw(|frame| ui::render(frame, &mut state))?;
                                    dirty_render = false;
                                    last_draw = tokio::time::Instant::now();
                                } else {
                                    update_install_pending = true;
                                    apply_downloaded_update_and_prepare_restart(
                                        &mut state,
                                        &mut terminal,
                                        release,
                                        tmp_path,
                                        &update_tx,
                                    );
                                }
                            }
                            UpdateEvent::DownloadFailed { tag, err } => {
                                state.status_notice = "Ready".into();
                                state.push_system_notice(format!(
                                    "Auto-update to {tag} failed: {err}"
                                ));
                                terminal.draw(|frame| ui::render(frame, &mut state))?;
                                dirty_render = false;
                                last_draw = tokio::time::Instant::now();
                            }
                            UpdateEvent::InstallReady { exe, tag, relaunch_args } => {
                                relaunch_after_exit = Some((exe, tag, relaunch_args));
                                break;
                            }
                            UpdateEvent::InstallFailed { tag, err } => {
                                update_install_pending = false;
                                state.status_notice = "Ready".into();
                                state.push_system_notice(format!(
                                    "Failed to install update {tag}: {err}"
                                ));
                                terminal.draw(|frame| ui::render(frame, &mut state))?;
                                dirty_render = false;
                                last_draw = tokio::time::Instant::now();
                            }
                        }
                    }
                }
                maybe_ev = recv_agent_event(&mut active_agent) => {
                    let mut urgent_draw = false;
                    match maybe_ev {
                        Some(first_ev) => {
                            let mut batch = vec![first_ev];
                            if let Some(agent) = active_agent.as_mut() {
                                while batch.len() < 64 {
                                    let stop_batch = matches!(
                                        batch.last(),
                                        Some(
                                            AgentUiEvent::ApprovalNeeded(_)
                                                | AgentUiEvent::Completed { .. }
                                                | AgentUiEvent::Cancelled { .. }
                                                | AgentUiEvent::Failed(_)
                                        )
                                    );
                                    if stop_batch {
                                        break;
                                    }
                                    match agent.rx.try_recv() {
                                        Ok(next) => batch.push(next),
                                        Err(_) => break,
                                    }
                                }
                            }
                            let is_compaction = active_agent.as_ref().is_some_and(|a| a.is_compaction);
                            for agent_ev in batch {
                                if matches!(
                                    agent_ev,
                                    AgentUiEvent::ApprovalNeeded(_)
                                        | AgentUiEvent::ToolStarted { .. }
                                        | AgentUiEvent::ToolFinished { .. }
                                        | AgentUiEvent::ContextCompacted { .. }
                                        | AgentUiEvent::StatusNotice(_)
                                        | AgentUiEvent::Completed { .. }
                                        | AgentUiEvent::Cancelled { .. }
                                        | AgentUiEvent::Failed(_)
                                ) {
                                    urgent_draw = true;
                                }
                                let finished = matches!(
                                    agent_ev,
                                    AgentUiEvent::Completed { .. }
                                        | AgentUiEvent::Cancelled { .. }
                                        | AgentUiEvent::Failed(_)
                                );
                                if is_compaction {
                                    match agent_ev {
                                        AgentUiEvent::ContextCompacted { .. }
                                        | AgentUiEvent::StatusNotice(_) => {
                                            state.on_agent_event(agent_ev);
                                        }
                                        AgentUiEvent::Completed { .. } => {
                                            state.is_streaming = false;
                                            state.status_notice = if state.secret_mode {
                                                "Secret Mode".into()
                                            } else {
                                                "Ready".into()
                                            };
                                        }
                                        AgentUiEvent::Cancelled { .. } => {
                                            state.is_streaming = false;
                                            state.status_notice = "Ready".into();
                                            state.push_system_notice("Compaction cancelled.");
                                        }
                                        AgentUiEvent::Failed(err) => {
                                            state.is_streaming = false;
                                            state.status_notice = "Ready".into();
                                            state.push_system_notice(format!(
                                                "Compaction failed: {err}"
                                            ));
                                        }
                                        _ => {}
                                    }
                                } else {
                                    state.on_agent_event(agent_ev);
                                }
                                if finished {
                                    active_agent = None;
                                }
                            }
                        }
                        None => {
                            active_agent = None;
                            if state.is_streaming {
                                state.cancel_stream();
                            }
                            urgent_draw = true;
                        }
                    }

                    if urgent_draw || last_draw.elapsed() >= Duration::from_millis(33) {
                        terminal.draw(|frame| ui::render(frame, &mut state))?;
                        dirty_render = false;
                        last_draw = tokio::time::Instant::now();
                    } else {
                        dirty_render = true;
                    }

                    if !state.is_streaming {
                        if let Some((release, tmp_path)) = deferred_update.take() {
                            update_install_pending = true;
                            apply_downloaded_update_and_prepare_restart(
                                &mut state,
                                &mut terminal,
                                release,
                                tmp_path,
                                &update_tx,
                            );
                        } else if active_agent.is_none()
                            && !update_install_pending
                            && !state.queued_prompts.is_empty()
                        {
                            // Preserve any draft the user was typing while the
                            // last stream finished; the queued prompt only
                            // borrows the composer for its submission.
                            let draft = state.composer.text.clone();
                            state.take_next_queued_prompt();
                            match submit_and_start_agent(&mut state, &mut active_agent, &http_pool)
                                .await
                            {
                                SubmitOutcome::Quit => break,
                                SubmitOutcome::OpenPicker(profile) => {
                                    ensure_catalog_loaded(
                                        &profile,
                                        &mut state,
                                        &http_pool,
                                        &catalog_tx,
                                        false,
                                    );
                                }
                                SubmitOutcome::OpenMcp => {
                                    let snaps = state.mcp.snapshots().await;
                                    state.mcp_modal.open_with(snaps);
                                }
                                SubmitOutcome::CheckForUpdates => {
                                    state.push_system_notice(
                                        "Checking GitHub for newer releases...",
                                    );
                                    spawn_update_check(&http_pool, &update_tx, true);
                                }
                                SubmitOutcome::Handled => {}
                            }
                            if !draft.trim().is_empty() {
                                state.composer.set(draft);
                            }
                        }
                    }
                }
                maybe_daemon = daemon_ev_rx.recv() => {
                    if let Some(ev) = maybe_daemon {
                        apply_daemon_sync_event(&mut state, ev, active_agent.is_some());
                        dirty_render = true;
                    }
                }
                _ = spinner_tick.tick(), if is_loading => {
                    state.tick();
                    if last_draw.elapsed() >= Duration::from_millis(33) {
                        terminal.draw(|frame| ui::render(frame, &mut state))?;
                        dirty_render = false;
                        last_draw = tokio::time::Instant::now();
                    } else {
                        dirty_render = true;
                    }
                }
                _ = frame_flush.tick(), if dirty_render => {
                    if state.mouse_capture_enabled != last_mouse_capture {
                        last_mouse_capture = state.mouse_capture_enabled;
                        let mut esc = Vec::new();
                        if last_mouse_capture {
                            let _ = execute!(esc, EnableMouseCapture);
                        } else {
                            let _ = execute!(esc, DisableMouseCapture);
                        }
                        // Route the escapes through the render writer thread so
                        // they never interleave with in-flight frame chunks.
                        let _ = render_tx.send(RenderMsg::Chunk(esc));
                        let _ = render_tx.send(RenderMsg::Flush);
                    }
                    terminal.draw(|frame| ui::render(frame, &mut state))?;
                    dirty_render = false;
                    last_draw = tokio::time::Instant::now();
                }
            }
        }
        if let Some(task) = daemon_sse_task {
            task.abort();
        }
        set_active_daemon(None);
        if let Some(client) = daemon_client {
            client.shutdown_if_idle().await;
        }
        state.services.stop_all_sync();
        state.mcp.shutdown_all().await;
    }

    if let Some((exe, tag, relaunch_args)) = relaunch_after_exit {
        println!("Updated g-code to {tag}. Restarting...");
        let code = relaunch_and_wait(&exe, &relaunch_args)?;
        std::process::exit(code);
    }

    Ok(())
}

fn apply_daemon_sync_event(state: &mut AppState, ev: ServerEvent, local_running: bool) {
    let matches_active = |sid: &str| {
        !sid.is_empty() && state.active_session_id.as_deref() == Some(sid)
    };
    match ev {
        ServerEvent::SessionStarted { id, .. } => {
            if !id.is_empty() && state.active_session_id.is_none() && state.is_streaming {
                state.active_session_id = Some(id);
            }
            if state.sessions_picker.open {
                state.open_session_picker();
            }
        }
        ServerEvent::UserMessage { session_id, prompt, .. } => {
            if !local_running && matches_active(&session_id) {
                let already_there = state
                    .entries
                    .last()
                    .is_some_and(|e| e.role == crate::app::ChatRole::User && e.content == prompt);
                if !already_there {
                    state.entries.push(crate::app::ChatEntry {
                        role: crate::app::ChatRole::User,
                        thinking: String::new(),
                        content: prompt,
                        tool_calls: Vec::new(),
                    });
                    state.status_notice = "Synced from G-HUB".into();
                }
                state.is_streaming = true;
            }
        }
        ServerEvent::ThinkingDelta { session_id, text } => {
            if !local_running && matches_active(&session_id) {
                let needs_new = state
                    .entries
                    .last()
                    .is_none_or(|e| e.role != crate::app::ChatRole::Assistant);
                if needs_new {
                    state.entries.push(crate::app::ChatEntry {
                        role: crate::app::ChatRole::Assistant,
                        thinking: String::new(),
                        content: String::new(),
                        tool_calls: Vec::new(),
                    });
                }
                if let Some(last) = state.entries.last_mut() {
                    last.thinking.push_str(&text);
                }
            }
        }
        ServerEvent::TextDelta { session_id, text } => {
            if !local_running && matches_active(&session_id) {
                let needs_new = state
                    .entries
                    .last()
                    .is_none_or(|e| e.role != crate::app::ChatRole::Assistant);
                if needs_new {
                    state.entries.push(crate::app::ChatEntry {
                        role: crate::app::ChatRole::Assistant,
                        thinking: String::new(),
                        content: String::new(),
                        tool_calls: Vec::new(),
                    });
                }
                if let Some(last) = state.entries.last_mut() {
                    last.content.push_str(&text);
                }
            }
        }
        ServerEvent::ToolStarted { session_id, id, name, target } => {
            if !local_running && matches_active(&session_id) {
                let needs_new = state
                    .entries
                    .last()
                    .is_none_or(|e| e.role != crate::app::ChatRole::Assistant);
                if needs_new {
                    state.entries.push(crate::app::ChatEntry {
                        role: crate::app::ChatRole::Assistant,
                        thinking: String::new(),
                        content: String::new(),
                        tool_calls: Vec::new(),
                    });
                }
                if let Some(last) = state.entries.last_mut() {
                    last.tool_calls.push(crate::app::ToolCallCard {
                        id,
                        name,
                        target,
                        status: crate::app::ToolCardStatus::Running,
                        summary: String::new(),
                        output: String::new(),
                        diff: None,
                        expanded: false,
                    });
                }
            }
        }
        ServerEvent::ToolFinished { session_id, id, summary, is_error, diff, .. } => {
            if !local_running
                && matches_active(&session_id)
                && let Some(last) = state.entries.last_mut()
                && let Some(card) = last.tool_calls.iter_mut().find(|c| c.id == id)
            {
                card.status = if is_error {
                    crate::app::ToolCardStatus::Error
                } else {
                    crate::app::ToolCardStatus::Done
                };
                card.summary = summary;
                card.diff = diff;
            }
        }
        ServerEvent::Completed { session_id, .. } => {
            if !local_running && matches_active(&session_id) {
                state.is_streaming = false;
                state.status_notice = "Ready".into();
            }
        }
        ServerEvent::Cancelled { session_id, .. } => {
            if !local_running && matches_active(&session_id) {
                state.is_streaming = false;
                state.status_notice = "Cancelled".into();
            }
        }
        ServerEvent::Failed { session_id, error } => {
            if !local_running && matches_active(&session_id) {
                state.is_streaming = false;
                state.status_notice = format!("Error: {error}");
            }
        }
        ServerEvent::SessionDeleted { session_id } => {
            if state.active_session_id.as_deref() == Some(session_id.as_str()) {
                state.clear_chat();
                state.status_notice = "Session deleted in another window".into();
            }
        }
        ServerEvent::ModelSwitched { profile, model, .. } => {
            if let Ok(cfg) = AppConfig::load_from_paths(&state.paths) {
                state.config = cfg;
            }
            if !local_running {
                state.active_profile = profile;
                state.active_model = model;
                state.status_notice = "Model synced".into();
            }
        }
        ServerEvent::SettingsUpdated => {
            if let Ok(cfg) = AppConfig::load_from_paths(&state.paths) {
                state.config = cfg;
            }
            if let Ok(auth) = AuthStore::load(&state.paths.auth_file()) {
                state.auth = auth;
            }
            state.refresh_after_config_change();
            state.status_notice = "Settings synced".into();
        }
        ServerEvent::StatusNotice { text } => {
            state.status_notice = text;
        }
        _ => {}
    }
}

async fn run_splash_intro(
    terminal: &mut Terminal<CrosstermBackend<ChannelStdout>>,
    term_rx: &mut mpsc::UnboundedReceiver<Event>,
    state: &AppState,
) -> Result<bool, io::Error> {
    let mut splash = SplashState::new(&state.active_profile, &state.active_model);
    if !state.setup.open {
        g_code_core::play_sound_for_event(&state.config.sound, g_code_core::SoundEvent::Startup);
    }
    let mut ticker = tokio::time::interval(Duration::from_millis(30));

    while !splash.is_done() {
        terminal.draw(|frame| splash.render(frame))?;

        tokio::select! {
            _ = ticker.tick() => {
                splash.tick();
            }
            maybe_ev = term_rx.recv() => {
                match maybe_ev {
                    Some(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                        let ctrl_c = key.modifiers.contains(KeyModifiers::CONTROL)
                            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'));
                        if ctrl_c {
                            return Ok(true);
                        }
                        splash.skip();
                    }
                    Some(Event::Mouse(m)) if matches!(m.kind, MouseEventKind::Down(_)) => {
                        splash.skip();
                    }
                    None => return Ok(true),
                    _ => {}
                }
            }
        }
    }

    Ok(false)
}

async fn recv_agent_event(active: &mut Option<ActiveAgent>) -> Option<AgentUiEvent> {
    match active {
        Some(agent) => agent.rx.recv().await,
        None => std::future::pending().await,
    }
}

fn cancel_active_agent(active: &mut Option<ActiveAgent>, state: &mut AppState) {
    let mut was_compaction = false;
    let had_local = active.is_some();
    if let Some(agent) = active.take() {
        was_compaction = agent.is_compaction;
        let _ = agent.cancel_tx.send(true);
    }
    if !had_local
        && let Some(daemon) = active_daemon()
    {
        let mut body = serde_json::json!({});
        if let Some(sid) = state.active_session_id.clone() {
            body["session_id"] = serde_json::Value::String(sid);
        }
        daemon.spawn_post("/v1/cancel", body);
    }
    if was_compaction {
        state.is_streaming = false;
        state.status_notice = "Ready".into();
        state.push_system_notice("Compaction cancelled.");
    } else {
        state.cancel_stream();
    }
}

async fn handle_terminal_event(
    event: Event,
    state: &mut AppState,
    active_agent: &mut Option<ActiveAgent>,
    http_pool: &HttpPool,
    catalog_tx: &mpsc::UnboundedSender<(String, Result<Vec<ModelInfo>, String>)>,
    key_test_tx: &mpsc::UnboundedSender<(String, Result<usize, String>)>,
    update_tx: &mpsc::UnboundedSender<UpdateEvent>,
    mcp_tx: &mpsc::UnboundedSender<Vec<McpServerSnapshot>>,
    gspace_tx: &mpsc::UnboundedSender<GSpaceEvent>,
) -> (bool, bool) {
    match event {
        Event::Key(key) => {
            if key.kind == KeyEventKind::Release {
                return (false, false);
            }
            let quit = handle_key_event(
                key,
                state,
                active_agent,
                http_pool,
                catalog_tx,
                key_test_tx,
                update_tx,
                mcp_tx,
                gspace_tx,
            )
            .await;
            (quit, !quit)
        }
        Event::Mouse(mouse) => match mouse.kind {
            MouseEventKind::ScrollUp => {
                if state.pending_approval.is_some() || state.usage_open {
                    return (false, false);
                }
                if state.release_notes.open {
                    state.release_notes.scroll_up(3);
                } else if state.help.open {
                    state.help.move_up();
                } else if state.setup.open {
                    if matches!(state.setup.mode, SetupMode::Browse) {
                        state.setup.move_up();
                    }
                } else if state.services_modal.open {
                    state.services_modal.move_up();
                } else if state.skills_modal.open {
                    state.skills_modal.move_up();
                } else if state.checkpoints_modal.open {
                    state.checkpoints_modal.move_up();
                } else if state.subagents_modal.open {
                    state.subagents_modal.scroll_detail_up(2);
                } else if state.mcp_modal.open {
                    state.mcp_modal.move_up();
                } else if state.sessions_picker.open {
                    state.sessions_picker.move_up();
                } else if state.picker.open {
                    match state.picker.focus {
                        PickerFocus::Providers => {
                            let profile = state.picker.prev_provider().to_string();
                            ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, false);
                        }
                        PickerFocus::Models => state.picker.move_up(),
                    }
                } else if !state.matching_commands().is_empty() {
                    state.move_command_up();
                } else if let Some((_, entry_idx, max_t_scroll)) = state
                    .hitboxes
                    .thinking_scroll_rects
                    .iter()
                    .find(|(rect, _, _)| {
                        rect.contains(ratatui::layout::Position::new(mouse.column, mouse.row))
                    })
                    .copied()
                {
                    let cur = state
                        .thinking_scrolls
                        .get(&entry_idx)
                        .copied()
                        .unwrap_or(max_t_scroll);
                    state
                        .thinking_scrolls
                        .insert(entry_idx, cur.saturating_sub(2));
                } else {
                    state.scroll_up(3);
                }
                (false, true)
            }
            MouseEventKind::ScrollDown => {
                if state.pending_approval.is_some() || state.usage_open {
                    return (false, false);
                }
                if state.release_notes.open {
                    state.release_notes.scroll_down(3);
                } else if state.help.open {
                    state.help.move_down();
                } else if state.setup.open {
                    if matches!(state.setup.mode, SetupMode::Browse) {
                        state.setup.move_down();
                    }
                } else if state.services_modal.open {
                    let count = state.services.snapshots().len();
                    state.services_modal.move_down(count);
                } else if state.skills_modal.open {
                    let count = state.skills.entries.len();
                    state.skills_modal.move_down(count);
                } else if state.checkpoints_modal.open {
                    state.checkpoints_modal.move_down(state.undo_stack.len());
                } else if state.subagents_modal.open {
                    state.subagents_modal.scroll_detail_down(2);
                } else if state.mcp_modal.open {
                    state.mcp_modal.move_down();
                } else if state.sessions_picker.open {
                    state.sessions_picker.move_down();
                } else if state.picker.open {
                    match state.picker.focus {
                        PickerFocus::Providers => {
                            let profile = state.picker.next_provider().to_string();
                            ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, false);
                        }
                        PickerFocus::Models => state.picker.move_down(),
                    }
                } else if !state.matching_commands().is_empty() {
                    state.move_command_down();
                } else if let Some((_, entry_idx, max_t_scroll)) = state
                    .hitboxes
                    .thinking_scroll_rects
                    .iter()
                    .find(|(rect, _, _)| {
                        rect.contains(ratatui::layout::Position::new(mouse.column, mouse.row))
                    })
                    .copied()
                {
                    let cur = state
                        .thinking_scrolls
                        .get(&entry_idx)
                        .copied()
                        .unwrap_or(max_t_scroll);
                    let next = cur.saturating_add(2).min(max_t_scroll);
                    if next >= max_t_scroll {
                        state.thinking_scrolls.remove(&entry_idx);
                    } else {
                        state.thinking_scrolls.insert(entry_idx, next);
                    }
                } else {
                    state.scroll_down(3);
                }
                (false, true)
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let any_modal = state.pending_approval.is_some()
                    || state.release_notes.open
                    || state.help.open
                    || state.setup.open
                    || state.services_modal.open
                    || state.skills_modal.open
                    || state.gspace_modal.open
                    || state.checkpoints_modal.open
                    || state.mcp_modal.open
                    || state.sessions_picker.open
                    || state.picker.open
                    || state.usage_open;
                if !any_modal && state.drag_composer_selection(mouse.column, mouse.row) {
                    (false, true)
                } else {
                    (false, false)
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                match state.handle_left_click(mouse.column, mouse.row) {
                    Some(ClickAction::Redraw) | Some(ClickAction::CyclePermissionMode) => {
                        (false, true)
                    }
                    Some(ClickAction::ApprovalAction(act)) => {
                        if state.resolve_pending_approval(act) {
                            cancel_active_agent(active_agent, state);
                        }
                        (false, true)
                    }
                    Some(ClickAction::CancelStream) => {
                        cancel_active_agent(active_agent, state);
                        (false, true)
                    }
                    Some(ClickAction::SubmitComposer) => {
                        match submit_and_start_agent(state, active_agent, http_pool).await {
                            SubmitOutcome::Quit => (true, false),
                            SubmitOutcome::OpenPicker(profile) => {
                                ensure_catalog_loaded(
                                    &profile, state, http_pool, catalog_tx, false,
                                );
                                (false, true)
                            }
                            SubmitOutcome::OpenMcp => {
                                let snaps = state.mcp.snapshots().await;
                                state.mcp_modal.open_with(snaps);
                                (false, true)
                            }
                            SubmitOutcome::CheckForUpdates => {
                                state.push_system_notice("Checking GitHub for newer releases...");
                                spawn_update_check(http_pool, update_tx, true);
                                (false, true)
                            }
                            SubmitOutcome::Handled => (false, true),
                        }
                    }
                    Some(ClickAction::OpenModelPicker(profile))
                    | Some(ClickAction::FetchCatalog(profile)) => {
                        ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, false);
                        (false, true)
                    }
                    Some(ClickAction::RefreshCatalog(profile)) => {
                        ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, true);
                        (false, true)
                    }
                    Some(ClickAction::RunCommand(cmd)) => {
                        if execute_menu_command(
                            cmd,
                            state,
                            active_agent,
                            http_pool,
                            catalog_tx,
                            key_test_tx,
                            update_tx,
                        )
                        .await
                        {
                            (true, false)
                        } else {
                            (false, true)
                        }
                    }
                    Some(ClickAction::SetupAction(action)) => {
                        run_setup_action(action, state, http_pool, catalog_tx, key_test_tx);
                        (false, true)
                    }
                    Some(ClickAction::ServiceAction(action)) => {
                        perform_service_modal_action(action, state).await;
                        (false, true)
                    }
                    Some(ClickAction::SkillsAction(action)) => {
                        perform_skills_modal_action(action, state);
                        (false, true)
                    }
                    Some(ClickAction::McpAction(action)) => {
                        perform_mcp_modal_action(action, state, mcp_tx).await;
                        (false, true)
                    }
                    Some(ClickAction::GSpaceInstall(idx)) => {
                        trigger_gspace_install(idx, state, http_pool, mcp_tx, gspace_tx);
                        (false, true)
                    }
                    Some(ClickAction::GSpaceUninstall(idx)) => {
                        trigger_gspace_uninstall(idx, state, gspace_tx);
                        (false, true)
                    }
                    Some(ClickAction::RemoveQueued(idx)) => {
                        state.queued_prompts.remove(idx);
                        (false, true)
                    }
                    Some(ClickAction::RollbackCheckpoint(stack_idx)) => {
                        state.rollback_to_checkpoint(stack_idx);
                        (false, true)
                    }
                    Some(ClickAction::ActivateSettingsRow(row_idx)) => {
                        let mut dirty = false;
                        match row_idx {
                            0 => {
                                state.config.max_steps = (state.config.max_steps + 5).min(200);
                                dirty = true;
                            }
                            1 => {
                                state.config.web_search.provider = settings_ui::cycle_search_provider(
                                    state.config.web_search.provider,
                                    true,
                                );
                                dirty = true;
                            }
                            2 => {
                                state.config.sound.enabled = !state.config.sound.enabled;
                                dirty = true;
                            }
                            3 => {
                                state.config.sound.startup = !state.config.sound.startup;
                                dirty = true;
                            }
                            4 => {
                                state.config.sound.complete = !state.config.sound.complete;
                                dirty = true;
                            }
                            5 => {
                                state.config.sound.error = !state.config.sound.error;
                                dirty = true;
                            }
                            6 => {
                                state.config.sound.permission = !state.config.sound.permission;
                                dirty = true;
                            }
                            7 => {
                                state.config.sound.tool = !state.config.sound.tool;
                                dirty = true;
                            }
                            8 => {
                                let def_profile = if !state.config.default_profile.trim().is_empty() {
                                    state.config.default_profile.clone()
                                } else {
                                    state
                                        .config
                                        .profiles
                                        .iter()
                                        .find(|(n, p)| {
                                            p.resolve_api_key_with_sources(n, &state.dotenv, &state.auth)
                                                .is_ok()
                                        })
                                        .or_else(|| state.config.profiles.iter().next())
                                        .map(|(n, _)| n.clone())
                                        .unwrap_or_default()
                                };
                                state.settings_open = false;
                                if !def_profile.is_empty() {
                                    state.open_default_model_picker(&def_profile, false);
                                    ensure_catalog_loaded(&def_profile, state, http_pool, catalog_tx, false);
                                }
                            }
                            9 => {
                                state.settings_open = false;
                                state.setup.open_with(&state.config, false);
                            }
                            10 => {
                                state.settings_open = false;
                                state.setup.open_with(&state.config, false);
                                state.setup.selected_idx = state.setup.providers.len() + 1;
                            }
                            11 => {
                                state.settings_open = false;
                                state.gspace_modal.open_modal();
                            }
                            _ => {}
                        }
                        if dirty {
                            let _ = state.config.save_to_path(&state.paths.config_file());
                        }
                        (false, true)
                    }
                    Some(ClickAction::SendQueuedNow(idx)) => {
                        if let Some(prompt) = state.queued_prompts.remove(idx) {
                            if state.is_streaming {
                                cancel_active_agent(active_agent, state);
                            }
                            state.composer.set(prompt);
                            match submit_and_start_agent(state, active_agent, http_pool).await {
                                SubmitOutcome::Quit => (true, false),
                                SubmitOutcome::OpenPicker(profile) => {
                                    ensure_catalog_loaded(
                                        &profile, state, http_pool, catalog_tx, false,
                                    );
                                    (false, true)
                                }
                                SubmitOutcome::OpenMcp => {
                                    let snaps = state.mcp.snapshots().await;
                                    state.mcp_modal.open_with(snaps);
                                    (false, true)
                                }
                                SubmitOutcome::CheckForUpdates => {
                                    state.push_system_notice(
                                        "Checking GitHub for newer releases...",
                                    );
                                    spawn_update_check(http_pool, update_tx, true);
                                    (false, true)
                                }
                                SubmitOutcome::Handled => (false, true),
                            }
                        } else {
                            (false, true)
                        }
                    }
                    None => (false, false),
                }
            }
            _ => (false, false),
        },
        Event::Paste(text) => {
            if text.is_empty() {
                try_paste_from_clipboard(state).await;
                (false, true)
            } else {
                let changed = handle_paste_text(&text, state);
                (false, changed)
            }
        }
        Event::Resize(_, _) => (false, true),
        _ => (false, false),
    }
}

async fn handle_key_event(
    key: KeyEvent,
    state: &mut AppState,
    active_agent: &mut Option<ActiveAgent>,
    http_pool: &HttpPool,
    catalog_tx: &mpsc::UnboundedSender<(String, Result<Vec<ModelInfo>, String>)>,
    key_test_tx: &mpsc::UnboundedSender<(String, Result<usize, String>)>,
    update_tx: &mpsc::UnboundedSender<UpdateEvent>,
    mcp_tx: &mpsc::UnboundedSender<Vec<McpServerSnapshot>>,
    gspace_tx: &mpsc::UnboundedSender<GSpaceEvent>,
) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

    if state.pending_approval.is_some() {
        if key.code == KeyCode::Esc
            || (ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')))
        {
            if state.resolve_pending_approval("approve_cancel") {
                cancel_active_agent(active_agent, state);
            }
            return false;
        }
        if let KeyCode::Char(ch) = key.code
            && !ctrl
            && let Some(action) = approval::approval_action_for_char(ch)
            && state.resolve_pending_approval(action)
        {
            cancel_active_agent(active_agent, state);
        }
        return false;
    }

    if state.release_notes.open {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => state.release_notes.close(),
            KeyCode::Up => state.release_notes.scroll_up(2),
            KeyCode::Down => state.release_notes.scroll_down(2),
            KeyCode::PageUp => state.release_notes.scroll_up(8),
            KeyCode::PageDown => state.release_notes.scroll_down(8),
            _ => {}
        }
        return false;
    }

    if (ctrl && matches!(key.code, KeyCode::Char('h') | KeyCode::Char('H')))
        || key.code == KeyCode::F(1)
    {
        let ctx = state.current_screen();
        state.help.toggle(ctx);
        return false;
    }

    if state.help.open {
        return handle_help_key(
            key,
            state,
            active_agent,
            http_pool,
            catalog_tx,
            key_test_tx,
            update_tx,
        )
        .await;
    }

    if state.setup.open {
        return handle_setup_key(key, ctrl, state, http_pool, catalog_tx, key_test_tx);
    }

    if state.services_modal.open {
        return handle_services_key(key, ctrl, state).await;
    }

    if state.skills_modal.open {
        return handle_skills_key(key, ctrl, state);
    }

    if state.checkpoints_modal.open {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => state.checkpoints_modal.close(),
            KeyCode::Up => state.checkpoints_modal.move_up(),
            KeyCode::Down => state.checkpoints_modal.move_down(state.undo_stack.len()),
            KeyCode::Enter => {
                if let Some(stack_idx) = state
                    .checkpoints_modal
                    .selected_stack_index(state.undo_stack.len())
                {
                    state.rollback_to_checkpoint(stack_idx);
                }
            }
            _ => {}
        }
        return false;
    }

    if state.gspace_modal.open {
        if state.gspace_modal.installing.is_some() {
            if !state.gspace_modal.is_installing_busy()
                && matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q'))
            {
                state.gspace_modal.installing = None;
            }
            return false;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => state.gspace_modal.close(),
            KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('K') => {
                state.gspace_modal.selected_idx =
                    state.gspace_modal.selected_idx.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('J') => {
                let max = gspace_ui::GSPACE_MODULES.len().saturating_sub(1);
                state.gspace_modal.selected_idx = (state.gspace_modal.selected_idx + 1).min(max);
            }
            KeyCode::Enter | KeyCode::Char('i') | KeyCode::Char('I') => {
                let idx = state.gspace_modal.selected_idx;
                trigger_gspace_install(idx, state, http_pool, mcp_tx, gspace_tx);
            }
            KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                let idx = state.gspace_modal.selected_idx;
                trigger_gspace_uninstall(idx, state, gspace_tx);
            }
            _ => {}
        }
        return false;
    }

    if state.subagents_modal.open {
        match key.code {
            KeyCode::Esc => state.subagents_modal.close(),
            KeyCode::Up => state.subagents_modal.move_up(),
            KeyCode::Down => state.subagents_modal.move_down(state.subagents.len()),
            KeyCode::Char('k') | KeyCode::Char('K') => state.subagents_modal.scroll_detail_up(2),
            KeyCode::Char('j') | KeyCode::Char('J') => state.subagents_modal.scroll_detail_down(2),
            _ => {}
        }
        return false;
    }
    if state.mcp_modal.open {
        return handle_mcp_key(key, ctrl, state, mcp_tx).await;
    }

    if state.sessions_picker.open {
        return handle_sessions_key(key, ctrl, state);
    }

    if state.picker.open {
        return handle_picker_key(key, ctrl, state, http_pool, catalog_tx);
    }

    if state.settings_open {
        let mut dirty = false;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => state.settings_open = false,
            KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('K') => {
                state.settings_selected = state.settings_selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('J') => {
                let max = settings_ui::SETTINGS_ROW_COUNT.saturating_sub(1);
                state.settings_selected = (state.settings_selected + 1).min(max);
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') | KeyCode::Enter => {
                let forward = !matches!(key.code, KeyCode::Left);
                match state.settings_selected {
                    0 => {
                        state.config.max_steps = if forward {
                            (state.config.max_steps + 5).min(200)
                        } else {
                            state.config.max_steps.saturating_sub(5).max(5)
                        };
                        dirty = true;
                    }
                    1 => {
                        state.config.web_search.provider = settings_ui::cycle_search_provider(
                            state.config.web_search.provider,
                            forward,
                        );
                        dirty = true;
                    }
                    2 => {
                        state.config.sound.enabled = !state.config.sound.enabled;
                        dirty = true;
                    }
                    3 => {
                        state.config.sound.startup = !state.config.sound.startup;
                        dirty = true;
                    }
                    4 => {
                        state.config.sound.complete = !state.config.sound.complete;
                        dirty = true;
                    }
                    5 => {
                        state.config.sound.error = !state.config.sound.error;
                        dirty = true;
                    }
                    6 => {
                        state.config.sound.permission = !state.config.sound.permission;
                        dirty = true;
                    }
                    7 => {
                        state.config.sound.tool = !state.config.sound.tool;
                        dirty = true;
                    }
                    8 => {
                        if matches!(key.code, KeyCode::Left | KeyCode::Right) {
                            return false;
                        }
                        let def_profile = if !state.config.default_profile.trim().is_empty() {
                            state.config.default_profile.clone()
                        } else {
                            state
                                .config
                                .profiles
                                .iter()
                                .find(|(n, p)| {
                                    p.resolve_api_key_with_sources(n, &state.dotenv, &state.auth)
                                        .is_ok()
                                })
                                .or_else(|| state.config.profiles.iter().next())
                                .map(|(n, _)| n.clone())
                                .unwrap_or_default()
                        };
                        state.settings_open = false;
                        if !def_profile.is_empty() {
                            state.open_default_model_picker(&def_profile, false);
                            ensure_catalog_loaded(&def_profile, state, http_pool, catalog_tx, false);
                        }
                    }
                    9 => {
                        if matches!(key.code, KeyCode::Left | KeyCode::Right) {
                            return false;
                        }
                        state.settings_open = false;
                        state.setup.open_with(&state.config, false);
                    }
                    10 => {
                        if matches!(key.code, KeyCode::Left | KeyCode::Right) {
                            return false;
                        }
                        state.settings_open = false;
                        state.setup.open_with(&state.config, false);
                        // Jump selection straight to the first Web Search API key row
                        state.setup.selected_idx = state.setup.providers.len() + 1;
                    }
                    11 => {
                        if matches!(key.code, KeyCode::Left | KeyCode::Right) {
                            return false;
                        }
                        state.settings_open = false;
                        state.gspace_modal.open_modal();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if dirty {
            let _ = state.config.save_to_path(&state.paths.config_file());
        }
        return false;
    }

    if state.usage_open {
        if matches!(key.code, KeyCode::Esc | KeyCode::Enter)
            || (ctrl && matches!(key.code, KeyCode::Char('u') | KeyCode::Char('U')))
        {
            state.usage_open = false;
        }
        return false;
    }

    if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
        if state.is_streaming {
            cancel_active_agent(active_agent, state);
            return false;
        }
        return true;
    }
    if ctrl && matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D')) {
        return true;
    }
    if ctrl && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T')) {
        state.toggle_thinking();
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('u') | KeyCode::Char('U')) {
        state.usage_open = !state.usage_open;
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('p') | KeyCode::Char('P')) {
        if state.is_streaming {
            // Mirror `/secret` while streaming: queue the toggle so it runs
            // after the stream finishes instead of clearing the in-flight reply.
            state.queued_prompts.push_back("/secret".into());
            state.status_notice = format!(
                "Queued ({} pending · F2 / Ctrl+Enter force-sends)",
                state.queued_prompts.len()
            );
        } else {
            state.toggle_secret_mode();
        }
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('l') | KeyCode::Char('L')) {
        if !state.is_streaming {
            state.clear_chat();
        }
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) {
        if !state.is_streaming {
            state.open_session_picker();
        }
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('m') | KeyCode::Char('M')) {
        if !state.is_streaming {
            let profile = state.active_profile.clone();
            state.open_model_picker(&profile, "");
            let resolved = state.picker.active_provider().to_string();
            if !resolved.is_empty() {
                ensure_catalog_loaded(&resolved, state, http_pool, catalog_tx, false);
            }
        }
        return false;
    }
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if ((ctrl || alt) && matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V')))
        || key.code == KeyCode::Char('\x16')
    {
        try_paste_from_clipboard(state).await;
        return false;
    }

    match key.code {
        KeyCode::Esc => {
            if state.is_streaming {
                cancel_active_agent(active_agent, state);
            }
        }
        KeyCode::Tab => state.autocomplete_command(),
        KeyCode::F(2)
            if state.is_streaming && !state.composer.text.trim().is_empty() =>
        {
            if let Some(agent) = active_agent.take() {
                let _ = agent.cancel_tx.send(true);
            }
            state.cancel_stream();
            state.status_notice = "Force-sending prompt…".into();
            let _ = submit_and_start_agent(state, active_agent, http_pool).await;
        }
        KeyCode::Enter
            if key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL)
                && state.is_streaming
                && !state.composer.text.trim().is_empty() =>
        {
            if let Some(agent) = active_agent.take() {
                let _ = agent.cancel_tx.send(true);
            }
            state.cancel_stream();
            state.status_notice = "Force-sending prompt…".into();
            let _ = submit_and_start_agent(state, active_agent, http_pool).await;
        }
        KeyCode::Enter if !key.modifiers.intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) => {
            match submit_and_start_agent(state, active_agent, http_pool).await {
                SubmitOutcome::Quit => return true,
                SubmitOutcome::OpenPicker(profile) => {
                    ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, false);
                }
                SubmitOutcome::OpenMcp => {
                    let snaps = state.mcp.snapshots().await;
                    state.mcp_modal.open_with(snaps);
                }
                SubmitOutcome::CheckForUpdates => {
                    state.push_system_notice("Checking GitHub for newer releases...");
                    spawn_update_check(http_pool, update_tx, true);
                }
                SubmitOutcome::Handled => {}
            }
        }
        KeyCode::Enter => {
            if state.composer.handle_key(KeyCode::Char(' '), KeyModifiers::NONE) {
                state.clamp_command_selection();
            }
        }
        KeyCode::PageUp => state.scroll_up(10),
        KeyCode::PageDown => state.scroll_down(10),
        KeyCode::Up => {
            if !state.matching_commands().is_empty() {
                state.move_command_up();
            } else if state.composer.text.is_empty() || state.history_cursor.is_some() {
                if !state.recall_history_prev() {
                    state.scroll_up(2);
                }
            } else {
                state.scroll_up(2);
            }
        }
        KeyCode::Down => {
            if !state.matching_commands().is_empty() {
                state.move_command_down();
            } else if state.history_cursor.is_some() {
                state.recall_history_next();
            } else {
                state.scroll_down(2);
            }
        }
        KeyCode::Backspace => {
            if state.composer.text.is_empty() && !state.pending_images.is_empty() {
                state.remove_pending_image(state.pending_images.len() - 1);
            } else if state.composer.handle_key(KeyCode::Backspace, key.modifiers) {
                state.clamp_command_selection();
            }
        }
        code => {
            if state.composer.handle_key(code, key.modifiers) {
                state.clamp_command_selection();
            }
        }
    }

    false
}

async fn handle_help_key(
    key: KeyEvent,
    state: &mut AppState,
    active_agent: &mut Option<ActiveAgent>,
    http_pool: &HttpPool,
    catalog_tx: &mpsc::UnboundedSender<(String, Result<Vec<ModelInfo>, String>)>,
    key_test_tx: &mpsc::UnboundedSender<(String, Result<usize, String>)>,
    update_tx: &mpsc::UnboundedSender<UpdateEvent>,
) -> bool {
    match key.code {
        KeyCode::Esc => state.help.close(),
        KeyCode::Up => state.help.move_up(),
        KeyCode::Down => state.help.move_down(),
        KeyCode::Enter => {
            if let Some(cmd) = state.help.selected_command() {
                state.help.close();
                return execute_menu_command(
                    cmd,
                    state,
                    active_agent,
                    http_pool,
                    catalog_tx,
                    key_test_tx,
                    update_tx,
                )
                .await;
            } else {
                state.help.close();
            }
        }
        _ => {}
    }
    false
}

async fn execute_menu_command(
    cmd: &str,
    state: &mut AppState,
    active_agent: &mut Option<ActiveAgent>,
    http_pool: &HttpPool,
    catalog_tx: &mpsc::UnboundedSender<(String, Result<Vec<ModelInfo>, String>)>,
    key_test_tx: &mpsc::UnboundedSender<(String, Result<usize, String>)>,
    update_tx: &mpsc::UnboundedSender<UpdateEvent>,
) -> bool {
    match cmd {
        "picker:focus" => {
            state.picker.toggle_focus();
            false
        }
        "picker:next_provider" => {
            let profile = state.picker.next_provider().to_string();
            ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, false);
            false
        }
        "picker:setup" => {
            state.picker.close();
            state.setup.open_with(&state.config, false);
            false
        }
        "picker:use" => {
            state.confirm_picker_selection();
            false
        }
        "picker:set_default" => {
            if let Some((profile_name, model_id)) = state.picker.selected_target() {
                let return_to_setup = state.picker.return_to_setup;
                state.picker.close();
                state.apply_default_model_selection(&profile_name, model_id, return_to_setup);
            }
            false
        }
        "picker:free" => {
            state.picker.toggle_free_only();
            false
        }
        "picker:refresh" => {
            let profile = state.picker.active_provider().to_string();
            ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, true);
            false
        }
        "picker:close" => {
            state.close_picker();
            false
        }
        "sess:cwd" => {
            state.sessions_picker.toggle_cwd_only();
            false
        }
        "sess:resume" => {
            if let Some(id) = state.sessions_picker.selected_session_id() {
                state.sessions_picker.close();
                state.resume_session(&id);
            }
            false
        }
        "sess:delete" => {
            state.delete_selected_session();
            false
        }
        "sess:new" => {
            state.sessions_picker.close();
            state.clear_chat();
            false
        }
        "sess:close" => {
            state.sessions_picker.close();
            false
        }
        "setup:edit" => {
            run_setup_action("setup_edit", state, http_pool, catalog_tx, key_test_tx);
            false
        }
        "setup:test" => {
            run_setup_action("setup_test", state, http_pool, catalog_tx, key_test_tx);
            false
        }
        "setup:default" => {
            run_setup_action("setup_default", state, http_pool, catalog_tx, key_test_tx);
            false
        }
        "setup:import" => {
            run_setup_action("setup_import", state, http_pool, catalog_tx, key_test_tx);
            false
        }
        "setup:save" => {
            run_setup_action("setup_save", state, http_pool, catalog_tx, key_test_tx);
            false
        }
        slash => {
            state.composer.set(slash);
            match submit_and_start_agent(state, active_agent, http_pool).await {
                SubmitOutcome::Quit => true,
                SubmitOutcome::OpenPicker(profile) => {
                    ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, false);
                    false
                }
                SubmitOutcome::OpenMcp => {
                    let snaps = state.mcp.snapshots().await;
                    state.mcp_modal.open_with(snaps);
                    false
                }
                SubmitOutcome::CheckForUpdates => {
                    state.push_system_notice("Checking GitHub for newer releases...");
                    spawn_update_check(http_pool, update_tx, true);
                    false
                }
                SubmitOutcome::Handled => false,
            }
        }
    }
}

enum SubmitOutcome {
    Quit,
    OpenPicker(String),
    OpenMcp,
    CheckForUpdates,
    Handled,
}

async fn submit_and_start_agent(
    state: &mut AppState,
    active_agent: &mut Option<ActiveAgent>,
    http_pool: &HttpPool,
) -> SubmitOutcome {
    match state.submit_input() {
        Some(SubmitAction::Quit) => SubmitOutcome::Quit,
        Some(SubmitAction::OpenModelPicker { profile }) => SubmitOutcome::OpenPicker(profile),
        Some(SubmitAction::OpenMcp) => SubmitOutcome::OpenMcp,
        Some(SubmitAction::OpenSetup) => SubmitOutcome::Handled,
        Some(SubmitAction::CheckForUpdates) => SubmitOutcome::CheckForUpdates,
        Some(SubmitAction::Compact {
            profile_name,
            profile,
            api_key,
            model,
            cwd: _,
            system_prompt,
            history,
            focus,
        }) => {
            let provider: Arc<dyn g_code_core::LlmProvider> =
                Arc::from(build_provider(profile_name, http_pool, profile, api_key));
            let (tx, rx) = mpsc::unbounded_channel();
            let (cancel_tx, cancel_rx) = watch::channel(false);
            state.is_streaming = true;
            state.tick_count = 0;
            state.status_notice = "Compacting context...".into();
            tokio::spawn(async move {
                match compact_messages_with_provider(
                    provider.as_ref(),
                    &model,
                    Some(&system_prompt),
                    &history,
                    focus.as_deref(),
                    COMPACT_KEEP_RECENT_MESSAGES,
                    &cancel_rx,
                )
                .await
                {
                    Ok(outcome) => {
                        let kept_count = outcome.compacted_messages.len().saturating_sub(1);
                        let _ = tx.send(AgentUiEvent::ContextCompacted {
                            summary: outcome.summary,
                            compacted_messages: outcome.compacted_messages,
                            dropped_count: outcome.dropped_count,
                            kept_count,
                        });
                        let _ = tx.send(AgentUiEvent::Completed {
                            stop_reason: StopReason::EndTurn,
                            steps: 1,
                        });
                    }
                    Err(err) if *cancel_rx.borrow() => {
                        let _ = err;
                        let _ = tx.send(AgentUiEvent::Cancelled { steps: 0 });
                    }
                    Err(err) => {
                        let _ = tx.send(AgentUiEvent::Failed(err));
                    }
                }
            });
            *active_agent = Some(ActiveAgent {
                rx,
                cancel_tx,
                is_compaction: true,
            });
            SubmitOutcome::Handled
        }
        Some(SubmitAction::StartAgent {
            profile_name,
            profile,
            api_key,
            model,
            cwd,
            system_prompt: fallback_prompt,
            history,
        }) => {
            if !state.secret_mode
                && let Some(daemon) = active_daemon()
            {
                let prompt_text = history
                    .last()
                    .map(|m| {
                        m.content
                            .iter()
                            .filter_map(|b| match b {
                                g_code_core::model::ContentBlock::Text { text } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                let mut body = serde_json::json!({
                    "prompt": prompt_text,
                    "mode": state.permission_mode.label(),
                    "chat_only": state.chat_mode,
                    "secret_mode": false,
                    "cwd": cwd.to_string_lossy().to_string(),
                    "profile": profile_name,
                    "model": model,
                });
                if let Some(sid) = state.active_session_id.clone() {
                    body["session_id"] = serde_json::Value::String(sid);
                }
                daemon.spawn_post("/v1/prompt", body);
                return SubmitOutcome::Handled;
            }
            let provider: Arc<dyn g_code_core::LlmProvider> =
                Arc::from(build_provider(profile_name, http_pool, profile, api_key));
            let (tx, rx) = mpsc::unbounded_channel();
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let policy = Arc::clone(&state.policy);
            let services = Arc::clone(&state.services);
            let mcp = Arc::clone(&state.mcp);
            let todos = state.todos.clone();
            let max_steps = state.config.max_steps;
            let chat_only = state.chat_mode;
            let hooks = state.config.hooks.clone();
            let config_dir = state.paths.config_dir.clone();
            let skills_dir = state.paths.skills_dir();
            let web_search = WebSearchConfig::resolve_with_settings(
                &state.config.web_search,
                &state.dotenv,
                &state.auth,
            );
            let pool = http_pool.clone();
            tokio::spawn(async move {
                let cwd_for_prompt = cwd.clone();
                let cfg_for_prompt = config_dir.clone();
                let skills_for_prompt = skills_dir.clone();
                let prompt = tokio::task::spawn_blocking(move || {
                    let global_md = load_global_instructions(&cfg_for_prompt);
                    let skills =
                        SkillCatalog::discover(&cwd_for_prompt, Some(&skills_for_prompt));
                    build_agent_system_prompt_with_extras(
                        &cwd_for_prompt,
                        global_md.as_deref(),
                        skills.format_system_prompt_xml().as_deref(),
                    )
                })
                .await
                .unwrap_or(fallback_prompt);
                let deferred_tools = mcp.deferred_tools().await;
                let mut config = AgentConfig::new(model, prompt);
                config.max_steps = max_steps;
                config.chat_only = chat_only;
                config.hooks = hooks;
                config.global_skills_dir = Some(skills_dir);
                config.deferred_tools = deferred_tools;
                config.mcp_manager = Some(mcp);
                config.http_pool = Some(pool);
                config.web_search = web_search;
                config.todos = todos;
                run_agent_loop(
                    provider, cwd, config, history, policy, services, tx, cancel_rx,
                )
                .await;
            });
            *active_agent = Some(ActiveAgent {
                rx,
                cancel_tx,
                is_compaction: false,
            });
            SubmitOutcome::Handled
        }
        None => SubmitOutcome::Handled,
    }
}

fn handle_picker_key(
    key: KeyEvent,
    ctrl: bool,
    state: &mut AppState,
    http_pool: &HttpPool,
    catalog_tx: &mpsc::UnboundedSender<(String, Result<Vec<ModelInfo>, String>)>,
) -> bool {
    if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
        state.picker.close();
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('a') | KeyCode::Char('A')) {
        state.picker.close();
        state.setup.open_with(&state.config, false);
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Left | KeyCode::Right) {
        state.picker.toggle_focus();
        return false;
    }
    if ctrl && key.code == KeyCode::Up {
        let profile = state.picker.prev_provider().to_string();
        ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, false);
        return false;
    }
    if ctrl && key.code == KeyCode::Down {
        let profile = state.picker.next_provider().to_string();
        ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, false);
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('f') | KeyCode::Char('F')) {
        state.picker.toggle_free_only();
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('r') | KeyCode::Char('R')) {
        let profile = state.picker.active_provider().to_string();
        ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, true);
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D')) {
        if let Some((profile_name, model_id)) = state.picker.selected_target() {
            let return_to_setup = state.picker.return_to_setup;
            state.picker.close();
            state.apply_default_model_selection(&profile_name, model_id, return_to_setup);
        }
        return false;
    }

    match key.code {
        KeyCode::Esc => state.close_picker(),
        KeyCode::Tab | KeyCode::BackTab => state.picker.toggle_focus(),
        KeyCode::Up => match state.picker.focus {
            PickerFocus::Providers => {
                let profile = state.picker.prev_provider().to_string();
                ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, false);
            }
            PickerFocus::Models => state.picker.move_up(),
        },
        KeyCode::Down => match state.picker.focus {
            PickerFocus::Providers => {
                let profile = state.picker.next_provider().to_string();
                ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, false);
            }
            PickerFocus::Models => state.picker.move_down(),
        },
        KeyCode::Enter => match state.picker.focus {
            PickerFocus::Providers => {
                let profile = state.picker.active_provider().to_string();
                ensure_catalog_loaded(&profile, state, http_pool, catalog_tx, false);
                state.picker.focus = PickerFocus::Models;
            }
            PickerFocus::Models => {
                state.confirm_picker_selection();
            }
        },
        code => match state.picker.focus {
            PickerFocus::Providers => {
                if state.picker.provider_search.handle_key(code, key.modifiers) {
                    if let Some(first) = state.picker.filtered_providers().first().copied() {
                        let first = first.to_string();
                        state.picker.select_provider(&first);
                        ensure_catalog_loaded(&first, state, http_pool, catalog_tx, false);
                    }
                }
            }
            PickerFocus::Models => {
                if state.picker.search.handle_key(code, key.modifiers) {
                    state.picker.selected_idx = 0;
                }
            }
        },
    }
    false
}

fn handle_sessions_key(key: KeyEvent, ctrl: bool, state: &mut AppState) -> bool {
    if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
        state.sessions_picker.close();
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('f') | KeyCode::Char('F')) {
        state.sessions_picker.toggle_cwd_only();
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('n') | KeyCode::Char('N')) {
        state.sessions_picker.close();
        state.clear_chat();
        return false;
    }

    match key.code {
        KeyCode::Esc => state.sessions_picker.close(),
        KeyCode::Up => state.sessions_picker.move_up(),
        KeyCode::Down => state.sessions_picker.move_down(),
        KeyCode::Delete => state.delete_selected_session(),
        KeyCode::Enter => {
            if let Some(id) = state.sessions_picker.selected_session_id() {
                state.sessions_picker.close();
                state.resume_session(&id);
            }
        }
        KeyCode::Backspace => {
            if state.sessions_picker.search.handle_key(KeyCode::Backspace, key.modifiers) {
                state.sessions_picker.selected_idx = 0;
            }
        }
        code => {
            if state.sessions_picker.search.handle_key(code, key.modifiers) {
                state.sessions_picker.selected_idx = 0;
            }
        }
    }
    false
}

fn spawn_mcp_configure(
    state: &AppState,
    mcp_tx: &mpsc::UnboundedSender<Vec<McpServerSnapshot>>,
) {
    let mcp = Arc::clone(&state.mcp);
    let cwd = PathBuf::from(&state.current_cwd);
    let config = state.config.clone();
    let dotenv = state.dotenv.clone();
    let trust = state.mcp_trust.clone();
    let tx = mcp_tx.clone();
    tokio::spawn(async move {
        mcp.configure_and_connect(&cwd, &config, &dotenv, &trust)
            .await;
        let _ = tx.send(mcp.snapshots().await);
    });
}

async fn handle_mcp_key(
    key: KeyEvent,
    ctrl: bool,
    state: &mut AppState,
    mcp_tx: &mpsc::UnboundedSender<Vec<McpServerSnapshot>>,
) -> bool {
    if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
        state.mcp_modal.close();
        return false;
    }
    if state.mcp_modal.preset_picker_open {
        match key.code {
            KeyCode::Esc => state.mcp_modal.preset_picker_open = false,
            KeyCode::Up => state.mcp_modal.move_up(),
            KeyCode::Down => state.mcp_modal.move_down(),
            KeyCode::Enter => {
                perform_mcp_modal_action("mcp:add_preset", state, mcp_tx).await;
            }
            _ => {}
        }
        return false;
    }
    match key.code {
        KeyCode::Esc => state.mcp_modal.close(),
        KeyCode::Up => state.mcp_modal.move_up(),
        KeyCode::Down => state.mcp_modal.move_down(),
        KeyCode::Char('b') | KeyCode::Char('B') => {
            perform_mcp_modal_action("mcp:presets", state, mcp_tx).await;
        }
        KeyCode::Char('t') | KeyCode::Char('T') => {
            perform_mcp_modal_action("mcp:trust", state, mcp_tx).await;
        }
        KeyCode::Char('r') | KeyCode::Char('R') => {
            perform_mcp_modal_action("mcp:reconnect", state, mcp_tx).await;
        }
        KeyCode::Char('a') | KeyCode::Char('A') => {
            perform_mcp_modal_action("mcp:reload", state, mcp_tx).await;
        }
        _ => {}
    }
    false
}

async fn perform_mcp_modal_action(
    action: &str,
    state: &mut AppState,
    mcp_tx: &mpsc::UnboundedSender<Vec<McpServerSnapshot>>,
) {
    let cwd = PathBuf::from(&state.current_cwd);
    match action {
        "mcp:trust" => {
            let mcp = Arc::clone(&state.mcp);
            let dotenv = state.dotenv.clone();
            let trust_path = state.paths.trusted_mcp_file();
            let ws = g_code_core::load_workspace_mcp_servers(&cwd);
            state.mcp_trust.trust_workspace_servers(&cwd, &ws);
            let mut trust_clone = state.mcp_trust.clone();
            let tx = mcp_tx.clone();
            state.mcp_modal.status_line = "Trusting & connecting workspace servers...".into();
            tokio::spawn(async move {
                let _ = mcp
                    .trust_and_connect_workspace(&cwd, &dotenv, &mut trust_clone, &trust_path)
                    .await;
                let _ = tx.send(mcp.snapshots().await);
            });
        }
        "mcp:reconnect" => {
            if let Some(name) = state.mcp_modal.selected_server_name().map(str::to_string) {
                let mcp = Arc::clone(&state.mcp);
                let dotenv = state.dotenv.clone();
                let trust = state.mcp_trust.clone();
                let tx = mcp_tx.clone();
                state.mcp_modal.status_line = format!("Reconnecting `{name}`...");
                tokio::spawn(async move {
                    let _ = mcp.reconnect_server(&name, &cwd, &dotenv, &trust).await;
                    let _ = tx.send(mcp.snapshots().await);
                });
            }
        }
        "mcp:presets" => {
            state.mcp_modal.refresh_presets();
            state.mcp_modal.preset_picker_open = true;
            state.mcp_modal.status_line = "Select a browser MCP preset and press Enter.".into();
        }
        "mcp:presets_back" => {
            state.mcp_modal.preset_picker_open = false;
            state.mcp_modal.status_line.clear();
        }
        "mcp:add_preset" => {
            if let Some((preset, ready)) = state
                .mcp_modal
                .selected_preset()
                .map(|(p, r)| (p.clone(), r))
            {
                state
                    .config
                    .mcp
                    .servers
                    .insert(preset.id.to_string(), preset.server_config);
                let cfg_path = state.paths.config_file();
                if let Err(err) = state.config.save_to_path(&cfg_path) {
                    state.mcp_modal.status_line = format!("Failed saving config.toml: {err}");
                } else {
                    state.mcp_modal.preset_picker_open = false;
                    state.mcp_modal.status_line = if ready {
                        format!("Saved `{}` to config.toml — connecting...", preset.id)
                    } else {
                        format!("Saved `{}` ({})", preset.id, preset.install_hint)
                    };
                    spawn_mcp_configure(state, mcp_tx);
                }
            }
        }
        "mcp:reload" => {
            state.mcp_modal.status_line = "Reloading MCP servers...".into();
            spawn_mcp_configure(state, mcp_tx);
        }
        "mcp:close" => state.mcp_modal.close(),
        _ => {}
    }
}

#[cfg(windows)]
fn create_desktop_shortcut(name: &str, exe_path: &std::path::Path) -> bool {
    use std::os::windows::process::CommandExt;
    let safe_name = name.replace('\'', "''");
    let target = exe_path.to_string_lossy().replace('\'', "''");
    let work_dir = exe_path
        .parent()
        .map(|p| p.to_string_lossy().replace('\'', "''"))
        .unwrap_or_default();
    // Use [Environment]::GetFolderPath('Desktop') so OneDrive-redirected Desktops work properly.
    let script = format!(
        "$desk=[Environment]::GetFolderPath('Desktop');\
         $lnk=Join-Path $desk '{safe_name}.lnk';\
         $s=(New-Object -COM WScript.Shell).CreateShortcut($lnk);\
         $s.TargetPath='{target}';\
         $s.WorkingDirectory='{work_dir}';\
         $s.IconLocation='{target},0';\
         $s.Save()"
    );
    std::process::Command::new(g_code_core::sysbin::resolve("powershell"))
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(not(windows))]
fn create_desktop_shortcut(_name: &str, _exe_path: &std::path::Path) -> bool {
    false
}

#[cfg(windows)]
fn remove_desktop_shortcut(name: &str) {
    use std::os::windows::process::CommandExt;
    let safe_name = name.replace('\'', "''");
    let script = format!(
        "$lnk=Join-Path ([Environment]::GetFolderPath('Desktop')) '{safe_name}.lnk';\
         if (Test-Path $lnk) {{ Remove-Item $lnk -Force -ErrorAction SilentlyContinue }}"
    );
    let _ = std::process::Command::new(g_code_core::sysbin::resolve("powershell"))
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .status();
}

#[cfg(not(windows))]
fn remove_desktop_shortcut(_name: &str) {}

fn trigger_gspace_uninstall(
    module_idx: usize,
    state: &mut AppState,
    gspace_tx: &mpsc::UnboundedSender<GSpaceEvent>,
) {
    let Some(spec) = gspace_ui::GSPACE_MODULES.get(module_idx) else {
        return;
    };
    let dir = state.paths.gspace_module_dir(spec.name);
    let module_name = spec.name.to_string();
    let tx = gspace_tx.clone();
    state.push_system_notice(format!("Removing `{module_name}` from g-space..."));
    // Recursive directory deletes can be slow (AV scans, network disks) —
    // never block the UI thread on them.
    tokio::task::spawn_blocking(move || {
        let res = if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|err| err.to_string())
        } else {
            Ok(())
        };
        let _ = tx.send(GSpaceEvent::Uninstalled(module_name, res));
    });
}

fn enable_gmodule_mcp(
    module_name: &str,
    bin_path: &std::path::Path,
    state: &mut AppState,
    mcp_tx: &mpsc::UnboundedSender<Vec<McpServerSnapshot>>,
) -> Result<(), String> {
    if module_name == "g-hub" {
        let bin_owned = bin_path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let _ = create_desktop_shortcut("g-hub", &bin_owned);
        });
        state.push_system_notice(format!(
            "Installed `g-hub` desktop app ({}) and created Desktop shortcut.",
            bin_path.display()
        ));
        return Ok(());
    }
    state.config.mcp.servers.insert(
        module_name.to_string(),
        McpServerConfig {
            command: Some(bin_path.to_string_lossy().to_string()),
            args: vec![],
            ..McpServerConfig::default()
        },
    );
    let cfg_path = state.paths.config_file();
    if let Err(err) = state.config.save_to_path(&cfg_path) {
        let msg = format!("Installed `{module_name}` but failed saving config.toml: {err}");
        state.push_system_notice(&msg);
        return Err(msg);
    }
    state.push_system_notice(format!(
        "Installed & enabled `{module_name}` MCP server ({}).",
        bin_path.display()
    ));
    spawn_mcp_configure(state, mcp_tx);
    Ok(())
}

fn trigger_gspace_install(
    module_idx: usize,
    state: &mut AppState,
    http_pool: &HttpPool,
    mcp_tx: &mpsc::UnboundedSender<Vec<McpServerSnapshot>>,
    gspace_tx: &mpsc::UnboundedSender<GSpaceEvent>,
) {
    let Some(spec) = gspace_ui::GSPACE_MODULES.get(module_idx) else {
        return;
    };
    let bin = state.paths.gspace_module_bin(spec.name);
    if bin.exists() {
        if spec.name != "g-hub" && !state.config.mcp.servers.contains_key(spec.name) {
            let _ = enable_gmodule_mcp(spec.name, &bin, state, mcp_tx);
        } else if spec.name == "g-hub" {
            state.push_system_notice(format!(
                "`g-hub` is already installed at {}.",
                bin.display()
            ));
        }
        return;
    }
    state.gspace_modal.begin_install(module_idx, state.tick_count);
    let module_name = spec.name.to_string();
    let pool = http_pool.clone();
    let paths = state.paths.clone();
    let tx = gspace_tx.clone();
    tokio::spawn(async move {
        let tx_stage = tx.clone();
        let name_stage = module_name.clone();
        let res = install_gmodule_from_github(
            &pool,
            &paths,
            &module_name,
            Some(DEFAULT_RELEASE_REPO),
            move |stage| {
                let _ = tx_stage.send(GSpaceEvent::InstallStage(name_stage.clone(), stage));
            },
        )
        .await;
        match res {
            Ok(bin_path) => {
                let _ = tx.send(GSpaceEvent::InstallStage(
                    module_name.clone(),
                    GSpaceInstallStage::EnablingMcp,
                ));
                let _ = tx.send(GSpaceEvent::InstallStage(
                    module_name,
                    GSpaceInstallStage::Done { bin_path },
                ));
            }
            Err(err) => {
                let _ = tx.send(GSpaceEvent::InstallStage(
                    module_name,
                    GSpaceInstallStage::Failed(err),
                ));
            }
        }
    });
}

fn handle_skills_key(key: KeyEvent, ctrl: bool, state: &mut AppState) -> bool {
    if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
        state.skills_modal.close();
        return false;
    }
    match key.code {
        KeyCode::Esc => state.skills_modal.close(),
        KeyCode::Up => state.skills_modal.move_up(),
        KeyCode::Down => {
            let count = state.skills.entries.len();
            state.skills_modal.move_down(count);
        }
        KeyCode::Enter => perform_skills_modal_action("skills:use", state),
        KeyCode::Char('r') | KeyCode::Char('R') => perform_skills_modal_action("skills:refresh", state),
        _ => {}
    }
    false
}

fn perform_skills_modal_action(action: &str, state: &mut AppState) {
    match action {
        "skills:use" => {
            if let Some(name) = state.skills_modal.selected_name(&state.skills).map(str::to_string) {
                state.composer.set(format!("/{name} "));
                state.skills_modal.close();
            }
        }
        "skills:refresh" => {
            state.refresh_workspace_context();
            let count = state.skills.entries.len();
            state.skills_modal.clamp(count);
            state.skills_modal.status_line = format!("Refreshed ({count} skill(s))");
        }
        "skills:close" => state.skills_modal.close(),
        _ => {}
    }
}

async fn handle_services_key(key: KeyEvent, ctrl: bool, state: &mut AppState) -> bool {
    if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
        state.services_modal.close();
        return false;
    }

    match key.code {
        KeyCode::Esc => state.services_modal.close(),
        KeyCode::Up => state.services_modal.move_up(),
        KeyCode::Down => {
            let count = state.services.snapshots().len();
            state.services_modal.move_down(count);
        }
        KeyCode::Char('r') | KeyCode::Char('R') => {
            perform_service_modal_action("svc_restart", state).await;
        }
        KeyCode::Char('k') | KeyCode::Char('K') | KeyCode::Delete => {
            perform_service_modal_action("svc_stop", state).await;
        }
        _ => {}
    }
    false
}

async fn perform_service_modal_action(action: &str, state: &mut AppState) {
    let snapshots = state.services.snapshots();
    let Some(name) = state
        .services_modal
        .selected_name(&snapshots)
        .map(ToOwned::to_owned)
    else {
        return;
    };

    match action {
        "svc_stop" => match state.services.stop(&name).await {
            Ok(snap) => {
                state.services_modal.status_line = format!("Stopped `{}`", snap.name);
            }
            Err(err) => {
                state.services_modal.status_line = format!("Stop failed: {err}");
            }
        },
        "svc_restart" => match state.services.restart(&name, None, None, None, 2).await {
            Ok(outcome) => {
                state.services_modal.status_line = format!(
                    "Restarted `{}` ({})",
                    outcome.snapshot.name,
                    outcome.snapshot.status.label()
                );
            }
            Err(err) => {
                state.services_modal.status_line = format!("Restart failed: {err}");
            }
        },
        _ => {}
    }
}

fn handle_setup_key(
    key: KeyEvent,
    ctrl: bool,
    state: &mut AppState,
    http_pool: &HttpPool,
    catalog_tx: &mpsc::UnboundedSender<(String, Result<Vec<ModelInfo>, String>)>,
    key_test_tx: &mpsc::UnboundedSender<(String, Result<usize, String>)>,
) -> bool {
    if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
        run_setup_action("setup_save", state, http_pool, catalog_tx, key_test_tx);
        return false;
    }

    let in_browse = matches!(state.setup.mode, SetupMode::Browse);
    if in_browse {
        if ctrl && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T')) {
            run_setup_action("setup_test", state, http_pool, catalog_tx, key_test_tx);
            return false;
        }
        if ctrl && matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D')) {
            run_setup_action("setup_default", state, http_pool, catalog_tx, key_test_tx);
            return false;
        }
        if ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) {
            run_setup_action("setup_save", state, http_pool, catalog_tx, key_test_tx);
            return false;
        }
        if ctrl && matches!(key.code, KeyCode::Char('i') | KeyCode::Char('I')) {
            run_setup_action("setup_import", state, http_pool, catalog_tx, key_test_tx);
            return false;
        }

        match key.code {
            KeyCode::Esc => {
                run_setup_action("setup_save", state, http_pool, catalog_tx, key_test_tx);
            }
            KeyCode::Up => state.setup.move_up(),
            KeyCode::Down => state.setup.move_down(),
            KeyCode::Enter => {
                run_setup_action("setup_edit", state, http_pool, catalog_tx, key_test_tx);
            }
            _ => {}
        }
        return false;
    }

    match key.code {
        KeyCode::Esc => {
            run_setup_action("setup_back", state, http_pool, catalog_tx, key_test_tx);
        }
        KeyCode::Tab => {
            if let SetupMode::AddingCustom { field, .. } = &mut state.setup.mode {
                *field = field.next();
            }
        }
        KeyCode::Enter => {
            run_setup_action("setup_commit", state, http_pool, catalog_tx, key_test_tx);
        }
        code => match &mut state.setup.mode {
            SetupMode::EditingKey { input, .. } => {
                input.handle_key(code, key.modifiers);
            }
            SetupMode::AddingCustom {
                field,
                name,
                base_url,
                default_model,
                api_key,
            } => {
                let target = match field {
                    crate::setup::CustomField::Name => name,
                    crate::setup::CustomField::BaseUrl => base_url,
                    crate::setup::CustomField::DefaultModel => default_model,
                    crate::setup::CustomField::ApiKey => api_key,
                };
                target.handle_key(code, key.modifiers);
            }
            SetupMode::Browse => {}
        },
    }
    false
}

fn run_setup_action(
    action: &str,
    state: &mut AppState,
    http_pool: &HttpPool,
    catalog_tx: &mpsc::UnboundedSender<(String, Result<Vec<ModelInfo>, String>)>,
    key_test_tx: &mpsc::UnboundedSender<(String, Result<usize, String>)>,
) {
    match action {
        "setup_edit" => {
            let existing = state
                .setup
                .selected_key_target()
                .and_then(|p| state.auth.get_key(p))
                .map(ToOwned::to_owned);
            state.setup.begin_edit_selected(existing.as_deref());
        }
        "setup_back" => state.setup.mode = SetupMode::Browse,
        "setup_commit" => {
            let mode = std::mem::replace(&mut state.setup.mode, SetupMode::Browse);
            match mode {
                SetupMode::EditingKey { profile, input } => {
                    state.auth.set_key(&profile, input.text);
                    state.setup.status_line = format!("Updated key for '{profile}'.");
                    state.refresh_after_config_change();
                }
                SetupMode::AddingCustom {
                    name,
                    base_url,
                    default_model,
                    api_key,
                    ..
                } => {
                    let pname = name.text.trim().to_lowercase();
                    let url = base_url.text.trim().to_string();
                    let model = default_model.text.trim().to_string();
                    if pname.is_empty() || url.is_empty() || model.is_empty() {
                        state.setup.status_line =
                            "Provider ID, Base URL, and Default Model are required.".into();
                        state.setup.mode = SetupMode::AddingCustom {
                            field: crate::setup::CustomField::Name,
                            name,
                            base_url,
                            default_model,
                            api_key,
                        };
                        return;
                    }
                    state
                        .config
                        .upsert_custom_openai_profile(&pname, url, model);
                    if !api_key.text.trim().is_empty() {
                        state.auth.set_key(&pname, api_key.text);
                    }
                    state.refresh_after_config_change();
                    state.setup.status_line = format!("Added custom provider '{pname}'.");
                }
                SetupMode::Browse => {}
            }
        }
        "setup_default_current" => {
            let target = state
                .config
                .effective_default_profile(&state.dotenv, &state.auth);
            if let Some(name) = target {
                state.setup.open = false;
                state.open_default_model_picker(&name, true);
                ensure_catalog_loaded(&name, state, http_pool, catalog_tx, false);
            } else {
                state.setup.status_line =
                    "Add an API key for a provider first (Enter), then choose its default model."
                        .into();
            }
        }
        "setup_default" => {
            if let Some(name) = state.setup.selected_provider().map(ToOwned::to_owned) {
                if let Some(prof) = state.config.profiles.get(&name) {
                    if prof
                        .resolve_api_key_with_sources(&name, &state.dotenv, &state.auth)
                        .is_err()
                    {
                        state.setup.status_line = format!(
                            "Add an API key for '{name}' first (Enter), then choose its default model."
                        );
                    } else {
                        state.setup.open = false;
                        state.open_default_model_picker(&name, true);
                        ensure_catalog_loaded(&name, state, http_pool, catalog_tx, false);
                    }
                }
            } else if let Some(backend) = state.setup.selected_web_search().map(ToOwned::to_owned)
            {
                let target = WebSearchProvider::parse(&backend).unwrap_or_default();
                if state.config.web_search.provider == target {
                    state.config.web_search.provider = WebSearchProvider::Auto;
                    state.setup.status_line =
                        "Web search backend reset to `auto` (Ctrl+S to save).".into();
                } else {
                    state.config.web_search.provider = target;
                    state.setup.status_line = format!(
                        "Preferred web search backend set to `{backend}` (Ctrl+S to save)."
                    );
                }
            } else {
                state.setup.status_line =
                    "Highlight a provider or web search row first, then press Ctrl+D.".into();
            }
        }
        "setup_import" => {
            if let Some(opencode_path) = AppPaths::opencode_auth_file() {
                match state.auth.import_opencode_keys(&opencode_path) {
                    Ok(n) => {
                        state.refresh_after_config_change();
                        state.setup.status_line = format!("Imported {n} key(s) from OpenCode.");
                    }
                    Err(err) => {
                        state.setup.status_line = format!("Import failed: {err}");
                    }
                }
            }
        }
        "setup_test" => {
            if let Some(backend) = state.setup.selected_web_search().map(ToOwned::to_owned) {
                let Some((api_key, _)) = resolve_web_key_with_source(
                    &backend,
                    &state.config.web_search,
                    &state.dotenv,
                    &state.auth,
                ) else {
                    state.setup.set_test_result(
                        &backend,
                        Err(format!("No API key set for `{backend}`")),
                    );
                    return;
                };
                state.setup.set_testing(&backend);
                let pool = http_pool.clone();
                let tx = key_test_tx.clone();
                tokio::spawn(async move {
                    let res = test_search_provider_key(&pool, &backend, &api_key).await;
                    let _ = tx.send((backend, res));
                });
                return;
            }
            let Some(profile_name) = state.setup.selected_provider().map(ToOwned::to_owned) else {
                return;
            };
            let Some(profile) = state.config.profiles.get(&profile_name).cloned() else {
                return;
            };
            let api_key = match profile.resolve_api_key_with_sources(
                &profile_name,
                &state.dotenv,
                &state.auth,
            ) {
                Ok((k, _)) => k,
                Err(err) => {
                    state
                        .setup
                        .set_test_result(&profile_name, Err(err.to_string()));
                    return;
                }
            };
            state.setup.set_testing(&profile_name);
            let pool = http_pool.clone();
            let tx = key_test_tx.clone();
            tokio::spawn(async move {
                let res = list_provider_models(&profile_name, &pool, profile, api_key)
                    .await
                    .map(|m| m.len())
                    .map_err(|e| e.to_string());
                let _ = tx.send((profile_name, res));
            });
        }
        "setup_save" => {
            let cfg_res = state.config.save_to_path(&state.paths.config_file());
            let auth_res = state.auth.save(&state.paths.auth_file());
            state.refresh_after_config_change();
            match cfg_res.and(auth_res) {
                Ok(()) => {
                    let def_profile = state.config.default_profile.clone();
                    let def_has_key = !def_profile.trim().is_empty()
                        && state.config.profiles.get(&def_profile).is_some_and(|p| {
                            p.resolve_api_key_with_sources(&def_profile, &state.dotenv, &state.auth)
                                .is_ok()
                        });
                    state.setup.close();
                    if def_has_key {
                        state.status_notice = "Setup saved".into();
                    } else {
                        state.status_notice = "Saved — select a provider & press Ctrl+D to set default model".into();
                    }
                }
                Err(err) => {
                    state.setup.status_line = format!("Failed to save config/auth: {err}");
                }
            }
        }
        _ => {}
    }
}

fn ensure_catalog_loaded(
    profile_name: &str,
    state: &mut AppState,
    http_pool: &HttpPool,
    catalog_tx: &mpsc::UnboundedSender<(String, Result<Vec<ModelInfo>, String>)>,
    force: bool,
) {
    if !force && !state.picker.needs_fetch(profile_name) {
        return;
    }
    let Some(profile) = state.config.profiles.get(profile_name).cloned() else {
        state
            .picker
            .set_error(profile_name, format!("Unknown profile '{profile_name}'"));
        return;
    };

    let api_key =
        match profile.resolve_api_key_with_sources(profile_name, &state.dotenv, &state.auth) {
            Ok((key, _)) => key,
            Err(err) => {
                if profile.base_url.contains("openrouter.ai") {
                    String::new()
                } else {
                    state.picker.set_error(profile_name, err.to_string());
                    return;
                }
            }
        };

    state.picker.set_loading(profile_name);
    let pool = http_pool.clone();
    let name_owned = profile_name.to_string();
    let tx = catalog_tx.clone();

    tokio::spawn(async move {
        let result = list_provider_models(&name_owned, &pool, profile, api_key)
            .await
            .map_err(|e| e.to_string());
        let _ = tx.send((name_owned, result));
    });
}

fn spawn_gspace_auto_update(pool: &HttpPool, paths: AppPaths) {
    let pool = pool.clone();
    tokio::spawn(async move {
        let _ = g_code_core::auto_update_installed_gmodules(
            &pool,
            &paths,
            &["g-code-browser", "g-hub"],
            Some(DEFAULT_RELEASE_REPO),
        )
        .await;
    });
}

/// Reads the opt-in `auto_update_modules` top-level boolean from `config.toml`.
/// Defaults to `false`: g-space module auto-updates only run with explicit user
/// consent. (`AppConfig` in g-code-core has no such field yet, so the flag is
/// read straight from the file until core owns the setting.)
fn gspace_auto_updates_enabled(paths: &AppPaths) -> bool {
    let Ok(raw) = std::fs::read_to_string(paths.config_file()) else {
        return false;
    };
    raw.lines().any(|line| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            return false;
        }
        let Some((key, val)) = line.split_once('=') else {
            return false;
        };
        key.trim() == "auto_update_modules"
            && matches!(val.trim().trim_matches(['"', '\'']), "true" | "1" | "yes")
    })
}

fn spawn_update_check(
    http_pool: &HttpPool,
    update_tx: &mpsc::UnboundedSender<UpdateEvent>,
    manual: bool,
) {
    let pool = http_pool.clone();
    let tx = update_tx.clone();
    tokio::spawn(async move {
        let ev = match check_for_update(&pool, DEFAULT_RELEASE_REPO, version()).await {
            Ok(UpdateCheckResult::UpdateAvailable(release)) => {
                UpdateEvent::Found { release, manual }
            }
            Ok(UpdateCheckResult::UpToDate) => UpdateEvent::UpToDate { manual },
            Err(err) => UpdateEvent::CheckFailed { err, manual },
        };
        let _ = tx.send(ev);
    });
}

fn spawn_update_download(
    http_pool: &HttpPool,
    release: ReleaseInfo,
    update_tx: &mpsc::UnboundedSender<UpdateEvent>,
) {
    let pool = http_pool.clone();
    let tx = update_tx.clone();
    tokio::spawn(async move {
        let tmp_path = std::env::temp_dir().join(format!(
            "g-code-update-{}-{}",
            std::process::id(),
            release.asset_name
        ));
        let ev = match download_and_verify_release(&pool, &release, &tmp_path, version()).await {
            Ok(()) => UpdateEvent::Downloaded { release, tmp_path },
            Err(err) => {
                let _ = std::fs::remove_file(&tmp_path);
                UpdateEvent::DownloadFailed {
                    tag: release.tag_name,
                    err,
                }
            }
        };
        let _ = tx.send(ev);
    });
}

fn build_relaunch_args(state: &AppState) -> Vec<OsString> {
    let mut args = Vec::new();
    match state.permission_mode {
        PermissionMode::Ask => args.push(OsString::from("--ask")),
        PermissionMode::Yolo => args.push(OsString::from("--yolo")),
        PermissionMode::Auto => {}
    }
    if state.secret_mode {
        args.push(OsString::from("--secret"));
        if !state.active_profile.is_empty() && !state.active_model.is_empty() {
            args.push(OsString::from(format!(
                "{}:{}",
                state.active_profile, state.active_model
            )));
        }
        return args;
    }
    if state.setup.open {
        args.push(OsString::from("setup"));
        return args;
    }
    if let Some(ref id) = state.active_session_id {
        args.push(OsString::from("--resume"));
        args.push(OsString::from(id));
        return args;
    }
    if !state.active_profile.is_empty() && !state.active_model.is_empty() {
        args.push(OsString::from(format!(
            "{}:{}",
            state.active_profile, state.active_model
        )));
    }
    args
}

fn apply_downloaded_update_and_prepare_restart(
    state: &mut AppState,
    terminal: &mut Terminal<CrosstermBackend<ChannelStdout>>,
    release: ReleaseInfo,
    tmp_path: PathBuf,
    update_tx: &mpsc::UnboundedSender<UpdateEvent>,
) {
    let tag = release.tag_name.clone();
    state.status_notice = format!("Installing {tag} — restarting...");
    state.push_system_notice(format!("Installing {tag} — restarting g-code..."));
    let _ = terminal.draw(|frame| ui::render(frame, state));

    // The multi-megabyte copy (plus a short settle delay) runs on a blocking
    // thread; the UI stays responsive until the restart event arrives.
    let paths = state.paths.clone();
    let relaunch_args = build_relaunch_args(state);
    let tx = update_tx.clone();
    tokio::task::spawn_blocking(move || {
        let res = install_downloaded_binary(&tmp_path, &paths);
        let _ = std::fs::remove_file(&tmp_path);
        match res {
            Ok(exe) => {
                let _ = save_release_notes_after_update(
                    &paths.pending_release_notes_file(),
                    &paths.last_release_notes_file(),
                    version(),
                    &release,
                );
                // Give the terminal a beat to flush the notice before relaunching.
                std::thread::sleep(Duration::from_millis(450));
                let _ = tx.send(UpdateEvent::InstallReady {
                    exe,
                    tag,
                    relaunch_args,
                });
            }
            Err(err) => {
                let _ = tx.send(UpdateEvent::InstallFailed { tag, err: err.to_string() });
            }
        }
    });
}

fn sanitize_burst_event(
    event: &Event,
    remaining: &[Event],
    burst_chars: &mut usize,
    last_char_at: &mut Option<tokio::time::Instant>,
    now: tokio::time::Instant,
) -> Event {
    match event {
        Event::Key(key) if key.kind != KeyEventKind::Release => {
            if let KeyCode::Char(_) = key.code {
                if !key.modifiers.contains(KeyModifiers::CONTROL) {
                    if last_char_at
                        .is_some_and(|prev| now.saturating_duration_since(prev) <= Duration::from_millis(25))
                    {
                        *burst_chars = burst_chars.saturating_add(1);
                    } else {
                        *burst_chars = 1;
                    }
                    *last_char_at = Some(now);
                }
            } else if key.code == KeyCode::Enter {
                let has_more_paste_keys = remaining.iter().any(|ev| {
                    matches!(
                        ev,
                        Event::Key(k)
                            if k.kind != KeyEventKind::Release
                                && matches!(k.code, KeyCode::Char(_) | KeyCode::Enter)
                    ) || matches!(ev, Event::Paste(_))
                });
                let rapid_burst = *burst_chars >= 2
                    && last_char_at
                        .is_some_and(|prev| now.saturating_duration_since(prev) <= Duration::from_millis(10));
                // Only SHIFT counts as "modified": Alt+Enter and Ctrl+Enter are
                // force-send shortcuts while streaming and must pass through
                // untouched (see the KeyCode::Enter ALT|CONTROL arm).
                let modified = key.modifiers.intersects(KeyModifiers::SHIFT);
                if has_more_paste_keys || rapid_burst || modified {
                    *last_char_at = Some(now);
                    return Event::Key(KeyEvent::new_with_kind(
                        KeyCode::Char(' '),
                        KeyModifiers::NONE,
                        KeyEventKind::Press,
                    ));
                }
                *burst_chars = 0;
            }
            event.clone()
        }
        _ => event.clone(),
    }
}

async fn try_paste_from_clipboard(state: &mut AppState) {
    let idx = state.pending_images.len() + 1;
    enum ClipPayload {
        Image(Result<g_code_core::EncodedImage, String>),
        File(PathBuf),
        Text(String),
        Empty,
    }
    let payload = tokio::task::spawn_blocking(move || {
        #[cfg(target_os = "windows")]
        if let Some(files) = read_windows_clipboard_files() {
            if let Some(img_path) = files.iter().find(|p| p.is_file() && is_image_extension(p)) {
                return ClipPayload::File(img_path.clone());
            }
        }
        let Ok(mut cb) = arboard::Clipboard::new() else {
            return ClipPayload::Empty;
        };
        if let Ok(img) = cb.get_image() {
            let res = encode_rgba_clipboard(
                img.width,
                img.height,
                img.bytes.as_ref(),
                &format!("clipboard-{idx}.png"),
            );
            return ClipPayload::Image(res);
        }
        if let Ok(text) = cb.get_text() {
            return ClipPayload::Text(text);
        }
        ClipPayload::Empty
    })
    .await
    .unwrap_or(ClipPayload::Empty);

    match payload {
        ClipPayload::Image(Ok(encoded)) => match state.attach_image(encoded) {
            Ok(msg) => state.push_system_notice(msg),
            Err(err) => state.push_system_notice(err),
        },
        ClipPayload::Image(Err(err)) => {
            state.push_system_notice(format!("Clipboard image error: {err}"));
        }
        ClipPayload::File(path) => {
            let s = path.display().to_string();
            match state.attach_image_from_path(&s) {
                Ok(msg) => state.push_system_notice(msg),
                Err(err) => state.push_system_notice(format!("Clipboard file error: {err}")),
            }
        }
        ClipPayload::Text(text) => {
            let _ = handle_paste_text(&text, state);
        }
        ClipPayload::Empty => {
            state.status_notice =
                "Clipboard empty (use Alt+V in Windows Terminal, drag file, or /image)".into();
        }
    }
}

#[cfg(target_os = "windows")]
fn read_windows_clipboard_files() -> Option<Vec<PathBuf>> {
    const CF_HDROP: u32 = 15;
    unsafe extern "system" {
        fn OpenClipboard(hWndNewOwner: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn GetClipboardData(uFormat: u32) -> isize;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn DragQueryFileW(hDrop: isize, iFile: u32, lpszFile: *mut u16, cch: u32) -> u32;
    }

    unsafe {
        if OpenClipboard(0) == 0 {
            return None;
        }
        let mut out = None;
        let hdrop = GetClipboardData(CF_HDROP);
        if hdrop != 0 {
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
            let mut paths = Vec::new();
            for i in 0..count.min(8) {
                let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
                if len > 0
                    && let Some(cap) = len.checked_add(1)
                {
                    let mut buf = vec![0u16; cap as usize];
                    let got = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), cap);
                    if got > 0
                        && let Some(slice) = buf.get(..got as usize)
                    {
                        paths.push(PathBuf::from(String::from_utf16_lossy(slice)));
                    }
                }
            }
            if !paths.is_empty() {
                out = Some(paths);
            }
        }
        let _ = CloseClipboard();
        out
    }
}

fn handle_paste_text(raw: &str, state: &mut AppState) -> bool {
    if !state.setup.open
        && !state.picker.open
        && !state.sessions_picker.open
        && !state.help.open
        && !state.usage_open
        && !state.release_notes.open
    {
        let unquoted = unquote_dragged_path(raw);
        if !unquoted.is_empty() && !unquoted.contains('\n') && !unquoted.contains('\r') {
            let candidate = std::path::Path::new(unquoted);
            let full = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                std::path::Path::new(&state.current_cwd).join(candidate)
            };
            if full.is_file() && is_image_extension(&full) {
                match state.attach_image_from_path(unquoted) {
                    Ok(msg) => state.push_system_notice(msg),
                    Err(err) => state.push_system_notice(format!("Image attach error: {err}")),
                }
                return true;
            }
        }
    }

    let clean: String = raw
        .chars()
        .filter_map(|c| match c {
            '\r' | '\n' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    if clean.is_empty() || state.help.open || state.usage_open || state.release_notes.open {
        return false;
    }

    if state.setup.open {
        match &mut state.setup.mode {
            SetupMode::EditingKey { input, .. } => {
                input.insert_str(&clean);
                return true;
            }
            SetupMode::AddingCustom {
                field,
                name,
                base_url,
                default_model,
                api_key,
            } => {
                let target = match field {
                    crate::setup::CustomField::Name => name,
                    crate::setup::CustomField::BaseUrl => base_url,
                    crate::setup::CustomField::DefaultModel => default_model,
                    crate::setup::CustomField::ApiKey => api_key,
                };
                target.insert_str(&clean);
                return true;
            }
            SetupMode::Browse => return false,
        }
    }

    if state.sessions_picker.open {
        state.sessions_picker.search.insert_str(&clean);
        state.sessions_picker.selected_idx = 0;
        return true;
    }

    if state.picker.open {
        match state.picker.focus {
            PickerFocus::Providers => state.picker.provider_search.insert_str(&clean),
            PickerFocus::Models => state.picker.search.insert_str(&clean),
        }
        state.picker.selected_idx = 0;
        return true;
    }

    if !state.is_streaming {
        state.composer.insert_str(&clean);
        return true;
    }
    false
}

fn read_next_terminal_event() -> io::Result<Event> {
    #[cfg(target_os = "windows")]
    if let Some(ev) = win_input::try_read_surrogate_event() {
        return Ok(ev);
    }
    crossterm::event::read()
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
struct WinKeyEventRecord {
    b_key_down: i32,
    w_repeat_count: u16,
    w_virtual_key_code: u16,
    w_virtual_scan_code: u16,
    unicode_char: u16,
    dw_control_key_state: u32,
}

fn is_utf16_surrogate(u: u16) -> bool {
    (0xD800..=0xDFFF).contains(&u)
}

fn decode_windows_surrogate_records(records: &[WinKeyEventRecord]) -> String {
    let units: Vec<u16> = records
        .iter()
        .filter(|r| r.b_key_down != 0 && is_utf16_surrogate(r.unicode_char))
        .map(|r| r.unicode_char)
        .collect();
    std::char::decode_utf16(units)
        .filter_map(Result::ok)
        .collect()
}

#[cfg(target_os = "windows")]
mod win_input {
    use super::{WinKeyEventRecord, decode_windows_surrogate_records, is_utf16_surrogate};
    use crossterm::event::Event;
    use std::time::Duration;

    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const KEY_EVENT: u16 = 0x0001;
    const WAIT_OBJECT_0: u32 = 0;
    const INFINITE: u32 = 0xFFFF_FFFF;

    #[repr(C)]
    #[derive(Copy, Clone)]
    union WinInputUnion {
        key_event: WinKeyEventRecord,
        _padding: [u32; 4],
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct WinInputRecord {
        event_type: u16,
        event: WinInputUnion,
    }

    impl Default for WinInputRecord {
        fn default() -> Self {
            Self {
                event_type: 0,
                event: WinInputUnion { _padding: [0; 4] },
            }
        }
    }

    unsafe extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> isize;
        fn WaitForSingleObject(hHandle: isize, dwMilliseconds: u32) -> u32;
        fn PeekConsoleInputW(
            hConsoleInput: isize,
            lpBuffer: *mut WinInputRecord,
            nLength: u32,
            lpNumberOfEventsRead: *mut u32,
        ) -> i32;
        fn ReadConsoleInputW(
            hConsoleInput: isize,
            lpBuffer: *mut WinInputRecord,
            nLength: u32,
            lpNumberOfEventsRead: *mut u32,
        ) -> i32;
    }

    fn is_surrogate_record(rec: &WinInputRecord) -> bool {
        if rec.event_type != KEY_EVENT {
            return false;
        }
        let ke = unsafe { rec.event.key_event };
        is_utf16_surrogate(ke.unicode_char)
    }

    pub fn try_read_surrogate_event() -> Option<Event> {
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if handle == 0 || handle == -1 {
            return None;
        }

        loop {
            let wait = unsafe { WaitForSingleObject(handle, INFINITE) };
            if wait != WAIT_OBJECT_0 {
                return None;
            }

            let mut buf = [WinInputRecord::default(); 16];
            let mut peeked: u32 = 0;
            let ok = unsafe {
                PeekConsoleInputW(handle, buf.as_mut_ptr(), buf.len() as u32, &mut peeked)
            };
            if ok == 0 {
                return None;
            }
            if peeked == 0 {
                continue;
            }

            if !is_surrogate_record(&buf[0]) {
                return None;
            }

            // Allow SendInput a few milliseconds to enqueue the low surrogate half if needed.
            for _ in 0..8 {
                let run_len = buf[..peeked as usize]
                    .iter()
                    .take_while(|r| is_surrogate_record(r))
                    .count();
                let key_downs: Vec<u16> = buf[..run_len]
                    .iter()
                    .filter_map(|r| {
                        let ke = unsafe { r.event.key_event };
                        (ke.b_key_down != 0).then_some(ke.unicode_char)
                    })
                    .collect();
                let has_unpaired_high = key_downs
                    .last()
                    .is_some_and(|u| (0xD800..=0xDBFF).contains(u));
                if !has_unpaired_high {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
                peeked = 0;
                let ok2 = unsafe {
                    PeekConsoleInputW(handle, buf.as_mut_ptr(), buf.len() as u32, &mut peeked)
                };
                if ok2 == 0 || peeked == 0 {
                    break;
                }
            }

            let run_len = buf[..peeked as usize]
                .iter()
                .take_while(|r| is_surrogate_record(r))
                .count()
                .max(1);
            let mut consumed = vec![WinInputRecord::default(); run_len];
            let mut read_cnt: u32 = 0;
            let ok_read = unsafe {
                ReadConsoleInputW(handle, consumed.as_mut_ptr(), run_len as u32, &mut read_cnt)
            };
            if ok_read == 0 || read_cnt == 0 {
                return None;
            }

            let key_recs: Vec<WinKeyEventRecord> = consumed[..read_cnt as usize]
                .iter()
                .filter(|r| r.event_type == KEY_EVENT)
                .map(|r| unsafe { r.event.key_event })
                .collect();
            let decoded = decode_windows_surrogate_records(&key_recs);
            if !decoded.is_empty() {
                return Some(Event::Paste(decoded));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_windows_surrogate_pairs_ignoring_key_up_halves() {
        // Simulates Win+. emoji input for 🚀 (U+1F680 = D83D DE80) with interleaved KeyUp records.
        let records = [
            WinKeyEventRecord {
                b_key_down: 1,
                unicode_char: 0xD83D,
                ..Default::default()
            },
            WinKeyEventRecord {
                b_key_down: 0,
                unicode_char: 0xD83D,
                ..Default::default()
            },
            WinKeyEventRecord {
                b_key_down: 1,
                unicode_char: 0xDE80,
                ..Default::default()
            },
            WinKeyEventRecord {
                b_key_down: 0,
                unicode_char: 0xDE80,
                ..Default::default()
            },
        ];
        assert_eq!(decode_windows_surrogate_records(&records), "🚀");
    }

    #[test]
    fn paste_inserts_emojis_into_composer_and_search() {
        let cfg = AppConfig::default();
        let dotenv = BTreeMap::new();
        let auth = AuthStore::default();
        let mut state = AppState::new(
            cfg,
            dotenv,
            auth,
            AppPaths::detect(),
            r"C:\Github\g-code".into(),
            false,
            &TuiLaunchOptions::default(),
        );
        assert!(handle_paste_text("Hello 🚀\nRust!\x08", &mut state));
        assert_eq!(state.composer.text, "Hello 🚀 Rust!");

        state.open_model_picker("nvidia", "");
        assert!(handle_paste_text("✨", &mut state));
        assert_eq!(state.picker.search.text, "✨");
    }

    #[test]
    fn paste_burst_and_shift_enter_do_not_submit_prompt() {
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let trailing = [Event::Key(KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::NONE,
        ))];
        let mut burst = 0;
        let mut last = None;
        let now = tokio::time::Instant::now();

        // Enter followed by queued pasted chars converts to space instead of submitting.
        let sanitized = sanitize_burst_event(&enter, &trailing, &mut burst, &mut last, now);
        assert_eq!(
            sanitized,
            Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char(' '),
                KeyModifiers::NONE,
                KeyEventKind::Press,
            ))
        );

        // Shift+Enter also becomes space, whereas an isolated normal Enter passes through.
        let shift_enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        assert_ne!(
            sanitize_burst_event(&shift_enter, &[], &mut 0, &mut None, now),
            shift_enter
        );
        assert_eq!(
            sanitize_burst_event(&enter, &[], &mut 0, &mut None, now),
            enter
        );

        // Alt+Enter must pass through untouched so the Alt+Enter force-send arm
        // (submit while streaming) can actually fire.
        let alt_enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
        assert_eq!(
            sanitize_burst_event(&alt_enter, &[], &mut 0, &mut None, now),
            alt_enter
        );
    }

    #[test]
    fn relaunch_args_preserve_session_model_setup_or_secret_mode() {
        let cfg = AppConfig::default();
        let dotenv = BTreeMap::new();
        let auth = AuthStore::default();
        let mut state = AppState::new(
            cfg,
            dotenv,
            auth,
            AppPaths::detect(),
            r"C:\Github\g-code".into(),
            false,
            &TuiLaunchOptions::default(),
        );

        // Fresh chat preserves the active provider:model target. Fresh installs
        // keep the profile empty, so pin one explicitly for this check.
        state.active_profile = "nvidia".into();
        state.active_model = "nvidia/nemotron-3.5-super-vl-120b-a12b".into();
        assert_eq!(
            build_relaunch_args(&state),
            vec![OsString::from(format!(
                "{}:{}",
                state.active_profile, state.active_model
            ))]
        );

        // Active chat session resumes exact session ID
        state.active_session_id = Some("1797-abcd-01".into());
        assert_eq!(
            build_relaunch_args(&state),
            vec![OsString::from("--resume"), OsString::from("1797-abcd-01")]
        );

        // Setup wizard open reopens setup
        state.setup.open_with(&state.config, false);
        assert_eq!(build_relaunch_args(&state), vec![OsString::from("setup")]);
        state.setup.close();

        // Secret mode relaunches with --secret and active profile:model
        state.toggle_secret_mode();
        assert_eq!(
            build_relaunch_args(&state),
            vec![
                OsString::from("--secret"),
                OsString::from(format!("{}:{}", state.active_profile, state.active_model)),
            ]
        );
    }
}
