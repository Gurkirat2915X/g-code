//! Download & install optional `g-space / modules` binaries from GitHub Releases.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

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
    let client = pool.client();
    let url = format!("https://api.github.com/repos/{repo_slug}/releases/latest");
    let resp = client
        .get(&url)
        .timeout(Duration::from_secs(15))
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

    let release: GithubRelease = resp
        .json()
        .await
        .map_err(|e| format!("Invalid GitHub release metadata: {e}"))?;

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
}
