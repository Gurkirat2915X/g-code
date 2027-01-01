//! Fast, bounded post-edit compiler/syntax diagnostics appended directly to edit tool results.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const MAX_DIAG_CHARS: usize = 1200;
/// Wall-clock cap for `cargo check` (generous: it can briefly fight over a build lock).
const CARGO_TIMEOUT_SECS: u64 = 60;
/// Wall-clock cap for the lighter TS/Python checks.
const OTHER_TIMEOUT_SECS: u64 = 30;

/// Runs a lightweight language check appropriate for `edited_path` inside `workspace_cwd`.
/// Returns `Some(formatted_diagnostics)` only when errors/warnings are reported; `None` when clean or unavailable.
pub fn run_quick_diagnostics(workspace_cwd: &Path, edited_path: &Path) -> Option<String> {
    if cfg!(test) {
        return None;
    }
    let ext = edited_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())?;

    let (program, args): (&str, Vec<&str>) = match ext.as_str() {
        "rs" if workspace_cwd.join("Cargo.toml").exists() => (
            "cargo",
            vec!["check", "--offline", "--quiet", "--message-format=short"],
        ),
        "py" => {
            let p = edited_path.to_str()?;
            ("python", vec!["-m", "py_compile", p])
        }
        "ts" | "tsx" if workspace_cwd.join("tsconfig.json").exists() => {
            ("npx", vec!["--no-install", "tsc", "--noEmit", "--pretty", "false"])
        }
        _ => return None,
    };
    let timeout_secs = if program == "cargo" {
        CARGO_TIMEOUT_SECS
    } else {
        OTHER_TIMEOUT_SECS
    };

    let mut cmd = Command::new(crate::sysbin::resolve(program));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.args(&args).current_dir(workspace_cwd);
    let output = match run_cmd_with_timeout(cmd, timeout_secs) {
        Some(Ok(output)) => output,
        // Never hang the edit tool on a stalled `cargo` build lock or hung compiler.
        Some(Err(())) => {
            return Some(format!(
                "\n\n[Diagnostics ({program})]: check timed out after {timeout_secs}s and was skipped."
            ));
        }
        None => return None,
    };
    if output.status.success() {
        return None;
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let combined = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    if combined.is_empty() {
        return None;
    }

    let mut clipped: String = combined.chars().take(MAX_DIAG_CHARS).collect();
    if combined.chars().count() > MAX_DIAG_CHARS {
        clipped.push_str("\n... [diagnostics truncated]");
    }
    Some(format!("\n\n[Diagnostics ({program})]:\n{clipped}"))
}

/// Runs `cmd` capturing its output with a hard wall-clock cap, killing the process on
/// timeout. Returns `None` on spawn failure, `Some(Err(()))` when the limit was hit.
fn run_cmd_with_timeout(
    mut cmd: Command,
    timeout_secs: u64,
) -> Option<Result<std::process::Output, ()>> {
    use std::process::Stdio;

    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    Some(loop {
        match child.try_wait() {
            Ok(Some(_)) => break Ok(child.wait_with_output().ok()?),
            Ok(None) => {}
            Err(_) => return None,
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break Err(());
        }
        std::thread::sleep(Duration::from_millis(50));
    })
}

/// Returns `true` for quick diagnostics unit check (keeps module clean when unused in tests).
pub fn supports_diagnostics_ext(ext: &str) -> bool {
    matches!(ext.to_ascii_lowercase().as_str(), "rs" | "py" | "ts" | "tsx")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_supported_diagnostic_extensions() {
        assert!(supports_diagnostics_ext("rs"));
        assert!(supports_diagnostics_ext("TSX"));
        assert!(supports_diagnostics_ext("py"));
        assert!(!supports_diagnostics_ext("md"));
    }
}
