//! Windows/Unix self-installer, running-binary swap (`*.old`), relaunch, and User `PATH` management.

use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::paths::AppPaths;

/// Result of running [`install_self`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    pub dest: PathBuf,
    pub replaced_existing: bool,
    pub path_updated: bool,
}

/// Checks if `current_exe` is already running from `install_dir`.
pub fn is_installed_binary(current_exe: &Path, install_dir: &Path) -> bool {
    current_exe
        .parent()
        .is_some_and(|parent| paths_equal(parent, install_dir))
}

/// Finds an existing non-dev `g-code` executable already reachable via a `PATH` string.
pub fn find_existing_exe_on_path(path_env: &str) -> Option<PathBuf> {
    let sep = if cfg!(windows) { ';' } else { ':' };
    let exe_name = exe_filename();
    for entry in path_env.split(sep).map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = Path::new(entry).join(exe_name);
        if candidate.is_file() && !looks_like_dev_cargo_run(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Resolves the target executable path and whether a `PATH` entry is already present.
pub fn resolve_install_target(
    paths: &AppPaths,
    user_path: &str,
    process_path: &str,
) -> (PathBuf, bool) {
    let default_dest = paths.install_dir.join(exe_filename());
    let dest = if default_dest.is_file() {
        default_dest
    } else if let Some(existing) =
        find_existing_exe_on_path(user_path).or_else(|| find_existing_exe_on_path(process_path))
    {
        existing
    } else {
        default_dest
    };
    let target_dir = dest.parent().unwrap_or(&paths.install_dir);
    let path_already_present =
        path_contains_dir(user_path, target_dir) || path_contains_dir(process_path, target_dir);
    (dest, path_already_present)
}

/// Detects Cargo dev builds (`target\debug\` or `target\release\`) so `cargo run` skips auto-install.
pub fn looks_like_dev_cargo_run(current_exe: &Path) -> bool {
    let lower = current_exe.to_string_lossy().to_lowercase();
    lower.contains("\\target\\debug\\")
        || lower.contains("\\target\\release\\")
        || lower.contains("/target/debug/")
        || lower.contains("/target/release/")
}

/// Checks whether `path_env` already contains `dir`.
pub fn path_contains_dir(path_env: &str, dir: &Path) -> bool {
    let sep = if cfg!(windows) { ';' } else { ':' };
    let target = normalize_for_cmp(dir);
    path_env
        .split(sep)
        .map(|entry| normalize_for_cmp(Path::new(entry.trim())))
        .any(|entry| !entry.is_empty() && entry == target)
}

/// Appends `dir` to a `;`-separated Windows PATH value without duplicating existing entries.
pub fn add_to_path_value(existing: &str, dir: &Path) -> Option<String> {
    if path_contains_dir(existing, dir) {
        return None;
    }
    let dir_str = dir.to_string_lossy();
    let trimmed = existing.trim_end_matches(';');
    if trimmed.is_empty() {
        Some(dir_str.to_string())
    } else {
        Some(format!("{trimmed};{dir_str}"))
    }
}

/// Removes `dir` from a `;`-separated Windows PATH value cleanly.
pub fn remove_from_path_value(existing: &str, dir: &Path) -> String {
    let target = normalize_for_cmp(dir);
    existing
        .split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty() && normalize_for_cmp(Path::new(entry)) != target)
        .collect::<Vec<_>>()
        .join(";")
}

/// Removes leftover `*.old*` binaries from prior in-place self-updates.
pub fn cleanup_stale_old_binary(paths: &AppPaths) {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        dirs.push(parent.to_path_buf());
    }
    if !dirs.iter().any(|d| d == &paths.install_dir) {
        dirs.push(paths.install_dir.clone());
    }
    let exe_name = exe_filename();
    let old_prefix = format!("{exe_name}.old");
    for dir in dirs {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with(&old_prefix) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }
}

