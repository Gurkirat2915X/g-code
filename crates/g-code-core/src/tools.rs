//! Built-in file inspection, editing, search, and shell command tools.

use std::collections::VecDeque;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::mpsc;

use crate::model::ToolDefinition;
use crate::services::{ServiceManager, spawn_shell_wrapped};

const DEFAULT_READ_LINES: usize = 200;
const MAX_READ_LINES: usize = 400;
const MAX_READ_BYTES: usize = 32 * 1024;
const DEFAULT_LIST_DEPTH: usize = 3;
const MAX_LIST_DEPTH: usize = 6;
const DEFAULT_LIST_ENTRIES: usize = 120;
const MAX_LIST_ENTRIES: usize = 300;
const DEFAULT_GREP_RESULTS: usize = 60;
const MAX_GREP_RESULTS: usize = 150;
const MAX_DIFF_LINES: usize = 120;
const DEFAULT_CMD_TIMEOUT_SECS: u64 = 30;
const MAX_CMD_TIMEOUT_SECS: u64 = 120;
const MAX_CMD_OUTPUT_BYTES: usize = 16 * 1024;

/// Result produced by executing one built-in tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolExecutionOutput {
    pub summary: String,
    pub output: String,
    pub is_error: bool,
    pub diff: Option<String>,
    pub image: Option<crate::media::EncodedImage>,
}

impl ToolExecutionOutput {
    pub fn ok(summary: impl Into<String>, output: impl Into<String>, diff: Option<String>) -> Self {
        Self {
            summary: summary.into(),
            output: output.into(),
            is_error: false,
            diff,
            image: None,
        }
    }

    pub fn ok_with_image(
        summary: impl Into<String>,
        output: impl Into<String>,
        image: crate::media::EncodedImage,
    ) -> Self {
        Self {
            summary: summary.into(),
            output: output.into(),
            is_error: false,
            diff: None,
            image: Some(image),
        }
    }

    pub fn err(summary: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            output: message.into(),
            is_error: true,
            diff: None,
            image: None,
        }
    }
}

/// Workspace containment resolution for a user/model-supplied path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPath {
    pub resolved: PathBuf,
    pub display: String,
    pub inside_workspace: bool,
}

/// Returns canonical JSON schemas for all built-in coding, web, and skill tools.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    let mut defs = vec![
        ToolDefinition {
            name: "read_file".into(),
            description: "Read UTF-8 text lines (with 1-based line numbers) OR inspect local PNG/JPEG/WebP/GIF images directly for vision models.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path relative to workspace root or absolute." },
                    "start_line": { "type": "integer", "minimum": 1, "description": "1-based start line (default 1)." },
                    "end_line": { "type": "integer", "minimum": 1, "description": "1-based inclusive end line (default start + 199)." },
                    "hashlines": { "type": "boolean", "description": "Prefix lines with short content-hash anchors (`12:a3|...`) for stale-safe `hashline_edits` in `edit_file` (default false)." }
                },
                "required": ["path"]
            }),
        },
        ToolDefinition {
            name: "list_files".into(),
            description: "List workspace files and directories up to a bounded depth, respecting .gitignore.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory path (default workspace root)." },
                    "pattern": { "type": "string", "description": "Optional filename/path glob filter such as '*.rs'." },
                    "max_depth": { "type": "integer", "minimum": 1, "maximum": 6, "description": "Maximum directory depth (default 3)." },
                    "max_entries": { "type": "integer", "minimum": 1, "maximum": 300, "description": "Maximum entries to return (default 120)." },
                    "respect_gitignore": { "type": "boolean", "description": "Skip .gitignore entries (default true)." }
                }
            }),
        },
        ToolDefinition {
            name: "grep".into(),
            description: "Search text files for a matching substring, with optional glob filter, files_only summary, context lines, and .gitignore filtering.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Text substring to match." },
                    "path": { "type": "string", "description": "Directory or file path to search (default workspace root)." },
                    "file_pattern": { "type": "string", "description": "Optional filename or path glob filter such as '*.rs' or 'crates/*/*.toml'." },
                    "files_only": { "type": "boolean", "description": "Return only matching file paths and hit counts (default false)." },
                    "context_lines": { "type": "integer", "minimum": 0, "maximum": 5, "description": "Surrounding context lines around each match (default 0)." },
                    "respect_gitignore": { "type": "boolean", "description": "Skip .gitignore entries (default true)." },
                    "case_insensitive": { "type": "boolean", "description": "Match case-insensitively (default false)." },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 150, "description": "Maximum matching lines or files (default 60)." }
                },
                "required": ["pattern"]
            }),
        },
        ToolDefinition {
            name: "write_file".into(),
            description: "Create or overwrite a UTF-8 file with full content, creating parent directories if needed.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Target file path." },
                    "content": { "type": "string", "description": "Complete UTF-8 content to write." }
                },
                "required": ["path", "content"]
            }),
        },
        ToolDefinition {
            name: "edit_file".into(),
            description: "Replace exact text in an existing UTF-8 file cleanly (CRLF-safe). Supports a single target/replacement or an atomic `edits` list for multiple hunks.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Existing file path." },
                    "target": { "type": "string", "description": "Exact existing text to replace (single edit mode)." },
                    "replacement": { "type": "string", "description": "Replacement text (single edit mode)." },
                    "replace_all": { "type": "boolean", "description": "Replace every occurrence instead of requiring a single unique match." },
                    "edits": {
                        "type": "array",
                        "description": "Multiple non-overlapping { target, replacement, replace_all? } replacements applied atomically.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "target": { "type": "string" },
                                "replacement": { "type": "string" },
                                "replace_all": { "type": "boolean" }
                            },
                            "required": ["target", "replacement"]
                        }
                    },
                    "hashline_edits": {
                        "type": "array",
                        "description": "Optional stale-safe anchored edits using `LINE:HASH` tags from `read_file(..., hashlines: true)`.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "start_line": { "type": "integer", "minimum": 1 },
                                "start_hash": { "type": "string" },
                                "end_line": { "type": "integer", "minimum": 1 },
                                "end_hash": { "type": "string" },
                                "replacement": { "type": "string" }
                            },
                            "required": ["start_line", "start_hash", "replacement"]
                        }
                    }
                },
                "required": ["path"]
            }),
        },
        ToolDefinition {
            name: "run_command".into(),
            description: "Run a short-lived shell command inside the workspace with a timeout and bounded output. For long-running dev servers or watchers, use `service` instead.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Command line to execute in PowerShell (Windows) or sh (Unix)." },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 120, "description": "Timeout in seconds (default 30, max 120)." }
                },
                "required": ["command"]
            }),
        },
        ToolDefinition {
            name: "service".into(),
            description: "Manage persistent background services (dev servers, watchers, APIs) scoped to this session. Supports starting, tailing logs, restarting, stopping, and listing active services.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["start", "logs", "restart", "stop", "list"],
                        "description": "Operation to perform."
                    },
                    "name": {
                        "type": "string",
                        "description": "Short unique service name (required for start, logs, restart, stop), e.g. 'web' or 'api'."
                    },
                    "command": {
                        "type": "string",
                        "description": "Shell command to start the service (required for 'start', optional override for 'restart')."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional working directory relative to workspace root (defaults to workspace root)."
                    },
                    "ready_pattern": {
                        "type": "string",
                        "description": "Optional log substring to wait for during start/restart before returning early (e.g. 'Listening on' or 'Local:')."
                    },
                    "wait_secs": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 30,
                        "description": "Seconds to wait for initial output or ready_pattern (default 3)."
                    },
                    "tail_lines": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 500,
                        "description": "Number of recent log lines to return for 'logs' (default 80)."
                    },
                    "filter": {
                        "type": "string",
                        "description": "Optional case-insensitive substring filter for 'logs'."
                    }
                },
                "required": ["action"]
            }),
        },
        ToolDefinition {
            name: "load_skill".into(),
            description: "Load the full SKILL.md instructions for an available workspace or global skill listed under <available_skills>.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Exact skill name from <available_skills>."
                    }
                },
                "required": ["name"]
            }),
        },
    ];
    defs.extend(crate::web::web_tool_definitions());
    defs.push(crate::patch::apply_patch_definition());
    defs.extend(crate::todo::todo_tool_definitions());
    defs.push(crate::lsp::lsp_tool_definition());
    defs.push(crate::memory::memory_tool_definition());
    defs.push(ToolDefinition {
        name: "wait".into(),
        description: "Pause asynchronously for a bounded duration (1-60 seconds) while waiting for a background service, build, or server startup. Cancellable with Esc/Ctrl+C.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "seconds": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 60,
                    "description": "Seconds to wait (default 5, clamped to 1..=60)."
                },
                "reason": {
                    "type": "string",
                    "description": "Optional short reason shown in the UI tool card."
                }
            }
        }),
    });
    defs.push(ToolDefinition {
        name: "task".into(),
        description: "Delegate a focused subtask to an isolated subagent so exploration or review does not bloat the main context window. Roles: `explore` (default, read-only), `review` (read-only audit), `plan` (read-only design), `general` (isolated worker following parent permissions).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "Clear goal and expected summary format for the subagent."
                },
                "role": {
                    "type": "string",
                    "enum": ["explore", "review", "plan", "general"],
                    "description": "Subagent specialization (default: explore)."
                },
                "label": {
                    "type": "string",
                    "description": "Short 2-4 word display label shown in the /agents inspector."
                },
                "max_steps": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 12,
                    "description": "Maximum subagent steps (default 8, max 12)."
                },
                "worktree": {
                    "type": "boolean",
                    "description": "If true with role `general`, run in an isolated detached git worktree and report changed files on completion."
                },
                "run_in_background": {
                    "type": "boolean",
                    "description": "If true, spawn this subagent asynchronously and return immediately with its `task_id` so you can keep working and check results via `task_control`."
                }
            },
            "required": ["prompt"]
        }),
    });
    defs.push(ToolDefinition {
        name: "task_control".into(),
        description: "Manage background subagents spawned with `task(..., run_in_background: true)`: `list` active/finished subagents, fetch `output` (optionally `wait: true`), or `stop` a running subagent cleanly.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "output", "stop"],
                    "description": "Action to perform on background subagents."
                },
                "id": {
                    "type": "string",
                    "description": "Background subagent task_id (required for `output` and `stop`)."
                },
                "wait": {
                    "type": "boolean",
                    "description": "For `output`: if true and still running, wait up to `timeout_secs` for completion."
                },
                "timeout_secs": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 120,
                    "description": "Wait timeout in seconds when `wait: true` (default 30, max 120)."
                }
            },
            "required": ["action"]
        }),
    });
    defs
}

