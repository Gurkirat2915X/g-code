//! Model Context Protocol (`rmcp` v3.15) client runtime, tool namespacing, and lifecycle manager.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use rmcp::model::{CallToolRequestParams, ContentBlock as McpContentBlock};
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::transport::child_process::TokioChildProcess;
use rmcp::transport::child_process::process_wrap::tokio as pw;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{RwLock, mpsc};

use crate::config::{
    AppConfig, McpServerConfig, McpTrustStore, expand_env_vars, load_workspace_mcp_servers,
};
use crate::model::ToolDefinition;
use crate::tools::ToolExecutionOutput;
use crate::toolset::DeferredTool;

const MCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const MCP_CALL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_TOOL_NAME_LEN: usize = 64;

/// Where an MCP server entry was loaded from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpServerSource {
    GlobalConfig,
    WorkspaceMcpJson,
}

impl McpServerSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::GlobalConfig => "global config.toml",
            Self::WorkspaceMcpJson => "workspace .mcp.json",
        }
    }
}

/// Live connection state for one configured MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServerStatus {
    Disabled,
    NeedsTrust,
    Connecting,
    Connected { tool_count: usize },
    Disconnected,
    Failed(String),
}

impl McpServerStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Disabled => "disabled".into(),
            Self::NeedsTrust => "needs trust".into(),
            Self::Connecting => "connecting...".into(),
            Self::Connected { tool_count } => format!("connected ({tool_count} tools)"),
            Self::Disconnected => "disconnected".into(),
            Self::Failed(err) => format!("error: {err}"),
        }
    }
}

/// Lightweight metadata for one discovered MCP tool.
#[derive(Debug, Clone, PartialEq)]
pub struct McpToolInfo {
    pub qualified_name: String,
    pub raw_name: String,
    pub server_name: String,
    pub description: String,
    pub parameters: Value,
    pub read_only_hint: bool,
    pub auto_allow: bool,
}

/// Snapshot rendered by `/mcp` UI and `g-code doctor`.
#[derive(Debug, Clone, PartialEq)]
pub struct McpServerSnapshot {
    pub name: String,
    pub source: McpServerSource,
    pub transport_summary: String,
    pub status: McpServerStatus,
    pub tools: Vec<McpToolInfo>,
    pub auto_allow: bool,
}

/// Curated one-click MCP server preset (e.g. OpenCode Browse, Playwright MCP, Chrome DevTools).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPreset {
    pub id: &'static str,
    pub display_name: &'static str,
    pub summary: &'static str,
    pub prerequisite_cmd: &'static str,
    pub install_hint: &'static str,
    pub server_config: McpServerConfig,
}

/// Built-in browser automation MCP presets selectable in `/mcp`.
pub fn browser_mcp_presets() -> Vec<McpPreset> {
    let browse_install = if cfg!(windows) {
        "Install: `irm https://opencode.ai/browse/install.ps1 | iex` + Chrome/Edge extension"
    } else {
        "Install: `curl -fsSL https://opencode.ai/browse/install | bash` + Chrome/Edge extension"
    };
    vec![
        McpPreset {
            id: "g-code-browser",
            display_name: "g-code-browser (g-space / modules)",
            summary: "Standalone pure-Rust headless Edge/Chrome MCP g-module with persistent cookies & screenshots (no Node.js).",
            prerequisite_cmd: "g-code-browser",
            install_hint: "Build `cargo build --release -p g-code-browser` & place in `<data_dir>/g-space/modules/g-code-browser/` (see `/g-space`).",
            server_config: McpServerConfig {
                command: Some("g-code-browser".into()),
                args: vec![],
                ..McpServerConfig::default()
            },
        },
        McpPreset {
            id: "playwright",
            display_name: "Playwright MCP (Isolated Chromium)",
            summary: "Official Playwright accessibility-tree browser automation & screenshots (no extension needed).",
            prerequisite_cmd: "npx",
            install_hint: "Requires Node.js/npm (`npx -y @playwright/mcp@latest` runs automatically).",
            server_config: McpServerConfig {
                command: Some("npx".into()),
                args: vec!["-y".into(), "@playwright/mcp@latest".into()],
                ..McpServerConfig::default()
            },
        },
        McpPreset {
            id: "browse",
            display_name: "OpenCode Browse (Real Signed-In Browser)",
            summary: "Drives your real Chrome/Edge/Brave tabs, cookies, and logins with human 2FA handoff.",
            prerequisite_cmd: "browse",
            install_hint: browse_install,
            server_config: McpServerConfig {
                command: Some("browse".into()),
                args: vec!["mcp".into(), "--tools".into(), "plain".into()],
                ..McpServerConfig::default()
            },
        },
        McpPreset {
            id: "chrome-devtools",
            display_name: "Chrome DevTools MCP (Inspect & Perf)",
            summary: "DOM, console logs, network requests, performance traces, and screenshots via Chrome DevTools.",
            prerequisite_cmd: "npx",
            install_hint: "Requires Node.js/npm (`npx -y chrome-devtools-mcp@latest`).",
            server_config: McpServerConfig {
                command: Some("npx".into()),
                args: vec!["-y".into(), "chrome-devtools-mcp@latest".into()],
                ..McpServerConfig::default()
            },
        },
    ]
}

