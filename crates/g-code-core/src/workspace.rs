//! Workspace metadata inspection and deterministic agent system prompt builder.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Snapshot of workspace metadata injected into the agent's system prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSummary {
    pub cwd: PathBuf,
    pub os: &'static str,
    pub shell: &'static str,
    pub git_branch: Option<String>,
    pub git_dirty_count: usize,
    pub top_entries: Vec<String>,
}

/// Inspects `cwd` for OS/shell, git repository state, and top-level directory entries.
pub fn inspect_workspace(cwd: &Path) -> WorkspaceSummary {
    let os = std::env::consts::OS;
    let shell = if cfg!(windows) { "powershell" } else { "sh" };

    let (git_branch, git_dirty_count) = read_git_status(cwd);
    let top_entries = read_top_entries(cwd, 25);

    WorkspaceSummary {
        cwd: cwd.to_path_buf(),
        os,
        shell,
        git_branch,
        git_dirty_count,
        top_entries,
    }
}

/// Builds the system prompt for agent turns using live workspace context.
pub fn build_agent_system_prompt(cwd: &Path) -> String {
    let info = inspect_workspace(cwd);
    let mut lines = vec![
        "You are g-code, a concise, accurate software engineering agent.".to_string(),
        "Use the provided tools to inspect files before editing, apply minimal targeted diffs with edit_file or write_file, and verify changes with run_command when helpful.".to_string(),
        "Use write_file to create new files, edit_file with target/replacement (or edits array) to modify existing files, and list_files (not read_file) for directories.".to_string(),
        "Use the `service` tool (action: start/logs/restart/stop/list) for long-running dev servers or watchers instead of `run_command`, and stop services when they are no longer needed.".to_string(),
        if cfg!(windows) {
            "Shell tip: Windows PowerShell 5.1 does NOT support `&&` or `||` — use `;` between short commands in `run_command`.".to_string()
        } else {
            "Shell tip: Avoid blocking indefinitely on foreground dev servers inside `run_command`.".to_string()
        },
        format!("Workspace: {}", info.cwd.display()),
        format!("Platform: {} (shell: {})", info.os, info.shell),
    ];

    if let Some(branch) = &info.git_branch {
        lines.push(format!(
            "Git: branch `{branch}`, {} uncommitted change(s)",
            info.git_dirty_count
        ));
    }

    if !info.top_entries.is_empty() {
        lines.push(format!(
            "Top-level entries: {}",
            info.top_entries.join(", ")
        ));
    }

    lines.join("\n")
}

fn read_git_status(cwd: &Path) -> (Option<String>, usize) {
    let Ok(output) = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["status", "--short", "-b", "--porcelain=v1"])
        .output()
    else {
        return (None, 0);
    };
    if !output.status.success() {
        return (None, 0);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut branch = None;
    let mut dirty = 0usize;

    for (idx, line) in stdout.lines().enumerate() {
        if idx == 0
            && let Some(rest) = line.strip_prefix("## ")
        {
            let clean = rest.split("...").next().unwrap_or(rest).trim();
            let clean = clean.strip_prefix("No commits yet on ").unwrap_or(clean);
            if !clean.is_empty() {
                branch = Some(clean.to_string());
            }
        } else if !line.trim().is_empty() {
            dirty += 1;
        }
    }

    (branch, dirty)
}

fn read_top_entries(cwd: &Path, limit: usize) -> Vec<String> {
    let Ok(rd) = fs::read_dir(cwd) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in rd.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name == ".git" {
            continue;
        }
        if entry.path().is_dir() {
            names.push(format!("{name}/"));
        } else {
            names.push(name);
        }
    }
    names.sort();
    names.truncate(limit);
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn builds_workspace_prompt_with_entries_and_shell() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("g_code_ws_{nanos}"));
        fs::create_dir_all(dir.join("src")).expect("create src");
        fs::write(dir.join("Cargo.toml"), "[package]\n").expect("write Cargo.toml");

        let prompt = build_agent_system_prompt(&dir);
        assert!(prompt.contains("Workspace:"));
        assert!(prompt.contains("Platform:"));
        assert!(prompt.contains("Cargo.toml"));
        assert!(prompt.contains("src/"));

        let _ = fs::remove_dir_all(&dir);
    }
}
