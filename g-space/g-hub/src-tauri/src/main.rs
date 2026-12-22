//! Thin decoupled Tauri v2 client for the `g-code serve` localhost HTTP + SSE daemon.
//!
//! Zero compile-time dependency on `g-code-core`: updates to `g-code.exe` take effect
//! automatically in `g-hub` without rebuilding `g-hub.exe`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, State};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Deserialize)]
struct ServerInfo {
    url: String,
    token: String,
}

struct DaemonClient {
    http: reqwest::Client,
    active: Mutex<Option<ServerInfo>>,
    connect_lock: tokio::sync::Mutex<()>,
    spawned_by_us: AtomicBool,
}

impl Default for DaemonClient {
    fn default() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            active: Mutex::new(None),
            connect_lock: tokio::sync::Mutex::new(()),
            spawned_by_us: AtomicBool::new(false),
        }
    }
}

fn data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let home = std::env::var("USERPROFILE")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let local = std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        return local.join("g-code");
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("g-code");
        }
        return home
            .join("Library")
            .join("Application Support")
            .join("g-code");
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let home = std::env::var("HOME")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("g-code");
        }
        home.join(".local").join("share").join("g-code")
    }
}

fn server_json_path() -> PathBuf {
    data_dir().join("server.json")
}

fn read_server_info() -> Option<ServerInfo> {
    let raw = fs::read_to_string(server_json_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

fn find_gcode_binary() -> PathBuf {
    let bin_name = if cfg!(windows) {
        "g-code.exe"
    } else {
        "g-code"
    };

    // 1. Sibling of g-hub.exe (installed together)
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.exists() {
            return sibling;
        }
    }

    // 2. Standard install_dir (`%LOCALAPPDATA%\Programs\g-code\bin\g-code.exe`)
    #[cfg(target_os = "windows")]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let installed = PathBuf::from(local)
            .join("Programs")
            .join("g-code")
            .join("bin")
            .join(bin_name);
        if installed.exists() {
            return installed;
        }
    }

    // 3. Fallback to PATH
    PathBuf::from(bin_name)
}

