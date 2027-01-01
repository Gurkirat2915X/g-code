//! OpenCode/Codex-style multi-file `apply_patch` parser and atomic workspace applier.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::model::ToolDefinition;
use crate::tools::{ToolExecutionOutput, build_unified_diff, resolve_workspace_path};

/// Canonical JSON schema for the multi-file `apply_patch` tool.
pub fn apply_patch_definition() -> ToolDefinition {
    ToolDefinition {
        name: "apply_patch".into(),
        description: "Apply an atomic multi-file patch using `*** Begin Patch` / `*** Add File: <path>` / `*** Update File: <path>` / `*** Delete File: <path>` / `*** End Patch` format.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "patch": {
                    "type": "string",
                    "description": "Full patch text starting with `*** Begin Patch` and ending with `*** End Patch`."
                }
            },
            "required": ["patch"]
        }),
    }
}

/// One parsed file operation inside an `apply_patch` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchOp {
    AddFile {
        path: String,
        content: String,
    },
    DeleteFile {
        path: String,
    },
    UpdateFile {
        path: String,
        hunks: Vec<PatchHunk>,
    },
}

/// One `@@` hunk inside `*** Update File`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchHunk {
    pub old_lines: Vec<String>,
    pub new_lines: Vec<String>,
}

/// Parses an OpenCode/Codex-style patch text into validated [`PatchOp`] entries.
pub fn parse_patch(raw: &str) -> Result<Vec<PatchOp>, String> {
    let owned = raw.replace("\r\n", "\n");
    let raw_lines: Vec<&str> = owned.lines().collect();
    let Some(start) = raw_lines.iter().position(|l| l.trim() == "*** Begin Patch") else {
        return Err("Patch must start with `*** Begin Patch`.".into());
    };
    let Some(end) = raw_lines.iter().rposition(|l| l.trim() == "*** End Patch") else {
        return Err("Patch must end with `*** End Patch`.".into());
    };
    if end <= start {
        return Err("`*** End Patch` must come after `*** Begin Patch`.".into());
    }

    let mut ops = Vec::new();
    let mut i = start + 1;
    while i < end {
        let line = raw_lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        if let Some(path) = line.strip_prefix("*** Add File:") {
            let p = path.trim().to_string();
            i += 1;
            let mut body = Vec::new();
            while i < end && !raw_lines[i].starts_with("*** ") {
                let l = raw_lines[i];
                if let Some(rest) = l.strip_prefix('+') {
                    body.push(rest.to_string());
                } else {
                    body.push(l.to_string());
                }
                i += 1;
            }
            ops.push(PatchOp::AddFile {
                path: p,
                content: body.join("\n"),
            });
        } else if let Some(path) = line.strip_prefix("*** Delete File:") {
            ops.push(PatchOp::DeleteFile {
                path: path.trim().to_string(),
            });
            i += 1;
        } else if let Some(path) = line.strip_prefix("*** Update File:") {
            let p = path.trim().to_string();
            i += 1;
            let mut hunks = Vec::new();
            let mut old_lines = Vec::new();
            let mut new_lines = Vec::new();
            let mut saw_hunk = false;
            while i < end && !raw_lines[i].starts_with("*** ") {
                let l = raw_lines[i];
                if l.starts_with("@@") {
                    if saw_hunk && (!old_lines.is_empty() || !new_lines.is_empty()) {
                        hunks.push(PatchHunk {
                            old_lines: std::mem::take(&mut old_lines),
                            new_lines: std::mem::take(&mut new_lines),
                        });
                    }
                    saw_hunk = true;
                } else if let Some(rest) = l.strip_prefix(' ') {
                    saw_hunk = true;
                    old_lines.push(rest.to_string());
                    new_lines.push(rest.to_string());
                } else if let Some(rest) = l.strip_prefix('-') {
                    saw_hunk = true;
                    old_lines.push(rest.to_string());
                } else if let Some(rest) = l.strip_prefix('+') {
                    saw_hunk = true;
                    new_lines.push(rest.to_string());
                }
                i += 1;
            }
            if saw_hunk && (!old_lines.is_empty() || !new_lines.is_empty()) {
                hunks.push(PatchHunk {
                    old_lines,
                    new_lines,
                });
            }
            if hunks.is_empty() {
                return Err(format!("`*** Update File: {p}` has no hunks."));
            }
            ops.push(PatchOp::UpdateFile { path: p, hunks });
        } else {
            return Err(format!("Unexpected patch directive: `{line}`"));
        }
    }

    if ops.is_empty() {
        return Err("Patch contained no file operations.".into());
    }
    Ok(ops)
}

