//! Lightweight shadow-git workspace snapshots for `/undo` and `/redo` (OpenCode pattern).
//! Never touches the user's real `.git` directory, branch, or commit history.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn silent_git() -> Command {
    let mut cmd = Command::new(crate::sysbin::resolve("git"));
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn is_unsafe_system_dir(workspace_cwd: &Path) -> bool {
    let lower = workspace_cwd
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let trimmed = lower.trim_end_matches('\\');
    if trimmed.is_empty() {
        return true;
    }
    #[cfg(windows)]
    {
        // Skip bare drive roots (e.g. C:) and Windows / Program Files trees
        if trimmed.len() == 2 && trimmed.ends_with(':') {
            return true;
        }
        if trimmed == "c:\\windows"
            || trimmed.starts_with("c:\\windows\\")
            || trimmed == "c:\\program files"
            || trimmed.starts_with("c:\\program files\\")
            || trimmed == "c:\\program files (x86)"
            || trimmed.starts_with("c:\\program files (x86)\\")
        {
            return true;
        }
    }
    #[cfg(not(windows))]
    {
        if matches!(
            trimmed,
            "" | "/usr" | "/etc" | "/var" | "/bin" | "/sbin" | "/lib" | "/system"
        ) {
            return true;
        }
    }
    false
}

/// Manages an isolated shadow git directory under `<data_dir>/snapshots/<workspace_hash>`.
#[derive(Debug, Clone)]
pub struct SnapshotStore {
    root_dir: PathBuf,
}

impl SnapshotStore {
    pub fn new(root_dir: PathBuf) -> Self {
        Self { root_dir }
    }

    fn shadow_git_dir(&self, workspace_cwd: &Path) -> PathBuf {
        let key = workspace_hash(workspace_cwd);
        self.root_dir.join(key)
    }

    fn ensure_init(&self, workspace_cwd: &Path) -> Option<PathBuf> {
        if !workspace_cwd.is_dir() || is_unsafe_system_dir(workspace_cwd) {
            return None;
        }
        let git_dir = self.shadow_git_dir(workspace_cwd);
        if git_dir.join("HEAD").exists() {
            return Some(git_dir);
        }
        fs::create_dir_all(&git_dir).ok()?;
        let status = silent_git()
            .args(["init", "--bare", "--quiet"])
            .arg(&git_dir)
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        let _ = silent_git()
            .arg("--git-dir")
            .arg(&git_dir)
            .args(["config", "core.autocrlf", "false"])
            .status();
        let _ = silent_git()
            .arg("--git-dir")
            .arg(&git_dir)
            .args(["config", "core.longpaths", "true"])
            .status();
        Some(git_dir)
    }

    /// Captures the current workspace state into the shadow git index and returns its tree SHA.
    pub fn capture(&self, workspace_cwd: &Path) -> Option<String> {
        let git_dir = self.ensure_init(workspace_cwd)?;
        let add_ok = silent_git()
            .arg("--git-dir")
            .arg(&git_dir)
            .arg("--work-tree")
            .arg(workspace_cwd)
            .args(["add", "-A", "--", ".", ":!.git"])
            .status()
            .ok()?
            .success();
        if !add_ok {
            return None;
        }
        let mut write_cmd = Command::new(crate::sysbin::resolve("git"));
        write_cmd.stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            write_cmd.creation_flags(0x0800_0000);
        }
        let out = write_cmd
            .arg("--git-dir")
            .arg(&git_dir)
            .arg("--work-tree")
            .arg(workspace_cwd)
            .arg("write-tree")
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!sha.is_empty()).then_some(sha)
    }

    /// Restores files tracked in `tree_sha` back into `workspace_cwd`.
    pub fn restore_tree(&self, workspace_cwd: &Path, tree_sha: &str) -> Result<(), String> {
        let git_dir = self.shadow_git_dir(workspace_cwd);
        if !git_dir.join("HEAD").exists() {
            return Err("No snapshot store initialized for this workspace.".into());
        }
        let mut read_cmd = Command::new(crate::sysbin::resolve("git"));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            read_cmd.creation_flags(0x0800_0000);
        }
        let read_out = read_cmd
            .arg("--git-dir")
            .arg(&git_dir)
            .arg("--work-tree")
            .arg(workspace_cwd)
            .args(["read-tree", "--reset", tree_sha])
            .output()
            .map_err(|e| format!("git read-tree failed: {e}"))?;
        if !read_out.status.success() {
            return Err(format!(
                "git read-tree failed: {}",
                String::from_utf8_lossy(&read_out.stderr).trim()
            ));
        }
        let mut checkout_cmd = Command::new(crate::sysbin::resolve("git"));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            checkout_cmd.creation_flags(0x0800_0000);
        }
        let checkout_out = checkout_cmd
            .arg("--git-dir")
            .arg(&git_dir)
            .arg("--work-tree")
            .arg(workspace_cwd)
            .args(["checkout-index", "-a", "-f"])
            .output()
            .map_err(|e| format!("git checkout-index failed: {e}"))?;
        if !checkout_out.status.success() {
            return Err(format!(
                "git checkout-index failed: {}",
                String::from_utf8_lossy(&checkout_out.stderr).trim()
            ));
        }
        Ok(())
    }
}

fn workspace_hash(cwd: &Path) -> String {
    let raw = cwd.to_string_lossy().to_ascii_lowercase();
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in raw.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn snapshot_capture_and_restore_roundtrips_without_touching_repo_git() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!("g_code_snapshot_{nanos}"));
        let ws = base.join("ws");
        let store_dir = base.join("snaps");
        fs::create_dir_all(&ws).unwrap();

        let file = ws.join("hello.txt");
        fs::write(&file, "v1 content").unwrap();

        let store = SnapshotStore::new(store_dir);
        let Some(sha1) = store.capture(&ws) else {
            // Skip cleanly if git isn't available in environment.
            let _ = fs::remove_dir_all(&base);
            return;
        };
        assert!(!ws.join(".git").exists());

        fs::write(&file, "v2 broken").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "v2 broken");

        store.restore_tree(&ws, &sha1).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "v1 content");

        let _ = fs::remove_dir_all(&base);
    }
}