/// Prompts once on standalone Windows first-boot if the binary is not already running from its installed path.
pub fn maybe_prompt_first_boot_install(paths: &AppPaths) -> bool {
    if !cfg!(target_os = "windows") || !io::stdin().is_terminal() {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if is_installed_binary(&exe, &paths.install_dir) || looks_like_dev_cargo_run(&exe) {
        return false;
    }

    let (user_path, proc_path) = current_path_envs();
    let (target_exe, path_present) = resolve_install_target(paths, &user_path, &proc_path);
    if paths_equal(&exe, &target_exe) {
        return false;
    }
    if target_exe.exists() && path_present && files_identical(&exe, &target_exe) {
        return false;
    }

    println!("g-code v{} — Windows installer", env!("CARGO_PKG_VERSION"));
    if target_exe.exists() && path_present {
        print!(
            "g-code already exists on PATH at '{}'. Replace existing exe? [Y/n]: ",
            target_exe.display()
        );
    } else if path_present {
        print!(
            "Install g-code to '{}' (PATH already configured)? [Y/n]: ",
            target_exe.display()
        );
    } else {
        print!(
            "Install g-code to '{}' and add it to your User PATH? [Y/n]: ",
            target_exe.display()
        );
    }
    let _ = io::stdout().flush();

    let mut answer = String::new();
    if io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    let trimmed = answer.trim().to_lowercase();
    if !trimmed.is_empty() && trimmed != "y" && trimmed != "yes" {
        return false;
    }

    match install_self(paths) {
        Ok(outcome) => {
            if outcome.replaced_existing {
                println!("Replaced existing binary at {}", outcome.dest.display());
            } else {
                println!("Installed to {}", outcome.dest.display());
            }
            if outcome.path_updated {
                println!("Added to User PATH. New terminals can run `g-code` from anywhere.\n");
            } else {
                println!("PATH already configured (skipped PATH update).\n");
            }
            true
        }
        Err(err) => {
            eprintln!("Install skipped ({err}). Continuing anyway...\n");
            false
        }
    }
}

/// Copies or replaces the installed binary and registers User `PATH` only if not already present.
pub fn install_self(paths: &AppPaths) -> io::Result<InstallOutcome> {
    let current_exe = std::env::current_exe()?;
    let (user_path, proc_path) = current_path_envs();
    let (dest, path_already_present) = resolve_install_target(paths, &user_path, &proc_path);
    let existed_before = dest.exists();

    let replaced_existing = replace_exe(&current_exe, &dest)? && existed_before;

    let mut path_updated = false;
    let target_dir = dest.parent().unwrap_or(&paths.install_dir);

    #[cfg(target_os = "windows")]
    if !path_already_present {
        path_updated = update_windows_user_path(target_dir, true)?;
    }

    #[cfg(not(target_os = "windows"))]
    if !path_already_present {
        println!(
            "Add '{}' to your shell PATH (e.g. ~/.bashrc or ~/.zshrc).",
            target_dir.display()
        );
    }

    Ok(InstallOutcome {
        dest,
        replaced_existing,
        path_updated,
    })
}

/// Swaps a newly downloaded binary into `target_exe` safely (works on Windows even while `target_exe` runs).
pub fn swap_running_exe(target_exe: &Path, new_binary_src: &Path) -> io::Result<()> {
    if paths_equal(target_exe, new_binary_src) {
        return Ok(());
    }
    if let Some(parent) = target_exe.parent() {
        fs::create_dir_all(parent)?;
    }

    let staged = sibling_with_suffix(target_exe, ".new");
    let _ = fs::remove_file(&staged);
    if let Err(err) = fs::copy(new_binary_src, &staged) {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&staged, fs::Permissions::from_mode(0o755));
    }

    if target_exe.exists() {
        let mut old_exe = sibling_with_suffix(target_exe, ".old");
        let _ = fs::remove_file(&old_exe);
        if fs::rename(target_exe, &old_exe).is_err() {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            old_exe = sibling_with_suffix(target_exe, &format!(".old.{}.{ms}", std::process::id()));
            fs::rename(target_exe, &old_exe)?;
        }
        if let Err(err) = fs::rename(&staged, target_exe) {
            let _ = fs::rename(&old_exe, target_exe);
            let _ = fs::remove_file(&staged);
            return Err(err);
        }
    } else if let Err(err) = fs::rename(&staged, target_exe) {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }

    Ok(())
}

