//! Lightweight code-intelligence (`lsp`) tool with zero-dependency symbol outlines
//! and optional detection of external language servers on `PATH`.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::mcp::command_exists_on_path;
use crate::model::ToolDefinition;
use crate::repomap::extract_file_symbols;
use crate::tools::{ToolExecutionOutput, resolve_workspace_path};

/// Tool schema definition for the read-only `lsp` code-intelligence tool.
pub fn lsp_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: "lsp".into(),
        description: "Lightweight code intelligence for workspace files. `symbols` works with zero external server for Rust/TS/JS/Python. `definition`, `references`, and `hover` detect local language servers (`rust-analyzer`, `typescript-language-server`, `pylsp`) on PATH.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["symbols", "definition", "references", "hover"],
                    "description": "Code-intelligence action to perform."
                },
                "path": {
                    "type": "string",
                    "description": "Workspace-relative or absolute path to the source file."
                },
                "line": {
                    "type": "integer",
                    "description": "1-based line number (for definition/references/hover)."
                },
                "character": {
                    "type": "integer",
                    "description": "1-based column number (for definition/references/hover)."
                }
            },
            "required": ["action", "path"]
        }),
    }
}

/// Executes the `lsp` tool synchronously (intended to run inside `spawn_blocking`).
pub fn exec_lsp(cwd: &Path, args: &Value) -> ToolExecutionOutput {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let raw_path = args.get("path").and_then(Value::as_str).unwrap_or("").trim();
    if raw_path.is_empty() {
        return ToolExecutionOutput::err("lsp", "Missing required string `path`.");
    }
    let rp = resolve_workspace_path(cwd, raw_path);
    if !rp.inside_workspace {
        return ToolExecutionOutput::err(
            format!("lsp {}", rp.display),
            "Refused to inspect path outside the workspace.",
        );
    }
    if !rp.resolved.is_file() {
        return ToolExecutionOutput::err(
            format!("lsp {}", rp.display),
            format!("File not found: {}", rp.display),
        );
    }
    let ext = rp
        .resolved
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match action.as_str() {
        "symbols" => {
            let Ok(content) = fs::read_to_string(&rp.resolved) else {
                return ToolExecutionOutput::err(
                    format!("lsp symbols {}", rp.display),
                    format!("Failed to read {}", rp.display),
                );
            };
            let symbols = extract_file_symbols(&content, &ext, 80);
            if symbols.is_empty() {
                return ToolExecutionOutput::ok(
                    format!("lsp symbols {}", rp.display),
                    format!("No top-level symbols detected in {}.", rp.display),
                    None,
                );
            }
            let body = symbols
                .into_iter()
                .map(|(line, sig)| format!("L{line}: {sig}"))
                .collect::<Vec<_>>()
                .join("\n");
            ToolExecutionOutput::ok(format!("lsp symbols {}", rp.display), body, None)
        }
        "definition" | "references" | "hover" => {
            let server = detect_language_server(&ext);
            let line = args.get("line").and_then(Value::as_u64).unwrap_or(1);
            let character = args.get("character").and_then(Value::as_u64).unwrap_or(1);
            match server {
                Some(bin) => {
                    if let Some(lsp_out) =
                        query_stdio_lsp(bin, cwd, &rp.resolved, &action, line, character)
                    {
                        return ToolExecutionOutput::ok(
                            format!("lsp {action} {}", rp.display),
                            lsp_out,
                            None,
                        );
                    }
                    ToolExecutionOutput::ok(
                        format!("lsp {action} {}", rp.display),
                        format!(
                            "Detected `{bin}` on PATH for `{}` ({}:{line}:{character}), but the live stdio query returned no result or timed out. Use `lsp` with `action: \"symbols\"` or `grep` for exact references.",
                            rp.display, rp.display
                        ),
                        None,
                    )
                }
                None => ToolExecutionOutput::ok(
                    format!("lsp {action} {}", rp.display),
                    format!(
                        "No external language server found on PATH for `.{ext}` (checked `rust-analyzer`, `typescript-language-server`, `pylsp`). Use `lsp` with `action: \"symbols\"` or `grep` to navigate `{}`.",
                        rp.display
                    ),
                    None,
                ),
            }
        }
        other => ToolExecutionOutput::err(
            format!("lsp {other}"),
            format!("Unsupported lsp action `{other}`. Use `symbols`, `definition`, `references`, or `hover`."),
        ),
    }
}

