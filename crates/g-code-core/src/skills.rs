//! Local & global Agent Skills discovery (`SKILL.md` frontmatter + progressive disclosure).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Maximum bytes returned by `load_skill` when reading a `SKILL.md` instruction file.
pub const MAX_SKILL_BYTES: usize = 64 * 1024;

/// Origin tier of a discovered skill (workspace skills override global user skills).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SkillScope {
    Workspace,
    Global,
}

impl SkillScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Workspace => "project",
            Self::Global => "global",
        }
    }
}

/// Metadata parsed from a `SKILL.md` file without loading its full prompt body eagerly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
    pub scope: SkillScope,
    pub source_kind: &'static str,
    pub skill_file: PathBuf,
    pub base_dir: PathBuf,
    pub license: Option<String>,
    pub compatibility: Option<String>,
    pub allowed_tools: Vec<String>,
}

/// Discovered skill registry sorted deterministically with workspace-over-global precedence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillCatalog {
    pub entries: Vec<SkillEntry>,
}

impl SkillCatalog {
    /// Discovers skills across standard local (`.g-code`, `.agents`, `.claude`) and global roots.
    pub fn discover(cwd: &Path, global_g_code_skills_dir: Option<&Path>) -> Self {
        let mut roots: Vec<(SkillScope, &'static str, PathBuf)> = vec![
            (SkillScope::Workspace, ".g-code", cwd.join(".g-code").join("skills")),
            (SkillScope::Workspace, ".agents", cwd.join(".agents").join("skills")),
            (SkillScope::Workspace, ".claude", cwd.join(".claude").join("skills")),
        ];
        if let Some(dir) = global_g_code_skills_dir {
            roots.push((SkillScope::Global, ".g-code", dir.to_path_buf()));
        }
        if let Some(home) = home_dir_fallback() {
            roots.push((SkillScope::Global, ".agents", home.join(".agents").join("skills")));
            roots.push((SkillScope::Global, ".claude", home.join(".claude").join("skills")));
        }
        Self::discover_from_roots(&roots)
    }

