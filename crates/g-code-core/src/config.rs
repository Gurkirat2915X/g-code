//! Provider profile configuration, built-in presets, and env-var key lookup.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::paths::AppPaths;
use crate::provider::ProviderError;

/// Wire protocol family spoken by a provider endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    OpenAiCompat,
    Anthropic,
}

/// Optional protocol quirks and custom headers for a provider profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderQuirks {
    pub extra_headers: BTreeMap<String, String>,
    pub send_stream_usage: bool,
}

impl Default for ProviderQuirks {
    fn default() -> Self {
        Self {
            extra_headers: BTreeMap::new(),
            send_stream_usage: true,
        }
    }
}

/// Where a resolved API key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKeySource {
    ProcessEnv,
    DotEnv,
    AuthStore,
}

impl ApiKeySource {
    pub fn label(&self) -> &'static str {
        match self {
            Self::ProcessEnv => "env",
            Self::DotEnv => ".env",
            Self::AuthStore => "auth.json",
        }
    }
}

/// Persisted global API keys stored under `%APPDATA%\g-code\auth.json`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthStore {
    pub keys: BTreeMap<String, String>,
}

impl AuthStore {
    /// Loads `auth.json` from `path`, returning an empty store if the file does not exist yet.
    pub fn load(path: &Path) -> io::Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        let parsed = serde_json::from_str(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(parsed)
    }

    /// Saves `auth.json` to `path`, creating parent directories and restricting Unix permissions.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(path)?;
            file.write_all(json.as_bytes())?;
            file.flush()?;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        #[cfg(not(unix))]
        fs::write(path, json)?;

        Ok(())
    }

    pub fn get_key(&self, profile: &str) -> Option<&str> {
        self.keys
            .get(profile)
            .map(String::as_str)
            .filter(|v| !v.trim().is_empty())
    }

    pub fn set_key(&mut self, profile: impl Into<String>, key: impl Into<String>) {
        let key = key.into().trim().to_string();
        let profile = profile.into();
        if key.is_empty() {
            self.keys.remove(&profile);
        } else {
            self.keys.insert(profile, key);
        }
    }

    pub fn remove_key(&mut self, profile: &str) {
        self.keys.remove(profile);
    }

    pub fn has_any_key(&self) -> bool {
        self.keys.values().any(|v| !v.trim().is_empty())
    }

    /// Imports matching provider keys from OpenCode's `auth.json` (`{"nvidia":{"key":"..."}}`).
    pub fn import_opencode_keys(&mut self, opencode_auth_path: &Path) -> io::Result<usize> {
        if !opencode_auth_path.exists() {
            return Ok(0);
        }
        let raw = fs::read_to_string(opencode_auth_path)?;
        let map: BTreeMap<String, serde_json::Value> = serde_json::from_str(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        let mut imported = 0usize;
        for (name, val) in map {
            if let Some(key) = val.get("key").and_then(|k| k.as_str()) {
                let trimmed = key.trim();
                if !trimmed.is_empty() && self.get_key(&name).is_none() {
                    self.keys.insert(name, trimmed.to_string());
                    imported += 1;
                }
            }
        }
        Ok(imported)
    }
}

/// Connection settings for a named provider profile (e.g. `nvidia`, `openrouter`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProfile {
    pub kind: ProviderKind,
    pub base_url: String,
    pub api_key_env: String,
    pub default_model: String,
    #[serde(default)]
    pub quirks: ProviderQuirks,
}

impl ProviderProfile {
    /// Reads this profile's API key from the process environment.
    pub fn resolve_api_key(&self, profile_name: &str) -> Result<String, ProviderError> {
        self.resolve_api_key_with(profile_name, |name| std::env::var(name).ok())
    }

    /// Reads this profile's API key from process env first, falling back to parsed `.env` values.
    pub fn resolve_api_key_with_dotenv(
        &self,
        profile_name: &str,
        dotenv: &BTreeMap<String, String>,
    ) -> Result<String, ProviderError> {
        self.resolve_api_key_with_sources(profile_name, dotenv, &AuthStore::default())
            .map(|(key, _)| key)
    }

