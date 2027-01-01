//! `g-code-browser` v0.1.0 — standalone pure-Rust headless browser g-module speaking MCP stdio.
//! Powered by `chromiumoxide` with persistent cookies, interactive mouse/keyboard actions,
//! DOM snapshots, console error capture, and PNG screenshot blocks for vision models.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::input::{
    DispatchKeyEventParams, DispatchKeyEventType,
};
use chromiumoxide::cdp::browser_protocol::network::{
    ClearBrowserCookiesParams, GetCookiesParams, SetCookieParams,
};
use chromiumoxide::cdp::browser_protocol::page::CaptureScreenshotFormat;
use chromiumoxide::cdp::js_protocol::runtime::EventConsoleApiCalled;
use chromiumoxide::keys::get_key_definition;
use chromiumoxide::page::ScreenshotParams;
use chromiumoxide::Page;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

const SERVER_NAME: &str = "g-code-browser";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_CONSOLE_LOGS: usize = 120;

struct BrowserState {
    browser: Option<Browser>,
    page: Option<Page>,
    /// Cleared when the CDP handler loop breaks (Chrome crashed), so the
    /// cached `Page` is never handed out dead.
    browser_alive: Arc<AtomicBool>,
    current_url: String,
    console_logs: Arc<Mutex<VecDeque<String>>>,
    profile_dir: PathBuf,
}

impl BrowserState {
    fn new() -> Self {
        let profile_dir = default_profile_dir();
        Self {
            browser: None,
            page: None,
            browser_alive: Arc::new(AtomicBool::new(false)),
            current_url: String::new(),
            console_logs: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_CONSOLE_LOGS))),
            profile_dir,
        }
    }

    async fn ensure_page(&mut self) -> Result<Page, String> {
        // A broken CDP handler loop means the cached Page is dead — drop it
        // and relaunch instead of returning a channel to a crashed browser.
        if !self.browser_alive.load(Ordering::SeqCst) {
            self.page = None;
            if let Some(mut b) = self.browser.take() {
                let _ = b.close().await;
                let _ = b.wait().await;
            }
        }
        if let Some(p) = &self.page {
            return Ok(p.clone());
        }
        let bin = detect_chromium_binary().ok_or_else(|| {
            "No Edge or Chrome binary found. Install Microsoft Edge or Google Chrome.".to_string()
        })?;
        let _ = std::fs::create_dir_all(&self.profile_dir);

        let cfg = BrowserConfig::builder()
            .chrome_executable(bin)
            .user_data_dir(&self.profile_dir)
            .no_sandbox()
            .arg("--headless=new")
            .arg("--disable-gpu")
            .arg("--disable-extensions")
            .arg("--disable-sync")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .build()
            .map_err(|e| format!("browser config error: {e}"))?;

        let (browser, mut handler) = Browser::launch(cfg)
            .await
            .map_err(|e| format!("failed to launch browser: {e}"))?;

        self.browser_alive.store(true, Ordering::SeqCst);
        let alive = Arc::clone(&self.browser_alive);
        tokio::spawn(async move {
            while let Some(res) = handler.next().await {
                if res.is_err() {
                    break;
                }
            }
            // Handler loop ended: Chrome crashed or the connection closed.
            alive.store(false, Ordering::SeqCst);
        });

        let page = browser
            .new_page("about:blank")
            .await
            .map_err(|e| format!("failed to open page: {e}"))?;

        let logs = Arc::clone(&self.console_logs);
        if let Ok(mut events) = page.event_listener::<EventConsoleApiCalled>().await {
            tokio::spawn(async move {
                while let Some(ev) = events.next().await {
                    let level = format!("{:?}", ev.r#type).to_ascii_lowercase();
                    if level.contains("error") || level.contains("warn") || level.contains("assert")
                    {
                        let text = ev
                            .args
                            .iter()
                            .filter_map(|a| {
                                a.value
                                    .as_ref()
                                    .map(|v| v.to_string())
                                    .or_else(|| a.description.clone())
                            })
                            .collect::<Vec<_>>()
                            .join(" ");
                        let mut guard = logs.lock().await;
                        if guard.len() >= MAX_CONSOLE_LOGS {
                            guard.pop_front();
                        }
                        guard.push_back(format!("[console.{level}] {text}"));
                    }
                }
            });
        }

        self.browser = Some(browser);
        self.page = Some(page.clone());
        Ok(page)
    }

    async fn close(&mut self) {
        self.page = None;
        self.browser_alive.store(false, Ordering::SeqCst);
        if let Some(mut b) = self.browser.take() {
            let _ = b.close().await;
            let _ = b.wait().await;
        }
        self.current_url.clear();
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{SERVER_NAME} v{SERVER_VERSION}");
        return;
    }

    let state = Arc::new(Mutex::new(BrowserState::new()));
    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin);
    let mut stdout = tokio::io::stdout();
    let mut line = String::new();

    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line).await else {
            break;
        };
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            // A malformed line must still get a JSON-RPC error reply, or the
            // client blocks until its own timeout.
            let err = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": "Parse error" }
            });
            let mut out = err.to_string();
            out.push('\n');
            if stdout.write_all(out.as_bytes()).await.is_err() {
                break;
            }
            let _ = stdout.flush().await;
            continue;
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(json!({}));

        let resp = match method {
            "initialize" => Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION }
                }
            })),
            "notifications/initialized" => None,
            "ping" => Some(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
            "tools/list" => Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tool_schemas() }
            })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let tool_args = params.get("arguments").cloned().unwrap_or(json!({}));
                let result = handle_tool_call(&state, name, &tool_args).await;
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result
                }))
            }
            _ => id.map(|req_id| {
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": { "code": -32601, "message": format!("Unknown method: {method}") }
                })
            }),
        };

        if let Some(payload) = resp {
            let mut out = payload.to_string();
            out.push('\n');
            if stdout.write_all(out.as_bytes()).await.is_err() {
                break;
            }
            let _ = stdout.flush().await;
        }
    }

    state.lock().await.close().await;
}

