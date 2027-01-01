//! Deterministic lifecycle hooks (`PreToolUse`, `PostToolUse`, `SessionStart`, `PreCompact`, `Stop`).
//! A `PreToolUse` hook exiting with code `2` deterministically blocks the tool call and feeds stderr back to the model.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Hard wall-clock limit for one lifecycle hook subprocess.
const HOOK_TIMEOUT: Duration = Duration::from_secs(30);

/// Configured lifecycle shell hooks loaded from `[hooks]` in `config.toml`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HookConfig {
    pub pre_tool_use: Vec<String>,
    pub post_tool_use: Vec<String>,
    pub session_start: Vec<String>,
    pub pre_compact: Vec<String>,
    pub stop: Vec<String>,
}

/// Outcome of running a lifecycle hook batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookOutcome {
    Continue,
    /// Returned when a hook exited with code `2` (Claude Code-compatible block signal).
    Blocked(String),
}

/// Runs configured `PreToolUse` hooks for a pending tool call.
pub fn run_pre_tool_hooks(
    cfg: &HookConfig,
    cwd: &Path,
    tool_name: &str,
    tool_target: &str,
) -> HookOutcome {
    run_hook_list(
        &cfg.pre_tool_use,
        cwd,
        &[
            ("GCODE_HOOK_EVENT", "pre_tool_use"),
            ("GCODE_TOOL_NAME", tool_name),
            ("GCODE_TOOL_TARGET", tool_target),
        ],
    )
}

/// Runs configured `PostToolUse` hooks after a tool finishes executing.
pub fn run_post_tool_hooks(
    cfg: &HookConfig,
    cwd: &Path,
    tool_name: &str,
    tool_target: &str,
    is_error: bool,
) -> HookOutcome {
    run_hook_list(
        &cfg.post_tool_use,
        cwd,
        &[
            ("GCODE_HOOK_EVENT", "post_tool_use"),
            ("GCODE_TOOL_NAME", tool_name),
            ("GCODE_TOOL_TARGET", tool_target),
            ("GCODE_TOOL_ERROR", if is_error { "1" } else { "0" }),
        ],
    )
}

/// Runs configured `SessionStart`, `PreCompact`, or `Stop` hooks.
pub fn run_event_hooks(cmds: &[String], event_name: &str, cwd: &Path) -> HookOutcome {
    run_hook_list(cmds, cwd, &[("GCODE_HOOK_EVENT", event_name)])
}

fn run_hook_list(cmds: &[String], cwd: &Path, env_pairs: &[(&str, &str)]) -> HookOutcome {
    if cmds.is_empty() {
        return HookOutcome::Continue;
    }
    let cwd_str = cwd.to_string_lossy();
    for raw in cmds {
        let cmd_str = raw.trim();
        if cmd_str.is_empty() {
            continue;
        }
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new(crate::sysbin::resolve("powershell"));
            c.args(["-NoProfile", "-NonInteractive", "-Command", cmd_str]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000);
            }
            c
        } else {
            let mut c = Command::new(crate::sysbin::resolve("sh"));
            c.args(["-c", cmd_str]);
            c
        };
        cmd.current_dir(cwd).env("GCODE_CWD", cwd_str.as_ref());
        for (k, v) in env_pairs {
            cmd.env(k, v);
        }
        match run_hook_with_timeout(cmd) {
            Some(output) if output.status.code() == Some(2) => {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let reason = if !stderr.is_empty() {
                    stderr
                } else if !stdout.is_empty() {
                    stdout
                } else {
                    format!("Blocked by hook `{cmd_str}` (exit 2).")
                };
                return HookOutcome::Blocked(reason);
            }
            None => {
                // Hook failed to start or exceeded the timeout: treat it as a failed hook
                // (non-blocking) instead of hanging the agent turn forever.
                eprintln!(
                    "g-code: hook `{cmd_str}` timed out or failed to run after {}s; skipping it.",
                    HOOK_TIMEOUT.as_secs()
                );
            }
            _ => {}
        }
    }
    HookOutcome::Continue
}

/// Runs a hook subprocess with a hard timeout, killing it if the limit is exceeded.
/// Returns `None` on spawn failure or timeout.
fn run_hook_with_timeout(mut cmd: Command) -> Option<std::process::Output> {
    use std::process::Stdio;

    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + HOOK_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) => {}
            Err(_) => return None,
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_2_blocks_tool_execution() {
        let cmd = if cfg!(windows) {
            "[Console]::Error.WriteLine('unsafe'); exit 2".to_string()
        } else {
            "echo unsafe >&2; exit 2".to_string()
        };
        let cfg = HookConfig {
            pre_tool_use: vec![cmd],
            ..Default::default()
        };
        let cwd = std::env::temp_dir();
        let outcome = run_pre_tool_hooks(&cfg, &cwd, "run_command", "rm -rf /");
        assert!(matches!(outcome, HookOutcome::Blocked(msg) if msg.contains("unsafe")));
    }
}