fn normalize_rel_path<'a>(path: &'a Path, base: &Path) -> std::borrow::Cow<'a, str> {
    let stripped = path.strip_prefix(base).unwrap_or(path);
    match stripped.to_string_lossy() {
        std::borrow::Cow::Borrowed(s) => {
            if s.contains('\\') {
                std::borrow::Cow::Owned(s.replace('\\', "/"))
            } else {
                std::borrow::Cow::Borrowed(s)
            }
        }
        std::borrow::Cow::Owned(s) => {
            if s.contains('\\') {
                std::borrow::Cow::Owned(s.replace('\\', "/"))
            } else {
                std::borrow::Cow::Owned(s)
            }
        }
    }
}

/// Resolves `raw_path` relative to `cwd` and determines whether it stays inside `cwd`.
pub fn resolve_workspace_path(cwd: &Path, raw_path: &str) -> ResolvedPath {
    let trimmed = raw_path.trim();
    let candidate = if trimmed.is_empty() || trimmed == "." {
        cwd.to_path_buf()
    } else {
        let p = Path::new(trimmed);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            cwd.join(p)
        }
    };

    let root = canonical_or_lexical(cwd);
    let resolved = canonical_or_lexical(&candidate);
    let inside_workspace = resolved.starts_with(&root);
    let display = if let Ok(rel) = resolved.strip_prefix(&root) {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() {
            ".".into()
        } else {
            rel_str
        }
    } else {
        resolved.to_string_lossy().to_string()
    };

    ResolvedPath {
        resolved,
        display,
        inside_workspace,
    }
}

/// Extracts a file/dir path argument across common LLM schema variations.
pub fn extract_path_arg(args: &Value) -> Option<&str> {
    ["path", "file_path", "filepath"]
        .iter()
        .find_map(|k| args.get(*k).and_then(Value::as_str))
}

/// Summarizes key target metadata (file path, command, or search pattern) for compact UI cards.
pub fn summarize_tool_target(name: &str, args: &Value) -> String {
    match name {
        "run_command" => args
            .get("command")
            .and_then(Value::as_str)
            .map(|c| c.chars().take(42).collect())
            .unwrap_or_default(),
        "grep" => args
            .get("pattern")
            .and_then(Value::as_str)
            .map(|p| format!("'{p}'"))
            .unwrap_or_default(),
        "service" => {
            let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
            let svc = args.get("name").and_then(Value::as_str).unwrap_or("");
            if svc.is_empty() {
                action.to_string()
            } else {
                format!("{action} {svc}")
            }
        }
        "web_fetch" => args
            .get("url")
            .and_then(Value::as_str)
            .map(|u| u.chars().take(48).collect())
            .unwrap_or_default(),
        "web_search" => args
            .get("query")
            .and_then(Value::as_str)
            .map(|q| format!("'{q}'"))
            .unwrap_or_default(),
        "load_skill" => args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        "lsp" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("symbols");
            let path = extract_path_arg(args).unwrap_or_default();
            if path.is_empty() {
                action.to_string()
            } else {
                format!("{action} {path}")
            }
        }
        "memory" => args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("read")
            .to_string(),
        "wait" => {
            let secs = args
                .get("seconds")
                .and_then(Value::as_u64)
                .map(|s| s.clamp(1, 60))
                .unwrap_or(5);
            match args
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(r) => format!("{secs}s ({r})"),
                None => format!("{secs}s"),
            }
        }
        _ => extract_path_arg(args).unwrap_or_default().to_string(),
    }
}

/// Produces a dry-run diff preview for `write_file` or `edit_file` before approval.
pub fn preview_tool_diff(cwd: &Path, name: &str, args: &Value) -> Option<String> {
    match name {
        "write_file" => {
            let path = extract_path_arg(args)?;
            let content = args.get("content")?.as_str()?;
            let rp = resolve_workspace_path(cwd, path);
            let old = fs::read_to_string(&rp.resolved).unwrap_or_default();
            Some(build_unified_diff(&rp.display, &old, content))
        }
        "edit_file" => {
            let path = extract_path_arg(args)?;
            let specs = parse_edit_specs(args).ok()?;
            let rp = resolve_workspace_path(cwd, path);
            let old = fs::read_to_string(&rp.resolved).ok()?;
            let new = apply_edits_preserving_crlf(&old, &specs).ok()?;
            Some(build_unified_diff(&rp.display, &old, &new))
        }
        _ => None,
    }
}

/// Executes a named tool call inside `cwd` asynchronously.
pub async fn execute_tool(cwd: &Path, name: &str, args: &Value) -> ToolExecutionOutput {
    execute_tool_with_stream(cwd, name, args, None).await
}

/// Executes a tool call and optionally streams live `run_command` output deltas.
pub async fn execute_tool_with_stream(
    cwd: &Path,
    name: &str,
    args: &Value,
    output_tx: Option<mpsc::UnboundedSender<String>>,
) -> ToolExecutionOutput {
    execute_tool_with_services(cwd, name, args, output_tx, None).await
}

/// Executes a tool call with optional live stream deltas and background [`ServiceManager`] access.
pub async fn execute_tool_with_services(
    cwd: &Path,
    name: &str,
    args: &Value,
    output_tx: Option<mpsc::UnboundedSender<String>>,
    services: Option<&ServiceManager>,
) -> ToolExecutionOutput {
    execute_tool_with_context(cwd, name, args, output_tx, services, None).await
}

/// Optional runtime dependencies supplied to built-in tool handlers.
#[derive(Debug, Clone, Default)]
pub struct ToolRuntimeContext<'a> {
    pub output_tx: Option<mpsc::UnboundedSender<String>>,
    pub services: Option<&'a ServiceManager>,
    pub global_skills_dir: Option<&'a Path>,
    pub http_pool: Option<&'a crate::openai_compat::HttpPool>,
    pub web_search: Option<&'a crate::web::WebSearchConfig>,
}

/// Executes a tool call with optional live stream deltas, [`ServiceManager`], and global skills directory.
pub async fn execute_tool_with_context(
    cwd: &Path,
    name: &str,
    args: &Value,
    output_tx: Option<mpsc::UnboundedSender<String>>,
    services: Option<&ServiceManager>,
    global_skills_dir: Option<&Path>,
) -> ToolExecutionOutput {
    execute_tool_with_runtime(
        cwd,
        name,
        args,
        ToolRuntimeContext {
            output_tx,
            services,
            global_skills_dir,
            http_pool: None,
            web_search: None,
        },
    )
    .await
}

/// Executes a built-in tool call with full optional runtime dependencies (`services`, `skills`, `http_pool`, `web_search`).
pub async fn execute_tool_with_runtime(
    cwd: &Path,
    name: &str,
    args: &Value,
    ctx: ToolRuntimeContext<'_>,
) -> ToolExecutionOutput {
    if name == "run_command" {
        return exec_run_command(cwd, args, ctx.output_tx).await;
    }
    if name == "service" {
        return exec_service_tool(cwd, args, ctx.services).await;
    }
    if name == "wait" {
        let secs = args
            .get("seconds")
            .and_then(Value::as_u64)
            .map(|s| s.clamp(1, 60))
            .unwrap_or(5);
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        tokio::time::sleep(Duration::from_secs(secs)).await;
        let summary = match reason {
            Some(r) => format!("wait {secs}s ({r})"),
            None => format!("wait {secs}s"),
        };
        let output = match reason {
            Some(r) => format!("Waited {secs}s ({r})."),
            None => format!("Waited {secs}s."),
        };
        return ToolExecutionOutput::ok(summary, output, None);
    }
    if name == "web_fetch" {
        let owned_pool;
        let pool = match ctx.http_pool {
            Some(p) => p,
            None => {
                owned_pool = crate::openai_compat::HttpPool::new();
                &owned_pool
            }
        };
        return crate::web::exec_web_fetch(pool, args).await;
    }
    if name == "web_search" {
        let owned_pool;
        let pool = match ctx.http_pool {
            Some(p) => p,
            None => {
                owned_pool = crate::openai_compat::HttpPool::new();
                &owned_pool
            }
        };
        let default_cfg = crate::web::WebSearchConfig::default();
        let cfg = ctx.web_search.unwrap_or(&default_cfg);
        return crate::web::exec_web_search(pool, cfg, args).await;
    }

    let cwd_owned = cwd.to_path_buf();
    let name_owned = name.to_string();
    let args_owned = args.clone();
    let skills_dir_owned = ctx.global_skills_dir.map(Path::to_path_buf);

    tokio::task::spawn_blocking(move || match name_owned.as_str() {
        "read_file" => exec_read_file(&cwd_owned, &args_owned),
        "list_files" => exec_list_files(&cwd_owned, &args_owned),
        "grep" => exec_grep(&cwd_owned, &args_owned),
        "lsp" => crate::lsp::exec_lsp(&cwd_owned, &args_owned),
        "memory" => crate::memory::exec_memory(&cwd_owned, &args_owned),
        "write_file" => exec_write_file(&cwd_owned, &args_owned),
        "edit_file" => exec_edit_file(&cwd_owned, &args_owned),
        "apply_patch" => crate::patch::exec_apply_patch(&cwd_owned, &args_owned),
        "load_skill" => exec_load_skill(&cwd_owned, skills_dir_owned.as_deref(), &args_owned),
        other => ToolExecutionOutput::err(
            format!("unknown tool `{other}`"),
            format!("Tool '{other}' is not built into g-code."),
        ),
    })
    .await
    .unwrap_or_else(|err| ToolExecutionOutput::err(name, format!("Tool task panicked: {err}")))
}

fn exec_load_skill(cwd: &Path, global_skills_dir: Option<&Path>, args: &Value) -> ToolExecutionOutput {
    let Some(name) = args.get("name").and_then(Value::as_str).map(str::trim) else {
        return ToolExecutionOutput::err("load_skill", "Missing required string parameter `name`.");
    };
    if name.is_empty() {
        return ToolExecutionOutput::err("load_skill", "Parameter `name` must not be empty.");
    }
    let catalog = crate::skills::SkillCatalog::discover(cwd, global_skills_dir);
    match catalog.read_skill_body(name) {
        Ok((entry, body)) => ToolExecutionOutput::ok(
            format!("load_skill {} ({})", entry.name, entry.scope.label()),
            body,
            None,
        ),
        Err(msg) => ToolExecutionOutput::err(format!("load_skill {name}"), msg),
    }
}

