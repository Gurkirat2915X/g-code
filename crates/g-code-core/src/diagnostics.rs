//! Fast, bounded post-edit compiler/syntax diagnostics appended directly to edit tool results.

use std::path::Path;
use std::process::Command;

const MAX_DIAG_CHARS: usize = 1200;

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

    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd
        .args(&args)
        .current_dir(workspace_cwd)
        .output()
        .ok()?;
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
