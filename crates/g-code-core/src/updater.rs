//! GitHub Release checker, semantic version comparison, and SHA-256 verified binary downloader.

use std::cmp::Ordering;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::installer::exe_filename;
use crate::openai_compat::HttpPool;

/// Upstream GitHub repository slug (`owner/name`) checked for new releases.
pub const DEFAULT_RELEASE_REPO: &str = "Gurkirat2915X/g-code";

/// Parsed `MAJOR.MINOR.PATCH[-pre]` semantic version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    /// Parses tags like `"v0.1.2"`, `"0.1.2"`, or `"v0.2.0-rc.1"`.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let no_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let no_build = no_v.split('+').next().unwrap_or(no_v);
        let (core, pre) = match no_build.split_once('-') {
            Some((c, p)) if !p.trim().is_empty() => (c, Some(p.trim().to_string())),
            _ => (no_build, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut ai = a.split('.');
    let mut bi = b.split('.');
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Returns `true` when `remote_tag` parses cleanly and is strictly greater than `current_version`.
pub fn is_newer_version(remote_tag: &str, current_version: &str) -> bool {
    match (SemVer::parse(remote_tag), SemVer::parse(current_version)) {
        (Some(remote), Some(current)) => remote > current,
        _ => false,
    }
}

/// Metadata & download URLs for an eligible GitHub Release asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: SemVer,
    pub html_url: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub sha256_url: Option<String>,
    pub name: String,
    pub body: String,
}

/// Persisted release notes displayed once on startup after updating or via `/whatsnew`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PendingReleaseNotes {
    pub from_version: String,
    pub to_version: String,
    pub tag_name: String,
    pub title: String,
    pub body: String,
    pub html_url: String,
    pub installed_at_secs: u64,
}

/// Outcome of querying GitHub Releases for a newer version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckResult {
    UpToDate,
    UpdateAvailable(ReleaseInfo),
}

#[derive(Debug, Deserialize)]
struct GithubReleaseDto {
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GithubAssetDto>,
}

#[derive(Debug, Deserialize)]
struct GithubAssetDto {
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Parses GitHub `/releases/latest` JSON and selects the binary matching `expected_asset`.
pub fn parse_github_release_json(
    body: &str,
    expected_asset: &str,
) -> Result<Option<ReleaseInfo>, String> {
    let dto: GithubReleaseDto =
        serde_json::from_str(body).map_err(|e| format!("invalid GitHub release JSON: {e}"))?;
    if dto.draft || dto.prerelease {
        return Ok(None);
    }
    let Some(version) = SemVer::parse(&dto.tag_name) else {
        return Ok(None);
    };
    let Some(bin_asset) = dto.assets.iter().find(|a| {
        a.name.eq_ignore_ascii_case(expected_asset) && !a.browser_download_url.is_empty()
    }) else {
        return Ok(None);
    };

    let expected_sha = format!("{expected_asset}.sha256");
    let sha256_url = dto
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(&expected_sha) && !a.browser_download_url.is_empty())
        .map(|a| a.browser_download_url.clone());

    Ok(Some(ReleaseInfo {
        tag_name: dto.tag_name,
        version,
        html_url: dto.html_url,
        asset_name: bin_asset.name.clone(),
        asset_url: bin_asset.browser_download_url.clone(),
        asset_size: bin_asset.size,
        sha256_url,
        name: dto.name,
        body: dto.body,
    }))
}