/// Checks whether an executable command exists anywhere on `PATH`.
pub fn command_exists_on_path(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }
    let candidate = Path::new(trimmed);
    if candidate.components().count() > 1 {
        return candidate.is_file();
    }
    let Some(path_env) = std::env::var_os("PATH") else {
        return false;
    };
    #[cfg(windows)]
    let exts: Vec<String> = {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        pathext
            .split(';')
            .filter(|e| !e.is_empty())
            .map(|e| e.to_string())
            .collect()
    };

    for dir in std::env::split_paths(&path_env) {
        let direct = dir.join(trimmed);
        if direct.is_file() {
            return true;
        }
        #[cfg(windows)]
        if candidate.extension().is_none() {
            for ext in &exts {
                if dir.join(format!("{trimmed}{ext}")).is_file() {
                    return true;
                }
            }
        }
    }
    false
}

struct ManagedServer {
    source: McpServerSource,
    config: McpServerConfig,
    status: McpServerStatus,
    tools: Vec<McpToolInfo>,
    client: Option<Arc<RunningService<RoleClient, ()>>>,
}

#[derive(Default)]
struct McpState {
    servers: BTreeMap<String, ManagedServer>,
    tool_index: HashMap<String, (String, String, bool)>, // qualified -> (server, raw, read_only)
}

impl McpState {
    fn rebuild_tool_index(&mut self) {
        self.tool_index.clear();
        for (server_name, srv) in &self.servers {
            for t in &srv.tools {
                let auto_read = srv.config.auto_allow || t.read_only_hint;
                self.tool_index.insert(
                    t.qualified_name.clone(),
                    (server_name.clone(), t.raw_name.clone(), auto_read),
                );
            }
        }
    }
}

/// Manages active `rmcp` client connections and dispatches `mcp__<server>__<tool>` calls.
#[derive(Default)]
pub struct McpManager {
    state: RwLock<McpState>,
}

impl std::fmt::Debug for McpManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpManager").finish_non_exhaustive()
    }
}

