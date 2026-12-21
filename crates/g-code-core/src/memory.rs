//! ACE-style incremental project memory playbook (`.g-code/MEMORY.md`).
//! Uses append/confirm/remove bullet deltas instead of full-file rewrites to prevent context collapse.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::model::ToolDefinition;
use crate::tools::ToolExecutionOutput;

const MAX_MEMORY_BYTES: usize = 6 * 1024;

/// Path to the workspace persistent memory playbook.
pub fn memory_file_path(cwd: &Path) -> PathBuf {
    cwd.join(".g-code").join("MEMORY.md")
}

/// Loads `.g-code/MEMORY.md` if present and non-empty (bounded to `MAX_MEMORY_BYTES`).
pub fn load_project_memory(cwd: &Path) -> Option<String> {
    let raw = fs::read_to_string(memory_file_path(cwd)).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= MAX_MEMORY_BYTES {
        return Some(trimmed.to_string());
    }
    let mut end = MAX_MEMORY_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    Some(format!("{}\n... [truncated]", &trimmed[..end]))
}

/// Schema definition for the incremental `memory` tool.
pub fn memory_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: "memory".into(),
        description: "Incrementally maintain persistent workspace notes in `.g-code/MEMORY.md` (ACE-style playbook). Actions: `read`, `add` (appends one bullet), `remove` (deletes matching bullet), `confirm` (bumps verification marker).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["read", "add", "remove", "confirm"]
                },
                "note": {
                    "type": "string",
                    "description": "Concise single-line fact or repo convention (for add/remove/confirm)."
                }
            },
            "required": ["action"]
        }),
    }
}

/// Executes the `memory` tool incrementally against `.g-code/MEMORY.md`.
pub fn exec_memory(cwd: &Path, args: &Value) -> ToolExecutionOutput {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("read")
        .trim()
        .to_ascii_lowercase();
    let path = memory_file_path(cwd);

    match action.as_str() {
        "read" => match load_project_memory(cwd) {
            Some(content) => ToolExecutionOutput::ok("memory read", content, None),
            None => ToolExecutionOutput::ok("memory read", "(no project memory saved yet)", None),
        },
        "add" => {
            let note = args
                .get("note")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .replace('\n', " ");
            if note.is_empty() {
                return ToolExecutionOutput::err("memory add", "Missing required string `note`.");
            }
            let existing = fs::read_to_string(&path).unwrap_or_default();
            if existing
                .lines()
                .any(|l| l.trim_start_matches("- ").trim().eq_ignore_ascii_case(&note))
            {
                return ToolExecutionOutput::ok(
                    "memory add",
                    format!("Already recorded: {note}"),
                    None,
                );
            }
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let mut next = existing;
            if !next.is_empty() && !next.ends_with('\n') {
                next.push('\n');
            }
            next.push_str(&format!("- {note}\n"));
            match fs::write(&path, next) {
                Ok(()) => ToolExecutionOutput::ok("memory add", format!("Added: {note}"), None),
                Err(e) => ToolExecutionOutput::err("memory add", format!("Write failed: {e}")),
            }
        }
        "remove" => {
            let note = args
                .get("note")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if note.is_empty() {
                return ToolExecutionOutput::err(
                    "memory remove",
                    "Missing required string `note`.",
                );
            }
            let Ok(existing) = fs::read_to_string(&path) else {
                return ToolExecutionOutput::ok("memory remove", "(no memory file)", None);
            };
            let kept: Vec<&str> = existing
                .lines()
                .filter(|l| !l.to_ascii_lowercase().contains(&note))
                .collect();
            let removed = existing.lines().count().saturating_sub(kept.len());
            let body = if kept.is_empty() {
                String::new()
            } else {
                format!("{}\n", kept.join("\n"))
            };
            match fs::write(&path, body) {
                Ok(()) => ToolExecutionOutput::ok(
                    "memory remove",
                    format!("Removed {removed} matching note(s)."),
                    None,
                ),
                Err(e) => ToolExecutionOutput::err("memory remove", format!("Write failed: {e}")),
            }
        }
        "confirm" => {
            let note = args
                .get("note")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if note.is_empty() {
                return ToolExecutionOutput::err(
                    "memory confirm",
                    "Missing required string `note`.",
                );
            }
            let Ok(existing) = fs::read_to_string(&path) else {
                return ToolExecutionOutput::ok("memory confirm", "(no memory file)", None);
            };
            let mut confirmed = 0usize;
            let lines: Vec<String> = existing
                .lines()
                .map(|l| {
                    if l.to_ascii_lowercase().contains(&note) && !l.contains("[verified]") {
                        confirmed += 1;
                        format!("{l} [verified]")
                    } else {
                        l.to_string()
                    }
                })
                .collect();
            let body = format!("{}\n", lines.join("\n"));
            match fs::write(&path, body) {
                Ok(()) => ToolExecutionOutput::ok(
                    "memory confirm",
                    format!("Confirmed {confirmed} note(s)."),
                    None,
                ),
                Err(e) => ToolExecutionOutput::err("memory confirm", format!("Write failed: {e}")),
            }
        }
        other => ToolExecutionOutput::err(
            format!("memory {other}"),
            format!("Unknown memory action `{other}`."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn incremental_add_confirm_and_remove_memory() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("g_code_mem_{nanos}"));
        fs::create_dir_all(&dir).unwrap();

        let add = exec_memory(&dir, &json!({"action": "add", "note": "Use cargo test --offline"}));
        assert!(!add.is_error);
        let dup = exec_memory(&dir, &json!({"action": "add", "note": "Use cargo test --offline"}));
        assert!(dup.output.contains("Already recorded"));
        let conf = exec_memory(&dir, &json!({"action": "confirm", "note": "cargo test"}));
        assert!(conf.output.contains("Confirmed 1"));
        assert!(load_project_memory(&dir).unwrap().contains("[verified]"));
        let rem = exec_memory(&dir, &json!({"action": "remove", "note": "cargo test"}));
        assert!(rem.output.contains("Removed 1"));
        assert!(load_project_memory(&dir).is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