fn exec_read_file(cwd: &Path, args: &Value) -> ToolExecutionOutput {
    let Some(path_str) = extract_path_arg(args) else {
        return ToolExecutionOutput::err("read_file", "Missing required string parameter `path`.");
    };
    let rp = resolve_workspace_path(cwd, path_str);
    if rp.resolved.is_dir() {
        return ToolExecutionOutput::err(
            format!("read_file {}", rp.display),
            format!(
                "'{}' is a directory, not a file. Use list_files to inspect directories.",
                rp.display
            ),
        );
    }
    if crate::media::is_image_extension(&rp.resolved) {
        return match crate::media::encode_image_file(&rp.resolved) {
            Ok(img) => ToolExecutionOutput::ok_with_image(
                format!("read_file {} ({}x{})", rp.display, img.width, img.height),
                format!(
                    "Loaded image {} ({}, {}x{}, {} bytes encoded).",
                    rp.display, img.media_type, img.width, img.height, img.encoded_bytes
                ),
                img,
            ),
            Err(err) => ToolExecutionOutput::err(format!("read_file {}", rp.display), err),
        };
    }
    let bytes = match fs::read(&rp.resolved) {
        Ok(b) => b,
        Err(err) => {
            return ToolExecutionOutput::err(
                format!("read_file {}", rp.display),
                format!("Failed to read '{}': {err}", rp.display),
            );
        }
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return ToolExecutionOutput::err(
            format!("read_file {}", rp.display),
            format!("'{}' is not valid UTF-8 text (binary file).", rp.display),
        );
    };

    let start = args
        .get("start_line")
        .and_then(Value::as_u64)
        .map(|v| v.max(1) as usize)
        .unwrap_or(1);
    let requested_end = args
        .get("end_line")
        .and_then(Value::as_u64)
        .map(|v| v.max(1) as usize)
        .unwrap_or_else(|| start.saturating_add(DEFAULT_READ_LINES - 1));

    let total_lines = text.lines().count();
    if total_lines == 0 {
        return ToolExecutionOutput::ok(
            format!("read_file {} (empty)", rp.display),
            format!("{} is empty (0 lines).", rp.display),
            None,
        );
    }
    if start > total_lines {
        return ToolExecutionOutput::err(
            format!("read_file {}", rp.display),
            format!(
                "start_line {start} exceeds line count ({total_lines}) of '{}'.",
                rp.display
            ),
        );
    }

    let end = requested_end
        .min(total_lines)
        .min(start.saturating_add(MAX_READ_LINES - 1));
    let use_hashlines = args
        .get("hashlines")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut out = if use_hashlines {
        format!(
            "{} (lines {start}-{end} of {total_lines}) #hashline:{}\n",
            rp.display,
            crate::hashline::file_tag(&text)
        )
    } else {
        format!("{} (lines {start}-{end} of {total_lines})\n", rp.display)
    };
    let mut bytes_used = out.len();
    let mut last_line_shown = start.saturating_sub(1);
    let mut hit_byte_limit = false;

    for (idx, line) in text
        .lines()
        .enumerate()
        .skip(start - 1)
        .take(end - start + 1)
    {
        let row = if use_hashlines {
            format!(
                "{}:{}|{line}\n",
                idx + 1,
                crate::hashline::line_hash(line)
            )
        } else {
            format!("{:>4} | {line}\n", idx + 1)
        };
        if bytes_used + row.len() > MAX_READ_BYTES {
            if last_line_shown < start {
                // Guarantee forward progress when a single line exceeds MAX_READ_BYTES.
                let prefix = format!("{:>4} | ", idx + 1);
                let budget = MAX_READ_BYTES.saturating_sub(bytes_used + prefix.len() + 32);
                let mut cut = budget.min(line.len());
                while cut > 0 && !line.is_char_boundary(cut) {
                    cut -= 1;
                }
                out.push_str(&prefix);
                out.push_str(&line[..cut]);
                out.push_str(" ... [long line truncated]\n");
                last_line_shown = idx + 1;
            }
            hit_byte_limit = true;
            break;
        }
        bytes_used += row.len();
        out.push_str(&row);
        last_line_shown = idx + 1;
    }

    if hit_byte_limit {
        if last_line_shown < total_lines {
            out.push_str(&format!(
                "... [truncated at 32 KiB after line {}; call read_file with start_line={} to continue]\n",
                last_line_shown,
                last_line_shown + 1
            ));
        }
    } else if end < total_lines {
        out.push_str(&format!(
            "... [showing lines {start}-{end} of {total_lines}; call read_file with start_line={} to continue]\n",
            end + 1
        ));
    }

    ToolExecutionOutput::ok(
        format!("read_file {} ({start}..={last_line_shown})", rp.display),
        out,
        None,
    )
}

fn exec_list_files(cwd: &Path, args: &Value) -> ToolExecutionOutput {
    let path_str = arg_str(args, "path").unwrap_or(".");
    let rp = resolve_workspace_path(cwd, path_str);
    if !rp.resolved.is_dir() {
        return ToolExecutionOutput::err(
            format!("list_files {}", rp.display),
            format!("'{}' is not a directory.", rp.display),
        );
    }

    let max_depth = args
        .get("max_depth")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).clamp(1, MAX_LIST_DEPTH))
        .unwrap_or(DEFAULT_LIST_DEPTH);
    let max_entries = args
        .get("max_entries")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).clamp(1, MAX_LIST_ENTRIES))
        .unwrap_or(DEFAULT_LIST_ENTRIES);
    let pattern = arg_str(args, "pattern")
        .map(|p| p.trim().replace('\\', "/"))
        .filter(|p| !p.is_empty());
    let respect_gitignore = args
        .get("respect_gitignore")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let ignore = respect_gitignore.then(|| GitIgnoreMatcher::load(cwd));
    let root = canonical_or_lexical(cwd);

    let mut entries = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back((rp.resolved.clone(), 0usize));
    let mut truncated = false;

    while let Some((dir, depth)) = queue.pop_front() {
        if entries.len() >= max_entries {
            truncated = true;
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<(PathBuf, bool)> = rd
            .filter_map(|e| e.ok())
            .map(|e| {
                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                (e.path(), is_dir)
            })
            .collect();
        children.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        for (child, is_dir) in children {
            let Some(file_name) = child.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if should_skip_dir_entry(file_name) {
                continue;
            }
            let ws_rel = normalize_rel_path(&child, &root);
            if let Some(ig) = &ignore
                && ig.is_ignored(&ws_rel, file_name, is_dir)
            {
                continue;
            }

            if is_dir {
                if pattern.is_none() {
                    entries.push(format!("{}/", normalize_rel_path(&child, &rp.resolved)));
                }
                if depth + 1 < max_depth {
                    queue.push_back((child, depth + 1));
                }
            } else if pattern
                .as_deref()
                .is_none_or(|pat| matches_normalized_file_pattern(pat, &ws_rel, file_name))
            {
                entries.push(normalize_rel_path(&child, &rp.resolved).into_owned());
            }
            if entries.len() >= max_entries {
                truncated = true;
                break;
            }
        }
    }

    let count = entries.len();
    let mut out = if entries.is_empty() {
        format!("{} (no matching entries)", rp.display)
    } else {
        entries.join("\n")
    };
    if truncated {
        out.push_str(&format!("\n... [truncated at {max_entries} entries]"));
    }

    ToolExecutionOutput::ok(
        format!("list_files {} ({count} entries)", rp.display),
        out,
        None,
    )
}

fn exec_grep(cwd: &Path, args: &Value) -> ToolExecutionOutput {
    let Some(pattern) = arg_str(args, "pattern") else {
        return ToolExecutionOutput::err("grep", "Missing required string parameter `pattern`.");
    };
    if pattern.is_empty() {
        return ToolExecutionOutput::err("grep", "`pattern` must not be empty.");
    }
    let path_str = arg_str(args, "path").unwrap_or(".");
    let rp = resolve_workspace_path(cwd, path_str);
    let file_pattern = arg_str(args, "file_pattern")
        .map(|p| p.trim().replace('\\', "/"))
        .filter(|p| !p.is_empty());
    let files_only = args
        .get("files_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let context_lines = args
        .get("context_lines")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).min(5))
        .unwrap_or(0);
    let respect_gitignore = args
        .get("respect_gitignore")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let case_insensitive = args
        .get("case_insensitive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let max_results = args
        .get("max_results")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).clamp(1, MAX_GREP_RESULTS))
        .unwrap_or(DEFAULT_GREP_RESULTS);

    let ignore = respect_gitignore.then(|| GitIgnoreMatcher::load(cwd));
    let needle = if case_insensitive {
        pattern.to_lowercase()
    } else {
        pattern.to_string()
    };

    let mut matches = Vec::new();
    let mut result_count = 0usize;
    let root = canonical_or_lexical(cwd);
    let initial_rel = normalize_rel_path(&rp.resolved, &root).into_owned();
    let mut stack = vec![(rp.resolved.clone(), rp.resolved.is_dir(), initial_rel)];

    while let Some((path, is_dir, ws_rel)) = stack.pop() {
        if result_count >= max_results {
            break;
        }
        let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");

        if is_dir {
            let Ok(rd) = fs::read_dir(&path) else {
                continue;
            };
            let mut children: Vec<(PathBuf, bool)> = rd
                .filter_map(|e| e.ok())
                .map(|e| {
                    let child_is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                    (e.path(), child_is_dir)
                })
                .collect();
            children.sort_by(|a, b| a.0.cmp(&b.0));
            for (child, child_is_dir) in children.into_iter().rev() {
                let child_rel = if let Some(name) = child.file_name().and_then(|s| s.to_str()) {
                    if should_skip_dir_entry(name) {
                        continue;
                    }
                    let rel = normalize_rel_path(&child, &root);
                    if let Some(ig) = &ignore
                        && ig.is_ignored(&rel, name, child_is_dir)
                    {
                        continue;
                    }
                    rel.into_owned()
                } else {
                    normalize_rel_path(&child, &root).into_owned()
                };
                stack.push((child, child_is_dir, child_rel));
            }
            continue;
        }

        if let Some(glob) = file_pattern.as_deref()
            && !matches_normalized_file_pattern(glob, &ws_rel, file_name)
        {
            continue;
        }

        // Skip oversized files via stat before reading bytes into memory.
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.len() > 512 * 1024 {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.len() > 512 * 1024 {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };

        // Fast whole-file precheck avoids line splitting and Vec allocation on non-matching files.
        if !case_insensitive && !text.contains(&needle) {
            continue;
        }
        if case_insensitive
            && text.is_ascii()
            && needle.is_ascii()
            && !contains_case_insensitive(text, &needle)
        {
            continue;
        }

        if files_only {
            let hit_count = text
                .lines()
                .filter(|line| {
                    if case_insensitive {
                        contains_case_insensitive(line, &needle)
                    } else {
                        line.contains(&needle)
                    }
                })
                .count();
            if hit_count > 0 {
                matches.push(format!("{ws_rel} ({hit_count} hits)"));
                result_count += 1;
            }
            continue;
        }

        if context_lines == 0 {
            for (idx, line) in text.lines().enumerate() {
                let hit = if case_insensitive {
                    contains_case_insensitive(line, &needle)
                } else {
                    line.contains(&needle)
                };
                if hit {
                    matches.push(format!("{ws_rel}:{}: {}", idx + 1, line.trim_end()));
                    result_count += 1;
                    if result_count >= max_results {
                        break;
                    }
                }
            }
        } else {
            let file_lines: Vec<&str> = text.lines().collect();
            let hit_indices: Vec<usize> = file_lines
                .iter()
                .enumerate()
                .filter_map(|(idx, line)| {
                    let hit = if case_insensitive {
                        contains_case_insensitive(line, &needle)
                    } else {
                        line.contains(&needle)
                    };
                    hit.then_some(idx)
                })
                .collect();
            if hit_indices.is_empty() {
                continue;
            }
            let mut emitted_until: usize = 0;
            for &hit_idx in &hit_indices {
                if result_count >= max_results {
                    break;
                }
                let start = hit_idx.saturating_sub(context_lines).max(emitted_until);
                let end = (hit_idx + context_lines + 1).min(file_lines.len());
                if emitted_until > 0 && start > emitted_until {
                    matches.push("--".to_string());
                }
                for (i, line) in file_lines.iter().enumerate().take(end).skip(start) {
                    let sep = if i == hit_idx { ':' } else { '-' };
                    matches.push(format!("{ws_rel}{sep}{}{sep} {}", i + 1, line.trim_end()));
                }
                emitted_until = end;
                result_count += 1;
            }
        }
    }

    let out = if matches.is_empty() {
        format!("No matches for '{pattern}' in {}.", rp.display)
    } else {
        matches.join("\n")
    };
    let mode_tag = if files_only { " files" } else { " hits" };
    ToolExecutionOutput::ok(
        format!("grep '{pattern}' ({result_count}{mode_tag})"),
        out,
        None,
    )
}