/// Writes `pending_path` (shown once on next TUI launch) and `last_path` (`/whatsnew`).
pub fn save_release_notes_after_update(
    pending_path: &Path,
    last_path: &Path,
    from_version: &str,
    release: &ReleaseInfo,
) -> Result<(), String> {
    let title = if release.name.trim().is_empty() {
        format!("g-code {}", release.tag_name)
    } else {
        release.name.trim().to_string()
    };
    let body = if release.body.trim().is_empty() {
        format!("Updated cleanly to {}.", release.tag_name)
    } else {
        release.body.trim().to_string()
    };
    let notes = PendingReleaseNotes {
        from_version: from_version.trim_start_matches('v').to_string(),
        to_version: release.tag_name.trim_start_matches('v').to_string(),
        tag_name: release.tag_name.clone(),
        title,
        body,
        html_url: release.html_url.clone(),
        installed_at_secs: crate::storage::unix_now_secs(),
    };
    let json = serde_json::to_string_pretty(&notes).map_err(|e| e.to_string())?;
    for path in [pending_path, last_path] {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(path, &json).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Reads and consumes one-time post-update release notes from `pending_path`.
pub fn take_pending_release_notes(pending_path: &Path) -> Option<PendingReleaseNotes> {
    let raw = fs::read_to_string(pending_path).ok()?;
    let parsed = serde_json::from_str::<PendingReleaseNotes>(&raw).ok();
    let _ = fs::remove_file(pending_path);
    parsed
}

/// Reads the most recently installed release notes (`last_release_notes.json`) for `/whatsnew`.
pub fn load_last_release_notes(last_path: &Path) -> Option<PendingReleaseNotes> {
    let raw = fs::read_to_string(last_path).ok()?;
    serde_json::from_str::<PendingReleaseNotes>(&raw).ok()
}

/// Queries GitHub Releases (`releases/latest`) and compares against `current_version`.
pub async fn check_for_update(
    pool: &HttpPool,
    repo: &str,
    current_version: &str,
) -> Result<UpdateCheckResult, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let resp = pool
        .client()
        .get(&url)
        .timeout(Duration::from_secs(8))
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", format!("g-code/{current_version}"))
        .send()
        .await
        .map_err(|e| format!("update check request failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("GitHub API returned HTTP {}", resp.status()));
    }

    let body = resp
        .text()
        .await
        .map_err(|e| format!("failed reading update response: {e}"))?;

    let Some(info) = parse_github_release_json(&body, exe_filename())? else {
        return Ok(UpdateCheckResult::UpToDate);
    };

    let Some(current) = SemVer::parse(current_version) else {
        return Ok(UpdateCheckResult::UpToDate);
    };

    if info.version > current {
        Ok(UpdateCheckResult::UpdateAvailable(info))
    } else {
        Ok(UpdateCheckResult::UpToDate)
    }
}

/// Extracts a 64-character lowercase SHA-256 hex digest from a `.sha256` checksum line.
pub fn parse_sha256_digest(contents: &str) -> Option<String> {
    let token = contents.split_whitespace().next()?.trim();
    if token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(token.to_ascii_lowercase())
    } else {
        None
    }
}

/// Verifies `bytes` against an optional expected SHA-256 hex string.
pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    let expected = parse_sha256_digest(expected_hex)
        .ok_or_else(|| "invalid SHA-256 checksum format in release".to_string())?;
    let actual = format!("{:x}", Sha256::digest(bytes));
    if actual != expected {
        return Err(format!(
            "checksum mismatch (expected {expected}, got {actual})"
        ));
    }
    Ok(())
}

/// Hard cap for streamed release-asset downloads (guards against hijacked/corrupted assets).
pub(crate) const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;

/// Downloads `release.asset_url` to `dest_path` by streaming to a temp sibling with a hard
/// size cap, verifying SHA-256 against the release's `.sha256` asset. A release without a
/// `.sha256` asset fails explicitly — unverified binaries are never installed.
pub async fn download_and_verify_release(
    pool: &HttpPool,
    release: &ReleaseInfo,
    dest_path: &Path,
    current_version: &str,
) -> Result<(), String> {
    // A missing `.sha256` asset means the binary cannot be verified — refuse to install it.
    let Some(sha_url) = release.sha256_url.as_deref() else {
        return Err(format!(
            "release `{}` lacks a `{}.sha256` checksum asset; refusing to install an unverified binary",
            release.tag_name, release.asset_name
        ));
    };

    let mut bin_resp = pool
        .client()
        .get(&release.asset_url)
        .timeout(Duration::from_secs(120))
        .header("User-Agent", format!("g-code/{current_version}"))
        .send()
        .await
        .map_err(|e| format!("download failed: {e}"))?;

    if !bin_resp.status().is_success() {
        return Err(format!("binary download HTTP {}", bin_resp.status()));
    }

    let sha_resp = pool
        .client()
        .get(sha_url)
        .timeout(Duration::from_secs(15))
        .header("User-Agent", format!("g-code/{current_version}"))
        .send()
        .await
        .map_err(|e| format!("checksum download failed: {e}"))?;
    if !sha_resp.status().is_success() {
        return Err(format!("checksum download HTTP {}", sha_resp.status()));
    }
    let sha_text = sha_resp
        .text()
        .await
        .map_err(|e| format!("failed reading checksum file: {e}"))?;
    let expected = parse_sha256_digest(&sha_text)
        .ok_or_else(|| "invalid SHA-256 checksum format in release".to_string())?;

    let tmp_path = temp_sibling(dest_path, ".part");
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }

    // Stream to the temp file (never buffer the whole asset in memory) while hashing.
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut overflowed = false;
    let mut stream_error: Option<String> = None;
    {
        let mut file = match fs::File::create(&tmp_path) {
            Ok(f) => f,
            Err(e) => return Err(format!("failed creating temp file: {e}")),
        };
        loop {
            let chunk = match bin_resp.chunk().await {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(e) => {
                    stream_error = Some(format!("failed reading downloaded binary: {e}"));
                    break;
                }
            };
            total += chunk.len() as u64;
            if total > MAX_DOWNLOAD_BYTES {
                overflowed = true;
                break;
            }
            hasher.update(&chunk);
            if let Err(e) = file.write_all(&chunk) {
                stream_error = Some(format!("failed writing downloaded binary: {e}"));
                break;
            }
        }
        if stream_error.is_none()
            && let Err(e) = file.flush()
        {
            stream_error = Some(format!("failed flushing downloaded binary: {e}"));
        }
    } // file dropped here so the rename below never races an open handle
    if let Some(err) = stream_error {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    let hash = hasher.finalize();
    if overflowed {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "downloaded release binary exceeded {} MiB safety limit",
            MAX_DOWNLOAD_BYTES / (1024 * 1024)
        ));
    }
    if total == 0 {
        let _ = fs::remove_file(&tmp_path);
        return Err("downloaded release binary was empty".into());
    }
    if release.asset_size > 0 && total != release.asset_size {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "downloaded size mismatch (got {total} bytes, expected {})",
            release.asset_size
        ));
    }

    let actual = format!("{hash:x}");
    if actual != expected {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "checksum mismatch (expected {expected}, got {actual})"
        ));
    }

    // Atomic-ish install: rename over dest (remove first on Windows, where rename-over fails).
    if fs::rename(&tmp_path, dest_path).is_err() {
        let _ = fs::remove_file(dest_path);
        if let Err(e) = fs::rename(&tmp_path, dest_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("write failed: {e}"));
        }
    }
    Ok(())
}