fn tool_schemas() -> Value {
    json!([
        {
            "name": "open",
            "description": "Open a URL in the persistent headless Edge/Chrome browser.",
            "inputSchema": {
                "type": "object",
                "properties": { "url": { "type": "string" } },
                "required": ["url"]
            }
        },
        {
            "name": "snapshot",
            "description": "Return a compact list of visible interactive elements and images on the current page.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "screenshot",
            "description": "Capture a PNG screenshot of the current page and return it as a vision image block.",
            "inputSchema": {
                "type": "object",
                "properties": { "full_page": { "type": "boolean" } }
            }
        },
        {
            "name": "click",
            "description": "Click an element by CSS selector.",
            "inputSchema": {
                "type": "object",
                "properties": { "selector": { "type": "string" } },
                "required": ["selector"]
            }
        },
        {
            "name": "type",
            "description": "Focus a CSS selector and type text into it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string" },
                    "text": { "type": "string" }
                },
                "required": ["selector", "text"]
            }
        },
        {
            "name": "key",
            "description": "Press a keyboard key (e.g. Enter, Tab, Escape).",
            "inputSchema": {
                "type": "object",
                "properties": { "key": { "type": "string" } },
                "required": ["key"]
            }
        },
        {
            "name": "scroll",
            "description": "Scroll the current page vertically by `delta_y` pixels.",
            "inputSchema": {
                "type": "object",
                "properties": { "delta_y": { "type": "number" } }
            }
        },
        {
            "name": "eval",
            "description": "Evaluate a JavaScript expression in the current page and return JSON.",
            "inputSchema": {
                "type": "object",
                "properties": { "script": { "type": "string" } },
                "required": ["script"]
            }
        },
        {
            "name": "console",
            "description": "Return captured console errors/warnings from the active browser session.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "cookies",
            "description": "Inspect, set, or clear cookies in the persistent browser profile.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["get", "set", "clear"] },
                    "name": { "type": "string" },
                    "value": { "type": "string" },
                    "url": { "type": "string" }
                },
                "required": ["action"]
            }
        },
        {
            "name": "close",
            "description": "Close the active headless browser process cleanly.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

fn text_ok(text: impl Into<String>) -> Value {
    json!({ "content": [{ "type": "text", "text": text.into() }], "isError": false })
}

fn text_err(text: impl Into<String>) -> Value {
    json!({ "content": [{ "type": "text", "text": text.into() }], "isError": true })
}

async fn handle_tool_call(state: &Arc<Mutex<BrowserState>>, name: &str, args: &Value) -> Value {
    if name == "close" {
        state.lock().await.close().await;
        return text_ok("Closed browser session.");
    }

    let mut st = state.lock().await;
    let page = match st.ensure_page().await {
        Ok(p) => p,
        Err(e) => return text_err(e),
    };

    match name {
        "open" => {
            let url = args.get("url").and_then(Value::as_str).unwrap_or("").trim();
            if url.is_empty() {
                return text_err("Missing required string `url`.");
            }
            match page.goto(url).await {
                Ok(_) => {
                    st.current_url = url.to_string();
                    let title = page
                        .get_title()
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    text_ok(format!("Opened `{url}` (title: {title:?})."))
                }
                Err(e) => text_err(format!("Failed to open `{url}`: {e}")),
            }
        }
        "snapshot" => {
            let js = r#"(() => {
                const out = [];
                const els = document.querySelectorAll('a,button,input,textarea,select,[role="button"],h1,h2,h3');
                let i = 0;
                for (const el of els) {
                    if (i >= 60) break;
                    const r = el.getBoundingClientRect();
                    if (r.width === 0 && r.height === 0) continue;
                    const tag = el.tagName.toLowerCase();
                    const text = (el.innerText || el.value || el.getAttribute('aria-label') || el.placeholder || '').trim().replace(/\s+/g,' ').slice(0,80);
                    const id = el.id ? '#' + el.id : '';
                    out.push(`[${i}] <${tag}${id}> ${text}`);
                    i++;
                }
                const imgs = Array.from(document.querySelectorAll('img')).slice(0, 15).map(im => `img: alt=${JSON.stringify(im.alt||'')} natural=${im.naturalWidth}x${im.naturalHeight} src=${im.currentSrc||im.src}`);
                return `Title: ${document.title}\nURL: ${location.href}\nElements:\n${out.join('\n')}${imgs.length ? '\nImages:\n' + imgs.join('\n') : ''}`;
            })()"#;
            match page.evaluate(js).await {
                Ok(v) => text_ok(v.into_value::<String>().unwrap_or_default()),
                Err(e) => text_err(format!("Snapshot failed: {e}")),
            }
        }
        "screenshot" => {
            let full_page = args.get("full_page").and_then(Value::as_bool).unwrap_or(false);
            let params = ScreenshotParams::builder()
                .format(CaptureScreenshotFormat::Png)
                .full_page(full_page)
                .build();
            match page.screenshot(params).await {
                Ok(bytes) => json!({
                    "content": [
                        { "type": "text", "text": format!("Captured screenshot ({} bytes PNG) of `{}`.", bytes.len(), st.current_url) },
                        { "type": "image", "mimeType": "image/png", "data": BASE64_STANDARD.encode(&bytes) }
                    ],
                    "isError": false
                }),
                Err(e) => text_err(format!("Screenshot failed: {e}")),
            }
        }
        "click" => {
            let sel = args.get("selector").and_then(Value::as_str).unwrap_or("");
            if sel.is_empty() {
                return text_err("Missing required string `selector`.");
            }
            match page.find_element(sel).await {
                Ok(el) => match el.click().await {
                    Ok(_) => text_ok(format!("Clicked `{sel}`.")),
                    Err(e) => text_err(format!("Click failed on `{sel}`: {e}")),
                },
                Err(e) => text_err(format!("Element `{sel}` not found: {e}")),
            }
        }
        "type" => {
            let sel = args.get("selector").and_then(Value::as_str).unwrap_or("");
            let text = args.get("text").and_then(Value::as_str).unwrap_or("");
            if sel.is_empty() {
                return text_err("Missing required string `selector`.");
            }
            if text.is_empty() {
                return text_err("Missing required string `text`.");
            }
            match page.find_element(sel).await {
                Ok(el) => match el.click().await {
                    Ok(_) => match el.type_str(text).await {
                        Ok(_) => text_ok(format!("Typed {} char(s) into `{sel}`.", text.chars().count())),
                        Err(e) => text_err(format!("Type failed: {e}")),
                    },
                    Err(e) => text_err(format!("Focus click failed: {e}")),
                },
                Err(e) => text_err(format!("Element `{sel}` not found: {e}")),
            }
        }
        "key" => {
            let key = args.get("key").and_then(Value::as_str).unwrap_or("Enter").trim();
            if key.is_empty() {
                return text_err("Missing required string `key`.");
            }
            let Some(def) = get_key_definition(key) else {
                return text_err(format!(
                    "Unknown key `{key}` (use e.g. `Enter`, `Tab`, `Escape`)."
                ));
            };
            // Real CDP input, not a synthetic DOM event: untrusted
            // (`isTrusted=false`) KeyboardEvents never trigger default
            // actions like Enter-to-submit.
            let mut cmd = DispatchKeyEventParams::builder()
                .key(def.key)
                .code(def.code)
                .windows_virtual_key_code(def.key_code)
                .native_virtual_key_code(def.key_code);
            let down_type = if let Some(txt) = def.text {
                cmd = cmd.text(txt);
                DispatchKeyEventType::KeyDown
            } else if def.key.len() == 1 {
                cmd = cmd.text(def.key);
                DispatchKeyEventType::KeyDown
            } else {
                DispatchKeyEventType::RawKeyDown
            };
            let down = cmd.clone().r#type(down_type).build();
            let up = cmd.r#type(DispatchKeyEventType::KeyUp).build();
            match (down, up) {
                (Ok(down), Ok(up)) => match page.execute(down).await {
                    Ok(_) => match page.execute(up).await {
                        Ok(_) => text_ok(format!("Dispatched key `{key}`.")),
                        Err(e) => text_err(format!("Key dispatch failed: {e}")),
                    },
                    Err(e) => text_err(format!("Key dispatch failed: {e}")),
                },
                (Err(e), _) | (_, Err(e)) => text_err(format!("Key mapping failed: {e}")),
            }
        }
        "scroll" => {
            let dy = args.get("delta_y").and_then(Value::as_f64).unwrap_or(500.0);
            match page.evaluate(format!("window.scrollBy(0, {dy})")).await {
                Ok(_) => text_ok(format!("Scrolled by {dy}px.")),
                Err(e) => text_err(format!("Scroll failed: {e}")),
            }
        }
        "eval" => {
            let script = args.get("script").and_then(Value::as_str).unwrap_or("");
            match page.evaluate(script).await {
                Ok(v) => {
                    let body = v
                        .value()
                        .and_then(|val| serde_json::to_string_pretty(val).ok())
                        .unwrap_or_else(|| "null".into());
                    text_ok(body)
                }
                Err(e) => text_err(format!("Eval failed: {e}")),
            }
        }
        "console" => {
            let logs = st.console_logs.lock().await;
            if logs.is_empty() {
                text_ok("(no console errors/warnings captured)")
            } else {
                text_ok(logs.iter().cloned().collect::<Vec<_>>().join("\n"))
            }
        }
        "cookies" => {
            let op = args.get("action").and_then(Value::as_str).unwrap_or("get");
            match op {
                "clear" => match page.execute(ClearBrowserCookiesParams::default()).await {
                    Ok(_) => text_ok("Cleared browser cookies."),
                    Err(e) => text_err(format!("Clear cookies failed: {e}")),
                },
                "set" => {
                    let name = args.get("name").and_then(Value::as_str).unwrap_or("");
                    let value = args.get("value").and_then(Value::as_str).unwrap_or("");
                    let url = args
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or(&st.current_url);
                    let params = SetCookieParams::builder()
                        .name(name)
                        .value(value)
                        .url(url)
                        .build()
                        .map_err(|e| e.to_string());
                    match params {
                        Ok(p) => match page.execute(p).await {
                            Ok(_) => text_ok(format!("Set cookie `{name}` on `{url}`.")),
                            Err(e) => text_err(format!("Set cookie failed: {e}")),
                        },
                        Err(e) => text_err(e),
                    }
                }
                _ => match page.execute(GetCookiesParams::default()).await {
                    Ok(res) => text_ok(
                        serde_json::to_string_pretty(&res.result.cookies)
                            .unwrap_or_else(|_| "[]".into()),
                    ),
                    Err(e) => text_err(format!("Get cookies failed: {e}")),
                },
            }
        }
        other => text_err(format!("Unknown tool `{other}`.")),
    }
}