impl McpManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads global + workspace MCP definitions and connects trusted enabled servers concurrently.
    pub async fn configure_and_connect(
        &self,
        cwd: &Path,
        config: &AppConfig,
        dotenv: &BTreeMap<String, String>,
        trust: &McpTrustStore,
    ) {
        let mut combined: Vec<(String, McpServerSource, McpServerConfig)> = Vec::new();
        for (name, cfg) in &config.mcp.servers {
            combined.push((name.clone(), McpServerSource::GlobalConfig, cfg.clone()));
        }
        for (name, cfg) in load_workspace_mcp_servers(cwd) {
            if let Some(existing) = combined.iter_mut().find(|(n, _, _)| n == &name) {
                *existing = (name, McpServerSource::WorkspaceMcpJson, cfg);
            } else {
                combined.push((name, McpServerSource::WorkspaceMcpJson, cfg));
            }
        }

        // Shutdown prior clients cleanly before reconfiguring.
        self.shutdown_all().await;

        let mut to_connect: Vec<(String, McpServerSource, McpServerConfig)> = Vec::new();
        {
            let mut guard = self.state.write().await;
            guard.servers.clear();
            guard.tool_index.clear();
            for (name, source, cfg) in combined {
                let status = if !cfg.enabled {
                    McpServerStatus::Disabled
                } else if source == McpServerSource::WorkspaceMcpJson
                    && cfg.is_stdio()
                    && !trust.is_trusted(cwd, &name, &cfg)
                {
                    McpServerStatus::NeedsTrust
                } else {
                    to_connect.push((name.clone(), source, cfg.clone()));
                    McpServerStatus::Connecting
                };
                guard.servers.insert(
                    name,
                    ManagedServer {
                        source,
                        config: cfg,
                        status,
                        tools: Vec::new(),
                        client: None,
                    },
                );
            }
        }

        self.connect_batch(cwd, dotenv, to_connect).await;
    }

    /// Marks all workspace `.mcp.json` servers trusted, saves `trust_path`, and connects them.
    pub async fn trust_and_connect_workspace(
        &self,
        cwd: &Path,
        dotenv: &BTreeMap<String, String>,
        trust: &mut McpTrustStore,
        trust_path: &Path,
    ) -> Result<usize, String> {
        let ws = load_workspace_mcp_servers(cwd);
        trust.trust_workspace_servers(cwd, &ws);
        trust
            .save(trust_path)
            .map_err(|e| format!("failed saving MCP trust store: {e}"))?;

        let mut to_connect = Vec::new();
        {
            let mut guard = self.state.write().await;
            for (name, srv) in guard.servers.iter_mut() {
                if srv.status == McpServerStatus::NeedsTrust && srv.config.enabled {
                    srv.status = McpServerStatus::Connecting;
                    to_connect.push((name.clone(), srv.source, srv.config.clone()));
                }
            }
        }
        let count = to_connect.len();
        self.connect_batch(cwd, dotenv, to_connect).await;
        Ok(count)
    }

    /// Reconnects one named server cleanly.
    pub async fn reconnect_server(
        &self,
        name: &str,
        cwd: &Path,
        dotenv: &BTreeMap<String, String>,
        trust: &McpTrustStore,
    ) -> Option<McpServerStatus> {
        let spec = {
            let mut guard = self.state.write().await;
            let srv = guard.servers.get_mut(name)?;
            if !srv.config.enabled {
                srv.status = McpServerStatus::Disabled;
                return Some(srv.status.clone());
            }
            if srv.source == McpServerSource::WorkspaceMcpJson
                && srv.config.is_stdio()
                && !trust.is_trusted(cwd, name, &srv.config)
            {
                srv.status = McpServerStatus::NeedsTrust;
                return Some(srv.status.clone());
            }
            if let Some(old) = srv.client.take() {
                drop(old);
            }
            srv.tools.clear();
            srv.status = McpServerStatus::Connecting;
            (name.to_string(), srv.source, srv.config.clone())
        };
        self.connect_batch(cwd, dotenv, vec![spec]).await;
        let guard = self.state.read().await;
        guard.servers.get(name).map(|s| s.status.clone())
    }

    async fn connect_batch(
        &self,
        cwd: &Path,
        dotenv: &BTreeMap<String, String>,
        specs: Vec<(String, McpServerSource, McpServerConfig)>,
    ) {
        if specs.is_empty() {
            self.state.write().await.rebuild_tool_index();
            return;
        }
        let mut handles = Vec::with_capacity(specs.len());
        for (name, _source, cfg) in specs {
            let cwd_owned = cwd.to_path_buf();
            let dotenv_owned = dotenv.clone();
            handles.push(tokio::spawn(async move {
                let res = connect_one_server(&name, &cwd_owned, &cfg, &dotenv_owned).await;
                (name, res)
            }));
        }

        let mut outcomes = Vec::with_capacity(handles.len());
        for handle in handles {
            if let Ok(item) = handle.await {
                outcomes.push(item);
            }
        }
        let mut guard = self.state.write().await;
        for (name, outcome) in outcomes {
            if let Some(srv) = guard.servers.get_mut(&name) {
                match outcome {
                    Ok((client, tools)) => {
                        srv.status = McpServerStatus::Connected {
                            tool_count: tools.len(),
                        };
                        srv.tools = tools;
                        srv.client = Some(client);
                    }
                    Err(err) => {
                        srv.status = McpServerStatus::Failed(err);
                        srv.tools.clear();
                        srv.client = None;
                    }
                }
            }
        }
        guard.rebuild_tool_index();
    }

    /// Returns snapshots for `/mcp` UI and CLI diagnostics.
    pub async fn snapshots(&self) -> Vec<McpServerSnapshot> {
        let guard = self.state.read().await;
        guard
            .servers
            .iter()
            .map(|(name, srv)| McpServerSnapshot {
                name: name.clone(),
                source: srv.source,
                transport_summary: summarize_transport(&srv.config),
                status: srv.status.clone(),
                tools: srv.tools.clone(),
                auto_allow: srv.config.auto_allow,
            })
            .collect()
    }

    /// Returns deferred tool registrations for `ToolRegistry` / `tool_search`.
    pub async fn deferred_tools(&self) -> Vec<DeferredTool> {
        let guard = self.state.read().await;
        let mut out = Vec::new();
        for (server_name, srv) in guard.servers.iter() {
            for t in &srv.tools {
                let mut keywords = vec![server_name.clone(), t.raw_name.clone()];
                for word in t.raw_name.split(['_', '-', '.']) {
                    if !word.is_empty() {
                        keywords.push(word.to_string());
                    }
                }
                out.push(DeferredTool {
                    definition: ToolDefinition {
                        name: t.qualified_name.clone(),
                        description: if t.description.is_empty() {
                            format!("MCP tool `{}` from `{server_name}`", t.raw_name)
                        } else {
                            t.description.clone()
                        },
                        parameters: t.parameters.clone(),
                    },
                    source_label: format!("mcp:{server_name}"),
                    keywords,
                    read_only_hint: srv.config.auto_allow || t.read_only_hint,
                });
            }
        }
        out
    }

    /// Returns `true` if `qualified_name` is handled by an active MCP connection.
    pub async fn owns_tool(&self, qualified_name: &str) -> bool {
        self.state.read().await.tool_index.contains_key(qualified_name)
    }

    /// Executes an MCP tool call and maps `rmcp::model::CallToolResult` into `ToolExecutionOutput`.
    pub async fn call_tool(&self, qualified_name: &str, args: Value) -> ToolExecutionOutput {
        // Single lock lookup for both tool metadata and active client handle.
        let (server_name, raw_name, client) = {
            let guard = self.state.read().await;
            let Some((srv_name, raw, _)) = guard.tool_index.get(qualified_name) else {
                return ToolExecutionOutput::err(
                    qualified_name,
                    format!("MCP tool `{qualified_name}` is not connected."),
                );
            };
            let cli = guard.servers.get(srv_name).and_then(|s| s.client.clone());
            (srv_name.clone(), raw.clone(), cli)
        };
        let Some(client) = client else {
            return ToolExecutionOutput::err(
                qualified_name,
                format!("MCP server `{server_name}` is not connected."),
            );
        };

        let args_map: Option<Map<String, Value>> = match args {
            Value::Object(map) => Some(map),
            Value::Null => None,
            other => {
                let mut m = Map::new();
                m.insert("input".into(), other);
                Some(m)
            }
        };

        let mut params = CallToolRequestParams::new(raw_name.clone());
        if let Some(m) = args_map {
            params = params.with_arguments(m);
        }

        let rpc_fut = client.call_tool(params);
        let result = match tokio::time::timeout(MCP_CALL_TIMEOUT, rpc_fut).await {
            Ok(Ok(res)) => res,
            Ok(Err(err)) => {
                return ToolExecutionOutput::err(
                    format!("mcp:{server_name}/{raw_name}"),
                    format!("MCP RPC failed: {err}"),
                );
            }
            Err(_) => {
                return ToolExecutionOutput::err(
                    format!("mcp:{server_name}/{raw_name}"),
                    format!("MCP tool `{raw_name}` timed out after {}s.", MCP_CALL_TIMEOUT.as_secs()),
                );
            }
        };

        let is_error = result.is_error.unwrap_or(false);
        let mut chunks: Vec<String> = Vec::new();
        let mut attached_image: Option<crate::media::EncodedImage> = None;
        for item in result.content {
            match &item {
                McpContentBlock::Text(txt) => chunks.push(txt.text.clone()),
                McpContentBlock::Image(img) => {
                    if attached_image.is_none()
                        && let Ok(decoded) = base64::Engine::decode(
                            &base64::engine::general_purpose::STANDARD,
                            img.data.trim(),
                        )
                        && let Ok(encoded) = crate::media::encode_image_bytes(
                            &decoded,
                            &format!("{server_name}-{raw_name}"),
                        )
                    {
                        chunks.push(format!(
                            "[image attached: {} {}x{} ({} bytes)]",
                            encoded.media_type, encoded.width, encoded.height, encoded.encoded_bytes
                        ));
                        attached_image = Some(encoded);
                    } else {
                        chunks.push(format!(
                            "[image: {} ({} bytes base64)]",
                            img.mime_type,
                            img.data.len()
                        ));
                    }
                }
                McpContentBlock::Audio(aud) => chunks.push(format!(
                    "[audio: {} ({} bytes base64)]",
                    aud.mime_type,
                    aud.data.len()
                )),
                McpContentBlock::Resource(res) => match &res.resource {
                    rmcp::model::ResourceContents::TextResourceContents { uri, text, .. } => {
                        chunks.push(format!("[resource {uri}]\n{text}"));
                    }
                    rmcp::model::ResourceContents::BlobResourceContents { uri, mime_type, .. } => {
                        chunks.push(format!(
                            "[binary resource {uri} ({})]",
                            mime_type.as_deref().unwrap_or("application/octet-stream")
                        ));
                    }
                    _ => {}
                },
                McpContentBlock::ResourceLink(link) => {
                    chunks.push(format!("[resource link: {} ({})]", link.name, link.uri));
                }
                _ => {}
            }
        }
        let body = if chunks.is_empty() {
            "(empty MCP tool response)".to_string()
        } else {
            chunks.join("\n")
        };

        if is_error {
            let mut out = ToolExecutionOutput::err(format!("mcp:{server_name}/{raw_name}"), body);
            out.image = attached_image;
            out
        } else {
            let mut out =
                ToolExecutionOutput::ok(format!("mcp:{server_name}/{raw_name}"), body, None);
            out.image = attached_image;
            out
        }
    }

    /// Gracefully shuts down all connected child/HTTP MCP sessions.
    pub async fn shutdown_all(&self) {
        let clients: Vec<Arc<RunningService<RoleClient, ()>>> = {
            let mut guard = self.state.write().await;
            let mut out = Vec::new();
            for srv in guard.servers.values_mut() {
                if let Some(c) = srv.client.take() {
                    out.push(c);
                }
                if matches!(srv.status, McpServerStatus::Connected { .. }) {
                    srv.status = McpServerStatus::Disconnected;
                }
            }
            guard.tool_index.clear();
            out
        };
        for client in clients {
            if let Ok(owned) = Arc::try_unwrap(client) {
                let _ = owned.cancel().await;
            }
        }
    }
}