/// Appends `suffix` to `path`'s file name, keeping the result a sibling in the same directory.
fn temp_sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_prereleases() {
        assert!(is_newer_version("v0.1.2", "0.1.1"));
        assert!(is_newer_version("0.2.0", "0.1.9"));
        assert!(is_newer_version("v0.2.0", "0.2.0-rc.1"));
        assert!(!is_newer_version("v0.1.1", "0.1.1"));
        assert!(!is_newer_version("v0.1.0", "0.1.1"));
        assert!(!is_newer_version("v0.2.0-rc.1", "0.2.0"));
    }

    #[test]
    fn parses_github_release_payload_and_selects_platform_asset() {
        let payload = format!(
            r###"{{
                "tag_name": "v0.1.2",
                "name": "v0.1.2 Bug Fixes",
                "body": "## Highlights\n- Faster rendering\n- Image support",
                "draft": false,
                "prerelease": false,
                "html_url": "https://github.com/Gurkirat2915X/g-code/releases/tag/v0.1.2",
                "assets": [
                    {{
                        "name": "{bin}",
                        "browser_download_url": "https://example.invalid/{bin}",
                        "size": 6200000
                    }},
                    {{
                        "name": "{bin}.sha256",
                        "browser_download_url": "https://example.invalid/{bin}.sha256",
                        "size": 77
                    }}
                ]
            }}"###,
            bin = exe_filename()
        );

        let info = parse_github_release_json(&payload, exe_filename())
            .unwrap()
            .unwrap();
        assert_eq!(info.tag_name, "v0.1.2");
        assert_eq!(info.name, "v0.1.2 Bug Fixes");
        assert!(info.body.contains("Image support"));
        assert_eq!(info.version, SemVer::parse("0.1.2").unwrap());
        assert_eq!(info.asset_name, exe_filename());
        assert!(info.sha256_url.is_some());

        let dir = std::env::temp_dir().join(format!("g_code_relnotes_{}", std::process::id()));
        let pending = dir.join("pending.json");
        let last = dir.join("last.json");
        save_release_notes_after_update(&pending, &last, "0.1.1", &info).unwrap();
        let taken = take_pending_release_notes(&pending).unwrap();
        assert_eq!(taken.tag_name, "v0.1.2");
        assert_eq!(taken.from_version, "0.1.1");
        assert!(take_pending_release_notes(&pending).is_none());
        assert_eq!(load_last_release_notes(&last).unwrap().title, "v0.1.2 Bug Fixes");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha256_verification_accepts_valid_and_rejects_tampered_bytes() {
        let data = b"g-code test binary bytes";
        let expected = format!("{:x} *g-code.exe\n", Sha256::digest(data));
        assert!(verify_sha256(data, &expected).is_ok());
        assert!(verify_sha256(b"tampered", &expected).is_err());
    }
}