fn default_profile_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(local)
                .join("g-code")
                .join("g-space")
                .join("modules")
                .join("g-code-browser")
                .join("data");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("g-code")
            .join("g-space")
            .join("modules")
            .join("g-code-browser")
            .join("data");
    }
    std::env::temp_dir().join("g-code-browser-profile")
}

fn detect_chromium_binary() -> Option<String> {
    #[cfg(windows)]
    {
        let mut candidates: Vec<String> = [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ]
        .iter()
        .map(|c| c.to_string())
        .collect();
        // Per-user installs live under %LOCALAPPDATA%.
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let base = PathBuf::from(local);
            candidates.push(
                base.join(r"Google\Chrome\Application\chrome.exe").to_string_lossy().to_string(),
            );
            candidates.push(
                base.join(r"Microsoft\Edge\Application\msedge.exe")
                    .to_string_lossy()
                    .to_string(),
            );
        }
        for c in candidates {
            if Path::new(&c).exists() {
                return Some(c);
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        for c in [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ] {
            if Path::new(c).exists() {
                return Some(c.to_string());
            }
        }
        None
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        for name in ["google-chrome", "chromium", "chromium-browser", "microsoft-edge"] {
            if let Ok(out) = std::process::Command::new("which").arg(name).output()
                && out.status.success()
            {
                let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !p.is_empty() {
                    return Some(p);
                }
            }
        }
        None
    }
}
