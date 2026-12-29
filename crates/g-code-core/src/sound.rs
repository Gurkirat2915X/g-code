//! Non-blocking sci-fi FM-synthesized space sounds (zero extra audio dependencies or external assets).
//!
//! Each built-in [`SoundEvent`] is synthesized once as a 44.1 kHz 16-bit mono PCM WAV buffer with
//! exponential pitch glides, FM shimmer, detuned chorus, sub-bass, dual echo tail, and soft
//! `tanh` saturation. User-specified custom `.wav` paths in `config.toml` still take precedence.

use std::f32::consts::TAU;
use std::path::Path;
use std::sync::OnceLock;

use crate::config::SoundSettings;

const SAMPLE_RATE: u32 = 44_100;

/// Agent lifecycle events that can emit notification sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundEvent {
    /// App boot / splash reveal (`Hyperspace Boot`).
    Startup,
    /// Agent paused waiting for user approval (`Starship Bridge Hail`).
    Permission,
    /// Agent finished a turn cleanly (`Warp Arrival`).
    Complete,
    /// Agent encountered an error (`Shield Drop`).
    Error,
    /// Optional subtle cue when a tool call finishes (`Quantum Scanner Tick`).
    Tool,
}

impl SoundEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Startup => "startup",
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
            Self::Startup => settings.startup,
            Self::Permission => settings.permission,
            Self::Complete => settings.complete,
            Self::Error => settings.error,
            Self::Tool => settings.tool,
        }
    }

    pub fn custom_file(self, settings: &SoundSettings) -> Option<&str> {
        let raw = match self {
            Self::Startup => settings.startup_file.as_deref(),
            Self::Permission => settings.permission_file.as_deref(),
            Self::Complete => settings.complete_file.as_deref(),
            Self::Error => settings.error_file.as_deref(),
            Self::Tool => settings.tool_file.as_deref(),
        };
        raw.map(str::trim).filter(|s| !s.is_empty())
    }

    /// Returns a cached `'static` WAV byte slice containing the built-in sci-fi sound.
    pub fn space_wav(self) -> &'static [u8] {
        static STARTUP_WAV: OnceLock<Vec<u8>> = OnceLock::new();
        static PERMISSION_WAV: OnceLock<Vec<u8>> = OnceLock::new();
        static COMPLETE_WAV: OnceLock<Vec<u8>> = OnceLock::new();
        static ERROR_WAV: OnceLock<Vec<u8>> = OnceLock::new();
        static TOOL_WAV: OnceLock<Vec<u8>> = OnceLock::new();

        match self {
            Self::Startup => STARTUP_WAV.get_or_init(synth_startup),
            Self::Permission => PERMISSION_WAV.get_or_init(synth_permission),
            Self::Complete => COMPLETE_WAV.get_or_init(synth_complete),
            Self::Error => ERROR_WAV.get_or_init(synth_error),
            Self::Tool => TOOL_WAV.get_or_init(synth_tool),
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

// ---------------------------------------------------------------------------
// Sci-fi FM PCM/WAV synthesizer (44.1 kHz, 16-bit mono, zero deps)
// ---------------------------------------------------------------------------

struct Layer {
    start_s: f32,
    dur_s: f32,
    f0: f32,
    f1: f32,
    amp: f32,
    decay: f32,
    attack_s: f32,
    fm_ratio: f32,
    fm_index: f32,
    fm_decay: f32,
    detune: f32,
    sub_amp: f32,
}

fn add_layer(buf: &mut [f32], l: Layer) {
    let total = buf.len();
    let s0 = (l.start_s * SAMPLE_RATE as f32) as usize;
    let len = (l.dur_s * SAMPLE_RATE as f32) as usize;
    let attack_len = (l.attack_s * SAMPLE_RATE as f32).max(1.0);
    let mut phase = 0.0_f32;
    let mut phase2 = 0.0_f32;
    let mut mod_phase = 0.0_f32;
    let mut sub_phase = 0.0_f32;

    for i in 0..len {
        let idx = s0 + i;
        if idx >= total {
            break;
        }
        let t = i as f32 / len.max(1) as f32;
        let freq = if l.f0 > 0.0 && l.f1 > 0.0 {
            l.f0 * (l.f1 / l.f0).powf(t)
        } else {
            l.f0 + (l.f1 - l.f0) * t
        };

        phase += TAU * freq / SAMPLE_RATE as f32;
        phase2 += TAU * (freq * (1.0 + l.detune)) / SAMPLE_RATE as f32;
        mod_phase += TAU * (freq * l.fm_ratio) / SAMPLE_RATE as f32;
        sub_phase += TAU * (freq * 0.5) / SAMPLE_RATE as f32;

        let attack = (i as f32 / attack_len).min(1.0);
        let env = attack * (-l.decay * t).exp() * (1.0 - t * 0.15);
        let mod_val = mod_phase.sin() * l.fm_index * (-l.fm_decay * t).exp();

        let mut s = (phase + mod_val).sin();
        if l.detune > 0.0 {
            s = (s + (phase2 + mod_val * 0.8).sin()) * 0.5;
        }
        if l.sub_amp > 0.0 {
            s += sub_phase.sin() * l.sub_amp;
        }
        buf[idx] += s * l.amp * env;
    }
}

fn finish_wav(dry: &[f32], delays: &[(f32, f32)]) -> Vec<u8> {
    let total = dry.len();
    let mut wet = dry.to_vec();
    for &(delay_s, mix) in delays {
        let d = (delay_s * SAMPLE_RATE as f32) as usize;
        for i in d..total {
            wet[i] += dry[i - d] * mix;
        }
    }
    let pcm: Vec<i16> = wet
        .iter()
        .map(|s| ((s * 1.15).tanh() * 0.90 * i16::MAX as f32) as i16)
        .collect();
    encode_wav_mono_16(&pcm, SAMPLE_RATE)
}

fn encode_wav_mono_16(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Startup — Hyperspace Boot: engine spin-up sweep + shimmering cosmic chord bloom.
fn synth_startup() -> Vec<u8> {
    let mut buf = vec![0.0_f32; (1.25 * SAMPLE_RATE as f32).ceil() as usize];
    add_layer(&mut buf, Layer {
        start_s: 0.00, dur_s: 0.72, f0: 65.41, f1: 196.00,
        amp: 0.28, decay: 1.9, attack_s: 0.08,
        fm_ratio: 1.5, fm_index: 1.8, fm_decay: 2.8, detune: 0.006, sub_amp: 0.50,
    });
    for (st, freq) in [(0.16, 392.00), (0.24, 587.33), (0.32, 880.00), (0.40, 1174.66)] {
        add_layer(&mut buf, Layer {
            start_s: st, dur_s: 0.72, f0: freq * 0.985, f1: freq,
            amp: 0.20, decay: 2.8, attack_s: 0.025,
            fm_ratio: 3.0, fm_index: 1.6, fm_decay: 4.8, detune: 0.004, sub_amp: 0.0,
        });
    }
    finish_wav(&buf, &[(0.14, 0.30), (0.28, 0.16)])
}

/// Complete — Warp Arrival: cosmic pad swell + crystalline FM arpeggio.
fn synth_complete() -> Vec<u8> {
    let mut buf = vec![0.0_f32; (0.82 * SAMPLE_RATE as f32).ceil() as usize];
    add_layer(&mut buf, Layer {
        start_s: 0.00, dur_s: 0.72, f0: 261.63, f1: 261.63,
        amp: 0.18, decay: 2.8, attack_s: 0.06,
        fm_ratio: 2.0, fm_index: 0.0, fm_decay: 5.0, detune: 0.004, sub_amp: 0.45,
    });
    for (st, freq) in [(0.00, 523.25), (0.075, 783.99), (0.15, 987.77), (0.225, 1174.66)] {
        add_layer(&mut buf, Layer {
            start_s: st, dur_s: 0.48, f0: freq * 0.99, f1: freq,
            amp: 0.22, decay: 3.6, attack_s: 0.008,
            fm_ratio: 3.0, fm_index: 1.8, fm_decay: 6.5, detune: 0.003, sub_amp: 0.0,
        });
    }
    finish_wav(&buf, &[(0.11, 0.28), (0.22, 0.14)])
}

/// Permission — Starship Bridge Hail: crisp metallic FM two-tone beacon.
fn synth_permission() -> Vec<u8> {
    let mut buf = vec![0.0_f32; (0.56 * SAMPLE_RATE as f32).ceil() as usize];
    add_layer(&mut buf, Layer {
        start_s: 0.00, dur_s: 0.22, f0: 740.0, f1: 783.99,
        amp: 0.28, decay: 4.5, attack_s: 0.005,
        fm_ratio: 2.5, fm_index: 2.4, fm_decay: 5.5, detune: 0.002, sub_amp: 0.0,
    });
    add_layer(&mut buf, Layer {
        start_s: 0.12, dur_s: 0.38, f0: 1174.66, f1: 1479.98,
        amp: 0.26, decay: 3.9, attack_s: 0.005,
        fm_ratio: 3.0, fm_index: 2.1, fm_decay: 6.0, detune: 0.003, sub_amp: 0.0,
    });
    finish_wav(&buf, &[(0.09, 0.26), (0.18, 0.12)])
}

/// Error — Shield Drop: descending sub-bass power-down + detuned FM alert.
fn synth_error() -> Vec<u8> {
    let mut buf = vec![0.0_f32; (0.58 * SAMPLE_RATE as f32).ceil() as usize];
    add_layer(&mut buf, Layer {
        start_s: 0.00, dur_s: 0.26, f0: 340.0, f1: 195.0,
        amp: 0.30, decay: 3.2, attack_s: 0.006,
        fm_ratio: 1.41, fm_index: 2.8, fm_decay: 3.0, detune: 0.0, sub_amp: 0.45,
    });
    add_layer(&mut buf, Layer {
        start_s: 0.15, dur_s: 0.40, f0: 220.0, f1: 110.0,
        amp: 0.32, decay: 2.9, attack_s: 0.008,
        fm_ratio: 1.5, fm_index: 2.2, fm_decay: 3.4, detune: 0.008, sub_amp: 0.55,
    });
    finish_wav(&buf, &[(0.08, 0.16)])
}

/// Tool — Quantum Scanner Tick: sleek rising micro FM chirp.
fn synth_tool() -> Vec<u8> {
    let mut buf = vec![0.0_f32; (0.14 * SAMPLE_RATE as f32).ceil() as usize];
    add_layer(&mut buf, Layer {
        start_s: 0.00, dur_s: 0.095, f0: 880.0, f1: 1760.0,
        amp: 0.20, decay: 6.5, attack_s: 0.003,
        fm_ratio: 2.0, fm_index: 1.6, fm_decay: 8.0, detune: 0.0, sub_amp: 0.0,
    });
    finish_wav(&buf, &[(0.032, 0.18)])
}

// ---------------------------------------------------------------------------
// Platform playback (non-blocking)
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
fn play_platform_sound(event: SoundEvent, custom_file: Option<&str>) {
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_FILENAME: u32 = 0x0002_0000;

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(psz_sound: *const u16, hmod: *mut std::ffi::c_void, fdw_sound: u32) -> i32;
    }

    let owned = if custom_file.is_none() {
        cached_temp_wav(event)
    } else {
        None
    };
    let Some(target) = custom_file.or(owned.as_deref()) else {
        return;
    };
    let wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = PlaySoundW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            SND_FILENAME | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

fn cached_temp_wav(event: SoundEvent) -> Option<String> {
    let path = std::env::temp_dir().join(format!("g-code-scifi-v1-{}.wav", event.as_str()));
    if !path.is_file() {
        std::fs::write(&path, event.space_wav()).ok()?;
    }
    Some(path.to_string_lossy().to_string())
}

#[cfg(target_os = "macos")]
fn play_platform_sound(event: SoundEvent, custom_file: Option<&str>) {
    let owned = if custom_file.is_none() {
        cached_temp_wav(event)
    } else {
        None
    };
    let target = custom_file.or(owned.as_deref());
    let Some(path) = target else { return };
    let _ = std::process::Command::new("afplay")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

#[cfg(all(unix, not(target_os = "macos")))]
fn play_platform_sound(event: SoundEvent, custom_file: Option<&str>) {
    let owned = if custom_file.is_none() {
        cached_temp_wav(event)
    } else {
        None
    };
    let target = custom_file.or(owned.as_deref());
    let spawned = if let Some(path) = target {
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
        false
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
    fn space_wavs_have_valid_riff_headers() {
        for event in [
            SoundEvent::Startup,
            SoundEvent::Complete,
            SoundEvent::Permission,
            SoundEvent::Error,
            SoundEvent::Tool,
        ] {
            let wav = event.space_wav();
            assert!(wav.len() > 44);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[12..16], b"fmt ");
            assert_eq!(&wav[36..40], b"data");
        }
    }

    #[test]
    fn sound_settings_gate_events_and_custom_paths() {
        let mut settings = SoundSettings::default();
        assert!(SoundEvent::Startup.is_enabled(&settings));
        assert!(SoundEvent::Permission.is_enabled(&settings));
        assert!(SoundEvent::Complete.is_enabled(&settings));
        assert!(SoundEvent::Error.is_enabled(&settings));
        assert!(!SoundEvent::Tool.is_enabled(&settings));

        settings.enabled = false;
        assert!(!SoundEvent::Startup.is_enabled(&settings));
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