/// Performs a single bounded `Content-Length` framed JSON-RPC LSP request over stdio.
fn query_stdio_lsp(
    bin: &str,
    cwd: &Path,
    file_path: &Path,
    action: &str,
    line_1based: u64,
    char_1based: u64,
) -> Option<String> {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command, Stdio};

    let file_text = fs::read_to_string(file_path).ok()?;
    let root_uri = path_to_file_uri(cwd);
    let file_uri = path_to_file_uri(file_path);

    let mut cmd = Command::new(crate::sysbin::resolve(bin));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    if bin == "typescript-language-server" {
        cmd.arg("--stdio");
    }
    let mut child = cmd
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let (msg_tx, msg_rx) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        for _ in 0..48 {
            let mut content_len: usize = 0;
            loop {
                let mut hdr = String::new();
                let Ok(n) = reader.read_line(&mut hdr) else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let trimmed = hdr.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
                    content_len = rest.trim().parse().unwrap_or(0);
                }
            }
            if content_len == 0 || content_len > 2 * 1024 * 1024 {
                return;
            }
            let mut buf = vec![0u8; content_len];
            if reader.read_exact(&mut buf).is_err() {
                return;
            }
            if let Ok(val) = serde_json::from_slice::<Value>(&buf)
                && msg_tx.send(val).is_err()
            {
                return;
            }
        }
    });

    let send_msg = |stdin: &mut std::process::ChildStdin, payload: &Value| -> Option<()> {
        let body = serde_json::to_string(payload).ok()?;
        write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).ok()?;
        stdin.flush().ok()
    };
    let read_msg = |target_id: u64| -> Option<Value> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let rem = deadline.checked_duration_since(std::time::Instant::now())?;
            let val = msg_rx.recv_timeout(rem).ok()?;
            if val.get("id").and_then(Value::as_u64) == Some(target_id) {
                return Some(val);
            }
        }
    };

    let mut run_query = || -> Option<String> {
        send_msg(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "processId": std::process::id(),
                    "rootUri": root_uri,
                    "capabilities": {}
                }
            }),
        )?;
        let _ = read_msg(1)?;
        send_msg(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
        )?;
        send_msg(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": file_uri,
                        "languageId": file_path.extension().and_then(|e| e.to_str()).unwrap_or("text"),
                        "version": 1,
                        "text": file_text
                    }
                }
            }),
        )?;

        let method = match action {
            "definition" => "textDocument/definition",
            "references" => "textDocument/references",
            _ => "textDocument/hover",
        };
        let mut params = json!({
            "textDocument": { "uri": file_uri },
            "position": {
                "line": line_1based.saturating_sub(1),
                "character": char_1based.saturating_sub(1)
            }
        });
        if action == "references" {
            params["context"] = json!({ "includeDeclaration": true });
        }
        send_msg(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": method,
                "params": params
            }),
        )?;
        let resp = read_msg(2)?;
        let result = resp.get("result")?;
        if result.is_null() {
            return None;
        }
        serde_json::to_string_pretty(result).ok()
    };

    let out = run_query();
    let _ = send_msg(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 3, "method": "shutdown", "params": null }),
    );
    let _ = child.kill();
    let _ = child.wait();
    out
}

fn path_to_file_uri(path: &Path) -> String {
    let norm = path.to_string_lossy().replace('\\', "/");
    if norm.starts_with('/') {
        format!("file://{norm}")
    } else {
        format!("file:///{norm}")
    }
}

fn detect_language_server(ext: &str) -> Option<&'static str> {
    let bin = match ext {
        "rs" => "rust-analyzer",
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => "typescript-language-server",
        "py" => "pylsp",
        _ => return None,
    };
    if command_exists_on_path(bin) {
        Some(bin)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn lists_symbols_and_handles_missing_lsp_server_cleanly() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("g_code_lsp_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("main.rs"),
            "struct App {}\n\npub fn boot() {}\n",
        )
        .unwrap();

        let sym_out = exec_lsp(&dir, &json!({ "action": "symbols", "path": "main.rs" }));
        assert!(!sym_out.is_error);
        assert!(sym_out.output.contains("L1: struct App"));
        assert!(sym_out.output.contains("L3: fn boot"));

        let def_out = exec_lsp(
            &dir,
            &json!({ "action": "definition", "path": "main.rs", "line": 3, "character": 8 }),
        );
        assert!(!def_out.is_error);
        assert!(!def_out.output.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
