//! Download & install optional `g-space / modules` binaries from GitHub Releases.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::openai_compat::HttpPool;
use crate::paths::AppPaths;
use crate::updater::DEFAULT_RELEASE_REPO;

/// Progress stage reported while installing a `g-module` from GitHub Releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GSpaceInstallStage {
    Connecting,
    Downloading {
        asset_name: String,
        size_bytes: u64,
    },
    Installing,
    EnablingMcp,
    Done {
        bin_path: PathBuf,
    },
    Failed(String),
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Metadata saved next to an installed `g-space` module binary for auto-updates.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GModuleManifest {
    pub module: String,
    pub tag: String,
    pub asset_name: String,
    pub size_bytes: u64,
}

/// Describes an available (or applied) update for an installed `g-space` module.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GModuleUpdateInfo {
    pub module: String,
    pub installed_tag: Option<String>,
    pub latest_tag: String,
    pub asset_name: String,
    pub size_bytes: u64,
}

/// Path to `<data_dir>/g-space/modules/<name>/manifest.json`.
pub fn gmodule_manifest_path(paths: &AppPaths, module_name: &str) -> PathBuf {
    paths.gspace_module_dir(module_name).join("manifest.json")
}

/// Loads the saved manifest for an installed module, if present and valid.
pub fn load_gmodule_manifest(paths: &AppPaths, module_name: &str) -> Option<GModuleManifest> {
    let raw = fs::read_to_string(gmodule_manifest_path(paths, module_name)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Persists the installed release tag and asset metadata next to the module binary.
pub fn save_gmodule_manifest(paths: &AppPaths, manifest: &GModuleManifest) -> Result<(), String> {
    let path = gmodule_manifest_path(paths, &manifest.module);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating module dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(manifest)
        .map_err(|e| format!("Failed serializing module manifest: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("Failed writing module manifest: {e}"))?;
    Ok(())
}

fn tag_needs_update(installed_tag: Option<&str>, latest_tag: &str) -> bool {
    let latest = latest_tag.trim().trim_start_matches('v');
    if latest.is_empty() {
        return false;
    }
    match installed_tag {
        Some(cur) => cur.trim().trim_start_matches('v') != latest,
        None => true,
    }
}

/// Fetches the latest GitHub Release metadata for `repo_slug`.
async fn fetch_latest_release(
    pool: &HttpPool,
    repo_slug: &str,
    timeout_secs: u64,
) -> Result<GithubRelease, String> {
    let client = pool.client();
    let url = format!("https://api.github.com/repos/{repo_slug}/releases/latest");
    let resp = client
        .get(&url)
        .timeout(Duration::from_secs(timeout_secs))
        .header("User-Agent", concat!("g-code/", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Could not reach GitHub: {e}"))?;

    if resp.status() == reqwest::StatusCode::FORBIDDEN
        || resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        return Err("GitHub API rate limit reached. Try again in a few minutes.".into());
    }
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(format!("No GitHub release found for `{repo_slug}`."));
    }
    if !resp.status().is_success() {
        return Err(format!(
            "GitHub returned HTTP {} for latest release.",
            resp.status()
        ));
    }

    resp.json()
        .await
        .map_err(|e| format!("Invalid GitHub release metadata: {e}"))
}

/// Checks installed `g-space` modules against the latest GitHub Release (single API call).
pub async fn check_gmodule_updates(
    pool: &HttpPool,
    paths: &AppPaths,
    module_names: &[&str],
    repo: Option<&str>,
) -> Result<Vec<GModuleUpdateInfo>, String> {
    let installed: Vec<&str> = module_names
        .iter()
        .copied()
        .filter(|name| paths.gspace_module_bin(name).exists())
        .collect();
    if installed.is_empty() {
        return Ok(Vec::new());
    }

    let repo_slug = repo
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_RELEASE_REPO);
    let release = fetch_latest_release(pool, repo_slug, 10).await?;

    let mut updates = Vec::new();
    for name in installed {
        let Some(asset) = pick_module_asset(&release.assets, name) else {
            continue;
        };
        let manifest = load_gmodule_manifest(paths, name);
        let installed_tag = manifest.as_ref().map(|m| m.tag.clone());
        if tag_needs_update(installed_tag.as_deref(), &release.tag_name) {
            updates.push(GModuleUpdateInfo {
                module: name.to_string(),
                installed_tag,
                latest_tag: release.tag_name.clone(),
                asset_name: asset.name.clone(),
                size_bytes: asset.size,
            });
        }
    }
    Ok(updates)
}

/// Downloads and atomically installs updates for all outdated installed `g-space` modules.
/// Returns the list of modules that were updated.
pub async fn auto_update_installed_gmodules(
    pool: &HttpPool,
    paths: &AppPaths,
    module_names: &[&str],
    repo: Option<&str>,
) -> Result<Vec<GModuleUpdateInfo>, String> {
    let updates = check_gmodule_updates(pool, paths, module_names, repo).await?;
    let mut applied = Vec::new();
    for upd in updates {
        if install_gmodule_from_github(pool, paths, &upd.module, repo, |_| {})
            .await
            .is_ok()
        {
            applied.push(upd);
        }
    }
    Ok(applied)
}

/// Candidate GitHub Release asset filenames for `module_name` on the current platform.
pub fn expected_gmodule_asset_names(module_name: &str) -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        vec![
            format!("{module_name}.exe"),
            format!("{module_name}-windows-x86_64.exe"),
            format!("{module_name}-windows-amd64.exe"),
            format!("{module_name}-x86_64-pc-windows-msvc.exe"),
        ]
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        vec![
            format!("{module_name}-macos-arm64"),
            format!("{module_name}-darwin-arm64"),
            format!("{module_name}-aarch64-apple-darwin"),
            module_name.to_string(),
        ]
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        vec![
            format!("{module_name}-macos-x86_64"),
            format!("{module_name}-darwin-amd64"),
            format!("{module_name}-x86_64-apple-darwin"),
            module_name.to_string(),
        ]
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        vec![
            format!("{module_name}-linux-x86_64"),
            format!("{module_name}-linux-amd64"),
            format!("{module_name}-x86_64-unknown-linux-gnu"),
            module_name.to_string(),
        ]
    }
}

/// Finds the matching release asset for `module_name` on the current OS/arch.
fn pick_module_asset<'a>(
    assets: &'a [GithubAsset],
    module_name: &str,
) -> Option<&'a GithubAsset> {
    let candidates = expected_gmodule_asset_names(module_name);
    for candidate in &candidates {
        if let Some(found) = assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(candidate))
        {
            return Some(found);
        }
    }
    None
}

