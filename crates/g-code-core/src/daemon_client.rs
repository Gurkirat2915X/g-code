//! Shared async HTTP + SSE client for connecting `g-code` TUI (and scripts) to `g-code serve`.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::process::Command;
use tokio::sync::mpsc;

use crate::paths::AppPaths;
use crate::server::{ServerEvent, ServerInfo, load_server_info};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Connected client handle to a running `g-code serve` daemon.
#[derive(Clone)]
pub struct DaemonClient {
    http: reqwest::Client,
    pub info: ServerInfo,
}

impl DaemonClient {
    pub fn new(info: ServerInfo) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http, info }
    }

    /// Probes `/v1/health` on the given `ServerInfo`.
    pub async fn probe(info: &ServerInfo) -> bool {
        let Ok(client) = reqwest::Client::builder()
            .timeout(Duration::from_millis(750))
            .build()
        else {
            return false;
        };
        client
            .get(format!("{}/v1/health", info.url))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
    }

    /// Connects to an existing `g-code serve` daemon via `<data_dir>/server.json`, or spawns
    /// `g-code serve --auto-exit` silently in the background when none is running.
    pub async fn connect_or_spawn(paths: &AppPaths) -> Result<Self, String> {
        if let Some(info) = load_server_info(paths)
            && Self::probe(&info).await
        {
            return Ok(Self::new(info));
        }

        let bin = find_self_binary(paths);
        let mut cmd = Command::new(&bin);
        cmd.args(["serve", "--auto-exit"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        cmd.spawn()
            .map_err(|e| format!("Failed spawning `{}` serve --auto-exit: {e}", bin.display()))?;

        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Some(info) = load_server_info(paths)
                && Self::probe(&info).await
            {
                return Ok(Self::new(info));
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        Err("Timed out waiting for `g-code serve --auto-exit`.".into())
    }

    /// Opens `GET /v1/events` (SSE) and forwards decoded [`ServerEvent`]s to `tx`.
    /// Automatically re-reads `server.json` on reconnect so restarts recover seamlessly.
    pub fn spawn_sse_reader(
        &self,
        paths: AppPaths,
        tx: mpsc::UnboundedSender<ServerEvent>,
    ) -> tokio::task::JoinHandle<()> {
        let mut info = self.info.clone();
        tokio::spawn(async move {
            let client = reqwest::Client::builder()
                .build()
                .unwrap_or_else(|_| reqwest::Client::new());
            loop {
                if tx.is_closed() {
                    break;
                }
                if let Some(fresh) = load_server_info(&paths)
                    && (fresh.url != info.url || fresh.token != info.token)
                {
                    info = fresh;
                }
                let resp = client
                    .get(format!("{}/v1/events", info.url))
                    .bearer_auth(&info.token)
                    .send()
                    .await;
                let Ok(resp) = resp else {
                    tokio::time::sleep(Duration::from_millis(700)).await;
                    continue;
                };
                if !resp.status().is_success() {
                    tokio::time::sleep(Duration::from_millis(700)).await;
                    continue;
                }
                let mut resp = resp;
                let mut buf = String::new();
                while let Ok(Some(bytes)) = resp.chunk().await {
                    buf.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(pos) = buf.find('\n') {
                        let line = buf[..pos].trim_end_matches('\r').to_string();
                        buf.drain(..=pos);
                        if let Some(data) = line.strip_prefix("data:").map(str::trim)
                            && !data.is_empty()
                            && let Ok(ev) = serde_json::from_str::<ServerEvent>(data)
                            && tx.send(ev).is_err()
                        {
                            return;
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
    }

    /// Sends a JSON POST to the daemon and checks for non-2xx errors.
    pub async fn post_json(&self, path: &str, body: &serde_json::Value) -> Result<serde_json::Value, (u16, String)> {
        let resp = self
            .http
            .post(format!("{}{path}", self.info.url))
            .bearer_auth(&self.info.token)
            .json(body)
            .send()
            .await
            .map_err(|e| (0u16, e.to_string()))?;
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            serde_json::from_str(&text).map_err(|e| (status, e.to_string()))
        } else if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(err) = v.get("error").and_then(serde_json::Value::as_str)
        {
            Err((status, err.to_string()))
        } else {
            Err((status, format!("HTTP {status}: {}", text.trim())))
        }
    }

    /// Requests clean shutdown only if no other SSE clients or active turns remain.
    pub async fn shutdown_if_idle(&self) {
        let _ = self
            .http
            .post(format!("{}/v1/shutdown", self.info.url))
            .bearer_auth(&self.info.token)
            .timeout(Duration::from_millis(650))
            .json(&serde_json::json!({ "if_idle": true }))
            .send()
            .await;
    }

    /// Fire-and-forget helper for broadcasting a lightweight sync event (settings/model/delete).
    pub fn spawn_post(&self, path: &'static str, body: serde_json::Value) {
        let me = self.clone();
        tokio::spawn(async move {
            let _ = me.post_json(path, &body).await;
        });
    }
}

fn find_self_binary(paths: &AppPaths) -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && exe.is_file()
    {
        return exe;
    }
    let name = if cfg!(windows) { "g-code.exe" } else { "g-code" };
    let installed = paths.install_dir.join(name);
    if installed.is_file() {
        return installed;
    }
    PathBuf::from(name)
}