fn exec_write_file(cwd: &Path, args: &Value) -> ToolExecutionOutput {
    let Some(path_str) = extract_path_arg(args) else {
        return ToolExecutionOutput::err("write_file", "Missing required string parameter `path`.");
    };
    let Some(content) = args.get("content").and_then(Value::as_str) else {
        return ToolExecutionOutput::err(
            "write_file",
            "Missing required string parameter `content`.",
        );
    };

    let rp = resolve_workspace_path(cwd, path_str);
    if rp.resolved.is_dir() {
        return ToolExecutionOutput::err(
            format!("write_file {}", rp.display),
            format!(
                "'{}' is an existing directory, cannot overwrite as a file.",
                rp.display
            ),
        );
    }
    let old = fs::read_to_string(&rp.resolved).unwrap_or_default();
    let existed = rp.resolved.exists();

    if let Some(parent) = rp.resolved.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        return ToolExecutionOutput::err(
            format!("write_file {}", rp.display),
            format!("Failed to create parent directories: {err}"),
        );
    }

    if let Err(err) = fs::write(&rp.resolved, content) {
        return ToolExecutionOutput::err(
            format!("write_file {}", rp.display),
            format!("Failed to write '{}': {err}", rp.display),
        );
    }

    let diff = build_unified_diff(&rp.display, &old, content);
    let verb = if existed { "updated" } else { "created" };
    let line_count = content.lines().count();
    let diag = crate::diagnostics::run_quick_diagnostics(cwd, &rp.resolved).unwrap_or_default();
    ToolExecutionOutput::ok(
        format!("write_file {} ({verb}, {line_count} lines)", rp.display),
        format!(
            "Wrote {} ({} bytes, {line_count} lines).{diag}",
            rp.display,
            content.len()
        ),
        Some(diff),
    )
}

fn exec_edit_file(cwd: &Path, args: &Value) -> ToolExecutionOutput {
    let Some(path_str) = extract_path_arg(args) else {
        return ToolExecutionOutput::err("edit_file", "Missing required string parameter `path`.");
    };
    let rp = resolve_workspace_path(cwd, path_str);
    if rp.resolved.is_dir() {
        return ToolExecutionOutput::err(
            format!("edit_file {}", rp.display),
            format!("'{}' is a directory, not a file.", rp.display),
        );
    }
    if !rp.resolved.exists() {
        return ToolExecutionOutput::err(
            format!("edit_file {}", rp.display),
            format!(
                "'{}' does not exist; use write_file to create a new file.",
                rp.display
            ),
        );
    }
    let old = match fs::read_to_string(&rp.resolved) {
        Ok(s) => s,
        Err(err) => {
            return ToolExecutionOutput::err(
                format!("edit_file {}", rp.display),
                format!("Failed to read '{}': {err}", rp.display),
            );
        }
    };

    let (updated, edit_count) = if let Some(raw_hl) = args.get("hashline_edits").and_then(Value::as_array) {
        let mut hl_edits = Vec::with_capacity(raw_hl.len());
        for item in raw_hl {
            let Some(start_line) = item.get("start_line").and_then(Value::as_u64) else {
                return ToolExecutionOutput::err(
                    format!("edit_file {}", rp.display),
                    "Each `hashline_edits` entry requires integer `start_line`.",
                );
            };
            let end_line = item
                .get("end_line")
                .and_then(Value::as_u64)
                .unwrap_or(start_line);
            let Some(start_hash) = item.get("start_hash").and_then(Value::as_str) else {
                return ToolExecutionOutput::err(
                    format!("edit_file {}", rp.display),
                    "Each `hashline_edits` entry requires string `start_hash`.",
                );
            };
            let end_hash = item
                .get("end_hash")
                .and_then(Value::as_str)
                .unwrap_or(start_hash);
            let replacement = item
                .get("replacement")
                .and_then(Value::as_str)
                .unwrap_or("");
            hl_edits.push(crate::hashline::HashlineEdit {
                start_line: start_line as usize,
                start_hash: start_hash.to_string(),
                end_line: end_line as usize,
                end_hash: end_hash.to_string(),
                replacement: replacement.to_string(),
            });
        }
        let count = hl_edits.len();
        match crate::hashline::apply_hashline_edits(&old, &hl_edits) {
            Ok(next) => (next, count),
            Err(err) => return ToolExecutionOutput::err(format!("edit_file {}", rp.display), err),
        }
    } else {
        let specs = match parse_edit_specs(args) {
            Ok(specs) => specs,
            Err(err) => return ToolExecutionOutput::err("edit_file", err),
        };
        let count = specs.len();
        match apply_edits_preserving_crlf(&old, &specs) {
            Ok(next) => (next, count),
            Err(err) => {
                return ToolExecutionOutput::err(format!("edit_file {}", rp.display), err);
            }
        }
    };

    if let Err(err) = fs::write(&rp.resolved, &updated) {
        return ToolExecutionOutput::err(
            format!("edit_file {}", rp.display),
            format!("Failed to write '{}': {err}", rp.display),
        );
    }

    let diff = build_unified_diff(&rp.display, &old, &updated);
    let count_note = if edit_count > 1 {
        format!(" ({edit_count} edits)")
    } else {
        String::new()
    };
    let diag = crate::diagnostics::run_quick_diagnostics(cwd, &rp.resolved).unwrap_or_default();
    ToolExecutionOutput::ok(
        format!("edit_file {}{count_note}", rp.display),
        format!("Applied edit{count_note} to {}.\n\n{diff}{diag}", rp.display),
        Some(diff),
    )
}

async fn exec_run_command(
    cwd: &Path,
    args: &Value,
    output_tx: Option<mpsc::UnboundedSender<String>>,
) -> ToolExecutionOutput {
    let Some(command) = arg_str(args, "command") else {
        return ToolExecutionOutput::err(
            "run_command",
            "Missing required string parameter `command`.",
        );
    };
    if command.trim().is_empty() {
        return ToolExecutionOutput::err("run_command", "`command` must not be empty.");
    }

    let timeout_secs = args
        .get("timeout_secs")
        .and_then(Value::as_u64)
        .map(|v| v.clamp(1, MAX_CMD_TIMEOUT_SECS))
        .unwrap_or(DEFAULT_CMD_TIMEOUT_SECS);

    let mut child = match spawn_shell_wrapped(cwd, command) {
        Ok(c) => c,
        Err(err) => {
            return ToolExecutionOutput::err(
                "run_command failed to spawn",
                format!("Failed to launch command: {err}"),
            );
        }
    };

    let stdout_pipe = child.stdout().take();
    let stderr_pipe = child.stderr().take();
    let out_task = tokio::spawn(drain_pipe(stdout_pipe, output_tx.clone()));
    let err_task = tokio::spawn(drain_pipe(stderr_pipe, output_tx));

    let waited =
        tokio::time::timeout(Duration::from_secs(timeout_secs), Pin::from(child.wait())).await;
    match waited {
        Err(_) => {
            let _ = Pin::from(child.kill()).await;
            let stdout_buf = out_task.await.unwrap_or_default();
            let stderr_buf = err_task.await.unwrap_or_default();
            let partial = format_combined_output(&stdout_buf, &stderr_buf);
            ToolExecutionOutput::err(
                format!("run_command timed out ({timeout_secs}s)"),
                format!("Command timed out after {timeout_secs}s: {command}\n{partial}"),
            )
        }
        Ok(Err(err)) => ToolExecutionOutput::err(
            "run_command wait failed",
            format!("Failed waiting for command: {err}"),
        ),
        Ok(Ok(status)) => {
            let stdout_buf = out_task.await.unwrap_or_default();
            let stderr_buf = err_task.await.unwrap_or_default();
            let code = status.code().unwrap_or(-1);
            let combined = format_combined_output(&stdout_buf, &stderr_buf);

            let cmd_preview: String = command.chars().take(48).collect();
            if status.success() {
                ToolExecutionOutput::ok(
                    format!("run_command `{cmd_preview}` (exit 0)"),
                    combined,
                    None,
                )
            } else {
                ToolExecutionOutput {
                    summary: format!("run_command `{cmd_preview}` (exit {code})"),
                    output: format!("Exit code {code}\n{combined}"),
                    is_error: true,
                    diff: None,
                    image: None,
                }
            }
        }
    }
}

