//! Installer backend: local detection, GitHub release discovery, streaming download,
//! SHA-256 verification, safe `.old` exe swap, user PATH management, shortcuts, and uninstall.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use sha2::{Digest, Sha256};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const RELEASE_REPO: &str = "Gurkirat2915X/g-code";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentId {
    GCode,
    GHub,
    Browser,
}

impl ComponentId {
    pub fn asset_names(self) -> &'static [&'static str] {
        match self {
            Self::GCode => &["g-code.exe"],
            Self::GHub => &["g-hub.exe"],
            Self::Browser => &["g-code-browser.exe"],
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LocalInstall {
    pub gcode_installed: bool,
    pub gcode_version: Option<String>,
    pub ghub_installed: bool,
    pub browser_installed: bool,
}

impl LocalInstall {
    pub fn any_installed(&self) -> bool {
        self.gcode_installed || self.ghub_installed || self.browser_installed
    }

    pub fn is_installed(&self, id: ComponentId) -> bool {
        match id {
            ComponentId::GCode => self.gcode_installed,
            ComponentId::GHub => self.ghub_installed,
            ComponentId::Browser => self.browser_installed,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct RemoteCatalog {
    pub latest_tag: String,
    pub assets: Vec<(String, ReleaseAsset)>, // (tag, asset) — newest first per asset name
}

impl RemoteCatalog {
    pub fn find_asset(&self, name: &str) -> Option<(&str, &ReleaseAsset)> {
        self.assets
            .iter()
            .find(|(_, a)| a.name.eq_ignore_ascii_case(name))
            .map(|(tag, a)| (tag.as_str(), a))
    }
}

#[derive(Debug, Clone, Default)]
pub struct OpProgress {
    pub running: bool,
    pub done: bool,
    pub failed: Option<String>,
    pub step_label: String,
    pub overall: f32, // 0.0..=1.0
    pub detail: String,
    pub log: Vec<String>,
}

impl OpProgress {
    fn log_line(&mut self, msg: impl Into<String>) {
        let s = msg.into();
        self.detail = s.clone();
        self.log.push(s);
        if self.log.len() > 8 {
            self.log.remove(0);
        }
    }
}

#[derive(Debug, Clone)]
pub struct InstallPlan {
    pub mode: WizardAction,
    pub install_gcode: bool,
    pub install_ghub: bool,
    pub install_browser: bool,
    pub add_to_path: bool,
    pub create_shortcut: bool,
    pub remove_user_data: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardAction {
    Install,
    Update,
    Modify,
    Repair,
    Uninstall,
}

// ---------------------------------------------------------------------------
// Paths (matches g-code-core/src/config.rs conventions)
// ---------------------------------------------------------------------------

pub fn local_data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base
}

/// Install/uninstall gate: with %LOCALAPPDATA% unset the base falls back to
/// `.`, which would create/delete directories relative to the CWD. Refuse
/// to mutate anything in that environment.
fn ensure_install_base() -> Result<(), String> {
    #[cfg(windows)]
    {
        if std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .is_none()
        {
            return Err("Cannot determine install directory: %LOCALAPPDATA% is not set.".into());
        }
    }
    Ok(())
}

pub fn roaming_config_dir() -> PathBuf {
    let base = std::env::var("APPDATA")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(local_data_dir);
    base.join("g-code")
}

pub fn gcode_bin_dir() -> PathBuf {
    local_data_dir().join("Programs").join("g-code").join("bin")
}

pub fn gcode_exe_path() -> PathBuf {
    gcode_bin_dir().join("g-code.exe")
}

pub fn gspace_modules_dir() -> PathBuf {
    local_data_dir()
        .join("g-code")
        .join("g-space")
        .join("modules")
}

pub fn ghub_dir() -> PathBuf {
    gspace_modules_dir().join("g-hub")
}

pub fn ghub_exe_path() -> PathBuf {
    ghub_dir().join("g-hub.exe")
}

pub fn browser_dir() -> PathBuf {
    gspace_modules_dir().join("g-code-browser")
}

pub fn browser_exe_path() -> PathBuf {
    browser_dir().join("g-code-browser.exe")
}

pub fn detect_local() -> LocalInstall {
    let gcode_exe = gcode_exe_path();
    let gcode_installed = gcode_exe.is_file();
    let gcode_version = if gcode_installed {
        read_exe_version(&gcode_exe)
    } else {
        None
    };
    LocalInstall {
        gcode_installed,
        gcode_version,
        ghub_installed: ghub_exe_path().is_file(),
        browser_installed: browser_exe_path().is_file(),
    }
}

fn read_exe_version(exe: &Path) -> Option<String> {
    let mut cmd = Command::new(exe);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn().ok()?;
    // A hung old binary must never wedge the wizard: bound the probe and kill.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut text = String::new();
                if let Some(mut out) = child.stdout.take() {
                    let _ = out.read_to_string(&mut text);
                }
                let ver = text
                    .split_whitespace()
                    .find(|w| w.trim_start_matches('v').chars().next().is_some_and(|c| c.is_ascii_digit()))?;
                return Some(format!("v{}", ver.trim_start_matches('v')));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                let _ = child.kill();
                return None;
            }
        }
    }
}

pub fn version_is_newer(remote: &str, local: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim()
            .trim_start_matches('v')
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    };
    parse(remote) > parse(local)
}

// ---------------------------------------------------------------------------
// GitHub Release discovery
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

pub fn fetch_catalog() -> Result<RemoteCatalog, String> {
    let url = format!("https://api.github.com/repos/{RELEASE_REPO}/releases?per_page=10");
    let mut cmd = Command::new(qualified_sys_bin("curl.exe"));
    cmd.args([
        "-fsSL",
        "--max-time",
        "20",
        "-H",
        "User-Agent: g-code-setup/0.4.10",
        "-H",
        "Accept: application/vnd.github+json",
        &url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd
        .output()
        .map_err(|e| format!("Failed launching curl.exe: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("GitHub API error: {err}"));
    }
    let releases: Vec<GhRelease> =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("Invalid GitHub JSON: {e}"))?;

    let mut latest_tag = String::new();
    let mut assets = Vec::new();
    for rel in releases {
        if rel.draft || rel.prerelease {
            continue;
        }
        if latest_tag.is_empty() {
            latest_tag = rel.tag_name.clone();
        }
        for a in rel.assets {
            assets.push((
                rel.tag_name.clone(),
                ReleaseAsset {
                    name: a.name,
                    url: a.browser_download_url,
                    size: a.size,
                },
            ));
        }
    }
    if latest_tag.is_empty() {
        return Err("No published releases found on GitHub.".into());
    }
    Ok(RemoteCatalog { latest_tag, assets })
}

// ---------------------------------------------------------------------------
// Background worker execution
// ---------------------------------------------------------------------------

pub fn run_plan(
    plan: InstallPlan,
    catalog: Option<RemoteCatalog>,
    progress: Arc<Mutex<OpProgress>>,
) {
    std::thread::spawn(move || {
        let res = match plan.mode {
            WizardAction::Uninstall => exec_uninstall(&plan, &progress),
            _ => exec_apply(&plan, catalog, &progress),
        };
        if let Ok(mut p) = progress.lock() {
            p.running = false;
            match res {
                Ok(()) => {
                    p.overall = 1.0;
                    p.done = true;
                    p.step_label = match plan.mode {
                        WizardAction::Uninstall => "Uninstall complete".into(),
                        WizardAction::Update => "Update complete".into(),
                        WizardAction::Repair => "Repair complete".into(),
                        WizardAction::Modify => "Changes applied".into(),
                        WizardAction::Install => "Installation complete".into(),
                    };
                }
                Err(err) => {
                    p.failed = Some(err.clone());
                    p.step_label = "Operation failed".into();
                    p.log_line(format!("Error: {err}"));
                }
            }
        }
    });
}

fn set_step(progress: &Arc<Mutex<OpProgress>>, label: &str, frac: f32) {
    if let Ok(mut p) = progress.lock() {
        p.step_label = label.into();
        p.overall = frac.clamp(0.0, 1.0);
    }
}

fn log_msg(progress: &Arc<Mutex<OpProgress>>, msg: impl Into<String>) {
    if let Ok(mut p) = progress.lock() {
        p.log_line(msg);
    }
}

fn exec_apply(
    plan: &InstallPlan,
    catalog_opt: Option<RemoteCatalog>,
    progress: &Arc<Mutex<OpProgress>>,
) -> Result<(), String> {
    ensure_install_base()?;
    let catalog = match catalog_opt {
        Some(c) => c,
        None => {
            set_step(progress, "Fetching release metadata…", 0.05);
            log_msg(progress, format!("Checking {RELEASE_REPO} releases…"));
            fetch_catalog()?
        }
    };

    // Determine operations
    let want_gcode = plan.install_gcode;
    let want_ghub = plan.install_ghub;
    let want_browser = plan.install_browser;
    let remove_ghub = plan.mode == WizardAction::Modify && !want_ghub && ghub_exe_path().is_file();
    let remove_browser =
        plan.mode == WizardAction::Modify && !want_browser && browser_exe_path().is_file();

    let total_steps = (want_gcode as usize
        + want_ghub as usize
        + want_browser as usize
        + remove_ghub as usize
        + remove_browser as usize
        + 1)
    .max(1) as f32;
    let mut done_steps = 0.0_f32;

    if want_gcode {
        let base = done_steps / total_steps;
        let span = 1.0 / total_steps;
        install_component(
            &catalog,
            ComponentId::GCode,
            &gcode_bin_dir(),
            progress,
            base,
            span,
        )?;
        done_steps += 1.0;
    }

    if want_ghub {
        let base = done_steps / total_steps;
        let span = 1.0 / total_steps;
        stop_process("g-hub.exe");
        install_component(
            &catalog,
            ComponentId::GHub,
            &ghub_dir(),
            progress,
            base,
            span,
        )?;
        done_steps += 1.0;
    } else if remove_ghub {
        set_step(progress, "Removing G-HUB…", done_steps / total_steps);
        stop_process("g-hub.exe");
        let _ = fs::remove_dir_all(ghub_dir());
        remove_desktop_shortcut("G-HUB.lnk");
        log_msg(progress, "Removed G-HUB Desktop module.");
        done_steps += 1.0;
    }

    if want_browser {
        let base = done_steps / total_steps;
        let span = 1.0 / total_steps;
        stop_process("g-code-browser.exe");
        install_component(
            &catalog,
            ComponentId::Browser,
            &browser_dir(),
            progress,
            base,
            span,
        )?;
        register_browser_mcp(&browser_exe_path());
        done_steps += 1.0;
    } else if remove_browser {
        set_step(
            progress,
            "Removing g-code-browser…",
            done_steps / total_steps,
        );
        stop_process("g-code-browser.exe");
        unregister_browser_mcp();
        let _ = fs::remove_dir_all(browser_dir());
        log_msg(progress, "Removed g-code-browser module & MCP entry.");
        done_steps += 1.0;
    }

    set_step(progress, "Finalizing environment…", (done_steps / total_steps).max(0.9));
    if plan.add_to_path && gcode_exe_path().is_file() {
        add_dir_to_user_path(&gcode_bin_dir())?;
        log_msg(progress, "Added g-code bin directory to user PATH.");
    }
    if plan.create_shortcut {
        if ghub_exe_path().is_file() {
            create_desktop_shortcut("G-HUB.lnk", &ghub_exe_path(), "G-HUB Desktop Workspace")?;
            log_msg(progress, "Created Desktop shortcut for G-HUB.");
        } else if gcode_exe_path().is_file() {
            create_desktop_shortcut("g-code.lnk", &gcode_exe_path(), "g-code TUI")?;
            log_msg(progress, "Created Desktop shortcut for g-code.");
        }
    }

    Ok(())
}

fn install_component(
    catalog: &RemoteCatalog,
    comp: ComponentId,
    dest_dir: &Path,
    progress: &Arc<Mutex<OpProgress>>,
    base_frac: f32,
    span_frac: f32,
) -> Result<(), String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("Failed creating {}: {e}", dest_dir.display()))?;
    sweep_old_files(dest_dir);

    let names = comp.asset_names();
    let per_asset = span_frac / names.len().max(1) as f32;
    for (idx, asset_name) in names.iter().enumerate() {
        let Some((tag, asset)) = catalog.find_asset(asset_name) else {
            return Err(format!("Asset `{asset_name}` not found in GitHub releases."));
        };
        // Integrity gate: the release must publish a verifiable checksum
        // (a `<asset>.sha256` sibling, or the release's `SHA256SUMS.txt`).
        let Some((_, cs)) = catalog
            .find_asset(&format!("{asset_name}.sha256"))
            .or_else(|| catalog.find_asset("SHA256SUMS.txt"))
        else {
            return Err(format!(
                "Release {tag} publishes no checksum for `{asset_name}` — refusing to install."
            ));
        };
        let sub_base = base_frac + idx as f32 * per_asset;
        set_step(progress, &format!("Downloading {asset_name} ({tag})…"), sub_base);
        log_msg(progress, format!("Downloading {asset_name} from {tag}…"));

        let dest_path = dest_dir.join(asset_name);
        let tmp_path = dest_dir.join(format!("{asset_name}.download"));
        download_file(&asset.url, asset.size, &tmp_path, progress, sub_base, per_asset * 0.85)?;

        let cs_tmp = dest_dir.join(format!("{asset_name}.sha256.download"));
        download_file(&cs.url, cs.size, &cs_tmp, progress, sub_base, 0.0)?;
        let cs_raw = fs::read_to_string(&cs_tmp)
            .map_err(|e| format!("Reading checksum for {asset_name} failed: {e}"))?;
        let _ = fs::remove_file(&cs_tmp);
        let expected = parse_expected_sha256(&cs_raw, asset_name).ok_or_else(|| {
            format!("Checksum for `{asset_name}` is malformed — refusing to install.")
        })?;
        let sha = sha256_file(&tmp_path)?;
        if !sha.eq_ignore_ascii_case(&expected) {
            return Err(format!(
                "SHA-256 mismatch for {asset_name}: expected {expected}, got {sha} — refusing to install."
            ));
        }
        log_msg(progress, format!("Verified {asset_name} (sha256: {}…)", &sha[..10]));

        swap_file_safely(&tmp_path, &dest_path)?;
        set_step(progress, &format!("Installed {asset_name}"), sub_base + per_asset);
    }
    if comp == ComponentId::GHub {
        let stale_dll = dest_dir.join("WebView2Loader.dll");
        if stale_dll.exists() {
            let _ = fs::remove_file(&stale_dll);
            log_msg(progress, "Cleaned up legacy WebView2Loader.dll.");
        }
    }
    Ok(())
}

fn download_file(
    url: &str,
    expected_size: u64,
    tmp_path: &Path,
    progress: &Arc<Mutex<OpProgress>>,
    base_frac: f32,
    span_frac: f32,
) -> Result<(), String> {
    let mut cmd = Command::new(qualified_sys_bin("curl.exe"));
    cmd.args([
        "-fsSL",
        "--max-time",
        "180",
        "-H",
        "User-Agent: g-code-setup/0.4.10",
        "-o",
        &tmp_path.to_string_lossy(),
        url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed launching curl.exe: {e}"))?;

    let total = expected_size.max(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    if let Ok(mut p) = progress.lock() {
                        p.overall = (base_frac + span_frac).clamp(0.0, 1.0);
                    }
                    return Ok(());
                }
                let mut err = String::new();
                if let Some(mut se) = child.stderr.take() {
                    let _ = se.read_to_string(&mut err);
                }
                return Err(format!("Download failed: {}", err.trim()));
            }
            Ok(None) => {
                if let Ok(meta) = fs::metadata(tmp_path) {
                    let pct = (meta.len() as f32 / total as f32).clamp(0.0, 0.99);
                    if let Ok(mut p) = progress.lock() {
                        p.overall = (base_frac + span_frac * pct).clamp(0.0, 1.0);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            Err(e) => return Err(format!("Download wait failed: {e}")),
        }
    }
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("Open for hash failed: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("Read for hash failed: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Extracts the expected digest for `asset_name` from a downloaded checksum
/// file — `SHA256SUMS.txt`-style `HASH  name` lines, or a bare `.sha256` file.
fn parse_expected_sha256(raw: &str, asset_name: &str) -> Option<String> {
    let raw = raw.trim_start_matches('\u{feff}');
    for line in raw.lines() {
        let mut tokens = line.split_whitespace();
        let Some(digest) =
            tokens.find(|t| t.len() == 64 && t.chars().all(|c| c.is_ascii_hexdigit()))
        else {
            continue;
        };
        // `HASH  name` lines must name this asset; a bare digest has no name.
        if line.contains(asset_name) || tokens.next().is_none() {
            return Some(digest.to_ascii_lowercase());
        }
    }
    None
}

fn swap_file_safely(tmp: &Path, dest: &Path) -> Result<(), String> {
    // `.old`-rotation swap (matches the self-updater): never leave the machine
    // without a binary — dest is renamed aside before the new file moves in.
    let rotated = if dest.exists() {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let old = dest.with_file_name(format!(
            "{}.old.{}.{}",
            dest.file_name().unwrap_or_default().to_string_lossy(),
            std::process::id(),
            ms
        ));
        match fs::rename(dest, &old) {
            Ok(()) => Some(old),
            // Dest vanished mid-swap — treat it as absent and install fresh.
            Err(_) if !dest.exists() => None,
            Err(e) => {
                return Err(format!(
                    "File `{}` is locked and could not be rotated: {e}",
                    dest.display()
                ));
            }
        }
    } else {
        None
    };
    if let Err(e) = fs::rename(tmp, dest) {
        // Put the old binary back so a failed install is never destructive.
        if let Some(old) = &rotated {
            let _ = fs::rename(old, dest);
        }
        return Err(format!("Failed installing {}: {e}", dest.display()));
    }
    if let Some(old) = &rotated {
        // Best-effort cleanup; leftover `.old.*` files are swept next run.
        let _ = fs::remove_file(old);
    }
    Ok(())
}

fn sweep_old_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.contains(".old.") || name.ends_with(".download") {
            let _ = fs::remove_file(e.path());
        }
    }
}

fn exec_uninstall(plan: &InstallPlan, progress: &Arc<Mutex<OpProgress>>) -> Result<(), String> {
    ensure_install_base()?;
    set_step(progress, "Stopping running processes…", 0.15);
    stop_process("g-hub.exe");
    stop_process("g-code-browser.exe");
    stop_process("g-code.exe");

    set_step(progress, "Removing binaries & modules…", 0.45);
    let _ = fs::remove_dir_all(gcode_bin_dir().parent().unwrap_or(&gcode_bin_dir()));
    let _ = fs::remove_dir_all(ghub_dir());
    let _ = fs::remove_dir_all(browser_dir());
    log_msg(progress, "Removed g-code, G-HUB, and g-code-browser binaries.");

    set_step(progress, "Cleaning shortcuts & PATH…", 0.75);
    remove_desktop_shortcut("G-HUB.lnk");
    remove_desktop_shortcut("g-code.lnk");
    let _ = remove_dir_from_user_path(&gcode_bin_dir());
    unregister_browser_mcp();
    log_msg(progress, "Removed Desktop shortcuts and user PATH entry.");

    if plan.remove_user_data {
        set_step(progress, "Removing config, keys & chats…", 0.90);
        let _ = fs::remove_dir_all(roaming_config_dir());
        log_msg(progress, "Removed %APPDATA%\\g-code.");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows helpers: Process stop, PATH, OneDrive-safe Desktop shortcuts
// ---------------------------------------------------------------------------

/// Qualifies a Windows system binary to an absolute System32 path so
/// `CreateProcess` never searches the CWD — a bare name would let a planted
/// `<name>.exe` in the folder the wizard was started in execute instead.
/// Falls back to the bare file name (with a warning) when the path is missing.
fn qualified_sys_bin(rel: &str) -> String {
    let sys32 = std::env::var("SystemRoot")
        .map(|root| format!("{root}\\System32"))
        .unwrap_or_else(|_| "C:\\Windows\\System32".to_string());
    let candidate = format!("{sys32}\\{rel}");
    if Path::new(&candidate).is_file() {
        candidate
    } else {
        eprintln!("warning: `{candidate}` not found; falling back to bare `{rel}`");
        rel.rsplit('\\').next().unwrap_or(rel).to_string()
    }
}

fn stop_process(image_name: &str) {
    let mut cmd = Command::new(qualified_sys_bin("taskkill.exe"));
    cmd.args(["/IM", image_name, "/F", "/T"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let _ = cmd.status();
}

fn run_ps(script: &str) -> Result<(), String> {
    let mut cmd = Command::new(qualified_sys_bin(r"WindowsPowerShell\v1.0\powershell.exe"));
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().map_err(|e| format!("PowerShell failed: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn add_dir_to_user_path(dir: &Path) -> Result<(), String> {
    let dir_s = dir.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$d = '{dir_s}'; \
         $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true); \
         if ($null -eq $key) {{ Write-Error 'Could not open the user PATH registry key.'; exit 3 }}; \
         $p = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames); \
         $parts = $p -split ';' | Where-Object {{ $_ -ne '' }}; \
         if (-not ($parts | Where-Object {{ $_.TrimEnd('\\') -ieq $d.TrimEnd('\\') }})) {{ \
           $base = $p.TrimEnd(';'); \
           $new = if ($base -eq '') {{ $d }} else {{ \"$base;$d\" }}; \
           $key.SetValue('Path', $new, [Microsoft.Win32.RegistryValueKind]::ExpandString) \
         }}; \
         $key.Close()"
    );
    run_ps(&script)
}

fn remove_dir_from_user_path(dir: &Path) -> Result<(), String> {
    let dir_s = dir.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$d = '{dir_s}'.TrimEnd('\\'); \
         $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true); \
         if ($null -eq $key) {{ Write-Error 'Could not open the user PATH registry key.'; exit 3 }}; \
         $p = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames); \
         if ($p) {{ \
           $parts = $p -split ';' | Where-Object {{ $_ -ne '' -and $_.TrimEnd('\\') -ine $d }}; \
           $key.SetValue('Path', ($parts -join ';'), [Microsoft.Win32.RegistryValueKind]::ExpandString) \
         }}; \
         $key.Close()"
    );
    run_ps(&script)
}

fn user_home_dir() -> PathBuf {
    std::env::var("USERPROFILE")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn create_desktop_shortcut(link_name: &str, target: &Path, desc: &str) -> Result<(), String> {
    let tgt = target.to_string_lossy().replace('\'', "''");
    let work = user_home_dir().to_string_lossy().replace('\'', "''");
    let lnk = link_name.replace('\'', "''");
    let dsc = desc.replace('\'', "''");
    let script = format!(
        "$desk = [Environment]::GetFolderPath('Desktop'); \
         $ws = New-Object -ComObject WScript.Shell; \
         $sc = $ws.CreateShortcut((Join-Path $desk '{lnk}')); \
         $sc.TargetPath = '{tgt}'; \
         $sc.WorkingDirectory = '{work}'; \
         $sc.Description = '{dsc}'; \
         $sc.Save()"
    );
    run_ps(&script)
}

fn remove_desktop_shortcut(link_name: &str) {
    let lnk = link_name.replace('\'', "''");
    let script = format!(
        "$desk = [Environment]::GetFolderPath('Desktop'); \
         $p = Join-Path $desk '{lnk}'; \
         if (Test-Path $p) {{ Remove-Item $p -Force }}"
    );
    let _ = run_ps(&script);
}

/// True when the parsed config can host `[mcp.servers]`: the root is a table
/// and any pre-existing `mcp` / `mcp.servers` values are tables too.
fn mcp_shape_ok(doc: &toml::Value) -> bool {
    doc.as_table().is_some()
        && doc.get("mcp").map_or(true, |m| {
            m.as_table().is_some()
                && m.get("servers").map_or(true, |s| s.as_table().is_some())
        })
}

fn register_browser_mcp(exe: &Path) {
    let cfg_path = roaming_config_dir().join("config.toml");
    let raw = fs::read_to_string(&cfg_path).unwrap_or_default();
    let mut doc: toml::Value = raw.parse().unwrap_or_else(|_| toml::Value::Table(Default::default()));

    // A corrupt or scalar config (`mcp = "x"`) parses but is not table-shaped;
    // previously that panicked the worker thread. Back it up and register into
    // a fresh document instead.
    if !mcp_shape_ok(&doc) {
        let bak = roaming_config_dir().join("config.toml.bak");
        let _ = fs::remove_file(&bak);
        let _ = fs::rename(&cfg_path, &bak);
        doc = toml::Value::Table(Default::default());
    }

    let Some(root) = doc.as_table_mut() else { return };
    let Some(mcp) = root
        .entry("mcp")
        .or_insert_with(|| toml::Value::Table(Default::default()))
        .as_table_mut()
    else {
        return;
    };
    let Some(servers) = mcp
        .entry("servers")
        .or_insert_with(|| toml::Value::Table(Default::default()))
        .as_table_mut()
    else {
        return;
    };
    let mut entry = toml::map::Map::new();
    entry.insert("command".into(), toml::Value::String(exe.to_string_lossy().to_string()));
    entry.insert("args".into(), toml::Value::Array(vec![]));
    entry.insert("enabled".into(), toml::Value::Boolean(true));
    servers.insert("g-code-browser".into(), toml::Value::Table(entry));
    let _ = fs::create_dir_all(roaming_config_dir());
    if let Ok(serialized) = toml::to_string_pretty(&doc) {
        let _ = fs::write(&cfg_path, serialized);
    }
}

fn unregister_browser_mcp() {
    let cfg_path = roaming_config_dir().join("config.toml");
    let Ok(raw) = fs::read_to_string(&cfg_path) else {
        return;
    };
    let Ok(mut doc) = raw.parse::<toml::Value>() else {
        return;
    };
    if let Some(servers) = doc
        .get_mut("mcp")
        .and_then(|m| m.get_mut("servers"))
        .and_then(|s| s.as_table_mut())
    {
        servers.remove("g-code-browser");
        if let Ok(serialized) = toml::to_string_pretty(&doc) {
            let _ = fs::write(&cfg_path, serialized);
        }
    }
}

pub fn launch_gcode() {
    let exe = gcode_exe_path();
    if !exe.is_file() {
        return;
    }
    let home = user_home_dir();
    let home_s = home.to_string_lossy().to_string();
    let exe_s = exe.to_string_lossy().to_string();
    // Prefer Windows Terminal for truecolor + crisp Unicode rendering.
    // Qualified via WindowsApps so CreateProcess never searches the CWD.
    let wt = std::env::var("LOCALAPPDATA")
        .map(|la| format!("{la}\\Microsoft\\WindowsApps\\wt.exe"))
        .ok()
        .filter(|p| Path::new(p).is_file())
        .unwrap_or_else(|| "wt.exe".to_string());
    let wt_ok = Command::new(wt)
        .args(["-d", &home_s, &exe_s])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok();
    if !wt_ok {
        let _ = Command::new(qualified_sys_bin("cmd.exe"))
            .args(["/C", "start", "", "/D", &home_s, &exe_s])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}