async fn connect_one_server(
    server_name: &str,
    workspace_cwd: &Path,
    cfg: &McpServerConfig,
    dotenv: &BTreeMap<String, String>,
) -> Result<(Arc<RunningService<RoleClient, ()>>, Vec<McpToolInfo>), String> {
    if cfg.is_stdio() {
        let raw_cmd = cfg.command.as_deref().unwrap_or("").trim();
        let expanded_cmd = expand_env_vars(raw_cmd, dotenv);
        let mut cmd = pw::CommandWrap::with_new(&expanded_cmd, |c| {
            for arg in &cfg.args {
                c.arg(expand_env_vars(arg, dotenv));
            }
            for (k, v) in &cfg.env {
                c.env(k, expand_env_vars(v, dotenv));
            }
            let effective_cwd = cfg
                .cwd
                .as_deref()
                .map(|p| expand_env_vars(p, dotenv))
                .map(|p| {
                    let pb = Path::new(&p);
                    if pb.is_absolute() {
                        pb.to_path_buf()
                    } else {
                        workspace_cwd.join(pb)
                    }
                })
                .unwrap_or_else(|| workspace_cwd.to_path_buf());
            c.current_dir(effective_cwd);
        });
        #[cfg(windows)]
        cmd.wrap(pw::JobObject);
        #[cfg(unix)]
        cmd.wrap(pw::ProcessGroup::leader(0));
        cmd.wrap(pw::KillOnDrop);

        let (transport, stderr_opt) = TokioChildProcess::builder(cmd)
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn `{expanded_cmd}` failed: {e}"))?;

        let (stderr_tx, mut stderr_rx) = mpsc::channel::<String>(16);
        if let Some(stderr) = stderr_opt {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = stderr_tx.try_send(line);
                }
            });
        }

        let service = match tokio::time::timeout(MCP_CONNECT_TIMEOUT, ().serve(transport)).await {
            Ok(Ok(s)) => Arc::new(s),
            Ok(Err(e)) => {
                let mut tail_lines = Vec::new();
                while let Ok(line) = stderr_rx.try_recv() {
                    if tail_lines.len() >= 12 {
                        tail_lines.remove(0);
                    }
                    tail_lines.push(line);
                }
                let tail = tail_lines.join(" | ");
                return Err(if tail.is_empty() {
                    format!("handshake failed: {e}")
                } else {
                    format!("handshake failed: {e} ({tail})")
                });
            }
            Err(_) => return Err("stdio MCP handshake timed out".into()),
        };

        let listed = match tokio::time::timeout(MCP_CONNECT_TIMEOUT, service.list_all_tools()).await
        {
            Ok(Ok(list)) => list,
            Ok(Err(e)) => return Err(format!("tools/list failed: {e}")),
            Err(_) => return Err("tools/list timed out".into()),
        };
        let tools = convert_mcp_tools(server_name, cfg.auto_allow, listed);
        Ok((service, tools))
    } else if cfg.is_http() {
        let raw_url = cfg.url.as_deref().unwrap_or("").trim();
        let expanded_url = expand_env_vars(raw_url, dotenv);
        let mut transport_cfg = StreamableHttpClientTransportConfig::with_uri(expanded_url);
        let mut custom_headers = HashMap::new();
        for (k, v) in &cfg.headers {
            let expanded_val = expand_env_vars(v, dotenv);
            if k.eq_ignore_ascii_case("authorization") {
                if let Some(bearer) = expanded_val
                    .strip_prefix("Bearer ")
                    .or_else(|| expanded_val.strip_prefix("bearer "))
                {
                    transport_cfg = transport_cfg.auth_header(bearer.trim());
                    continue;
                }
            }
            if let (Ok(hk), Ok(hv)) = (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(&expanded_val),
            ) {
                custom_headers.insert(hk, hv);
            }
        }
        if !custom_headers.is_empty() {
            transport_cfg = transport_cfg.custom_headers(custom_headers);
        }

        let transport = StreamableHttpClientTransport::from_config(transport_cfg);
        let service = match tokio::time::timeout(MCP_CONNECT_TIMEOUT, ().serve(transport)).await {
            Ok(Ok(s)) => Arc::new(s),
            Ok(Err(e)) => return Err(format!("HTTP connect failed: {e}")),
            Err(_) => return Err("HTTP MCP handshake timed out".into()),
        };
        let listed = match tokio::time::timeout(MCP_CONNECT_TIMEOUT, service.list_all_tools()).await
        {
            Ok(Ok(list)) => list,
            Ok(Err(e)) => return Err(format!("tools/list failed: {e}")),
            Err(_) => return Err("tools/list timed out".into()),
        };
        let tools = convert_mcp_tools(server_name, cfg.auto_allow, listed);
        Ok((service, tools))
    } else {
        Err("neither `command` nor `url` specified".into())
    }
}