    /// Resolves key in order: `ProcessEnv` → `DotEnv` → `AuthStore`, returning `(key, source)`.
    pub fn resolve_api_key_with_sources(
        &self,
        profile_name: &str,
        dotenv: &BTreeMap<String, String>,
        auth: &AuthStore,
    ) -> Result<(String, ApiKeySource), ProviderError> {
        if let Ok(val) = std::env::var(&self.api_key_env) {
            if !val.trim().is_empty() {
                return Ok((val, ApiKeySource::ProcessEnv));
            }
        }
        if let Some(val) = dotenv.get(&self.api_key_env) {
            if !val.trim().is_empty() {
                return Ok((val.clone(), ApiKeySource::DotEnv));
            }
        }
        if let Some(val) = auth.get_key(profile_name) {
            return Ok((val.to_string(), ApiKeySource::AuthStore));
        }

        Err(ProviderError::MissingApiKey {
            profile: profile_name.to_string(),
            env_var: self.api_key_env.clone(),
        })
    }

    /// Reads this profile's API key using a custom lookup function (useful in tests).
    pub fn resolve_api_key_with<F>(
        &self,
        profile_name: &str,
        lookup: F,
    ) -> Result<String, ProviderError>
    where
        F: FnOnce(&str) -> Option<String>,
    {
        match lookup(&self.api_key_env) {
            Some(key) if !key.trim().is_empty() => Ok(key),
            _ => Err(ProviderError::MissingApiKey {
                profile: profile_name.to_string(),
                env_var: self.api_key_env.clone(),
            }),
        }
    }
}

fn default_true() -> bool {
    true
}

/// Configuration for one Model Context Protocol (MCP) server (stdio or streamable HTTP).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpServerConfig {
    /// Executable command for child stdio transport.
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
    /// Streamable HTTP endpoint URL (e.g. `https://example.com/mcp`).
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    /// Allows temporarily disabling a server without removing its config.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// When `true`, tools from this server run without interactive Ask/Auto prompts.
    pub auto_allow: bool,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            url: None,
            headers: BTreeMap::new(),
            enabled: true,
            auto_allow: false,
        }
    }
}

impl McpServerConfig {
    /// Returns `true` when configured as a local child process transport.
    pub fn is_stdio(&self) -> bool {
        self.command
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty())
    }

    /// Returns `true` when configured as an HTTP transport without a local child command.
    pub fn is_http(&self) -> bool {
        !self.is_stdio() && self.url.as_deref().is_some_and(|u| !u.trim().is_empty())
    }

    /// Stable fingerprint used by workspace trust verification for project `.mcp.json` files.
    pub fn trust_fingerprint(&self) -> String {
        format!(
            "cmd={}|args={:?}|cwd={}|url={}",
            self.command.as_deref().unwrap_or(""),
            self.args,
            self.cwd.as_deref().unwrap_or(""),
            self.url.as_deref().unwrap_or("")
        )
    }
}

/// Top-level `[mcp]` configuration block in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct McpConfig {
    pub servers: BTreeMap<String, McpServerConfig>,
}

/// Expands `${VAR}` and `${VAR:-default}` placeholders using `.env` values and process env.
pub fn expand_env_vars(raw: &str, dotenv: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let expr = &after[..end];
        let (var_name, fallback) = match expr.split_once(":-") {
            Some((k, def)) => (k.trim(), Some(def)),
            None => (expr.trim(), None),
        };
        let resolved = std::env::var(var_name)
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| dotenv.get(var_name).filter(|v| !v.is_empty()).cloned())
            .or_else(|| fallback.map(ToOwned::to_owned))
            .unwrap_or_default();
        out.push_str(&resolved);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Loads workspace-scoped MCP servers from `<cwd>/.mcp.json` and `<cwd>/.g-code/mcp.json`.
pub fn load_workspace_mcp_servers(cwd: &Path) -> BTreeMap<String, McpServerConfig> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct McpJsonFile {
        #[serde(default)]
        mcp_servers: BTreeMap<String, McpServerConfig>,
        #[serde(default)]
        servers: BTreeMap<String, McpServerConfig>,
    }

    let mut out = BTreeMap::new();
    for path in [cwd.join(".mcp.json"), cwd.join(".g-code").join("mcp.json")] {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<McpJsonFile>(&raw) else {
            eprintln!(
                "warning: failed to parse MCP servers config `{}` — ignoring it",
                path.display()
            );
            continue;
        };
        for (k, v) in parsed.mcp_servers {
            out.insert(k, v);
        }
        for (k, v) in parsed.servers {
            out.insert(k, v);
        }
    }
    out
}