async fn drain_pipe<R: AsyncRead + Unpin>(
    pipe: Option<R>,
    tx: Option<mpsc::UnboundedSender<String>>,
) -> Vec<u8> {
    let Some(mut reader) = pipe else {
        return Vec::new();
    };
    let mut head = Vec::new();
    let mut tail: VecDeque<u8> = VecDeque::new();
    let mut truncated_bytes = 0usize;
    let mut pending_stream = Vec::new();
    let mut buf = [0u8; 2048];
    const MAX_HALF_BYTES: usize = 128 * 1024;
    let mut last_flush = tokio::time::Instant::now();

    loop {
        let sleep_fut = async {
            if pending_stream.is_empty() {
                std::future::pending::<()>().await;
            } else {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        };

        tokio::select! {
            read_res = reader.read(&mut buf) => match read_res {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let chunk = &buf[..n];
                    if head.len() < MAX_HALF_BYTES {
                        let take = chunk.len().min(MAX_HALF_BYTES - head.len());
                        head.extend_from_slice(&chunk[..take]);
                        let rest = &chunk[take..];
                        if !rest.is_empty() {
                            push_tail_ring(&mut tail, &mut truncated_bytes, rest, MAX_HALF_BYTES);
                        }
                    } else {
                        push_tail_ring(&mut tail, &mut truncated_bytes, chunk, MAX_HALF_BYTES);
                    }

                    if let Some(ch) = &tx {
                        pending_stream.extend_from_slice(chunk);
                        if pending_stream.len() >= 512 || last_flush.elapsed() >= Duration::from_millis(30) {
                            flush_utf8_prefix(&mut pending_stream, ch);
                            last_flush = tokio::time::Instant::now();
                        }
                    }
                }
            },
            _ = sleep_fut => {
                if let Some(ch) = &tx && !pending_stream.is_empty() {
                    flush_utf8_prefix(&mut pending_stream, ch);
                    last_flush = tokio::time::Instant::now();
                }
            }
        }
    }

    if !pending_stream.is_empty()
        && let Some(ch) = &tx
    {
        let _ = ch.send(String::from_utf8_lossy(&pending_stream).to_string());
    }

    if tail.is_empty() {
        head
    } else if truncated_bytes == 0 {
        head.extend(tail);
        head
    } else {
        let marker = format!("\n\n... [{truncated_bytes} bytes omitted] ...\n\n");
        head.extend_from_slice(marker.as_bytes());
        let (a, b) = tail.as_slices();
        head.extend_from_slice(a);
        head.extend_from_slice(b);
        head
    }
}

fn push_tail_ring(tail: &mut VecDeque<u8>, truncated_bytes: &mut usize, data: &[u8], cap: usize) {
    if data.len() >= cap {
        *truncated_bytes += tail.len() + (data.len() - cap);
        tail.clear();
        tail.extend(&data[data.len() - cap..]);
    } else {
        while tail.len() + data.len() > cap {
            tail.pop_front();
            *truncated_bytes += 1;
        }
        tail.extend(data);
    }
}

fn flush_utf8_prefix(pending: &mut Vec<u8>, ch: &mpsc::UnboundedSender<String>) {
    let valid_len = match std::str::from_utf8(pending) {
        Ok(s) => {
            if !s.is_empty() {
                let _ = ch.send(s.to_string());
            }
            pending.clear();
            return;
        }
        Err(err) => err.valid_up_to(),
    };
    if valid_len > 0 {
        let valid_str = std::str::from_utf8(&pending[..valid_len]).unwrap_or_default();
        let _ = ch.send(valid_str.to_string());
        pending.drain(..valid_len);
    } else if pending.len() >= 4 {
        let _ = ch.send(String::from_utf8_lossy(pending).to_string());
        pending.clear();
    }
}

fn contains_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        if n.len() > h.len() {
            return false;
        }
        return h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    haystack.to_lowercase().contains(needle_lower)
}

fn format_combined_output(stdout_bytes: &[u8], stderr_bytes: &[u8]) -> String {
    let stdout = String::from_utf8_lossy(stdout_bytes);
    let stderr = String::from_utf8_lossy(stderr_bytes);
    let mut combined = String::new();
    if !stdout.trim().is_empty() {
        combined.push_str(stdout.trim_end());
    }
    if !stderr.trim().is_empty() {
        if !combined.is_empty() {
            combined.push_str("\n[stderr]\n");
        }
        combined.push_str(stderr.trim_end());
    }
    if combined.is_empty() {
        "(no output)".into()
    } else {
        truncate_head_tail(&combined, MAX_CMD_OUTPUT_BYTES)
    }
}

#[derive(Debug, Clone)]
struct EditSpec {
    target: String,
    replacement: String,
    replace_all: bool,
}

fn first_str_key<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
}

fn parse_edit_specs(args: &Value) -> Result<Vec<EditSpec>, String> {
    let parsed_string_edits: Option<Value> = match args.get("edits") {
        Some(Value::String(raw)) => serde_json::from_str::<Value>(raw).ok(),
        _ => None,
    };
    let edits_array = args
        .get("edits")
        .and_then(Value::as_array)
        .or_else(|| parsed_string_edits.as_ref().and_then(Value::as_array));

    if let Some(arr) = edits_array {
        if arr.is_empty() {
            return Err("`edits` array must not be empty.".into());
        }
        let mut specs = Vec::with_capacity(arr.len());
        for (idx, item) in arr.iter().enumerate() {
            let target =
                first_str_key(item, &["target", "old_string", "old_text", "old", "search"])
                    .ok_or_else(|| format!("edits[{idx}] missing string `target`."))?;
            let replacement = first_str_key(
                item,
                &["replacement", "new_string", "new_text", "new", "replace"],
            )
            .ok_or_else(|| format!("edits[{idx}] missing string `replacement`."))?;
            let replace_all = item
                .get("replace_all")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            specs.push(EditSpec {
                target: target.to_string(),
                replacement: replacement.to_string(),
                replace_all,
            });
        }
        return Ok(specs);
    }

    let target = first_str_key(args, &["target", "old_string", "old_text", "old", "search"])
        .ok_or_else(|| {
            "Missing `target` (or `edits` array of {target, replacement}).".to_string()
        })?;
    let replacement = first_str_key(
        args,
        &["replacement", "new_string", "new_text", "new", "replace"],
    )
    .ok_or_else(|| {
        "Missing `replacement` (or `edits` array of {target, replacement}).".to_string()
    })?;
    let replace_all = args
        .get("replace_all")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(vec![EditSpec {
        target: target.to_string(),
        replacement: replacement.to_string(),
        replace_all,
    }])
}

async fn exec_service_tool(
    cwd: &Path,
    args: &Value,
    services: Option<&ServiceManager>,
) -> ToolExecutionOutput {
    let Some(mgr) = services else {
        return ToolExecutionOutput::err(
            "service",
            "Background service manager is not available in this context.",
        );
    };
    let Some(action) = arg_str(args, "action") else {
        return ToolExecutionOutput::err(
            "service",
            "Missing required string parameter `action` (start | logs | restart | stop | list).",
        );
    };

    let resolve_service_cwd = || -> Result<PathBuf, String> {
        if let Some(raw_cwd) = arg_str(args, "cwd").filter(|s| !s.trim().is_empty()) {
            let rp = resolve_workspace_path(cwd, raw_cwd);
            if !rp.resolved.is_dir() {
                return Err(format!("Service `cwd` is not a directory: {}", rp.display));
            }
            Ok(rp.resolved)
        } else {
            Ok(cwd.to_path_buf())
        }
    };

    match action {
        "start" => {
            let Some(name) = arg_str(args, "name").filter(|s| !s.trim().is_empty()) else {
                return ToolExecutionOutput::err(
                    "service start",
                    "Missing required parameter `name` for action `start`.",
                );
            };
            let Some(command) = arg_str(args, "command").filter(|s| !s.trim().is_empty()) else {
                return ToolExecutionOutput::err(
                    "service start",
                    "Missing required parameter `command` for action `start`.",
                );
            };
            let svc_cwd = match resolve_service_cwd() {
                Ok(p) => p,
                Err(err) => return ToolExecutionOutput::err(format!("service start {name}"), err),
            };
            let ready_pattern = arg_str(args, "ready_pattern").filter(|s| !s.trim().is_empty());
            let wait_secs = args
                .get("wait_secs")
                .and_then(Value::as_u64)
                .map(|v| v.min(30))
                .unwrap_or(3);

            match mgr
                .start(name, command, &svc_cwd, ready_pattern, wait_secs)
                .await
            {
                Ok(outcome) => format_start_outcome("start", &outcome, ready_pattern),
                Err(err) => ToolExecutionOutput::err(format!("service start {name}"), err),
            }
        }
        "restart" => {
            let Some(name) = arg_str(args, "name").filter(|s| !s.trim().is_empty()) else {
                return ToolExecutionOutput::err(
                    "service restart",
                    "Missing required parameter `name` for action `restart`.",
                );
            };
            let override_cmd = arg_str(args, "command").filter(|s| !s.trim().is_empty());
            let override_cwd = if arg_str(args, "cwd")
                .filter(|s| !s.trim().is_empty())
                .is_some()
            {
                match resolve_service_cwd() {
                    Ok(p) => Some(p),
                    Err(err) => {
                        return ToolExecutionOutput::err(format!("service restart {name}"), err);
                    }
                }
            } else {
                None
            };
            let ready_pattern = arg_str(args, "ready_pattern").filter(|s| !s.trim().is_empty());
            let wait_secs = args
                .get("wait_secs")
                .and_then(Value::as_u64)
                .map(|v| v.min(30))
                .unwrap_or(3);

            match mgr
                .restart(
                    name,
                    override_cmd,
                    override_cwd.as_deref(),
                    ready_pattern,
                    wait_secs,
                )
                .await
            {
                Ok(outcome) => format_start_outcome("restart", &outcome, ready_pattern),
                Err(err) => ToolExecutionOutput::err(format!("service restart {name}"), err),
            }
        }
        "logs" => {
            let Some(name) = arg_str(args, "name").filter(|s| !s.trim().is_empty()) else {
                return ToolExecutionOutput::err(
                    "service logs",
                    "Missing required parameter `name` for action `logs`.",
                );
            };
            let tail_lines = args
                .get("tail_lines")
                .and_then(Value::as_u64)
                .map(|v| (v as usize).clamp(1, 500))
                .unwrap_or(80);
            let filter = arg_str(args, "filter").filter(|s| !s.trim().is_empty());

            match mgr.logs(name, tail_lines, filter) {
                Ok(res) => {
                    let pid_str = res
                        .snapshot
                        .pid
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "-".into());
                    let header = format!(
                        "Service `{}`: {} (pid {}, uptime {}s, buffered {} line(s))",
                        res.snapshot.name,
                        res.snapshot.status.label(),
                        pid_str,
                        res.snapshot.uptime_secs,
                        res.snapshot.log_line_count
                    );
                    let body = if res.lines.is_empty() {
                        "(no matching log lines)".to_string()
                    } else {
                        truncate_head_tail(&res.lines.join("\n"), MAX_CMD_OUTPUT_BYTES)
                    };
                    ToolExecutionOutput::ok(
                        format!("service logs {}", res.snapshot.name),
                        format!("{header}\n{body}"),
                        None,
                    )
                }
                Err(err) => ToolExecutionOutput::err(format!("service logs {name}"), err),
            }
        }
        "stop" => {
            let Some(name) = arg_str(args, "name").filter(|s| !s.trim().is_empty()) else {
                return ToolExecutionOutput::err(
                    "service stop",
                    "Missing required parameter `name` for action `stop`.",
                );
            };
            match mgr.stop(name).await {
                Ok(snap) => ToolExecutionOutput::ok(
                    format!("service stop {}", snap.name),
                    format!(
                        "Stopped service `{}` (status: {}, command: `{}`).",
                        snap.name,
                        snap.status.label(),
                        snap.command
                    ),
                    None,
                ),
                Err(err) => ToolExecutionOutput::err(format!("service stop {name}"), err),
            }
        }
        "list" => {
            let list = mgr.snapshots();
            if list.is_empty() {
                return ToolExecutionOutput::ok(
                    "service list (0)",
                    "No background services have been started in this session.",
                    None,
                );
            }
            let running = list.iter().filter(|s| s.status.is_running()).count();
            let mut out = format!("{} service(s) tracked ({} running):\n", list.len(), running);
            for s in list {
                let pid_str = s
                    .pid
                    .map(|p| format!("pid {p}"))
                    .unwrap_or_else(|| "no pid".into());
                out.push_str(&format!(
                    "- `{}` [{}] ({pid_str}, uptime {}s, {} log line(s)): `{}` (cwd: {})\n",
                    s.name,
                    s.status.label(),
                    s.uptime_secs,
                    s.log_line_count,
                    s.command,
                    s.cwd
                ));
            }
            ToolExecutionOutput::ok(
                format!("service list ({running} running)"),
                out.trim_end(),
                None,
            )
        }
        other => ToolExecutionOutput::err(
            format!("service {other}"),
            format!(
                "Unknown service action `{other}`. Expected one of: start, logs, restart, stop, list."
            ),
        ),
    }
}

