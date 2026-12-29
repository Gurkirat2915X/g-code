//! 3-tier tool execution policy (`Ask`, `Auto`, `Yolo`) with session-scoped grants.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{PermissionRules, RuleAction};
use crate::patch::patch_target_paths;
use crate::tools::{extract_path_arg, preview_tool_diff, resolve_workspace_path};

/// User-selectable permission tier controlling which agent tools run automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Auto-allows read-only workspace tools; prompts on writes, edits, shell, and external paths.
    Ask,
    /// Auto-allows workspace reads, writes, and edits; still prompts on `run_command` and external paths.
    #[default]
    Auto,
    /// Auto-approves all workspace tools and `run_command`.
    Yolo,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::Yolo => "yolo",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask",
            Self::Auto => "Auto",
            Self::Yolo => "Yolo",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Ask => Self::Auto,
            Self::Auto => Self::Yolo,
            Self::Yolo => Self::Ask,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Self::Ask),
            "auto" => Some(Self::Auto),
            "yolo" => Some(Self::Yolo),
            _ => None,
        }
    }
}

/// Interactive preview shown when a tool requires explicit user approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalPreview {
    pub tool_name: String,
    pub summary: String,
    pub detail: Option<String>,
    pub session_key: String,
}

/// Policy outcome for one candidate tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    AskUser(ApprovalPreview),
    Deny(String),
}

/// Evaluates whether a tool call executes automatically or requires user confirmation.
#[derive(Debug, Clone, Default)]
pub struct PolicyEngine {
    pub mode: PermissionMode,
    session_allowed: HashSet<String>,
    rules: PermissionRules,
    /// When `true`, forces read-only sandboxing (used by `task` subagent).
    pub read_only_sandbox: bool,
}

impl PolicyEngine {
    pub fn new(mode: PermissionMode) -> Self {
        Self {
            mode,
            session_allowed: HashSet::new(),
            rules: PermissionRules::new(),
            read_only_sandbox: false,
        }
    }

    pub fn set_rules(&mut self, rules: PermissionRules) {
        self.rules = rules;
    }

    pub fn set_mode(&mut self, mode: PermissionMode) {
        self.mode = mode;
    }

    pub fn allow_for_session(&mut self, session_key: impl Into<String>) {
        self.session_allowed.insert(session_key.into());
    }

    pub fn clear_session_grants(&mut self) {
        self.session_allowed.clear();
    }

    pub fn session_grant_count(&self) -> usize {
        self.session_allowed.len()
    }

    /// Evaluates policy for `tool_name(args)` rooted at `cwd`.
    pub fn evaluate(&self, cwd: &Path, tool_name: &str, args: &Value) -> PolicyDecision {
        self.evaluate_with_hint(cwd, tool_name, args, None)
    }