/// Installs a verified downloaded release binary over the running exe (and PATH install target if distinct),
/// returning the executable path that should be relaunched.
pub fn install_downloaded_binary(downloaded: &Path, paths: &AppPaths) -> io::Result<PathBuf> {
    let current_exe = std::env::current_exe()?;
    let (user_path, proc_path) = current_path_envs();
    let (path_dest, path_already_present) = resolve_install_target(paths, &user_path, &proc_path);

    if looks_like_dev_cargo_run(&current_exe) {
        swap_running_exe(&path_dest, downloaded)?;
        #[cfg(target_os = "windows")]
        if !path_already_present {
            let _ =
                update_windows_user_path(path_dest.parent().unwrap_or(&paths.install_dir), true);
        }
        return Ok(path_dest);
    }

    swap_running_exe(&current_exe, downloaded)?;
    if !paths_equal(&current_exe, &path_dest) && path_dest.exists() {
        let _ = swap_running_exe(&path_dest, &current_exe);
    }
    let _ = path_already_present;
    Ok(current_exe)
}

/// Relaunches `exe` with `args` attached to the same console and waits for its exit status.
pub fn relaunch_and_wait(exe: &Path, args: &[OsString]) -> io::Result<i32> {
    let status = Command::new(exe).args(args).status()?;
    Ok(status.code().unwrap_or(0))
}

/// Removes the installed binary and cleans up the User `PATH` entry.
pub fn uninstall_self(paths: &AppPaths) -> io::Result<()> {
    let dest = paths.install_dir.join(exe_filename());
    if dest.exists() {
        fs::remove_file(&dest)?;
    }

    #[cfg(target_os = "windows")]
    update_windows_user_path(&paths.install_dir, false)?;

    Ok(())
}

pub fn exe_filename() -> &'static str {
    if cfg!(windows) {
        "g-code.exe"
    } else {
        "g-code"
    }
}

fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

#[cfg(target_os = "windows")]
fn update_windows_user_path(dir: &Path, add: bool) -> io::Result<bool> {
    // Never proceed from an unknown base: reg-adding on top of an empty PATH would clobber
    // the user's PATH down to only the g-code entry.
    let current = read_windows_user_path().ok_or_else(|| {
        io::Error::other("failed reading current user PATH from HKCU\\Environment; refusing to update it")
    })?;
    let updated = if add {
        let Some(next) = add_to_path_value(&current, dir) else {
            return Ok(false);
        };
        next
    } else {
        let next = remove_from_path_value(&current, dir);
        if next == current {
            return Ok(false);
        }
        next
    };

    let status = Command::new(crate::sysbin::resolve("reg"))
        .args([
            "add",
            r"HKCU\Environment",
            "/v",
            "Path",
            "/t",
            "REG_EXPAND_SZ",
            "/d",
            &updated,
            "/f",
        ])
        .status()?;

    if !status.success() {
        return Err(io::Error::other("failed to update HKCU\\Environment\\Path"));
    }

    let _ = Command::new(crate::sysbin::resolve("powershell"))
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Add-Type -Namespace Win32 -Name NativeMethods -MemberDefinition '[DllImport(\"user32.dll\", SetLastError=true, CharSet=CharSet.Auto)] public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);'; $r=[UIntPtr]::Zero; [Win32.NativeMethods]::SendMessageTimeout([IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, 'Environment', 2, 5000, [ref]$r) | Out-Null",
        ])
        .status();

    Ok(true)
}

fn current_path_envs() -> (String, String) {
    let proc_path = std::env::var("PATH").unwrap_or_default();
    #[cfg(target_os = "windows")]
    let user_path = read_windows_user_path().unwrap_or_default();
    #[cfg(not(target_os = "windows"))]
    let user_path = proc_path.clone();
    (user_path, proc_path)
}