fn format_start_outcome(
    verb: &str,
    outcome: &crate::services::ServiceStartOutcome,
    ready_pattern: Option<&str>,
) -> ToolExecutionOutput {
    let s = &outcome.snapshot;
    let pid_str = s.pid.map(|p| p.to_string()).unwrap_or_else(|| "-".into());
    let ready_note = match ready_pattern {
        Some(pat) if outcome.matched_ready => format!("ready_pattern `{pat}` matched"),
        Some(pat) => format!("ready_pattern `{pat}` NOT seen yet within wait window"),
        None => "no ready_pattern requested".into(),
    };
    let logs_block = if outcome.initial_logs.is_empty() {
        "(no initial output yet)".to_string()
    } else {
        truncate_head_tail(&outcome.initial_logs.join("\n"), MAX_CMD_OUTPUT_BYTES)
    };
    let body = format!(
        "Service `{}` ({verb}): {} | pid {pid_str} | {ready_note}\nCommand: `{}`\nCwd: {}\n\nInitial output:\n{logs_block}",
        s.name,
        s.status.label(),
        s.command,
        s.cwd
    );

    if s.status.is_running() {
        ToolExecutionOutput::ok(
            format!("service {verb} {} (pid {pid_str})", s.name),
            body,
            None,
        )
    } else {
        ToolExecutionOutput {
            summary: format!("service {verb} {} ({})", s.name, s.status.label()),
            output: body,
            is_error: true,
            diff: None,
            image: None,
        }
    }
}

/// Applies single or multi-hunk replacements safely across CRLF or LF files with tiered fallback matching:
/// 1. Exact match (CRLF-normalized)
/// 2. Line-trimmed / indentation-tolerant match (re-applies original base indentation)
/// 3. Unique high-similarity sliding-window match (>= 90%)
/// On failure, includes the closest matching lines from the file to aid immediate recovery.
fn apply_edits_preserving_crlf(raw_old: &str, specs: &[EditSpec]) -> Result<String, String> {
    let uses_crlf = raw_old.contains("\r\n");
    let old_lf = if uses_crlf {
        raw_old.replace("\r\n", "\n")
    } else {
        raw_old.to_string()
    };

    let mut spans: Vec<(usize, usize, String)> = Vec::new();
    for (idx, spec) in specs.iter().enumerate() {
        let target_lf = spec.target.replace("\r\n", "\n");
        let replacement_lf = spec.replacement.replace("\r\n", "\n");
        if target_lf.is_empty() {
            return Err(format!("Edit #{idx}: `target` must not be empty."));
        }
        let exact_matches: Vec<(usize, usize)> = old_lf
            .match_indices(&target_lf)
            .map(|(start, _)| (start, start + target_lf.len()))
            .collect();
        if !exact_matches.is_empty() {
            if exact_matches.len() > 1 && !spec.replace_all {
                return Err(format!(
                    "Target text matched {} times (edit #{idx}); provide more surrounding context or pass replace_all: true.",
                    exact_matches.len()
                ));
            }
            for (start, end) in exact_matches {
                spans.push((start, end, replacement_lf.clone()));
            }
            continue;
        }

        // Tier 2: Line-trimmed / indentation-tolerant match.
        let trimmed_matches = find_line_trimmed_matches(&old_lf, &target_lf);
        if trimmed_matches.len() == 1 || (trimmed_matches.len() > 1 && spec.replace_all) {
            for (start, end, matched_indent) in trimmed_matches {
                let reindented = reindent_replacement(&replacement_lf, &target_lf, &matched_indent);
                spans.push((start, end, reindented));
            }
            continue;
        }
        if trimmed_matches.len() > 1 {
            return Err(format!(
                "Target text matched {} times ignoring whitespace (edit #{idx}); provide more surrounding context or pass replace_all: true.",
                trimmed_matches.len()
            ));
        }

        // Tier 3: Unique high-similarity sliding-window match (>= 90%).
        if !spec.replace_all
            && let Some((start, end, score)) = find_unique_fuzzy_match(&old_lf, &target_lf, 0.90)
        {
            let _ = score;
            spans.push((start, end, replacement_lf));
            continue;
        }

        let hint = closest_lines_diagnostic(&old_lf, &target_lf);
        return Err(format!(
            "Target text was not found in file (edit #{idx}).{hint}"
        ));
    }

    spans.sort_by_key(|(start, end, _)| (*start, *end));
    for pair in spans.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err("Multiple edit targets overlap in the source file.".into());
        }
    }

    let mut out_lf = String::with_capacity(old_lf.len());
    let mut cursor = 0usize;
    for (start, end, replacement) in spans {
        out_lf.push_str(&old_lf[cursor..start]);
        out_lf.push_str(&replacement);
        cursor = end;
    }
    out_lf.push_str(&old_lf[cursor..]);

    if uses_crlf {
        Ok(out_lf.replace('\n', "\r\n"))
    } else {
        Ok(out_lf)
    }
}

/// Splits `text` into `(byte_start, byte_end_without_nl, line_slice)` entries.
fn line_spans(text: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for part in text.split('\n') {
        out.push((offset, offset + part.len(), part));
        offset += part.len() + 1;
    }
    out
}

fn leading_ws(line: &str) -> &str {
    let end = line
        .char_indices()
        .find(|(_, c)| !c.is_whitespace())
        .map(|(i, _)| i)
        .unwrap_or(line.len());
    &line[..end]
}

fn find_line_trimmed_matches(old_lf: &str, target_lf: &str) -> Vec<(usize, usize, String)> {
    let old_lines = line_spans(old_lf);
    let target_trimmed: Vec<&str> = target_lf.split('\n').map(str::trim).collect();
    // Avoid trivial single empty-line fuzzy matches.
    if target_trimmed.is_empty() || target_trimmed.iter().all(|l| l.is_empty()) {
        return Vec::new();
    }
    let k = target_trimmed.len();
    if k > old_lines.len() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    let mut i = 0usize;
    while i + k <= old_lines.len() {
        let mut ok = true;
        for j in 0..k {
            if old_lines[i + j].2.trim() != target_trimmed[j] {
                ok = false;
                break;
            }
        }
        if ok {
            let start = old_lines[i].0;
            let end = old_lines[i + k - 1].1;
            let base_indent = old_lines[i..i + k]
                .iter()
                .find(|(_, _, l)| !l.trim().is_empty())
                .map(|(_, _, l)| leading_ws(l).to_string())
                .unwrap_or_default();
            matches.push((start, end, base_indent));
            i += k;
        } else {
            i += 1;
        }
    }
    matches
}