/// Persisted trust decisions for project `.mcp.json` stdio commands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpTrustStore {
    #[serde(default)]
    pub trusted: BTreeMap<String, BTreeMap<String, String>>,
}

impl McpTrustStore {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_else(|err| {
            eprintln!(
                "warning: failed to parse MCP trust store `{}` ({err}) — resetting to defaults",
                path.display()
            );
            Self::default()
        })
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        fs::write(path, body)
    }

    pub fn is_trusted(&self, cwd: &Path, server_name: &str, cfg: &McpServerConfig) -> bool {
        let key = workspace_trust_key(cwd);
        self.trusted
            .get(&key)
            .and_then(|map| map.get(server_name))
            .is_some_and(|fp| fp == &cfg.trust_fingerprint())
    }

    pub fn trust_workspace_servers(
        &mut self,
        cwd: &Path,
        servers: &BTreeMap<String, McpServerConfig>,
    ) {
        let key = workspace_trust_key(cwd);
        let entry = self.trusted.entry(key).or_default();
        for (name, cfg) in servers {
            entry.insert(name.clone(), cfg.trust_fingerprint());
        }
    }
}

fn workspace_trust_key(cwd: &Path) -> String {
    cwd.to_string_lossy().to_ascii_lowercase()
}

/// Preferred backend for the built-in `web_search` tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchProvider {
    #[default]
    Auto,
    Tavily,
    Brave,
    Exa,
    #[serde(alias = "duckduckgo")]
    DuckDuckGo,
}

impl WebSearchProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Tavily => "tavily",
            Self::Brave => "brave",
            Self::Exa => "exa",
            Self::DuckDuckGo => "duckduckgo",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "tavily" => Some(Self::Tavily),
            "brave" => Some(Self::Brave),
            "exa" => Some(Self::Exa),
            "duckduckgo" | "duck_duck_go" | "ddg" => Some(Self::DuckDuckGo),
            _ => None,
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Auto => Self::Tavily,
            Self::Tavily => Self::Brave,
            Self::Brave => Self::Exa,
            Self::Exa => Self::DuckDuckGo,
            Self::DuckDuckGo => Self::Auto,
        }
    }
}

/// Optional global `[web_search]` settings in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WebSearchSettings {
    pub provider: WebSearchProvider,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tavily_api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brave_api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exa_api_key: Option<String>,
}

/// Optional global `[sound]` notification settings in `config.toml` (OpenCode-style events).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundSettings {
    pub enabled: bool,
    pub startup: bool,
    pub permission: bool,
    pub complete: bool,
    pub error: bool,
    pub tool: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub complete_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_file: Option<String>,
}

impl Default for SoundSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            startup: true,
            permission: true,
            complete: true,
            error: true,
            tool: false,
            startup_file: None,
            permission_file: None,
            complete_file: None,
            error_file: None,
            tool_file: None,
        }
    }
}

/// Action returned by a granular `[permissions.<tool>]` rule in `config.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleAction {
    Allow,
    Ask,
    Deny,
}

/// OpenCode-style granular per-tool permission rules (`tool -> pattern -> allow|ask|deny`).
pub type PermissionRules = BTreeMap<String, BTreeMap<String, RuleAction>>;

