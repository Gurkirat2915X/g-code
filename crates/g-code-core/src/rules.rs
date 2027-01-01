//! Event-driven path-glob rule injection from `.g-code/rules/*.md`.

use std::fs;
use std::path::Path;

/// One parsed conditional rule file with optional `globs:` frontmatter list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathRule {
    pub source: String,
    pub globs: Vec<String>,
    pub body: String,
}

/// Loads `.g-code/rules/*.md` files from the workspace.
pub fn load_path_rules(cwd: &Path) -> Vec<PathRule> {
    let dir = cwd.join(".g-code").join("rules");
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut rules = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let source = entry.file_name().to_string_lossy().into_owned();
        if let Some(rule) = parse_rule_file(source, &raw) {
            rules.push(rule);
        }
    }
    rules.sort_by(|a, b| a.source.cmp(&b.source));
    rules
}

/// Returns rules whose globs match `rel_path` (slash-normalized).
pub fn matching_rules<'a>(rules: &'a [PathRule], rel_path: &str) -> Vec<&'a PathRule> {
    let norm = rel_path.replace('\\', "/");
    rules
        .iter()
        .filter(|r| {
            r.globs
                .iter()
                .any(|g| crate::policy::glob_match_rule(g, &norm))
        })
        .collect()
}

fn parse_rule_file(source: String, raw: &str) -> Option<PathRule> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("---")
        && let Some(end) = rest.find("---")
    {
        let front = &rest[..end];
        let body = rest[end + 3..].trim();
        let mut globs = Vec::new();
        // Accept both `globs: [a, b]` and the common multi-line dashed list form
        // (`globs:\n  - a\n  - b`).
        let mut in_globs_list = false;
        for line in front.lines() {
            let l = line.trim();
            if let Some(val) = l.strip_prefix("globs:") {
                let inner = val.trim().trim_matches(['[', ']']);
                for part in inner.split(',') {
                    push_glob(part, &mut globs);
                }
                in_globs_list = inner.is_empty();
            } else if in_globs_list {
                if let Some(item) = l.strip_prefix('-') {
                    push_glob(item, &mut globs);
                } else if !l.is_empty() {
                    in_globs_list = false;
                }
            }
        }
        if body.is_empty() || globs.is_empty() {
            return None;
        }
        return Some(PathRule {
            source,
            globs,
            body: body.to_string(),
        });
    }
    None
}

/// Trims quotes/whitespace from one frontmatter glob entry and appends it if non-empty.
fn push_glob(raw: &str, globs: &mut Vec<String>) {
    let g = raw.trim().trim_matches(['"', '\'']);
    if !g.is_empty() {
        globs.push(g.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn loads_and_matches_glob_rules() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("g_code_rules_{nanos}"));
        let rules_dir = dir.join(".g-code").join("rules");
        fs::create_dir_all(&rules_dir).unwrap();
        fs::write(
            rules_dir.join("rust.md"),
            "---\nglobs: [\"*.rs\", \"**/*.rs\"]\n---\nAlways handle errors cleanly.\n",
        )
        .unwrap();

        let rules = load_path_rules(&dir);
        assert_eq!(rules.len(), 1);
        assert_eq!(matching_rules(&rules, "src/main.rs").len(), 1);
        assert!(matching_rules(&rules, "README.md").is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_multi_line_dashed_glob_lists() {
        let raw = "---\nglobs:\n  - \"*.rs\"\n  - '**/*.rs'\n---\nAlways handle errors cleanly.\n";
        let rule = parse_rule_file("rust.md".into(), raw).unwrap();
        assert_eq!(rule.globs, vec!["*.rs", "**/*.rs"]);
        assert_eq!(rule.body, "Always handle errors cleanly.");

        // Single-line form still parses.
        let single = parse_rule_file(
            "rust.md".into(),
            "---\nglobs: [\"*.rs\"]\n---\nBody.\n",
        )
        .unwrap();
        assert_eq!(single.globs, vec!["*.rs"]);

        // A glob list ends at the next frontmatter key, so its dashed values are
        // not swallowed into the globs.
        let mixed = parse_rule_file(
            "note.md".into(),
            "---\nglobs:\n  - \"*.rs\"\ndescription:\n  - not-a-glob\n---\nBody.\n",
        )
        .unwrap();
        assert_eq!(mixed.globs, vec!["*.rs"]);
    }
}