fn reindent_replacement(replacement_lf: &str, target_lf: &str, matched_indent: &str) -> String {
    let target_indent = target_lf
        .split('\n')
        .find(|l| !l.trim().is_empty())
        .map(leading_ws)
        .unwrap_or("");
    if target_indent == matched_indent {
        return replacement_lf.to_string();
    }
    replacement_lf
        .split('\n')
        .map(|line| {
            if line.trim().is_empty() {
                String::new()
            } else if let Some(rest) = line.strip_prefix(target_indent) {
                format!("{matched_indent}{rest}")
            } else {
                format!("{matched_indent}{}", line.trim_start())
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn bigram_dice_similarity(a: &str, b: &str) -> f64 {
    let a_norm: String = a.split_whitespace().collect::<Vec<_>>().join(" ");
    let b_norm: String = b.split_whitespace().collect::<Vec<_>>().join(" ");
    if a_norm == b_norm {
        return 1.0;
    }
    let a_chars: Vec<char> = a_norm.chars().collect();
    let b_chars: Vec<char> = b_norm.chars().collect();
    if a_chars.len() < 2 || b_chars.len() < 2 {
        return 0.0;
    }
    let mut a_counts = std::collections::HashMap::with_capacity(a_chars.len());
    for pair in a_chars.windows(2) {
        *a_counts.entry((pair[0], pair[1])).or_insert(0usize) += 1;
    }
    let mut overlap = 0usize;
    for pair in b_chars.windows(2) {
        if let Some(c) = a_counts.get_mut(&(pair[0], pair[1]))
            && *c > 0
        {
            *c -= 1;
            overlap += 1;
        }
    }
    let total = (a_chars.len() - 1) + (b_chars.len() - 1);
    (2.0 * overlap as f64) / total as f64
}

fn find_unique_fuzzy_match(
    old_lf: &str,
    target_lf: &str,
    threshold: f64,
) -> Option<(usize, usize, f64)> {
    let old_lines = line_spans(old_lf);
    let target_lines: Vec<&str> = target_lf.split('\n').collect();
    let k = target_lines.len();
    if k == 0 || k > old_lines.len() || target_lf.trim().len() < 12 {
        return None;
    }
    let mut best: Option<(usize, usize, f64)> = None;
    let mut second_score = 0.0f64;
    for i in 0..=old_lines.len() - k {
        let start = old_lines[i].0;
        let end = old_lines[i + k - 1].1;
        let score = bigram_dice_similarity(&old_lf[start..end], target_lf);
        if score > best.map(|b| b.2).unwrap_or(0.0) {
            second_score = best.map(|b| b.2).unwrap_or(0.0);
            best = Some((start, end, score));
        } else if score > second_score {
            second_score = score;
        }
    }
    let (s, e, top) = best?;
    if top >= threshold && (top - second_score) >= 0.03 {
        Some((s, e, top))
    } else {
        None
    }
}

fn closest_lines_diagnostic(old_lf: &str, target_lf: &str) -> String {
    let old_lines = line_spans(old_lf);
    if old_lines.is_empty() {
        return " File is empty.".into();
    }
    let k = target_lf.split('\n').count().max(1).min(old_lines.len());
    let mut best_i = 0usize;
    let mut best_score = -1.0f64;
    for i in 0..=old_lines.len() - k {
        let start = old_lines[i].0;
        let end = old_lines[i + k - 1].1;
        let score = bigram_dice_similarity(&old_lf[start..end], target_lf);
        if score > best_score {
            best_score = score;
            best_i = i;
        }
    }
    if best_score < 0.25 {
        return String::new();
    }
    let ctx_start = best_i.saturating_sub(1);
    let ctx_end = (best_i + k + 1).min(old_lines.len());
    let mut out = format!(
        "\nClosest lines in file (L{}-L{}, {:.0}% similar):\n",
        ctx_start + 1,
        ctx_end,
        best_score * 100.0
    );
    for idx in ctx_start..ctx_end.min(ctx_start + 12) {
        out.push_str(&format!("{:>4} | {}\n", idx + 1, old_lines[idx].2));
    }
    out.trim_end().to_string()
}

/// Generates a compact line-oriented unified diff splitting separate hunks cleanly.
pub fn build_unified_diff(path_label: &str, old: &str, new: &str) -> String {
    if old == new {
        return format!("--- a/{path_label}\n+++ b/{path_label}\n(no textual changes)");
    }

    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();

    let hunks = compute_diff_hunks(&old_lines, &new_lines, 2);
    let mut out = vec![format!("--- a/{path_label}"), format!("+++ b/{path_label}")];
    for hunk in hunks {
        out.extend(hunk);
    }

    if out.len() > MAX_DIFF_LINES {
        let total = out.len();
        out.truncate(MAX_DIFF_LINES);
        out.push(format!("... ({} more diff lines)", total - MAX_DIFF_LINES));
    }

    out.join("\n")
}

#[derive(Clone, Copy)]
enum DiffOp<'a> {
    Equal(usize, usize, &'a str),
    Delete(usize, &'a str),
    Insert(usize, &'a str),
}

fn compute_diff_hunks(old: &[&str], new: &[&str], context: usize) -> Vec<Vec<String>> {
    let prefix = old
        .iter()
        .zip(new.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut old_end = old.len();
    let mut new_end = new.len();
    while old_end > prefix && new_end > prefix && old[old_end - 1] == new[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }

    let mid_old = &old[prefix..old_end];
    let mid_new = &new[prefix..new_end];

    let mut ops: Vec<DiffOp<'_>> = Vec::new();
    for i in 0..prefix {
        ops.push(DiffOp::Equal(i, i, old[i]));
    }

    if mid_old.len() * mid_new.len() <= 250_000 {
        // LCS on changed core splits separated hunks accurately using a single flat DP buffer.
        let m = mid_old.len();
        let n = mid_new.len();
        let cols = n + 1;
        let mut dp = vec![0u32; (m + 1) * cols];
        for i in (0..m).rev() {
            let row = i * cols;
            let next_row = (i + 1) * cols;
            for j in (0..n).rev() {
                dp[row + j] = if mid_old[i] == mid_new[j] {
                    dp[next_row + j + 1] + 1
                } else {
                    dp[next_row + j].max(dp[row + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < m && j < n {
            if mid_old[i] == mid_new[j] {
                ops.push(DiffOp::Equal(prefix + i, prefix + j, mid_old[i]));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + j + 1] {
                ops.push(DiffOp::Delete(prefix + i, mid_old[i]));
                i += 1;
            } else {
                ops.push(DiffOp::Insert(prefix + j, mid_new[j]));
                j += 1;
            }
        }
        while i < m {
            ops.push(DiffOp::Delete(prefix + i, mid_old[i]));
            i += 1;
        }
        while j < n {
            ops.push(DiffOp::Insert(prefix + j, mid_new[j]));
            j += 1;
        }
    } else {
        for (i, line) in mid_old.iter().enumerate() {
            ops.push(DiffOp::Delete(prefix + i, line));
        }
        for (j, line) in mid_new.iter().enumerate() {
            ops.push(DiffOp::Insert(prefix + j, line));
        }
    }

    for k in 0..(old.len() - old_end) {
        ops.push(DiffOp::Equal(old_end + k, new_end + k, old[old_end + k]));
    }

    // Group non-equal ops whose context windows overlap into separate unified hunks.
    let change_positions: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, DiffOp::Equal(..))).then_some(idx))
        .collect();
    if change_positions.is_empty() {
        return Vec::new();
    }

    let mut groups: Vec<(usize, usize)> = Vec::new();
    for pos in change_positions {
        let start = pos.saturating_sub(context);
        let end = (pos + context + 1).min(ops.len());
        if let Some(last) = groups.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            groups.push((start, end));
        }
    }

    groups
        .into_iter()
        .map(|(start, end)| {
            let slice = &ops[start..end];
            let (mut old_start, mut new_start) = (None, None);
            let (mut old_count, mut new_count) = (0usize, 0usize);
            let mut body = Vec::with_capacity(slice.len() + 1);

            for op in slice {
                match *op {
                    DiffOp::Equal(oi, ni, text) => {
                        old_start.get_or_insert(oi + 1);
                        new_start.get_or_insert(ni + 1);
                        old_count += 1;
                        new_count += 1;
                        body.push(format!(" {text}"));
                    }
                    DiffOp::Delete(oi, text) => {
                        old_start.get_or_insert(oi + 1);
                        old_count += 1;
                        body.push(format!("-{text}"));
                    }
                    DiffOp::Insert(ni, text) => {
                        new_start.get_or_insert(ni + 1);
                        new_count += 1;
                        body.push(format!("+{text}"));
                    }
                }
            }
            let os = old_start.unwrap_or(1);
            let ns = new_start.unwrap_or(1);
            let mut hunk = Vec::with_capacity(body.len() + 1);
            hunk.push(format!("@@ -{os},{old_count} +{ns},{new_count} @@"));
            hunk.extend(body);
            hunk
        })
        .collect()
}

fn truncate_head_tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let half = max_bytes / 2;
    let mut head_end = half.min(text.len());
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len().saturating_sub(half);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    let omitted = tail_start.saturating_sub(head_end);
    format!(
        "{}\n\n... [{} bytes omitted] ...\n\n{}",
        &text[..head_end],
        omitted,
        &text[tail_start..]
    )
}

struct IgnoreRule {
    pattern: String,
    dir_only: bool,
    anchored: bool,
    negated: bool,
}

struct GitIgnoreMatcher {
    rules: Vec<IgnoreRule>,
}

impl GitIgnoreMatcher {
    fn load(cwd: &Path) -> Self {
        let mut rules = Vec::new();
        let Ok(raw) = fs::read_to_string(cwd.join(".gitignore")) else {
            return Self { rules };
        };
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let (negated, rest) = if let Some(s) = trimmed.strip_prefix('!') {
                (true, s)
            } else {
                (false, trimmed)
            };
            let dir_only = rest.ends_with('/');
            let mut pat = rest.trim_matches('/').to_string();
            let anchored = rest.starts_with('/') || pat.contains('/');
            if pat.starts_with("./") {
                pat = pat[2..].to_string();
            }
            if !pat.is_empty() {
                rules.push(IgnoreRule {
                    pattern: pat,
                    dir_only,
                    anchored,
                    negated,
                });
            }
        }
        Self { rules }
    }

    fn is_ignored(&self, ws_rel: &str, file_name: &str, is_dir: bool) -> bool {
        let mut ignored = false;
        let rel_norm = ws_rel.trim_matches('/');
        for rule in &self.rules {
            if rule.dir_only && !is_dir {
                continue;
            }
            let matched = if rule.anchored {
                glob_match(&rule.pattern, rel_norm)
                    || rel_norm
                        .strip_prefix(&rule.pattern)
                        .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
            } else {
                glob_match(&rule.pattern, file_name) || glob_match(&rule.pattern, rel_norm)
            };
            if matched {
                ignored = !rule.negated;
            }
        }
        ignored
    }
}

fn matches_normalized_file_pattern(norm: &str, ws_rel: &str, file_name: &str) -> bool {
    if norm.contains('/') {
        glob_match(norm, ws_rel)
    } else {
        glob_match(norm, file_name)
    }
}

/// Simple zero-allocation wildcard matcher supporting `*` and `?`.
fn glob_match(pattern: &str, text: &str) -> bool {
    if pattern.is_ascii() && text.is_ascii() {
        return glob_match_bytes(pattern.as_bytes(), text.as_bytes());
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_match_slice(&p, &t)
}

fn glob_match_bytes(p: &[u8], t: &[u8]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn glob_match_slice(p: &[char], t: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn should_skip_dir_entry(name: &str) -> bool {
    matches!(
        name,
        ".git" | "target" | "node_modules" | ".venv" | "__pycache__"
    )
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn canonical_or_lexical(path: &Path) -> PathBuf {
    canonical_or_lexical_depth(path, 0)
}

fn canonical_or_lexical_depth(path: &Path, depth: u8) -> PathBuf {
    if depth >= 16 {
        return normalize_lexical(path);
    }
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let normalized = normalize_lexical(path);
    let mut existing = normalized.as_path();
    let mut suffix = Vec::new();
    loop {
        if existing.exists() {
            break;
        }
        // Dangling symlinks report `exists() == false` — resolve link target instead of
        // letting a broken workspace symlink bypass `inside_workspace` checks.
        if fs::symlink_metadata(existing).is_ok_and(|m| m.file_type().is_symlink())
            && let Ok(target) = fs::read_link(existing)
        {
            let linked = if target.is_absolute() {
                target
            } else {
                existing
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join(target)
            };
            let mut resolved = canonical_or_lexical_depth(&linked, depth + 1);
            for part in suffix.into_iter().rev() {
                resolved.push(part);
            }
            return normalize_lexical(&resolved);
        }
        let Some(name) = existing.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }
    let mut base = fs::canonicalize(existing).unwrap_or_else(|_| normalize_lexical(existing));
    for part in suffix.into_iter().rev() {
        base.push(part);
    }
    normalize_lexical(&base)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_workspace(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("g_code_tools_{tag}_{nanos}"));
        fs::create_dir_all(&dir).expect("create temp workspace");
        dir
    }

    #[tokio::test]
    async fn file_tools_read_list_grep_write_and_edit_roundtrip() {
        let root = temp_workspace("fs");

        let write_out = execute_tool(
            &root,
            "write_file",
            &json!({ "path": "src/hello.rs", "content": "fn main() {\n    println!(\"hi\");\n}\n" }),
        )
        .await;
        assert!(!write_out.is_error);
        assert!(
            write_out
                .diff
                .as_deref()
                .unwrap_or("")
                .contains("+fn main()")
        );

        let edit_out = execute_tool(
            &root,
            "edit_file",
            &json!({
                "path": "src/hello.rs",
                "target": "println!(\"hi\");",
                "replacement": "println!(\"hello world\");"
            }),
        )
        .await;
        assert!(!edit_out.is_error);
        assert!(
            edit_out
                .diff
                .as_deref()
                .unwrap_or("")
                .contains("+    println!(\"hello world\");")
        );

        let read_out = execute_tool(
            &root,
            "read_file",
            &json!({ "path": "src/hello.rs", "start_line": 1, "end_line": 5 }),
        )
        .await;
        assert!(!read_out.is_error);
        assert!(
            read_out
                .output
                .contains("2 |     println!(\"hello world\");")
        );

        let list_out = execute_tool(&root, "list_files", &json!({})).await;
        assert!(!list_out.is_error);
        assert!(list_out.output.contains("src/hello.rs"));

        let grep_out = execute_tool(&root, "grep", &json!({ "pattern": "hello world" })).await;
        assert!(!grep_out.is_error);
        assert!(grep_out.output.contains("src/hello.rs:2:"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn workspace_path_resolution_flags_escapes() {
        let root = temp_workspace("path");
        let inside = resolve_workspace_path(&root, "a/b.txt");
        assert!(inside.inside_workspace);

        let outside = resolve_workspace_path(&root, "../outside.txt");
        assert!(!outside.inside_workspace);

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn run_command_executes_and_captures_exit_status() {
        let root = temp_workspace("cmd");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let ok = execute_tool_with_stream(
            &root,
            "run_command",
            &json!({ "command": "echo g-code-ok", "timeout_secs": 10 }),
            Some(tx),
        )
        .await;
        assert!(!ok.is_error);
        assert!(ok.output.contains("g-code-ok"));

        let mut streamed = String::new();
        while let Ok(chunk) = rx.try_recv() {
            streamed.push_str(&chunk);
        }
        assert!(streamed.contains("g-code-ok"));

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn edit_file_handles_crlf_and_multi_hunk_and_diffs_cleanly() {
        let root = temp_workspace("edit_crlf");
        let mut lines = vec!["// header".to_string()];
        for i in 1..=20 {
            lines.push(format!("let v{i} = {i};"));
        }
        lines.push("// footer".to_string());
        let crlf_content = format!("{}\r\n", lines.join("\r\n"));
        fs::write(root.join("lib.rs"), &crlf_content).unwrap();

        let res = execute_tool(
            &root,
            "edit_file",
            &json!({
                "path": "lib.rs",
                "edits": [
                    { "target": "let v1 = 1;\nlet v2 = 2;", "replacement": "let v1 = 10;\nlet v2 = 20;" },
                    { "target": "let v19 = 19;", "replacement": "let v19 = 190;" }
                ]
            }),
        )
        .await;
        assert!(!res.is_error, "{}", res.output);
        let disk = fs::read_to_string(root.join("lib.rs")).unwrap();
        assert!(disk.contains("\r\n"), "should preserve CRLF");
        assert!(disk.contains("let v1 = 10;\r\nlet v2 = 20;"));
        assert!(disk.contains("let v19 = 190;"));
        let diff = res.diff.unwrap();
        assert_eq!(diff.matches("@@ ").count(), 2, "expected 2 hunks:\n{diff}");

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn grep_supports_file_pattern_files_only_gitignore_and_read_continuation() {
        let root = temp_workspace("grep_read");
        fs::write(root.join(".gitignore"), "*.log\nignored_dir/\n").unwrap();
        fs::create_dir_all(root.join("ignored_dir")).unwrap();
        fs::write(root.join("ignored_dir/skip.rs"), "needle\n").unwrap();
        fs::write(root.join("debug.log"), "needle\n").unwrap();
        fs::write(
            root.join("keep.rs"),
            "alpha\nneedle one\nbeta\nneedle two\n",
        )
        .unwrap();
        fs::write(root.join("keep.txt"), "needle txt\n").unwrap();

        let rs_files = execute_tool(
            &root,
            "grep",
            &json!({ "pattern": "needle", "file_pattern": "*.rs", "files_only": true }),
        )
        .await;
        assert!(!rs_files.is_error);
        assert!(rs_files.output.contains("keep.rs (2 hits)"));
        assert!(!rs_files.output.contains("keep.txt"));
        assert!(!rs_files.output.contains("debug.log"));
        assert!(!rs_files.output.contains("skip.rs"));

        // Verify continuation hint when end_line stops before EOF.
        let partial = execute_tool(
            &root,
            "read_file",
            &json!({ "path": "keep.rs", "start_line": 1, "end_line": 2 }),
        )
        .await;
        assert!(partial.output.contains("start_line=3 to continue"));

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn edit_file_parses_stringified_edits_aliases_and_guides_directory_or_new_file() {
        let root = temp_workspace("edit_flex");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.ts"), "setupCounter(el)\n").unwrap();

        // Model sends `edits` double-encoded as a JSON string + `old_string`/`new_string` aliases.
        let str_edits = serde_json::to_string(&json!([
            { "old_string": "setupCounter(el)", "new_string": "setupCounter(el, 3)" }
        ]))
        .unwrap();
        let res = execute_tool(
            &root,
            "edit_file",
            &json!({ "file_path": "src/main.ts", "edits": str_edits }),
        )
        .await;
        assert!(!res.is_error, "{}", res.output);
        assert_eq!(
            fs::read_to_string(root.join("src/main.ts")).unwrap(),
            "setupCounter(el, 3)\n"
        );

        // Missing file tells model to use write_file.
        let missing = execute_tool(
            &root,
            "edit_file",
            &json!({ "path": "src/new.ts", "target": "a", "replacement": "b" }),
        )
        .await;
        assert!(missing.is_error);
        assert!(missing.output.contains("write_file"));

        // Reading a directory returns helpful message instead of OS Access Denied.
        let dir_read = execute_tool(&root, "read_file", &json!({ "path": "src" })).await;
        assert!(dir_read.is_error);
        assert!(dir_read.output.contains("list_files"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn edit_file_fuzzy_matches_indentation_and_reports_closest_lines() {
        let src = "fn demo() {\n    let count = 10;\n    println!(\"{count}\");\n}\n";
        let reindented = apply_edits_preserving_crlf(
            src,
            &[EditSpec {
                target: "let count = 10;\nprintln!(\"{count}\");".into(),
                replacement: "let count = 20;\nprintln!(\"{count}\");".into(),
                replace_all: false,
            }],
        )
        .expect("line-trimmed indentation fallback should match");
        assert!(reindented.contains("    let count = 20;"));

        let err = apply_edits_preserving_crlf(
            src,
            &[EditSpec {
                target: "let count = 999;\ncompletely_different_call();".into(),
                replacement: "nope".into(),
                replace_all: false,
            }],
        )
        .unwrap_err();
        assert!(err.contains("Closest lines"), "got: {err}");
    }

    #[tokio::test]
    async fn service_tool_manages_lifecycle_and_handles_missing_manager() {
        let root = temp_workspace("svc_tool");

        let no_mgr = execute_tool(&root, "service", &json!({ "action": "list" })).await;
        assert!(no_mgr.is_error);

        let mgr = ServiceManager::new();
        let cmd = if cfg!(windows) {
            "Write-Output 'SVC_TOOL_READY'; Start-Sleep -Seconds 15"
        } else {
            "echo SVC_TOOL_READY; sleep 15"
        };

        let started = execute_tool_with_services(
            &root,
            "service",
            &json!({
                "action": "start",
                "name": "demo",
                "command": cmd,
                "ready_pattern": "SVC_TOOL_READY",
                "wait_secs": 5
            }),
            None,
            Some(&mgr),
        )
        .await;
        assert!(!started.is_error, "{}", started.output);
        assert!(started.output.contains("SVC_TOOL_READY"));
        assert!(started.output.contains("matched"));

        let listed = execute_tool_with_services(
            &root,
            "service",
            &json!({ "action": "list" }),
            None,
            Some(&mgr),
        )
        .await;
        assert!(!listed.is_error);
        assert!(listed.output.contains("1 running"));

        let logs = execute_tool_with_services(
            &root,
            "service",
            &json!({ "action": "logs", "name": "demo", "tail_lines": 10 }),
            None,
            Some(&mgr),
        )
        .await;
        assert!(!logs.is_error);
        assert!(logs.output.contains("SVC_TOOL_READY"));

        let stopped = execute_tool_with_services(
            &root,
            "service",
            &json!({ "action": "stop", "name": "demo" }),
            None,
            Some(&mgr),
        )
        .await;
        assert!(!stopped.is_error);
        assert_eq!(mgr.running_count(), 0);

        let _ = fs::remove_dir_all(&root);
    }
}