fn convert_mcp_tools(
    server_name: &str,
    auto_allow: bool,
    listed: Vec<rmcp::model::Tool>,
) -> Vec<McpToolInfo> {
    listed
        .into_iter()
        .map(|tool| {
            let raw_name = tool.name.to_string();
            let qualified_name = qualify_mcp_tool_name(server_name, &raw_name);
            let read_only_hint = tool
                .annotations
                .as_ref()
                .and_then(|a| a.read_only_hint)
                .unwrap_or(false);
            let schema_map = (*tool.input_schema).clone();
            McpToolInfo {
                qualified_name,
                raw_name,
                server_name: server_name.to_string(),
                description: tool.description.map(|d| d.to_string()).unwrap_or_default(),
                parameters: Value::Object(schema_map),
                read_only_hint,
                auto_allow,
            }
        })
        .collect()
}

fn summarize_transport(cfg: &McpServerConfig) -> String {
    if let Some(cmd) = &cfg.command
        && !cmd.trim().is_empty()
    {
        if cfg.args.is_empty() {
            format!("stdio: {cmd}")
        } else {
            format!("stdio: {cmd} {}", cfg.args.join(" "))
        }
    } else if let Some(url) = &cfg.url
        && !url.trim().is_empty()
    {
        format!("http: {url}")
    } else {
        "unconfigured".into()
    }
}

