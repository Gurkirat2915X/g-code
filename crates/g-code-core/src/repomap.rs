//! Zero-dependency lightweight repository symbol map for system prompt context.

use std::fs;
use std::path::Path;

/// Maximum serialized bytes included in `<repo_map>`.
pub const MAX_REPO_MAP_BYTES: usize = 2048;
/// Maximum source files scanned so prompt construction stays fast on large repos.
const MAX_SCANNED_FILES: usize = 80;
/// Maximum directory depth walked when building the repo map.
const MAX_DEPTH: usize = 4;
/// Maximum symbols listed per file.
const MAX_SYMBOLS_PER_FILE: usize = 8;

/// Builds a compact, deterministic symbol outline of top source files in `root`.
/// Returns `None` if no supported source symbols are found.
pub fn build_repo_map(root: &Path, max_bytes: usize) -> Option<String> {
    if max_bytes == 0 || !root.is_dir() {
        return None;
    }

    let mut files = Vec::new();
    collect_source_files(root, root, 0, &mut files);
    if files.is_empty() {
        return None;
    }

    // Load contents once so we can weight by git-dirty state and cross-file references (arXiv:2606.22417).
    let dirty_files = read_dirty_files(root);
    let mut loaded: Vec<(String, String, String)> = Vec::with_capacity(files.len());
    for rel in files {
        let full = root.join(&rel);
        let Ok(content) = fs::read_to_string(&full) else {
            continue;
        };
        let ext = full
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        loaded.push((rel.replace('\\', "/"), ext, content));
    }
    if loaded.is_empty() {
        return None;
    }

    let mut ranked: Vec<(usize, String, String)> = Vec::with_capacity(loaded.len());
    for (idx, (rel, ext, content)) in loaded.iter().enumerate() {
        let symbols = extract_symbols_for_ext(content, ext, MAX_SYMBOLS_PER_FILE);
        if symbols.is_empty() {
            continue;
        }
        let stem = Path::new(rel)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let mut score = if dirty_files.iter().any(|d| rel.ends_with(d) || d == rel) {
            100usize
        } else {
            0usize
        };
        if stem.len() >= 3 && !matches!(stem, "mod" | "lib" | "main" | "index") {
            for (other_idx, (_, _, other_content)) in loaded.iter().enumerate() {
                if other_idx != idx && other_content.contains(stem) {
                    score += 10;
                }
            }
        }
        ranked.push((score, rel.clone(), symbols.join(", ")));
    }
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut out = String::new();
    for (_, rel, syms) in ranked {
        let line = format!("{rel}: {syms}\n");
        if out.len() + line.len() > max_bytes {
            break;
        }
        out.push_str(&line);
    }

    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn read_dirty_files(root: &Path) -> Vec<String> {
    let mut cmd = std::process::Command::new(crate::sysbin::resolve("git"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let Ok(output) = cmd
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain=v1"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let trimmed = line.get(3..)?.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.replace('\\', "/"))
            }
        })
        .collect()
}

/// Extracts top-level symbols with 1-based line numbers for a single file (also used by `lsp`).
pub fn extract_file_symbols(content: &str, ext: &str, max_symbols: usize) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (idx, raw) in content.lines().enumerate() {
        if out.len() >= max_symbols {
            break;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
            continue;
        }
        if let Some(sig) = match_symbol_line(trimmed, ext) {
            out.push((idx + 1, sig));
        }
    }
    out
}

fn extract_symbols_for_ext(content: &str, ext: &str, max_symbols: usize) -> Vec<String> {
    extract_file_symbols(content, ext, max_symbols)
        .into_iter()
        .map(|(_, sig)| sig)
        .collect()
}