fn replace_exe(src: &Path, dst: &Path) -> io::Result<bool> {
    if paths_equal(src, dst) {
        return Ok(false);
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = sibling_with_suffix(dst, ".tmp");
    if let Err(err) = fs::copy(src, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(true)
}

fn files_identical(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) else {
        return false;
    };
    if ma.len() != mb.len() {
        return false;
    }
    match (fs::read(a), fs::read(b)) {
        (Ok(ba), Ok(bb)) => ba == bb,
        _ => false,
    }
}

#[cfg(target_os = "windows")]
fn read_windows_user_path() -> Option<String> {
    let out = Command::new(crate::sysbin::resolve("reg"))
        .args(["query", r"HKCU\Environment", "/v", "Path"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(idx) = trimmed.find("REG_") {
            let after = &trimmed[idx..];
            if let Some((_, val)) = after.split_once(char::is_whitespace) {
                return Some(val.trim().to_string());
            }
        }
    }
    None
}

fn normalize_for_cmp(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    let trimmed = s.trim_end_matches('\\');
    if cfg!(windows) {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    }
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    normalize_for_cmp(a) == normalize_for_cmp(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_dev_cargo_paths_and_install_dir() {
        assert!(looks_like_dev_cargo_run(Path::new(
            r"C:\Github\g-code\target\debug\g-code.exe"
        )));
        assert!(!looks_like_dev_cargo_run(Path::new(
            r"C:\Users\Alice\Downloads\g-code.exe"
        )));
        assert!(is_installed_binary(
            Path::new(r"C:\Users\Alice\AppData\Local\Programs\g-code\bin\g-code.exe"),
            Path::new(r"C:\Users\Alice\AppData\Local\Programs\g-code\bin"),
        ));
    }

    #[test]
    fn path_add_and_remove_stay_idempotent() {
        let dir = Path::new(r"C:\Users\Alice\AppData\Local\Programs\g-code\bin");
        let added = add_to_path_value(r"C:\Windows\System32", dir).unwrap();
        assert!(added.ends_with(r"Programs\g-code\bin"));
        assert!(add_to_path_value(&added, dir).is_none());

        let removed = remove_from_path_value(&added, dir);
        assert_eq!(removed, r"C:\Windows\System32");
    }

    #[test]
    fn existing_path_reuses_exe_location_and_skips_readding_path() {
        let unique = format!(
            "g-code-install-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let custom_bin = root.join("custom_bin");
        let default_bin = root.join("default_bin");
        fs::create_dir_all(&custom_bin).unwrap();
        fs::create_dir_all(&default_bin).unwrap();

        let existing_exe = custom_bin.join(exe_filename());
        fs::write(&existing_exe, b"old-exe").unwrap();

        let paths = AppPaths {
            config_dir: root.join("cfg"),
            data_dir: root.join("data"),
            install_dir: default_bin,
        };
        let user_path = format!(r"C:\Windows\System32;{}", custom_bin.display());
        let (dest, path_present) = resolve_install_target(&paths, &user_path, "");
        assert_eq!(dest, existing_exe);
        assert!(path_present);

        let new_src = root.join("new_g-code.exe");
        fs::write(&new_src, b"new-exe").unwrap();
        assert!(replace_exe(&new_src, &dest).unwrap());
        assert_eq!(fs::read(&dest).unwrap(), b"new-exe");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn swap_running_exe_rotates_old_and_installs_new_cleanly() {
        let unique = format!(
            "g-code-swap-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        fs::create_dir_all(&root).unwrap();

        let target = root.join("g-code.exe");
        let new_dl = root.join("downloaded.exe");
        fs::write(&target, b"v0.1.1-old").unwrap();
        fs::write(&new_dl, b"v0.1.2-new").unwrap();

        swap_running_exe(&target, &new_dl).unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"v0.1.2-new");
        let old = sibling_with_suffix(&target, ".old");
        assert_eq!(fs::read(&old).unwrap(), b"v0.1.1-old");

        let _ = fs::remove_dir_all(&root);
    }
}
