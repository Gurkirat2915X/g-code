//! Non-blocking OpenCode-style OS native notification sounds (zero extra audio dependencies).

use std::path::Path;

use crate::config::SoundSettings;

/// Agent lifecycle events that can emit notification sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundEvent {
    /// Agent paused waiting for user approval (`permission.asked`).
    Permission,
    /// Agent finished a turn cleanly (`session.idle` / complete).
    Complete,
    /// Agent encountered an error (`session.error`).
    Error,
    /// Optional subtle cue when a tool call finishes.
    Tool,
}

impl SoundEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Complete => "complete",
            Self::Error => "error",
            Self::Tool => "tool",
        }
    }

    pub fn is_enabled(self, settings: &SoundSettings) -> bool {
        if !settings.enabled {
            return false;
        }
        match self {
            Self::Permission => settings.permission,
            Self::Complete => settings.complete,
            Self::Error => settings.error,
            Self::Tool => settings.tool,
        }
    }

    pub fn custom_file(self, settings: &SoundSettings) -> Option<&str> {
        let raw = match self {
            Self::Permission => settings.permission_file.as_deref(),
            Self::Complete => settings.complete_file.as_deref(),
            Self::Error => settings.error_file.as_deref(),
            Self::Tool => settings.tool_file.as_deref(),
        };
        raw.map(str::trim).filter(|s| !s.is_empty())
    }

    #[cfg(target_os = "windows")]
    fn windows_alias(self) -> &'static str {
        match self {
            Self::Permission => "SystemExclamation",
            Self::Complete => "SystemAsterisk",
            Self::Error => "SystemHand",
            Self::Tool => "SystemNotification",
        }
    }

    #[cfg(target_os = "macos")]
    fn macos_sound_path(self) -> &'static str {
        match self {
            Self::Permission => "/System/Library/Sounds/Glass.aiff",
            Self::Complete => "/System/Library/Sounds/Hero.aiff",
            Self::Error => "/System/Library/Sounds/Basso.aiff",
            Self::Tool => "/System/Library/Sounds/Pop.aiff",
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn freedesktop_id(self) -> &'static str {
        match self {
            Self::Permission => "dialog-warning",
            Self::Complete => "complete",
            Self::Error => "dialog-error",
            Self::Tool => "message-new-instant",
        }
    }
}

/// Plays the configured sound for `event` asynchronously without blocking the UI loop.
/// Silently no-ops when disabled or during unit tests.
pub fn play_sound_for_event(settings: &SoundSettings, event: SoundEvent) {
    if !event.is_enabled(settings) {
        return;
    }
    play_sound_force(settings, event);
}

/// Plays the sound for `event` immediately (used by `/sound test`), ignoring `enabled` flags.
/// Still skipped during `cfg!(test)` so test runs remain silent.
pub fn play_sound_force(settings: &SoundSettings, event: SoundEvent) {
    if cfg!(test) {
        return;
    }
    let custom = event
        .custom_file(settings)
        .filter(|p| Path::new(p).is_file());
    play_platform_sound(event, custom);
}

#[cfg(target_os = "windows")]
fn play_platform_sound(event: SoundEvent, custom_file: Option<&str>) {
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_ALIAS: u32 = 0x0001_0000;
    const SND_FILENAME: u32 = 0x0002_0000;

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(psz_sound: *const u16, hmod: *mut std::ffi::c_void, fdw_sound: u32) -> i32;
    }

    let (target, flags) = match custom_file {
        Some(path) => (path, SND_FILENAME | SND_ASYNC | SND_NODEFAULT),
        None => (event.windows_alias(), SND_ALIAS | SND_ASYNC | SND_NODEFAULT),
    };
    let wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = PlaySoundW(wide.as_ptr(), std::ptr::null_mut(), flags);
    }
}

#[cfg(target_os = "macos")]
fn play_platform_sound(event: SoundEvent, custom_file: Option<&str>) {
    let target = custom_file.unwrap_or_else(|| event.macos_sound_path());
    let _ = std::process::Command::new("afplay")
        .arg(target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

#[cfg(all(unix, not(target_os = "macos")))]
fn play_platform_sound(event: SoundEvent, custom_file: Option<&str>) {
    let spawned = if let Some(path) = custom_file {
        std::process::Command::new("paplay")
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .or_else(|_| {
                std::process::Command::new("aplay")
                    .args(["-q", path])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
            })
            .is_ok()
    } else {
        std::process::Command::new("canberra-gtk-play")
            .args(["-i", event.freedesktop_id()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
    };
    if !spawned {
        use std::io::Write;
        let _ = std::io::stdout().write_all(b"\x07");
        let _ = std::io::stdout().flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_settings_gate_events_and_custom_paths() {
        let mut settings = SoundSettings::default();
        assert!(SoundEvent::Permission.is_enabled(&settings));
        assert!(SoundEvent::Complete.is_enabled(&settings));
        assert!(SoundEvent::Error.is_enabled(&settings));
        assert!(!SoundEvent::Tool.is_enabled(&settings));

        settings.enabled = false;
        assert!(!SoundEvent::Permission.is_enabled(&settings));
        assert!(!SoundEvent::Complete.is_enabled(&settings));

        settings.enabled = true;
        settings.complete = false;
        settings.tool = true;
        settings.permission_file = Some("  C:/sounds/perm.wav  ".into());
        assert!(!SoundEvent::Complete.is_enabled(&settings));
        assert!(SoundEvent::Tool.is_enabled(&settings));
        assert_eq!(
            SoundEvent::Permission.custom_file(&settings),
            Some("C:/sounds/perm.wav")
        );
    }
}
