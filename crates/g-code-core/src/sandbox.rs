//! Cross-platform subprocess sandboxing helpers, secret env scrubbing, and spill-to-disk output truncation.

use std::fs;
use std::path::{Path, PathBuf};

/// Explicit secret environment variables stripped from agent child shells unless allowlisted.
const SCRUBBED_SECRET_NAMES: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    "NVIDIA_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GROQ_API_KEY",
    "DEEPSEEK_API_KEY",
    "MISTRAL_API_KEY",
    "XAI_API_KEY",
    "TOGETHER_API_KEY",
    "FIREWORKS_API_KEY",
    "TAVILY_API_KEY",
    "BRAVE_API_KEY",
    "EXA_API_KEY",
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "STRIPE_SECRET_KEY",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
];

/// Returns `true` if `name` looks like a sensitive API credential that should not leak to child shells.
pub fn is_sensitive_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if SCRUBBED_SECRET_NAMES.contains(&upper.as_str()) {
        return true;
    }
    upper.ends_with("_API_KEY")
        || upper.ends_with("_SECRET_KEY")
        || upper.ends_with("_ACCESS_TOKEN")
        || upper.ends_with("_PRIVATE_KEY")
}

/// Removes sensitive credentials from a `tokio::process::Command` environment unless present in `allowlist`.
pub fn scrub_secret_env(cmd: &mut tokio::process::Command, allowlist: &[String]) {
    let keys_to_remove: Vec<String> = std::env::vars_os()
        .filter_map(|(k, _)| {
            let name = k.to_string_lossy().into_owned();
            if is_sensitive_env_name(&name)
                && !allowlist.iter().any(|a| a.eq_ignore_ascii_case(&name))
            {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    for key in keys_to_remove {
        cmd.env_remove(key);
    }
}

/// Available OS-native sandbox backend detected on the current host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxBackend {
    WindowsJobObject,
    LinuxBubblewrap,
    LinuxLandlockAvailable,
    MacOsSeatbelt,
    PolicyOnly,
}

impl SandboxBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::WindowsJobObject => "windows-job-object",
            Self::LinuxBubblewrap => "linux-bubblewrap",
            Self::LinuxLandlockAvailable => "linux-landlock",
            Self::MacOsSeatbelt => "macos-seatbelt",
            Self::PolicyOnly => "policy-only",
        }
    }
}

/// Detects the strongest zero-container sandbox primitive available on the current OS.
pub fn detect_sandbox_backend() -> SandboxBackend {
    #[cfg(windows)]
    {
        SandboxBackend::WindowsJobObject
    }
    #[cfg(target_os = "macos")]
    {
        if Path::new("/usr/bin/sandbox-exec").exists() {
            SandboxBackend::MacOsSeatbelt
        } else {
            SandboxBackend::PolicyOnly
        }
    }
    #[cfg(target_os = "linux")]
    {
        if crate::mcp::command_exists_on_path("bwrap") {
            SandboxBackend::LinuxBubblewrap
        } else if Path::new("/sys/kernel/security/lsm").exists()
            && fs::read_to_string("/sys/kernel/security/lsm")
                .map(|s| s.contains("landlock"))
                .unwrap_or(false)
        {
            SandboxBackend::LinuxLandlockAvailable
        } else {
            SandboxBackend::PolicyOnly
        }
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        SandboxBackend::PolicyOnly
    }
}

/// Threshold above which tool outputs are spilled to disk with a head+tail preview pointer.
pub const DEFAULT_SPILL_THRESHOLD_BYTES: usize = 24 * 1024;
const SPILL_PREVIEW_HEAD_BYTES: usize = 4 * 1024;
const SPILL_PREVIEW_TAIL_BYTES: usize = 4 * 1024;

/// If `output` exceeds `threshold`, writes the full raw text to `<cwd>/.g-code/outputs/<safe_id>.log`
/// (falling back to the OS temp dir) and returns a compact head+tail preview plus file path pointer.
pub fn spill_or_truncate_output(
    cwd: &Path,
    call_id: &str,
    output: &str,
    threshold: usize,
) -> (String, Option<PathBuf>) {
    if output.len() <= threshold {
        return (output.to_string(), None);
    }

    let safe_id: String = call_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    let filename = if safe_id.is_empty() {
        "tool_output.log".to_string()
    } else {
        format!("{safe_id}.log")
    };

    let primary_dir = cwd.join(".g-code").join("outputs");
    let spilled_path = if fs::create_dir_all(&primary_dir).is_ok() {
        let p = primary_dir.join(&filename);
        if fs::write(&p, output).is_ok() {
            Some(p)
        } else {
            None
        }
    } else {
        None
    }
    .or_else(|| {
        let fallback_dir = std::env::temp_dir().join("g-code-outputs");
        fs::create_dir_all(&fallback_dir).ok()?;
        let p = fallback_dir.join(&filename);
        fs::write(&p, output).ok()?;
        Some(p)
    });

    let head = floor_char_slice(output, SPILL_PREVIEW_HEAD_BYTES);
    let tail = ceil_char_tail(output, SPILL_PREVIEW_TAIL_BYTES);
    let omitted = output.len().saturating_sub(head.len() + tail.len());
    let pointer = match &spilled_path {
        Some(p) => format!(
            "\n\n... [{omitted} bytes omitted — full output saved to `{}` (use `read_file` with `start_line`/`end_line` or `grep` to inspect)] ...\n\n",
            p.display()
        ),
        None => format!("\n\n... [{omitted} bytes omitted] ...\n\n"),
    };
    (format!("{head}{pointer}{tail}"), spilled_path)
}

fn floor_char_slice(s: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn ceil_char_tail(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len().saturating_sub(max_bytes);
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn identifies_sensitive_env_names() {
        assert!(is_sensitive_env_name("ANTHROPIC_API_KEY"));
        assert!(is_sensitive_env_name("custom_service_api_key"));
        assert!(is_sensitive_env_name("GITHUB_TOKEN"));
        assert!(!is_sensitive_env_name("PATH"));
        assert!(!is_sensitive_env_name("CARGO_HOME"));
    }

    #[test]
    fn spills_oversized_output_and_preserves_head_and_tail() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("g_code_spill_{nanos}"));
        fs::create_dir_all(&dir).unwrap();

        let big = format!("START_MARK\n{}\nEND_MARK", "x".repeat(30_000));
        let (preview, spilled) =
            spill_or_truncate_output(&dir, "call_42", &big, DEFAULT_SPILL_THRESHOLD_BYTES);
        let path = spilled.expect("should spill to disk");
        assert!(path.exists());
        assert!(preview.contains("START_MARK"));
        assert!(preview.contains("END_MARK"));
        assert!(preview.contains("full output saved to"));
        assert_eq!(fs::read_to_string(&path).unwrap().len(), big.len());

        let _ = fs::remove_dir_all(&dir);
    }
}