/// Top-level configuration loaded from `config.toml` with built-in provider defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub default_profile: String,
    pub max_steps: usize,
    pub profiles: BTreeMap<String, ProviderProfile>,
    pub mcp: McpConfig,
    pub web_search: WebSearchSettings,
    pub sound: SoundSettings,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub permissions: PermissionRules,
    pub hooks: crate::hooks::HookConfig,
    /// Opt-in: replace installed `g-space` module binaries (e.g. `g-hub`,
    /// `g-code-browser`) automatically at TUI startup. Default `false` —
    /// module updates should be an explicit user action.
    pub auto_update_modules: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut profiles = BTreeMap::new();

        profiles.insert(
            "nvidia".into(),
            ProviderProfile {
                kind: ProviderKind::OpenAiCompat,
                base_url: "https://integrate.api.nvidia.com/v1".into(),
                api_key_env: "NVIDIA_API_KEY".into(),
                default_model: "nvidia/nemotron-3.5-super-vl-120b-a12b".into(),
                quirks: ProviderQuirks::default(),
            },
        );

        let mut openrouter_headers = BTreeMap::new();
        openrouter_headers.insert("X-Title".into(), "g-code".into());
        profiles.insert(
            "openrouter".into(),
            ProviderProfile {
                kind: ProviderKind::OpenAiCompat,
                base_url: "https://openrouter.ai/api/v1".into(),
                api_key_env: "OPENROUTER_API_KEY".into(),
                default_model: "nvidia/nemotron-3.5-super-vl:free".into(),
                quirks: ProviderQuirks {
                    extra_headers: openrouter_headers,
                    send_stream_usage: true,
                },
            },
        );

        profiles.insert(
            "openai".into(),
            ProviderProfile {
                kind: ProviderKind::OpenAiCompat,
                base_url: "https://api.openai.com/v1".into(),
                api_key_env: "OPENAI_API_KEY".into(),
                default_model: "gpt-4.1".into(),
                quirks: ProviderQuirks::default(),
            },
        );

        profiles.insert(
            "anthropic".into(),
            ProviderProfile {
                kind: ProviderKind::Anthropic,
                base_url: "https://api.anthropic.com/v1".into(),
                api_key_env: "ANTHROPIC_API_KEY".into(),
                default_model: "claude-sonnet-5-6".into(),
                quirks: ProviderQuirks::default(),
            },
        );

        profiles.insert(
            "opencode-go".into(),
            ProviderProfile {
                kind: ProviderKind::OpenAiCompat,
                base_url: "https://opencode.ai/inference/go/openai/v1".into(),
                api_key_env: "OPENCODE_API_KEY".into(),
                default_model: "glm-5.3".into(),
                quirks: ProviderQuirks::default(),
            },
        );

        Self {
            default_profile: String::new(),
            max_steps: 25,
            profiles,
            mcp: McpConfig::default(),
            web_search: WebSearchSettings::default(),
            sound: SoundSettings::default(),
            permissions: BTreeMap::new(),
            hooks: crate::hooks::HookConfig::default(),
            auto_update_modules: false,
        }
    }
}