fn match_symbol_line(trimmed: &str, ext: &str) -> Option<String> {
    match ext {
        "rs" => {
            let rest = trimmed
                .strip_prefix("pub(crate) ")
                .or_else(|| trimmed.strip_prefix("pub(super) "))
                .or_else(|| trimmed.strip_prefix("pub "))
                .unwrap_or(trimmed);
            let rest = rest
                .strip_prefix("async ")
                .or_else(|| rest.strip_prefix("unsafe "))
                .or_else(|| rest.strip_prefix("const "))
                .unwrap_or(rest);
            for kw in ["fn ", "struct ", "enum ", "trait ", "mod "] {
                if let Some(after) = rest.strip_prefix(kw) {
                    let name = take_ident(after)?;
                    if !name.is_empty() {
                        return Some(format!("{kw}{name}"));
                    }
                }
            }
            if let Some(after) = rest.strip_prefix("impl ") {
                let header = after
                    .split('{')
                    .next()
                    .unwrap_or(after)
                    .trim()
                    .chars()
                    .take(40)
                    .collect::<String>();
                if !header.is_empty() {
                    return Some(format!("impl {header}"));
                }
            }
            None
        }
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => {
            let rest = trimmed.strip_prefix("export ").unwrap_or(trimmed);
            let rest = rest.strip_prefix("default ").unwrap_or(rest);
            let rest = rest.strip_prefix("async ").unwrap_or(rest);
            for kw in ["function ", "class ", "interface ", "type "] {
                if let Some(after) = rest.strip_prefix(kw) {
                    let name = take_ident(after)?;
                    if !name.is_empty() {
                        return Some(format!("{kw}{name}"));
                    }
                }
            }
            None
        }
        "py" => {
            let rest = trimmed.strip_prefix("async ").unwrap_or(trimmed);
            for kw in ["def ", "class "] {
                if let Some(after) = rest.strip_prefix(kw) {
                    let name = take_ident(after)?;
                    if !name.is_empty() {
                        return Some(format!("{kw}{name}"));
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn take_ident(s: &str) -> Option<&str> {
    let trimmed = s.trim_start();
    let len = trimmed
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'$')
        .count();
    if len == 0 {
        None
    } else {
        Some(&trimmed[..len])
    }
}

fn collect_source_files(root: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
    if depth > MAX_DEPTH || out.len() >= MAX_SCANNED_FILES {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= MAX_SCANNED_FILES {
            break;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if path.is_dir() {
            if matches!(
                name_str.as_ref(),
                ".git" | "target" | "node_modules" | "dist" | "build" | ".next" | "__pycache__" | ".venv"
            ) {
                continue;
            }
            collect_source_files(root, &path, depth + 1, out);
        } else if is_supported_ext(&path) {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().into_owned());
            }
        }
    }
}

fn is_supported_ext(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn builds_bounded_repo_map_for_rs_ts_and_py() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("g_code_repomap_{nanos}"));
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::write(
            dir.join("src/lib.rs"),
            "pub struct Engine {}\npub async fn run_loop() {}\nimpl Engine {}\n",
        )
        .unwrap();
        fs::write(
            dir.join("src/app.ts"),
            "export interface Config {}\nexport function startApp() {}\n",
        )
        .unwrap();
        fs::write(dir.join("src/tool.py"), "class Runner:\n    pass\ndef main():\n    pass\n")
            .unwrap();
        fs::write(dir.join("target/ignored.rs"), "pub fn should_skip() {}\n").unwrap();

        let map = build_repo_map(&dir, MAX_REPO_MAP_BYTES).expect("repo map");
        assert!(map.contains("src/lib.rs"));
        assert!(map.contains("struct Engine"));
        assert!(map.contains("fn run_loop"));
        assert!(map.contains("src/app.ts"));
        assert!(map.contains("interface Config"));
        assert!(map.contains("src/tool.py"));
        assert!(map.contains("class Runner"));
        assert!(!map.contains("should_skip"));
        assert!(map.len() <= MAX_REPO_MAP_BYTES);

        let _ = fs::remove_dir_all(&dir);
    }
}