    /// Discovers skills from an explicit priority-ordered list of `(scope, label, directory)` roots.
    pub fn discover_from_roots(roots: &[(SkillScope, &'static str, PathBuf)]) -> Self {
        let mut entries = Vec::new();
        let mut seen_names: HashSet<String> = HashSet::new();

        for (scope, source_kind, root) in roots {
            let Ok(rd) = fs::read_dir(root) else {
                continue;
            };
            let mut subdirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();

            for dir in subdirs {
                let skill_file = dir.join("SKILL.md");
                if !skill_file.is_file() {
                    continue;
                }
                let Ok(raw) = fs::read_to_string(&skill_file) else {
                    continue;
                };
                let fallback_name = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("skill")
                    .to_string();
                let parsed = parse_skill_metadata(
                    &raw,
                    &fallback_name,
                    *scope,
                    source_kind,
                    skill_file,
                    dir,
                );
                let key = parsed.name.to_ascii_lowercase();
                if seen_names.insert(key) {
                    entries.push(parsed);
                }
            }
        }

        entries.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        Self { entries }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn find(&self, name: &str) -> Option<&SkillEntry> {
        let needle = name.trim().trim_start_matches('/').to_ascii_lowercase();
        if needle.is_empty() {
            return None;
        }
        self.entries
            .iter()
            .find(|e| e.name.to_ascii_lowercase() == needle)
    }

    /// Returns a compact `<available_skills>` summary (~30 tokens per skill) for the system prompt.
    pub fn format_system_prompt_xml(&self) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let mut lines = vec![
            "<available_skills>".to_string(),
            "Call `load_skill` with a skill name to read its full SKILL.md instructions before executing a matching workflow:".to_string(),
        ];
        for entry in &self.entries {
            let desc = compact_single_line(&entry.description, 140);
            lines.push(format!(
                "- `{}` [{} · {}]: {}",
                entry.name,
                entry.scope.label(),
                entry.source_kind,
                desc
            ));
        }
        lines.push("</available_skills>".to_string());
        Some(lines.join("\n"))
    }

    /// Loads the verified `SKILL.md` file for `name`, capped at `MAX_SKILL_BYTES`.
    pub fn read_skill_body(&self, name: &str) -> Result<(SkillEntry, String), String> {
        let Some(entry) = self.find(name).cloned() else {
            let available: Vec<&str> = self.entries.iter().map(|e| e.name.as_str()).collect();
            return Err(if available.is_empty() {
                format!("No skill named `{name}` is available (no local or global skills found).")
            } else {
                format!(
                    "Unknown skill `{name}`. Available skills: {}",
                    available.join(", ")
                )
            });
        };

        let raw = fs::read_to_string(&entry.skill_file)
            .map_err(|e| format!("Failed reading {}: {e}", entry.skill_file.display()))?;
        let (_, body) = split_frontmatter(&raw);
        let body = body.trim();
        let clipped = clip_utf8_bytes(body, MAX_SKILL_BYTES);
        let formatted = format!(
            "# Skill: {} ({} · {})\nBase directory: {}\n\n{}",
            entry.name,
            entry.scope.label(),
            entry.source_kind,
            entry.base_dir.display(),
            clipped
        );
        Ok((entry, formatted))
    }
}

fn home_dir_fallback() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn compact_single_line(text: &str, max_chars: usize) -> String {
    let single = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = single.chars().count();
    if count <= max_chars {
        single
    } else {
        let head: String = single.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn clip_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n\n... [skill content truncated to {} bytes]",
        text[..end].trim_end(),
        max_bytes
    )
}

fn split_frontmatter(raw: &str) -> (Option<&str>, &str) {
    let normalized = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let trimmed_start = normalized.trim_start_matches(['\r', '\n']);
    let after_open = if let Some(rest) = trimmed_start.strip_prefix("---\r\n") {
        rest
    } else if let Some(rest) = trimmed_start.strip_prefix("---\n") {
        rest
    } else {
        return (None, raw);
    };

    if let Some(pos) = after_open.find("\n---") {
        let fm = &after_open[..pos];
        let after_marker = &after_open[pos + 4..];
        let body = after_marker
            .strip_prefix("\r\n")
            .or_else(|| after_marker.strip_prefix('\n'))
            .unwrap_or(after_marker);
        (Some(fm.trim_end_matches('\r')), body)
    } else {
        (None, raw)
    }
}

fn strip_quotes(s: &str) -> String {
    let t = s.trim();
    if ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
        && t.len() >= 2
    {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn parse_skill_metadata(
    raw: &str,
    fallback_name: &str,
    scope: SkillScope,
    source_kind: &'static str,
    skill_file: PathBuf,
    base_dir: PathBuf,
) -> SkillEntry {
    let (frontmatter, body) = split_frontmatter(raw);
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut license: Option<String> = None;
    let mut compatibility: Option<String> = None;
    let mut allowed_tools: Vec<String> = Vec::new();
    let mut in_allowed_list = false;

    if let Some(fm) = frontmatter {
        for line in fm.lines() {
            let clean = line.trim_end_matches('\r');
            if in_allowed_list {
                let t = clean.trim();
                if let Some(item) = t.strip_prefix("- ") {
                    let v = strip_quotes(item);
                    if !v.is_empty() {
                        allowed_tools.push(v);
                    }
                    continue;
                }
                if t.is_empty() {
                    continue;
                }
                in_allowed_list = false;
            }

            let Some((k, v)) = clean.split_once(':') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = strip_quotes(v);
            match key.as_str() {
                "name" if !val.is_empty() => name = Some(val),
                "description" if !val.is_empty() => description = Some(val),
                "license" if !val.is_empty() => license = Some(val),
                "compatibility" if !val.is_empty() => compatibility = Some(val),
                "allowed-tools" | "allowed_tools" => {
                    if val.is_empty() {
                        in_allowed_list = true;
                    } else if val.starts_with('[') && val.ends_with(']') {
                        for item in val[1..val.len() - 1].split(',') {
                            let clean_item = strip_quotes(item);
                            if !clean_item.is_empty() {
                                allowed_tools.push(clean_item);
                            }
                        }
                    } else {
                        for item in val.split(|c: char| c == ',' || c.is_whitespace()) {
                            let clean_item = strip_quotes(item);
                            if !clean_item.is_empty() {
                                allowed_tools.push(clean_item);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let description = description.unwrap_or_else(|| {
        body.lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .unwrap_or("No description provided.")
            .to_string()
    });

    SkillEntry {
        name: name.unwrap_or_else(|| fallback_name.to_string()),
        description,
        scope,
        source_kind,
        skill_file,
        base_dir,
        license,
        compatibility,
        allowed_tools,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn workspace_skill_overrides_global_with_priority_order() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("g_code_skills_{nanos}"));
        let local_g = root.join("local_gcode");
        let local_c = root.join("local_claude");
        let global_a = root.join("global_agents");

        fs::create_dir_all(local_g.join("deploy")).unwrap();
        fs::create_dir_all(local_c.join("deploy")).unwrap();
        fs::create_dir_all(global_a.join("deploy")).unwrap();
        fs::create_dir_all(global_a.join("review")).unwrap();

        fs::write(
            local_g.join("deploy").join("SKILL.md"),
            "---\nname: deploy\ndescription: Local g-code deploy steps\nallowed-tools: [read_file, run_command]\n---\nRun local deploy.\n",
        )
        .unwrap();
        fs::write(
            local_c.join("deploy").join("SKILL.md"),
            "---\nname: deploy\ndescription: Claude override\n---\nIgnored.\n",
        )
        .unwrap();
        fs::write(
            global_a.join("review").join("SKILL.md"),
            "---\nname: review\ndescription: Thorough PR review checklist\n---\nInspect diff carefully.\n",
        )
        .unwrap();

        let catalog = SkillCatalog::discover_from_roots(&[
            (SkillScope::Workspace, ".g-code", local_g),
            (SkillScope::Workspace, ".claude", local_c),
            (SkillScope::Global, ".agents", global_a),
        ]);

        assert_eq!(catalog.entries.len(), 2);
        let deploy = catalog.find("deploy").expect("deploy found");
        assert_eq!(deploy.scope, SkillScope::Workspace);
        assert_eq!(deploy.source_kind, ".g-code");
        assert_eq!(deploy.allowed_tools, vec!["read_file", "run_command"]);

        let xml = catalog.format_system_prompt_xml().unwrap();
        assert!(xml.contains("Local g-code deploy steps"));
        assert!(xml.contains("Thorough PR review checklist"));
        assert!(!xml.contains("Run local deploy."));

        let (_, body) = catalog.read_skill_body("deploy").unwrap();
        assert!(body.contains("Run local deploy."));

        let _ = fs::remove_dir_all(&root);
    }
}
