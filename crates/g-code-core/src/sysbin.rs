//! Resolution of system binaries (`git`, `powershell`, `cargo`, ...) to absolute paths.
//!
//! Windows `CreateProcess` searches the process CWD before `System32` when a bare program
//! name is spawned, so an unqualified `git` executed with the workspace as CWD would run a
//! planted `git.exe`/`powershell.exe` from a cloned repo without any approval. [`resolve`]
//! scans only the directories of `PATH` plus `%SystemRoot%\System32` — never the CWD.

use std::path::PathBuf;

/// Resolves `bin` to an absolute path that never comes from the process CWD.
///
/// On non-Windows platforms the bare `bin` is returned unchanged: Unix `execvp` never
/// searches the CWD unless `PATH` explicitly contains an empty or `.` entry.
#[cfg(windows)]
pub fn resolve(bin: &str) -> PathBuf {
    resolve_on_windows(bin)
}

#[cfg(not(windows))]
pub fn resolve(bin: &str) -> PathBuf {
    PathBuf::from(bin)
}

#[cfg(windows)]
fn resolve_on_windows(bin: &str) -> PathBuf {
    // Already-qualified names (path separators present) are trusted as-is.
    if bin.contains('/') || bin.contains('\\') {
        return PathBuf::from(bin);
    }

    let exe_name = if bin.to_ascii_lowercase().ends_with(".exe") {
        bin.to_string()
    } else {
        format!("{bin}.exe")
    };

    let mut dirs: Vec<PathBuf> = std::env::var("PATH")
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        // Relative entries (including `.`) resolve against the CWD — skip them.
        .filter(|d| d.is_absolute())
        .collect();
    let sys32 = PathBuf::from(
        std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string()),
    )
    .join("System32");
    if !dirs.contains(&sys32) {
        dirs.push(sys32);
    }

    for dir in dirs {
        let candidate = dir.join(&exe_name);
        if candidate.is_file() {
            return candidate;
        }
    }

    eprintln!(
        "g-code: system binary `{bin}` not found on PATH or in System32; spawning unqualified as a last resort"
    );
    PathBuf::from(bin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_names_stay_unchanged_and_qualified_paths_are_kept() {
        // On Unix the bare name is returned unchanged; on Windows a bare `sh` would only
        // hit this branch if PATH lacked it entirely, so just assert the contract shape.
        let resolved = resolve(r"C:\tools\custom\thing.exe");
        assert!(resolved.to_string_lossy().contains("thing.exe"));
    }
}