async fn check_health(http: &reqwest::Client, info: &ServerInfo) -> bool {
    let url = format!("{}/v1/health", info.url.trim_end_matches('/'));
    match http
        .get(&url)
        .timeout(Duration::from_millis(800))
        .send()
        .await
    {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

fn spawn_daemon() -> Result<(), String> {
    let bin = find_gcode_binary();
    let mut cmd = Command::new(&bin);
    cmd.arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.spawn()
        .map_err(|e| format!("Failed starting `{} serve`: {e}. Install or update `g-code`.", bin.display()))?;
    Ok(())
}

impl DaemonClient {
    async fn ensure_connected(&self) -> Result<ServerInfo, String> {
        if let Some(info) = self.active.lock().ok().and_then(|g| g.clone())
            && check_health(&self.http, &info).await
        {
            return Ok(info);
        }

        // Serialize cold-start so SSE forwarder and get_hub_state never spawn two daemons.
        let _guard = self.connect_lock.lock().await;
        if let Some(info) = self.active.lock().ok().and_then(|g| g.clone())
            && check_health(&self.http, &info).await
        {
            return Ok(info);
        }

        if let Some(info) = read_server_info()
            && check_health(&self.http, &info).await
        {
            if let Ok(mut g) = self.active.lock() {
                *g = Some(info.clone());
            }
            return Ok(info);
        }

        spawn_daemon()?;
        self.spawned_by_us.store(true, Ordering::SeqCst);
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(info) = read_server_info()
                && check_health(&self.http, &info).await
            {
                if let Ok(mut g) = self.active.lock() {
                    *g = Some(info.clone());
                }
                return Ok(info);
            }
        }
        Err("Timed out waiting for `g-code serve` daemon to start.".into())
    }

    async fn active_or_connect(&self) -> Result<ServerInfo, String> {
        if let Some(info) = self.active.lock().ok().and_then(|g| g.clone()) {
            return Ok(info);
        }
        self.ensure_connected().await
    }

    async fn get_json(&self, path: &str) -> Result<Value, String> {
        let info = self.active_or_connect().await?;
        let url = format!("{}{path}", info.url.trim_end_matches('/'));
        let resp = match self.http.get(&url).bearer_auth(&info.token).send().await {
            Ok(r) => r,
            Err(_) => {
                if let Ok(mut g) = self.active.lock() {
                    *g = None;
                }
                let info = self.ensure_connected().await?;
                let retry_url = format!("{}{path}", info.url.trim_end_matches('/'));
                self.http
                    .get(&retry_url)
                    .bearer_auth(&info.token)
                    .send()
                    .await
                    .map_err(|e| format!("Daemon request failed: {e}"))?
            }
        };
        let status = resp.status();
        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid daemon JSON: {e}"))?;
        if !status.is_success() {
            return Err(val
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Daemon returned an error")
                .to_string());
        }
        Ok(val)
    }

    async fn post_json(&self, path: &str, body: &impl Serialize) -> Result<Value, String> {
        let info = self.active_or_connect().await?;
        let url = format!("{}{path}", info.url.trim_end_matches('/'));
        let resp = match self
            .http
            .post(&url)
            .bearer_auth(&info.token)
            .json(body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => {
                if let Ok(mut g) = self.active.lock() {
                    *g = None;
                }
                let info = self.ensure_connected().await?;
                let retry_url = format!("{}{path}", info.url.trim_end_matches('/'));
                self.http
                    .post(&retry_url)
                    .bearer_auth(&info.token)
                    .json(body)
                    .send()
                    .await
                    .map_err(|e| format!("Daemon request failed: {e}"))?
            }
        };
        let status = resp.status();
        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid daemon JSON: {e}"))?;
        if !status.is_success() {
            return Err(val
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Daemon returned an error")
                .to_string());
        }
        Ok(val)
    }
}

fn spawn_sse_forwarder(app: AppHandle, client: Arc<DaemonClient>) {
    tauri::async_runtime::spawn(async move {
        let sse_http = reqwest::Client::new();
        loop {
            let Ok(info) = client.ensure_connected().await else {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            };
            let url = format!("{}/v1/events", info.url.trim_end_matches('/'));
            let Ok(mut resp) = sse_http
                .get(&url)
                .bearer_auth(&info.token)
                .send()
                .await
            else {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            };
            if !resp.status().is_success() {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }

            // Buffer raw bytes until `\n\n` (ASCII) so multi-byte UTF-8 chars never split mid-chunk.
            let mut buf: Vec<u8> = Vec::new();
            while let Ok(Some(chunk)) = resp.chunk().await {
                buf.extend_from_slice(&chunk);
                while let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
                    let frame_bytes = buf.drain(..pos + 2).collect::<Vec<u8>>();
                    let frame = String::from_utf8_lossy(&frame_bytes);
                    for line in frame.lines() {
                        if let Some(data) = line.strip_prefix("data: ")
                            && let Ok(val) = serde_json::from_str::<Value>(data)
                        {
                            if val.get("type").and_then(Value::as_str) == Some("g_space_stage") {
                                let _ = app.emit("gspace-stage", val);
                            } else {
                                let _ = app.emit("agent-event", val);
                            }
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
}

#[tauri::command]
async fn get_hub_state(client: State<'_, Arc<DaemonClient>>) -> Result<Value, String> {
    client.get_json("/v1/state").await
}

#[tauri::command]
async fn load_session(
    client: State<'_, Arc<DaemonClient>>,
    session_id: String,
) -> Result<Value, String> {
    client
        .post_json("/v1/session/load", &json!({ "session_id": session_id }))
        .await
}

#[tauri::command]
async fn delete_session(
    client: State<'_, Arc<DaemonClient>>,
    session_id: String,
) -> Result<(), String> {
    let _ = client
        .post_json("/v1/session/delete", &json!({ "session_id": session_id }))
        .await?;
    Ok(())
}

#[tauri::command]
async fn pick_folder() -> Result<Option<String>, String> {
    #[cfg(windows)]
    {
        let out = tokio::task::spawn_blocking(|| {
            let script = "Add-Type -AssemblyName System.Windows.Forms; \
                $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
                $d.Description = 'Select workspace folder'; \
                $d.ShowNewFolderButton = $true; \
                if ($d.ShowDialog() -eq 'OK') { [Console]::Write($d.SelectedPath) }";
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoProfile", "-Sta", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW);
            cmd.output()
        })
        .await
        .map_err(|e| format!("Folder picker failed: {e}"))?
        .map_err(|e| format!("Could not launch folder picker: {e}"))?;
        let selected = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Ok((!selected.is_empty()).then_some(selected));
    }
    #[cfg(not(windows))]
    {
        Ok(None)
    }
}

#[tauri::command]
async fn set_workspace(
    client: State<'_, Arc<DaemonClient>>,
    cwd: String,
) -> Result<String, String> {
    let val = client
        .post_json("/v1/workspace", &json!({ "cwd": cwd }))
        .await?;
    Ok(val
        .get("cwd")
        .and_then(Value::as_str)
        .unwrap_or(&cwd)
        .to_string())
}

#[tauri::command]
async fn rollback_checkpoint(
    client: State<'_, Arc<DaemonClient>>,
    checkpoint_index: usize,
) -> Result<String, String> {
    let val = client
        .post_json(
            "/v1/checkpoint/rollback",
            &json!({ "checkpoint_index": checkpoint_index }),
        )
        .await?;
    Ok(val
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Checkpoint restored.")
        .to_string())
}

#[tauri::command]
async fn new_session(client: State<'_, Arc<DaemonClient>>) -> Result<(), String> {
    let _ = client.post_json("/v1/session/new", &json!({})).await?;
    Ok(())
}

#[tauri::command]
async fn cancel_run(client: State<'_, Arc<DaemonClient>>) -> Result<(), String> {
    let _ = client.post_json("/v1/cancel", &json!({})).await?;
    Ok(())
}

#[tauri::command]
async fn approve_tool(
    client: State<'_, Arc<DaemonClient>>,
    id: String,
    decision: String,
    reason: Option<String>,
) -> Result<(), String> {
    let _ = client
        .post_json(
            "/v1/approve",
            &json!({ "id": id, "decision": decision, "reason": reason }),
        )
        .await?;
    Ok(())
}

#[tauri::command]
async fn install_gspace_module(
    client: State<'_, Arc<DaemonClient>>,
    module_name: String,
) -> Result<String, String> {
    let val = client
        .post_json(
            "/v1/gspace/install",
            &json!({ "module_name": module_name }),
        )
        .await?;
    Ok(val
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

#[tauri::command]
async fn uninstall_gspace_module(
    client: State<'_, Arc<DaemonClient>>,
    module_name: String,
) -> Result<(), String> {
    let _ = client
        .post_json(
            "/v1/gspace/uninstall",
            &json!({ "module_name": module_name }),
        )
        .await?;
    Ok(())
}

#[tauri::command]
async fn auto_update_gspace_modules(
    client: State<'_, Arc<DaemonClient>>,
) -> Result<Value, String> {
    client.post_json("/v1/gspace/auto-update", &json!({})).await
}

#[tauri::command]
async fn list_provider_models(
    client: State<'_, Arc<DaemonClient>>,
    profile: String,
) -> Result<Value, String> {
    client
        .post_json("/v1/models", &json!({ "profile": profile }))
        .await
}

#[tauri::command]
async fn switch_model(
    client: State<'_, Arc<DaemonClient>>,
    profile: String,
    model: String,
) -> Result<Value, String> {
    client
        .post_json("/v1/model", &json!({ "profile": profile, "model": model }))
        .await
}

#[tauri::command]
async fn get_mcp_status(client: State<'_, Arc<DaemonClient>>) -> Result<Value, String> {
    client.get_json("/v1/mcp").await
}

#[tauri::command]
async fn trust_mcp_workspace(client: State<'_, Arc<DaemonClient>>) -> Result<(), String> {
    let _ = client.post_json("/v1/mcp/trust", &json!({})).await?;
    Ok(())
}

#[tauri::command]
async fn get_services(client: State<'_, Arc<DaemonClient>>) -> Result<Value, String> {
    client.get_json("/v1/services").await
}

#[tauri::command]
async fn stop_service(client: State<'_, Arc<DaemonClient>>, name: String) -> Result<(), String> {
    let _ = client.post_json("/v1/services/stop", &json!({ "name": name })).await?;
    Ok(())
}

#[tauri::command]
async fn get_skills(client: State<'_, Arc<DaemonClient>>) -> Result<Value, String> {
    client.get_json("/v1/skills").await
}

#[tauri::command]
async fn compact_session(
    client: State<'_, Arc<DaemonClient>>,
    focus: Option<String>,
) -> Result<Value, String> {
    client.post_json("/v1/compact", &json!({ "focus": focus })).await
}

#[tauri::command]
async fn send_prompt(
    client: State<'_, Arc<DaemonClient>>,
    prompt: String,
    cwd: String,
    mode: String,
    chat_only: Option<bool>,
    secret_mode: Option<bool>,
    images: Option<Vec<Value>>,
) -> Result<(), String> {
    let _ = client
        .post_json(
            "/v1/prompt",
            &json!({
                "prompt": prompt,
                "cwd": cwd,
                "mode": mode,
                "chat_only": chat_only.unwrap_or(false),
                "secret_mode": secret_mode.unwrap_or(false),
                "images": images.unwrap_or_default(),
            }),
        )
        .await?;
    Ok(())
}

fn main() {
    let client = Arc::new(DaemonClient::default());
    let sse_client = Arc::clone(&client);
    let exit_client = Arc::clone(&client);

    let app = tauri::Builder::default()
        .manage(client)
        .setup(move |app| {
            spawn_sse_forwarder(app.handle().clone(), sse_client);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_hub_state,
            load_session,
            delete_session,
            pick_folder,
            set_workspace,
            rollback_checkpoint,
            new_session,
            cancel_run,
            approve_tool,
            install_gspace_module,
            uninstall_gspace_module,
            auto_update_gspace_modules,
            list_provider_models,
            switch_model,
            get_mcp_status,
            trust_mcp_workspace,
            get_services,
            stop_service,
            get_skills,
            compact_session,
            send_prompt,
        ])
        .build(tauri::generate_context!())
        .expect("error while building g-hub");

    app.run(move |_app_handle, event| {
        if let tauri::RunEvent::Exit = event
            && exit_client.spawned_by_us.load(Ordering::SeqCst)
            && let Some(info) = exit_client.active.lock().ok().and_then(|g| g.clone())
        {
            let url = format!("{}/v1/shutdown", info.url.trim_end_matches('/'));
            let token = info.token;
            let http = exit_client.http.clone();
            let _ = tauri::async_runtime::block_on(async move {
                let _ = http
                    .post(&url)
                    .timeout(Duration::from_millis(750))
                    .bearer_auth(&token)
                    .json(&json!({}))
                    .send()
                    .await;
            });
        }
    });
}
