//! OS-standard configuration, data, session, and install directory paths.

use std::path::PathBuf;

/// Resolved directories used by `g-code` across Windows, macOS, and Linux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub install_dir: PathBuf,
}

impl AppPaths {
    /// Detects standard directories from the current process environment.
    pub fn detect() -> Self {
        Self::detect_with(
            |k| std::env::var(k).ok(),
            cfg!(target_os = "windows"),
            cfg!(target_os = "macos"),
        )
    }

    /// Detects directories using injectable environment lookup and OS flags (unit-testable).
    pub fn detect_with<F>(lookup: F, is_windows: bool, is_macos: bool) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let non_empty = |key: &str| {
            lookup(key)
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from)
        };

        if is_windows {
            let home = non_empty("USERPROFILE").unwrap_or_else(|| {
                eprintln!(
                    "warning: USERPROFILE is not set; config, auth, and session files will fall back to the current directory"
                );
                PathBuf::from(".")
            });
            let roaming =
                non_empty("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
            let local =
                non_empty("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
            return Self {
                config_dir: roaming.join("g-code"),
                data_dir: local.join("g-code"),
                install_dir: local.join("Programs").join("g-code").join("bin"),
            };
        }

        let home = non_empty("HOME").unwrap_or_else(|| {
            eprintln!(
                "warning: HOME is not set; config, auth, and session files will fall back to the current directory"
            );
            PathBuf::from(".")
        });
        if is_macos {
            let app_support = home
                .join("Library")
                .join("Application Support")
                .join("g-code");
            let config_dir = non_empty("XDG_CONFIG_HOME")
                .map(|p| p.join("g-code"))
                .unwrap_or_else(|| app_support.clone());
            let data_dir = non_empty("XDG_DATA_HOME")
                .map(|p| p.join("g-code"))
                .unwrap_or(app_support);
            return Self {
                config_dir,
                data_dir,
                install_dir: home.join(".local").join("bin"),
            };
        }

        let config_dir = non_empty("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("g-code");
        let data_dir = non_empty("XDG_DATA_HOME")
            .unwrap_or_else(|| home.join(".local").join("share"))
            .join("g-code");

        Self {
            config_dir,
            data_dir,
            install_dir: home.join(".local").join("bin"),
        }
    }

    /// Global TOML configuration file (`config.toml`).
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    /// Global API keys store (`auth.json`).
    pub fn auth_file(&self) -> PathBuf {
        self.config_dir.join("auth.json")
    }

    /// Root directory containing installed `g-space` optional modules (`<data_dir>/g-space/modules`).
    pub fn gspace_modules_dir(&self) -> PathBuf {
        self.data_dir.join("g-space").join("modules")
    }

    /// Directory for one installed `g-module` (`<data_dir>/g-space/modules/<name>`).
    pub fn gspace_module_dir(&self, name: &str) -> PathBuf {
        self.gspace_modules_dir().join(name)
    }

    /// Executable path for one installed `g-module` (`<data_dir>/g-space/modules/<name>/<name>[.exe]`).
    pub fn gspace_module_bin(&self, name: &str) -> PathBuf {
        let exe = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_string()
        };
        self.gspace_module_dir(name).join(exe)
    }

    /// Persistent data/profile directory for one `g-module` (`<data_dir>/g-space/modules/<name>/data`).
    pub fn gspace_module_data_dir(&self, name: &str) -> PathBuf {
        self.gspace_module_dir(name).join("data")
    }

    /// Directory containing append-only `.jsonl` chat session files.
    pub fn sessions_dir(&self) -> PathBuf {
        self.data_dir.join("sessions")
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.config_dir.join("skills")
    }

    pub fn trusted_mcp_file(&self) -> PathBuf {
        self.data_dir.join("trusted_mcp.json")
    }

    pub fn pending_release_notes_file(&self) -> PathBuf {
        self.data_dir.join("pending_release_notes.json")
    }

    pub fn last_release_notes_file(&self) -> PathBuf {
        self.data_dir.join("last_release_notes.json")
    }

    /// Default path to OpenCode's auth file for optional key import.
    pub fn opencode_auth_file() -> Option<PathBuf> {
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .ok()
            .filter(|v| !v.trim().is_empty())?;
        Some(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("opencode")
                .join("auth.json"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_windows_and_unix_paths_cleanly() {
        let win = AppPaths::detect_with(
            |k| match k {
                "USERPROFILE" => Some(r"C:\Users\Alice".into()),
                "APPDATA" => Some(r"C:\Users\Alice\AppData\Roaming".into()),
                "LOCALAPPDATA" => Some(r"C:\Users\Alice\AppData\Local".into()),
                _ => None,
            },
            true,
            false,
        );
        assert_eq!(
            win.config_file(),
            PathBuf::from(r"C:\Users\Alice\AppData\Roaming\g-code\config.toml")
        );
        assert_eq!(
            win.auth_file(),
            PathBuf::from(r"C:\Users\Alice\AppData\Roaming\g-code\auth.json")
        );
        assert_eq!(
            win.sessions_dir(),
            PathBuf::from(r"C:\Users\Alice\AppData\Local\g-code\sessions")
        );
        assert_eq!(
            win.install_dir,
            PathBuf::from(r"C:\Users\Alice\AppData\Local\Programs\g-code\bin")
        );

        let linux = AppPaths::detect_with(
            |k| match k {
                "HOME" => Some("/home/alice".into()),
                _ => None,
            },
            false,
            false,
        );
        assert_eq!(
            linux.config_file(),
            PathBuf::from("/home/alice/.config/g-code/config.toml")
        );
        assert_eq!(
            linux.sessions_dir(),
            PathBuf::from("/home/alice/.local/share/g-code/sessions")
        );
        assert_eq!(linux.install_dir, PathBuf::from("/home/alice/.local/bin"));
    }
}