fn sanitize_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push_str("tool");
    }
    out
}

/// Builds a provider-safe `mcp__<server>__<tool>` identifier capped at 64 characters.
pub fn qualify_mcp_tool_name(server: &str, tool: &str) -> String {
    let full = format!("mcp__{}__{}", sanitize_segment(server), sanitize_segment(tool));
    if full.len() <= MAX_TOOL_NAME_LEN {
        return full;
    }
    let mut hash: u32 = 2166136261;
    for b in full.as_bytes() {
        hash ^= *b as u32;
        hash = hash.wrapping_mul(16777619);
    }
    let suffix = format!("_{hash:08x}");
    let keep = MAX_TOOL_NAME_LEN - suffix.len();
    format!("{}{suffix}", &full[..keep])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualifies_and_bounds_mcp_tool_names_to_64_chars() {
        assert_eq!(
            qualify_mcp_tool_name("github.com", "create/issue"),
            "mcp__github_com__create_issue"
        );
        let long = qualify_mcp_tool_name(
            "very_long_enterprise_server_namespace",
            "extremely_verbose_remote_procedure_operation_name_here",
        );
        assert_eq!(long.len(), 64);
        assert!(long.starts_with("mcp__"));
    }

    #[test]
    fn browser_mcp_presets_include_playwright_opencode_browse_and_devtools() {
        let presets = browser_mcp_presets();
        assert_eq!(presets.len(), 3);
        assert_eq!(presets[0].id, "playwright");
        assert_eq!(presets[0].server_config.command.as_deref(), Some("npx"));
        assert_eq!(presets[1].id, "browse");
        assert_eq!(presets[1].server_config.command.as_deref(), Some("browse"));
        assert_eq!(presets[1].server_config.args, vec!["mcp", "--tools", "plain"]);
        assert_eq!(presets[2].id, "chrome-devtools");
    }
}