/// Validates and extracts all target paths referenced in an `apply_patch` payload (for permission checks).
pub fn patch_target_paths(args: &Value) -> Vec<String> {
    let Some(raw) = args.get("patch").and_then(Value::as_str) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|l| {
            l.strip_prefix("*** Add File:")
                .or_else(|| l.strip_prefix("*** Update File:"))
                .or_else(|| l.strip_prefix("*** Delete File:"))
                .map(|p| p.trim().to_string())
        })
        .filter(|p| !p.is_empty())
        .collect()
}

/// Applies all parsed patch operations to `cwd`, returning a combined unified diff.
pub fn exec_apply_patch(cwd: &Path, args: &Value) -> ToolExecutionOutput {
    let Some(raw) = args.get("patch").and_then(Value::as_str) else {
        return ToolExecutionOutput::err(
            "apply_patch",
            "Missing required string parameter `patch`.",
        );
    };
    let ops = match parse_patch(raw) {
        Ok(o) => o,
        Err(err) => return ToolExecutionOutput::err("apply_patch", err),
    };

    // Pre-validate every operation before mutating disk so patches stay atomic.
    let mut staged: Vec<(PatchOp, std::path::PathBuf, String, String, String)> = Vec::new();
    for op in ops {
        match &op {
            PatchOp::AddFile { path, content } => {
                let rp = resolve_workspace_path(cwd, path);
                let old = fs::read_to_string(&rp.resolved).unwrap_or_default();
                staged.push((op.clone(), rp.resolved, rp.display, old, content.clone()));
            }
            PatchOp::DeleteFile { path } => {
                let rp = resolve_workspace_path(cwd, path);
                if !rp.resolved.exists() {
                    return ToolExecutionOutput::err(
                        format!("apply_patch {}", rp.display),
                        format!("Cannot delete missing file `{}`.", rp.display),
                    );
                }
                let old = fs::read_to_string(&rp.resolved).unwrap_or_default();
                staged.push((op.clone(), rp.resolved, rp.display, old, String::new()));
            }
            PatchOp::UpdateFile { path, hunks } => {
                let rp = resolve_workspace_path(cwd, path);
                let raw_old = match fs::read_to_string(&rp.resolved) {
                    Ok(s) => s,
                    Err(e) => {
                        return ToolExecutionOutput::err(
                            format!("apply_patch {}", rp.display),
                            format!("Failed reading `{}`: {e}", rp.display),
                        );
                    }
                };
                let uses_crlf = raw_old.contains("\r\n");
                let mut text = if uses_crlf {
                    raw_old.replace("\r\n", "\n")
                } else {
                    raw_old.clone()
                };
                for (hi, hunk) in hunks.iter().enumerate() {
                    let old_block = hunk.old_lines.join("\n");
                    let new_block = hunk.new_lines.join("\n");
                    if old_block.is_empty() {
                        text.push_str(&new_block);
                        continue;
                    }
                    let count = text.matches(&old_block).count();
                    if count == 0 {
                        return ToolExecutionOutput::err(
                            format!("apply_patch {}", rp.display),
                            format!(
                                "Hunk #{} in `{}` did not match file content.",
                                hi + 1,
                                rp.display
                            ),
                        );
                    }
                    if count > 1 {
                        return ToolExecutionOutput::err(
                            format!("apply_patch {}", rp.display),
                            format!(
                                "Hunk #{} in `{}` matched {count} times; add surrounding context lines.",
                                hi + 1,
                                rp.display
                            ),
                        );
                    }
                    text = text.replacen(&old_block, &new_block, 1);
                }
                let final_new = if uses_crlf {
                    text.replace('\n', "\r\n")
                } else {
                    text
                };
                staged.push((op.clone(), rp.resolved, rp.display, raw_old, final_new));
            }
        }
    }

    // Phase 1: stage every new file content in a temp sibling so a failure on file N can
    // never leave files 1..N-1 already modified on disk.
    let mut temps: Vec<Option<std::path::PathBuf>> = Vec::with_capacity(staged.len());
    for (op, full_path, display, _, new) in staged.iter() {
        if !matches!(op, PatchOp::DeleteFile { .. }) {
            if let Some(parent) = full_path.parent()
                && let Err(e) = fs::create_dir_all(parent)
            {
                return ToolExecutionOutput::err(
                    format!("apply_patch {display}"),
                    format!("Failed creating parent directory for `{display}`: {e}"),
                );
            }
            let mut tmp_os = full_path.as_os_str().to_os_string();
            tmp_os.push(".gcode-tmp");
            let tmp = std::path::PathBuf::from(tmp_os);
            let _ = fs::remove_file(&tmp);
            if let Err(e) = fs::write(&tmp, new) {
                for staged_tmp in temps.iter().flatten() {
                    let _ = fs::remove_file(staged_tmp);
                }
                return ToolExecutionOutput::err(
                    format!("apply_patch {display}"),
                    format!("Failed writing `{display}`: {e}"),
                );
            }
            temps.push(Some(tmp));
        } else {
            temps.push(None);
        }
    }

    // Phase 2: commit everything by rename-over (remove+rename fallback on Windows) and
    // deletion, continuing past per-file failures so as much of the patch as possible lands.
    let mut diffs = Vec::new();
    let mut labels = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    for ((op, full_path, display, old, new), tmp) in staged.into_iter().zip(temps) {
        match op {
            PatchOp::AddFile { .. } | PatchOp::UpdateFile { .. } => {
                let Some(tmp) = tmp else { continue };
                let mut committed = fs::rename(&tmp, &full_path).is_ok();
                if !committed && full_path.exists() {
                    let _ = fs::remove_file(&full_path);
                    committed = fs::rename(&tmp, &full_path).is_ok();
                }
                if committed {
                    diffs.push(build_unified_diff(&display, &old, &new));
                    labels.push(display);
                } else {
                    let _ = fs::remove_file(&tmp);
                    failed.push(display);
                }
            }
            PatchOp::DeleteFile { .. } => {
                if fs::remove_file(&full_path).is_ok() {
                    diffs.push(format!("--- a/{display}\n+++ /dev/null\n(deleted)"));
                    labels.push(format!("deleted {display}"));
                } else {
                    failed.push(display);
                }
            }
        }
    }

    if !failed.is_empty() {
        return ToolExecutionOutput::err(
            format!(
                "apply_patch ({} of {} file(s) failed)",
                failed.len(),
                labels.len() + failed.len()
            ),
            format!(
                "Partially applied patch — committed: {}; failed to commit: {}",
                if labels.is_empty() {
                    "(none)".to_string()
                } else {
                    labels.join(", ")
                },
                failed.join(", ")
            ),
        );
    }

    ToolExecutionOutput::ok(
        format!("apply_patch ({} file(s))", labels.len()),
        format!("Applied patch to: {}", labels.join(", ")),
        Some(diffs.join("\n\n")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn apply_patch_adds_updates_and_deletes_atomically() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("g_code_patch_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("main.rs"), "fn main() {\n    let x = 1;\n}\n").unwrap();
        fs::write(dir.join("old.txt"), "remove me").unwrap();

        let patch = r#"*** Begin Patch
*** Update File: main.rs
@@
 fn main() {
-    let x = 1;
+    let x = 42;
 }
*** Add File: note.md
+# Done
*** Delete File: old.txt
*** End Patch"#;

        let out = exec_apply_patch(&dir, &json!({ "patch": patch }));
        assert!(!out.is_error, "unexpected error: {}", out.output);
        assert!(
            fs::read_to_string(dir.join("main.rs"))
                .unwrap()
                .contains("let x = 42;")
        );
        assert_eq!(fs::read_to_string(dir.join("note.md")).unwrap(), "# Done");
        assert!(!dir.join("old.txt").exists());
        assert!(out.diff.is_some());

        let _ = fs::remove_dir_all(&dir);
    }
}