impl AppConfig {
    /// Loads global `config.toml` from `paths` if present, merging cleanly onto built-in presets.
    pub fn load_from_paths(paths: &AppPaths) -> io::Result<Self> {
        let path = paths.config_file();
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&path)?;
        Self::from_toml_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Saves the full configuration TOML to `path`, creating parent directories as needed.
    pub fn save_to_path(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self).map_err(io::Error::other)?;
        fs::write(path, body)
    }

    /// Adds or updates a custom OpenAI-compatible provider profile.
    pub fn upsert_custom_openai_profile(
        &mut self,
        name: impl Into<String>,
        base_url: impl Into<String>,
        default_model: impl Into<String>,
    ) {
        let name = name.into().trim().to_lowercase();
        let env_name = format!(
            "{}_API_KEY",
            name.chars()
                .map(|c| if c.is_ascii_alphanumeric() {
                    c.to_ascii_uppercase()
                } else {
                    '_'
                })
                .collect::<String>()
        );
        self.profiles.insert(
            name,
            ProviderProfile {
                kind: ProviderKind::OpenAiCompat,
                base_url: base_url.into().trim().to_string(),
                api_key_env: env_name,
                default_model: default_model.into().trim().to_string(),
                quirks: ProviderQuirks::default(),
            },
        );
    }

    /// Returns true if any configured provider profile currently has a usable API key.
    pub fn has_any_configured_key(
        &self,
        dotenv: &BTreeMap<String, String>,
        auth: &AuthStore,
    ) -> bool {
        self.profiles.iter().any(|(name, prof)| {
            prof.resolve_api_key_with_sources(name, dotenv, auth)
                .is_ok()
        })
    }

    /// Parses user TOML and merges profile overrides cleanly onto built-in presets.
    pub fn from_toml_str(input: &str) -> Result<Self, toml::de::Error> {
        #[derive(Deserialize)]
        struct PartialConfig {
            default_profile: Option<String>,
            max_steps: Option<usize>,
            #[serde(default)]
            profiles: BTreeMap<String, ProviderProfile>,
            #[serde(default)]
            mcp: McpConfig,
            #[serde(default)]
            web_search: WebSearchSettings,
            #[serde(default)]
            sound: SoundSettings,
            #[serde(default)]
            permissions: PermissionRules,
            #[serde(default)]
            hooks: crate::hooks::HookConfig,
        }

        let parsed: PartialConfig = toml::from_str(input)?;
        let mut config = Self::default();

        if let Some(default_profile) = parsed.default_profile {
            config.default_profile = default_profile;
        }
        if let Some(max_steps) = parsed.max_steps {
            config.max_steps = max_steps;
        }
        for (name, profile) in parsed.profiles {
            config.profiles.insert(name, profile);
        }
        config.mcp = parsed.mcp;
        config.web_search = parsed.web_search;
        config.sound = parsed.sound;
        config.permissions = parsed.permissions;
        config.hooks = parsed.hooks;

        Ok(config)
    }

    /// Returns `default_profile` if present in `profiles`, otherwise falls back to the first
    /// profile that has an API key configured (or `None` if no provider is ready).
    pub fn effective_default_profile(
        &self,
        dotenv: &BTreeMap<String, String>,
        auth: &AuthStore,
    ) -> Option<String> {
        let def = self.default_profile.trim();
        if !def.is_empty() && self.profiles.contains_key(def) {
            return Some(def.to_string());
        }
        self.profiles
            .iter()
            .find(|(name, p)| p.resolve_api_key_with_sources(name, dotenv, auth).is_ok())
            .map(|(name, _)| name.clone())
    }

    /// Resolves `"profile"` or `"profile:model"` (or the default profile when `None`) into `(name, profile, model)`.
    pub fn resolve_target<'a>(
        &'a self,
        spec: Option<&str>,
    ) -> Result<(&'a str, &'a ProviderProfile, String), ProviderError> {
        let raw = spec.unwrap_or(&self.default_profile);
        let (profile_name, model_override) = match raw.split_once(':') {
            Some((profile, model)) => {
                let m = model.trim();
                (profile.trim(), (!m.is_empty()).then_some(m))
            }
            None => (raw.trim(), None),
        };
        if profile_name.is_empty() {
            return Err(ProviderError::UnknownProfile(
                "(not configured — run `g-code setup` or pass `--model <profile[:model]>`)".into(),
            ));
        }

        let (stored_name, profile) = self
            .profiles
            .get_key_value(profile_name)
            .ok_or_else(|| ProviderError::UnknownProfile(profile_name.to_string()))?;

        let model = model_override
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| profile.default_model.clone());

        Ok((stored_name.as_str(), profile, model))
    }
}

/// Parses `KEY=VALUE` lines from `.env` content without mutating process-global state.
pub fn parse_dotenv_str(input: &str) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    for raw_line in input.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(line);
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let val = strip_matching_quotes(val.trim());
        vars.insert(key.to_string(), val.to_string());
    }
    vars
}