/// Downloads `module_name` from the latest GitHub Release into `<data_dir>/g-space/modules/<name>/<name>[.exe]`.
pub async fn install_gmodule_from_github(
    pool: &HttpPool,
    paths: &AppPaths,
    module_name: &str,
    repo: Option<&str>,
    mut on_stage: impl FnMut(GSpaceInstallStage) + Send,
) -> Result<PathBuf, String> {
    let repo_slug = repo
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_RELEASE_REPO);

    on_stage(GSpaceInstallStage::Connecting);
    let release = fetch_latest_release(pool, repo_slug, 15).await?;
    let client = pool.client();

    let asset = pick_module_asset(&release.assets, module_name).ok_or_else(|| {
        format!(
            "`{module_name}` binary is not attached to release {} yet.",
            release.tag_name
        )
    })?;

    on_stage(GSpaceInstallStage::Downloading {
        asset_name: asset.name.clone(),
        size_bytes: asset.size,
    });

    let dl_resp = client
        .get(&asset.browser_download_url)
        .timeout(Duration::from_secs(120))
        .header("User-Agent", concat!("g-code/", env!("CARGO_PKG_VERSION")))
        .send()
        .await
        .map_err(|e| format!("Download failed: {e}"))?;

    if !dl_resp.status().is_success() {
        return Err(format!(
            "Failed downloading `{}` (HTTP {}).",
            asset.name,
            dl_resp.status()
        ));
    }

    let bytes = dl_resp
        .bytes()
        .await
        .map_err(|e| format!("Failed reading download stream: {e}"))?;

    if bytes.is_empty() {
        return Err(format!("Downloaded `{}` was empty (0 bytes).", asset.name));
    }
    if bytes.len() > 200 * 1024 * 1024 {
        return Err(format!(
            "Downloaded `{}` exceeded 200 MB safety limit.",
            asset.name
        ));
    }

    on_stage(GSpaceInstallStage::Installing);
    let dest = paths.gspace_module_bin(module_name);
    let dir = paths.gspace_module_dir(module_name);
    let data_dir = paths.gspace_module_data_dir(module_name);
    fs::create_dir_all(&dir).map_err(|e| format!("Failed creating module dir: {e}"))?;
    fs::create_dir_all(&data_dir).map_err(|e| format!("Failed creating module data dir: {e}"))?;

    write_binary_atomic(&dest, &bytes)?;

    // On Windows (MinGW Tauri builds), `g-hub.exe` dynamically loads `WebView2Loader.dll`
    // from its own directory — fetch it from the same release if attached.
    #[cfg(target_os = "windows")]
    if module_name.eq_ignore_ascii_case("g-hub")
        && let Some(dll_asset) = release
            .assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("WebView2Loader.dll"))
        && let Ok(dll_resp) = client
            .get(&dll_asset.browser_download_url)
            .timeout(Duration::from_secs(60))
            .header("User-Agent", concat!("g-code/", env!("CARGO_PKG_VERSION")))
            .send()
            .await
        && dll_resp.status().is_success()
        && let Ok(dll_bytes) = dll_resp.bytes().await
        && !dll_bytes.is_empty()
    {
        let dll_dest = dir.join("WebView2Loader.dll");
        let _ = write_binary_atomic(&dll_dest, &dll_bytes);
    }

    let _ = save_gmodule_manifest(
        paths,
        &GModuleManifest {
            module: module_name.to_string(),
            tag: release.tag_name,
            asset_name: asset.name.clone(),
            size_bytes: bytes.len() as u64,
        },
    );
    Ok(dest)
}

fn write_binary_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = dest.with_extension("tmp");
    if let Err(e) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Failed writing temp file: {e}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o755);
        if let Err(e) = fs::set_permissions(&tmp, perms) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("Failed setting executable permission: {e}"));
        }
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Failed installing binary: {e}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_expected_platform_asset() {
        let assets = vec![
            GithubAsset {
                name: "g-code.exe".into(),
                browser_download_url: "https://example.com/g-code.exe".into(),
                size: 100,
            },
            GithubAsset {
                name: expected_gmodule_asset_names("g-code-browser")[0].clone(),
                browser_download_url: "https://example.com/g-code-browser".into(),
                size: 200,
            },
        ];
        let picked = pick_module_asset(&assets, "g-code-browser").expect("should match");
        assert!(picked.name.contains("g-code-browser"));
    }

    #[test]
    fn tag_comparison_normalizes_leading_v() {
        assert!(!tag_needs_update(Some("v0.4.2"), "v0.4.2"));
        assert!(!tag_needs_update(Some("0.4.2"), "v0.4.2"));
        assert!(tag_needs_update(Some("v0.4.1"), "v0.4.2"));
        assert!(tag_needs_update(None, "v0.4.2"));
    }
}