    /// Evaluates policy for `tool_name(args)` with optional external `read_only_hint` (for MCP tools).
    pub fn evaluate_with_hint(
        &self,
        cwd: &Path,
        tool_name: &str,
        args: &Value,
        read_only_hint: Option<bool>,
    ) -> PolicyDecision {
        if matches!(
            tool_name,
            "tool_search" | "load_skill" | "web_search" | "todowrite" | "todoread" | "wait" | "task_control"
        ) {
            return PolicyDecision::Allow;
        }
        if tool_name == "memory" {
            let action = args.get("action").and_then(Value::as_str).unwrap_or("read");
            if !self.read_only_sandbox || action == "read" {
                return PolicyDecision::Allow;
            }
            return PolicyDecision::Deny(
                "Read-only subagent cannot mutate MEMORY.md.".to_string(),
            );
        }

        if self.read_only_sandbox {
            let safe_read = matches!(
                tool_name,
                "read_file" | "list_files" | "grep" | "lsp" | "web_fetch"
            ) || (tool_name == "service"
                && matches!(
                    args.get("action").and_then(Value::as_str),
                    Some("logs" | "list")
                ));
            if safe_read {
                return PolicyDecision::Allow;
            }
            return PolicyDecision::Deny(format!(
                "Read-only subagent cannot execute `{tool_name}`."
            ));
        }

        // OpenCode-style granular `[permissions.<namespace>]` rules from config.toml.
        if let Some(decision) = evaluate_permission_rules(&self.rules, cwd, tool_name, args) {
            match decision {
                RuleAction::Allow => return PolicyDecision::Allow,
                RuleAction::Deny => {
                    return PolicyDecision::Deny(format!(
                        "Blocked by `[permissions]` rule in config.toml for `{tool_name}`."
                    ));
                }
                RuleAction::Ask => {
                    let label = summarize_rule_target(tool_name, args);
                    return PolicyDecision::AskUser(ApprovalPreview {
                        tool_name: tool_name.to_string(),
                        summary: format!("Rule requires approval: {tool_name} ({label})"),
                        detail: preview_tool_diff(cwd, tool_name, args),
                        session_key: format!("rule:{tool_name}:{label}"),
                    });
                }
            }
        }

        if self.mode == PermissionMode::Yolo {
            return PolicyDecision::Allow;
        }

        if tool_name == "web_fetch" && self.mode == PermissionMode::Auto {
            return PolicyDecision::Allow;
        }

        if tool_name.starts_with("mcp__") && read_only_hint == Some(true) {
            return PolicyDecision::Allow;
        }

        let is_read_only = matches!(tool_name, "read_file" | "list_files" | "grep" | "lsp")
            || (tool_name == "service"
                && matches!(
                    args.get("action").and_then(Value::as_str),
                    Some("logs" | "list")
                ));
        let is_workspace_write = matches!(tool_name, "write_file" | "edit_file" | "apply_patch");

        let path_info = if tool_name == "service" {
            args.get("cwd")
                .and_then(Value::as_str)
                .map(|p| resolve_workspace_path(cwd, p))
        } else if tool_name == "apply_patch" {
            patch_target_paths(args)
                .into_iter()
                .map(|p| resolve_workspace_path(cwd, &p))
                .find(|rp| !rp.inside_workspace)
        } else {
            extract_path_arg(args).map(|p| resolve_workspace_path(cwd, p))
        };
        let inside_workspace = path_info
            .as_ref()
            .map(|rp| rp.inside_workspace)
            .unwrap_or(true);

        if is_read_only && inside_workspace {
            return PolicyDecision::Allow;
        }

        if self.mode == PermissionMode::Auto && is_workspace_write && inside_workspace {
            return PolicyDecision::Allow;
        }

        let (session_key, is_risky_cmd) = if tool_name == "run_command" {
            let cmd = args.get("command").and_then(Value::as_str).unwrap_or("");
            classify_command_scope(cmd)
        } else if tool_name == "service" {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("start");
            if !inside_workspace {
                ("outside:service".to_string(), false)
            } else if let Some(cmd) = args.get("command").and_then(Value::as_str) {
                let (key, risky) = classify_command_scope(cmd);
                let svc_key = if let Some(rest) = key.strip_prefix("cmd:") {
                    format!("svc:{rest}")
                } else if let Some(rest) = key.strip_prefix("cmd-exact:") {
                    format!("svc-exact:{rest}")
                } else {
                    format!("svc:{action}")
                };
                (svc_key, risky)
            } else {
                (format!("svc:{action}"), false)
            }
        } else if tool_name == "web_fetch" {
            let url = args.get("url").and_then(Value::as_str).unwrap_or("");
            let host = crate::web::url_host_label(url).unwrap_or_else(|| "url".into());
            (format!("web:{host}"), false)
        } else if !inside_workspace {
            (format!("outside:{tool_name}"), false)
        } else {
            (format!("tool:{tool_name}"), false)
        };

        if self.session_allowed.contains(&session_key)
            || (tool_name == "run_command" && self.session_allowed.contains("tool:run_command"))
            || (tool_name == "service" && self.session_allowed.contains("tool:service"))
        {
            return PolicyDecision::Allow;
        }

        let summary = match tool_name {
            "run_command" => {
                let cmd = args.get("command").and_then(Value::as_str).unwrap_or("");
                if is_risky_cmd {
                    format!("⚠️ Risky/chained command: {cmd}")
                } else {
                    format!("Run shell command: {cmd}")
                }
            }
            "service" => {
                let action = args.get("action").and_then(Value::as_str).unwrap_or("?");
                let svc_name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("<service>");
                let cmd = args.get("command").and_then(Value::as_str);
                if !inside_workspace {
                    let dir = path_info
                        .as_ref()
                        .map(|p| p.display.as_str())
                        .unwrap_or("<outside>");
                    format!("Service `{action}` `{svc_name}` OUTSIDE workspace: {dir}")
                } else if is_risky_cmd {
                    format!(
                        "⚠️ Risky/chained service command (`{action}` `{svc_name}`): {}",
                        cmd.unwrap_or("")
                    )
                } else if let Some(cmd) = cmd {
                    format!("Service `{action}` `{svc_name}`: {cmd}")
                } else {
                    format!("Service `{action}` `{svc_name}`")
                }
            }
            "write_file" => {
                let label = path_info
                    .as_ref()
                    .map(|p| p.display.as_str())
                    .unwrap_or("<file>");
                if inside_workspace {
                    format!("Write file: {label}")
                } else {
                    format!("Write file OUTSIDE workspace: {label}")
                }
            }
            "edit_file" => {
                let label = path_info
                    .as_ref()
                    .map(|p| p.display.as_str())
                    .unwrap_or("<file>");
                if inside_workspace {
                    format!("Edit file: {label}")
                } else {
                    format!("Edit file OUTSIDE workspace: {label}")
                }
            }
            "web_fetch" => {
                let url = args.get("url").and_then(Value::as_str).unwrap_or("<url>");
                format!("Fetch web page: {url}")
            }
            other => {
                if other.starts_with("mcp__") {
                    let pretty = other
                        .strip_prefix("mcp__")
                        .map(|s| s.replacen("__", " -> ", 1))
                        .unwrap_or_else(|| other.to_string());
                    format!("Run MCP tool: {pretty}")
                } else if let Some(rp) = path_info.as_ref().filter(|p| !p.inside_workspace) {
                    format!("{other} OUTSIDE workspace: {}", rp.display)
                } else {
                    format!("Execute tool: {other}")
                }
            }
        };

        let detail = if tool_name == "run_command" {
            args.get("command")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        } else if tool_name == "service" {
            args.get("command")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        } else if tool_name == "web_fetch" {
            args.get("url")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        } else {
            preview_tool_diff(cwd, tool_name, args)
        };

        PolicyDecision::AskUser(ApprovalPreview {
            tool_name: tool_name.to_string(),
            summary,
            detail,
            session_key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("g_code_policy_{tag}_{nanos}"));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn ask_auto_and_yolo_tiers_enforce_expected_boundaries() {
        let cwd = temp_dir("tiers");

        let mut engine = PolicyEngine::new(PermissionMode::Ask);
        assert_eq!(
            engine.evaluate(&cwd, "read_file", &json!({"path": "Cargo.toml"})),
            PolicyDecision::Allow
        );
        assert!(matches!(
            engine.evaluate(&cwd, "read_file", &json!({"path": "../secret.txt"})),
            PolicyDecision::AskUser(_)
        ));
        assert!(matches!(
            engine.evaluate(
                &cwd,
                "write_file",
                &json!({"path": "a.txt", "content": "hi"})
            ),
            PolicyDecision::AskUser(_)
        ));
        assert!(matches!(
            engine.evaluate(&cwd, "run_command", &json!({"command": "cargo test"})),
            PolicyDecision::AskUser(_)
        ));

        engine.set_mode(PermissionMode::Auto);
        assert_eq!(
            engine.evaluate(
                &cwd,
                "write_file",
                &json!({"path": "a.txt", "content": "hi"})
            ),
            PolicyDecision::Allow
        );
        assert!(matches!(
            engine.evaluate(
                &cwd,
                "write_file",
                &json!({"path": "../outside.txt", "content": "hi"})
            ),
            PolicyDecision::AskUser(_)
        ));
        assert!(matches!(
            engine.evaluate(&cwd, "run_command", &json!({"command": "cargo test"})),
            PolicyDecision::AskUser(_)
        ));

        engine.allow_for_session("tool:run_command");
        assert_eq!(
            engine.evaluate(&cwd, "run_command", &json!({"command": "cargo test"})),
            PolicyDecision::Allow
        );

        engine.set_mode(PermissionMode::Yolo);
        assert_eq!(
            engine.evaluate(&cwd, "run_command", &json!({"command": "rm -rf build"})),
            PolicyDecision::Allow
        );

        let _ = fs::remove_dir_all(&cwd);
    }

    #[test]
    fn prefix_scoped_command_grants_allow_matching_commands_only() {
        let cwd = temp_dir("prefix_cmd");
        let mut engine = PolicyEngine::new(PermissionMode::Ask);

        let PolicyDecision::AskUser(preview) = engine.evaluate(
            &cwd,
            "run_command",
            &json!({"command": "cargo test -p g-code-core"}),
        ) else {
            panic!("expected prompt");
        };
        assert_eq!(preview.session_key, "cmd:cargo test");

        engine.allow_for_session(preview.session_key);
        assert_eq!(
            engine.evaluate(
                &cwd,
                "run_command",
                &json!({"command": "cargo test --workspace"})
            ),
            PolicyDecision::Allow
        );
        assert!(matches!(
            engine.evaluate(&cwd, "run_command", &json!({"command": "cargo build"})),
            PolicyDecision::AskUser(_)
        ));

        let PolicyDecision::AskUser(risky) = engine.evaluate(
            &cwd,
            "run_command",
            &json!({"command": "cargo test && rm -rf target"}),
        ) else {
            panic!("expected prompt for chained risky command");
        };
        assert!(risky.session_key.starts_with("cmd-exact:"));
        assert!(risky.summary.contains("Risky/chained"));

        // Read-only service actions (list/logs) auto-allow in Ask; mutating ones prompt in Ask & Auto.
        assert_eq!(
            engine.evaluate(&cwd, "service", &json!({"action": "list"})),
            PolicyDecision::Allow
        );
        assert_eq!(
            engine.evaluate(&cwd, "service", &json!({"action": "logs", "name": "dev"})),
            PolicyDecision::Allow
        );
        assert!(matches!(
            engine.evaluate(
                &cwd,
                "service",
                &json!({"action": "list", "cwd": "../outside"})
            ),
            PolicyDecision::AskUser(_)
        ));
        let PolicyDecision::AskUser(svc_start) = engine.evaluate(
            &cwd,
            "service",
            &json!({"action": "start", "name": "dev", "command": "npm run dev"}),
        ) else {
            panic!("expected AskUser for service start");
        };
        assert_eq!(svc_start.session_key, "svc:npm run");

        engine.set_mode(PermissionMode::Auto);
        assert!(matches!(
            engine.evaluate(&cwd, "service", &json!({"action": "stop", "name": "dev"})),
            PolicyDecision::AskUser(_)
        ));
        engine.set_mode(PermissionMode::Yolo);
        assert_eq!(
            engine.evaluate(
                &cwd,
                "service",
                &json!({"action": "start", "name": "dev", "command": "npm run dev"})
            ),
            PolicyDecision::Allow
        );

        let _ = fs::remove_dir_all(&cwd);
    }

    #[test]
    fn web_search_and_web_fetch_policy_boundaries() {
        let cwd = temp_dir("web_policy");
        let mut engine = PolicyEngine::new(PermissionMode::Ask);

        assert_eq!(
            engine.evaluate(&cwd, "web_search", &json!({"query": "rust rmcp"})),
            PolicyDecision::Allow
        );

        let PolicyDecision::AskUser(preview) = engine.evaluate(
            &cwd,
            "web_fetch",
            &json!({"url": "https://docs.rs/rmcp/latest"}),
        ) else {
            panic!("expected AskUser for web_fetch in Ask mode");
        };
        assert_eq!(preview.session_key, "web:docs.rs");
        assert_eq!(preview.detail.as_deref(), Some("https://docs.rs/rmcp/latest"));

        engine.allow_for_session(preview.session_key);
        assert_eq!(
            engine.evaluate(&cwd, "web_fetch", &json!({"url": "https://docs.rs/tokio"})),
            PolicyDecision::Allow
        );
        assert!(matches!(
            engine.evaluate(&cwd, "web_fetch", &json!({"url": "https://example.com"})),
            PolicyDecision::AskUser(_)
        ));

        engine.set_mode(PermissionMode::Auto);
        assert_eq!(
            engine.evaluate(&cwd, "web_fetch", &json!({"url": "https://example.com"})),
            PolicyDecision::Allow
        );

        let _ = fs::remove_dir_all(&cwd);
    }

    #[test]
    fn granular_permission_rules_and_read_only_sandbox_work() {
        let cwd = temp_dir("rules");
        let mut engine = PolicyEngine::new(PermissionMode::Auto);
        let mut rules = PermissionRules::new();
        let mut edit_rules = std::collections::BTreeMap::new();
        edit_rules.insert("*".into(), RuleAction::Allow);
        edit_rules.insert(".env*".into(), RuleAction::Ask);
        edit_rules.insert("*.lock".into(), RuleAction::Deny);
        rules.insert("edit".into(), edit_rules);
        engine.set_rules(rules);

        assert_eq!(
            engine.evaluate(&cwd, "write_file", &json!({"path": "src/main.rs", "content": ""})),
            PolicyDecision::Allow
        );
        assert!(matches!(
            engine.evaluate(&cwd, "write_file", &json!({"path": ".env.local", "content": ""})),
            PolicyDecision::AskUser(_)
        ));
        assert!(matches!(
            engine.evaluate(&cwd, "write_file", &json!({"path": "Cargo.lock", "content": ""})),
            PolicyDecision::Deny(_)
        ));

        engine.read_only_sandbox = true;
        assert_eq!(
            engine.evaluate(&cwd, "read_file", &json!({"path": "Cargo.toml"})),
            PolicyDecision::Allow
        );
        assert!(matches!(
            engine.evaluate(&cwd, "run_command", &json!({"command": "echo hi"})),
            PolicyDecision::Deny(_)
        ));

        let _ = fs::remove_dir_all(&cwd);
    }
}

fn summarize_rule_target(tool_name: &str, args: &Value) -> String {
    match tool_name {
        "run_command" => args
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "web_fetch" => args
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "apply_patch" => patch_target_paths(args).join(", "),
        _ => extract_path_arg(args).unwrap_or("").to_string(),
    }
}

fn evaluate_permission_rules(
    rules: &PermissionRules,
    cwd: &Path,
    tool_name: &str,
    args: &Value,
) -> Option<RuleAction> {
    if rules.is_empty() {
        return None;
    }
    let namespace = match tool_name {
        "write_file" | "edit_file" | "apply_patch" => "edit",
        "read_file" | "list_files" | "grep" => "read",
        other => other,
    };
    let table = rules.get(namespace).or_else(|| rules.get(tool_name))?;
    let targets: Vec<String> = if tool_name == "apply_patch" {
        patch_target_paths(args)
            .into_iter()
            .map(|p| resolve_workspace_path(cwd, &p).display)
            .collect()
    } else if matches!(
        tool_name,
        "read_file" | "list_files" | "grep" | "write_file" | "edit_file"
    ) {
        extract_path_arg(args)
            .map(|p| vec![resolve_workspace_path(cwd, p).display])
            .unwrap_or_else(|| vec![".".into()])
    } else {
        vec![summarize_rule_target(tool_name, args)]
    };

    let mut matched: Option<RuleAction> = None;
    for target in targets {
        let norm = target.replace('\\', "/");
        for (pattern, action) in table {
            if glob_match_rule(pattern, &norm) {
                matched = Some(match (matched, *action) {
                    (Some(RuleAction::Deny), _) | (_, RuleAction::Deny) => RuleAction::Deny,
                    (Some(RuleAction::Ask), _) | (_, RuleAction::Ask) => RuleAction::Ask,
                    _ => RuleAction::Allow,
                });
            }
        }
    }
    matched
}

pub(crate) fn glob_match_rule(pattern: &str, value: &str) -> bool {
    let pat = pattern.replace('\\', "/").to_ascii_lowercase();
    let val = value.to_ascii_lowercase();
    if pat == "*" || pat == "**" {
        return true;
    }
    // Simple recursive wildcard matcher supporting `*` and `?`.
    fn inner(p: &[u8], v: &[u8]) -> bool {
        let (mut pi, mut vi) = (0usize, 0usize);
        let mut star_pi: Option<usize> = None;
        let mut star_vi = 0usize;
        while vi < v.len() {
            if pi < p.len() && (p[pi] == b'?' || p[pi] == v[vi]) {
                pi += 1;
                vi += 1;
            } else if pi < p.len() && p[pi] == b'*' {
                while pi < p.len() && p[pi] == b'*' {
                    pi += 1;
                }
                star_pi = Some(pi);
                star_vi = vi;
            } else if let Some(sp) = star_pi {
                star_vi += 1;
                vi = star_vi;
                pi = sp;
            } else {
                return false;
            }
        }
        while pi < p.len() && p[pi] == b'*' {
            pi += 1;
        }
        pi == p.len()
    }
    inner(pat.as_bytes(), val.as_bytes())
}

/// Classifies a shell command into a safe session-grant prefix (`cmd:...`) or an exact risky key.
fn classify_command_scope(cmd: &str) -> (String, bool) {
    let has_shell_chaining = ["&&", "||", "&", ";", "|", ">", "<", "`", "$(", "\n", "\r"]
        .iter()
        .any(|op| cmd.contains(op));
    let normalized: String = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = normalized.to_ascii_lowercase();

    let has_destructive_verb = [
        "rm ",
        "rmdir ",
        "del ",
        "erase ",
        "remove-item ",
        "format ",
        "mkfs",
        "dd ",
        "sudo ",
        "git reset",
        "git clean",
        "git push --force",
        "git push -f",
    ]
    .iter()
    .any(|kw| lower.starts_with(kw) || lower.contains(&format!(" {kw}")));

    if normalized.is_empty() || has_shell_chaining || has_destructive_verb {
        return (format!("cmd-exact:{normalized}"), true);
    }

    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    let head = tokens[0].to_ascii_lowercase();
    let multi_subcmd = matches!(
        head.as_str(),
        "cargo"
            | "git"
            | "npm"
            | "pnpm"
            | "yarn"
            | "docker"
            | "kubectl"
            | "rustup"
            | "uv"
            | "pip"
            | "go"
            | "dotnet"
    );
    let prefix = if multi_subcmd
        && let Some(sub) = tokens.get(1)
        && !sub.starts_with('-')
    {
        format!("{head} {}", sub.to_ascii_lowercase())
    } else {
        head
    };
    (format!("cmd:{prefix}"), false)
}