fn strip_matching_quotes(value: &str) -> &str {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

/// Reads and parses a `.env` file if present, returning an empty map otherwise.
pub fn load_dotenv_file(path: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(path)
        .map(|contents| parse_dotenv_str(&contents))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_includes_nvidia_and_openrouter_presets() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.default_profile, "");
        assert!(cfg.profiles.contains_key("nvidia"));
        assert!(cfg.profiles.contains_key("openrouter"));
        assert!(cfg.profiles.contains_key("anthropic"));
        assert!(cfg.profiles.contains_key("openai"));
    }

    #[test]
    fn default_config_includes_opencode_go_preset() {
        let cfg = AppConfig::default();
        let profile = &cfg.profiles["opencode-go"];
        assert_eq!(profile.kind, ProviderKind::OpenAiCompat);
        assert_eq!(profile.base_url, "https://opencode.ai/inference/go/openai/v1");
        assert_eq!(profile.api_key_env, "OPENCODE_API_KEY");
        assert_eq!(profile.default_model, "glm-5.3");
    }

    #[test]
    fn from_toml_str_merges_without_erasing_builtin_presets() {
        let cfg = AppConfig::from_toml_str(
            r#"
default_profile = "openrouter"
max_steps = 40
"#,
        )
        .unwrap();

        assert_eq!(cfg.default_profile, "openrouter");
        assert_eq!(cfg.max_steps, 40);
        assert!(cfg.profiles.contains_key("nvidia"));
    }

    #[test]
    fn resolve_target_handles_profile_and_model_override() {
        let cfg = AppConfig::default();

        let (name, profile, model) = cfg
            .resolve_target(Some("openrouter:deepseek/deepseek-r1"))
            .unwrap();
        assert_eq!(name, "openrouter");
        assert_eq!(profile.kind, ProviderKind::OpenAiCompat);
        assert_eq!(model, "deepseek/deepseek-r1");

        assert!(cfg.resolve_target(None).is_err());
    }

    #[test]
    fn resolve_api_key_reports_missing_and_blank_keys() {
        let cfg = AppConfig::default();
        let nvidia = &cfg.profiles["nvidia"];

        let missing = nvidia.resolve_api_key_with("nvidia", |_| None).unwrap_err();
        assert!(matches!(missing, ProviderError::MissingApiKey { .. }));

        let blank = nvidia
            .resolve_api_key_with("nvidia", |_| Some("   ".into()))
            .unwrap_err();
        assert!(matches!(blank, ProviderError::MissingApiKey { .. }));

        let ok = nvidia
            .resolve_api_key_with("nvidia", |_| Some("nvapi-test".into()))
            .unwrap();
        assert_eq!(ok, "nvapi-test");
    }

    #[test]
    fn parse_dotenv_str_handles_comments_exports_and_quotes() {
        let parsed = parse_dotenv_str(
            r#"
# Comment line
NVIDIA_API_KEY="nvapi-abc123"
export OPENROUTER_API_KEY='sk-or-xyz'
EMPTY=
"#,
        );

        assert_eq!(
            parsed.get("NVIDIA_API_KEY").map(String::as_str),
            Some("nvapi-abc123")
        );
        assert_eq!(
            parsed.get("OPENROUTER_API_KEY").map(String::as_str),
            Some("sk-or-xyz")
        );
        assert_eq!(parsed.get("EMPTY").map(String::as_str), Some(""));
    }

    #[test]
    fn auth_store_saves_loads_imports_opencode_and_precedence_works() {
        let dir = std::env::temp_dir().join(format!("g_code_auth_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let opencode_path = dir.join("opencode_auth.json");
        fs::write(
            &opencode_path,
            r#"{"nvidia":{"type":"api","key":"nvapi-imported"},"openrouter":{"type":"api","key":"sk-or-imported"}}"#,
        )
        .unwrap();

        let mut auth = AuthStore::default();
        assert_eq!(auth.import_opencode_keys(&opencode_path).unwrap(), 2);
        assert_eq!(auth.get_key("nvidia"), Some("nvapi-imported"));

        let auth_path = dir.join("auth.json");
        auth.save(&auth_path).unwrap();
        let reloaded = AuthStore::load(&auth_path).unwrap();
        assert_eq!(reloaded, auth);

        let cfg = AppConfig::default();
        let mut dotenv = BTreeMap::new();
        // AuthStore fallback when env & .env are empty
        let (k1, s1) = cfg.profiles["nvidia"]
            .resolve_api_key_with_sources("nvidia", &dotenv, &reloaded)
            .unwrap();
        assert_eq!(k1, "nvapi-imported");
        assert_eq!(s1, ApiKeySource::AuthStore);

        // .env overrides AuthStore
        dotenv.insert("NVIDIA_API_KEY".into(), "nvapi-from-dotenv".into());
        let (k2, s2) = cfg.profiles["nvidia"]
            .resolve_api_key_with_sources("nvidia", &dotenv, &reloaded)
            .unwrap();
        assert_eq!(k2, "nvapi-from-dotenv");
        assert_eq!(s2, ApiKeySource::DotEnv);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_config_and_workspace_json_and_trust_store_work() {
        let dir = std::env::temp_dir().join(format!("g_code_mcp_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let toml_cfg = r#"
[mcp.servers.github]
url = "https://api.githubcopilot.com/mcp/"
auto_allow = true

[mcp.servers.github.headers]
Authorization = "Bearer ${GITHUB_TEST_TOKEN:-fallback}"
"#;
        let parsed = AppConfig::from_toml_str(toml_cfg).unwrap();
        let gh = &parsed.mcp.servers["github"];
        assert!(gh.is_http());
        assert!(gh.auto_allow);

        let mut dotenv = BTreeMap::new();
        assert_eq!(
            expand_env_vars(&gh.headers["Authorization"], &dotenv),
            "Bearer fallback"
        );
        dotenv.insert("GITHUB_TEST_TOKEN".into(), "tok123".into());
        assert_eq!(
            expand_env_vars(&gh.headers["Authorization"], &dotenv),
            "Bearer tok123"
        );

        fs::write(
            dir.join(".mcp.json"),
            r#"{"mcpServers":{"fs":{"command":"npx","args":["-y","@modelcontextprotocol/server-filesystem","."]}}}"#,
        )
        .unwrap();
        let ws = load_workspace_mcp_servers(&dir);
        assert!(ws.contains_key("fs"));
        assert!(ws["fs"].is_stdio());

        let trust_path = dir.join("trusted_mcp.json");
        let mut trust = McpTrustStore::default();
        assert!(!trust.is_trusted(&dir, "fs", &ws["fs"]));
        trust.trust_workspace_servers(&dir, &ws);
        trust.save(&trust_path).unwrap();
        let reloaded = McpTrustStore::load(&trust_path);
        assert!(reloaded.is_trusted(&dir, "fs", &ws["fs"]));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn web_search_settings_roundtrip_in_toml_config() {
        let cfg = AppConfig::from_toml_str(
            r#"
[web_search]
provider = "brave"
brave_api_key = "${BRAVE_TEST_KEY}"
"#,
        )
        .unwrap();
        assert_eq!(cfg.web_search.provider, WebSearchProvider::Brave);
        assert_eq!(
            cfg.web_search.brave_api_key.as_deref(),
            Some("${BRAVE_TEST_KEY}")
        );
        assert!(cfg.web_search.tavily_api_key.is_none());

        let encoded = toml::to_string_pretty(&cfg).unwrap();
        assert!(encoded.contains("[web_search]"));
        assert!(encoded.contains("provider = \"brave\""));
        assert!(!encoded.contains("tavily_api_key"));
    }

    #[test]
    fn sound_settings_roundtrip_in_toml_config() {
        let cfg = AppConfig::from_toml_str(
            r#"
[sound]
enabled = true
tool = true
complete = false
complete_file = "C:/sounds/done.wav"
"#,
        )
        .unwrap();
        assert!(cfg.sound.enabled);
        assert!(cfg.sound.permission);
        assert!(!cfg.sound.complete);
        assert!(cfg.sound.error);
        assert!(cfg.sound.tool);
        assert_eq!(
            cfg.sound.complete_file.as_deref(),
            Some("C:/sounds/done.wav")
        );
    }

    #[test]
    fn permission_rules_roundtrip_in_toml_config() {
        let cfg = AppConfig::from_toml_str(
            r#"
[permissions.edit]
"*" = "allow"
".env*" = "ask"
"**/*.lock" = "deny"

[permissions.run_command]
"git status*" = "allow"
"git push*" = "ask"
"#,
        )
        .unwrap();
        assert_eq!(cfg.permissions["edit"]["*"], RuleAction::Allow);
        assert_eq!(cfg.permissions["edit"][".env*"], RuleAction::Ask);
        assert_eq!(cfg.permissions["edit"]["**/*.lock"], RuleAction::Deny);
        assert_eq!(
            cfg.permissions["run_command"]["git status*"],
            RuleAction::Allow
        );
    }
}
