//! Dynamic toolset registry and on-demand `tool_search` activation for prompt-cache efficiency.

use std::collections::{HashMap, HashSet};

use serde_json::json;

use crate::model::ToolDefinition;

/// Canonical tool name of the meta-tool that discovers and activates deferred tools.
pub const TOOL_SEARCH_NAME: &str = "tool_search";

/// One deferred tool entry (e.g. an MCP server tool) activated on demand via `tool_search`.
#[derive(Debug, Clone, PartialEq)]
pub struct DeferredTool {
    pub definition: ToolDefinition,
    pub source_label: String,
    pub keywords: Vec<String>,
    pub read_only_hint: bool,
}

/// Manages active core tools + deferred tools with append-only activation so KV prompt caches stay intact.
#[derive(Debug, Clone, Default)]
pub struct ToolRegistry {
    core_tools: Vec<ToolDefinition>,
    deferred: Vec<DeferredTool>,
    deferred_by_name: HashMap<String, usize>,
    activated_order: Vec<String>,
    activated_set: HashSet<String>,
}

impl ToolRegistry {
    /// Creates a registry seeded with `core_tools` (always active).
    pub fn new(core_tools: Vec<ToolDefinition>) -> Self {
        Self {
            core_tools,
            ..Self::default()
        }
    }

    /// Registers a deferred tool. Duplicate names overwrite the earlier entry cleanly.
    pub fn register_deferred(&mut self, entry: DeferredTool) {
        if let Some(&idx) = self.deferred_by_name.get(&entry.definition.name) {
            self.deferred[idx] = entry;
            return;
        }
        let idx = self.deferred.len();
        self.deferred_by_name
            .insert(entry.definition.name.clone(), idx);
        self.deferred.push(entry);
    }

    /// Registers multiple deferred tools in one batch.
    pub fn extend_deferred<I>(&mut self, entries: I)
    where
        I: IntoIterator<Item = DeferredTool>,
    {
        for entry in entries {
            self.register_deferred(entry);
        }
    }

    /// Number of registered deferred tools (both dormant and activated).
    pub fn deferred_count(&self) -> usize {
        self.deferred.len()
    }

    /// Returns whether `tool_search` metadata is needed (only when deferred tools exist).
    pub fn has_deferred(&self) -> bool {
        !self.deferred.is_empty()
    }

    /// Returns `true` if `name` corresponds to an active core or activated deferred tool.
    pub fn is_active(&self, name: &str) -> bool {
        self.core_tools.iter().any(|t| t.name == name)
            || (name == TOOL_SEARCH_NAME && !self.deferred.is_empty())
            || self.activated_set.contains(name)
    }

    /// Looks up the MCP `read_only_hint` annotation for `name` if registered as deferred.
    pub fn read_only_hint(&self, name: &str) -> Option<bool> {
        self.deferred_by_name
            .get(name)
            .map(|&idx| self.deferred[idx].read_only_hint)
    }

    /// Looks up the JSON tool definition for `name` (core or deferred).
    pub fn tool_definition(&self, name: &str) -> Option<&ToolDefinition> {
        self.core_tools
            .iter()
            .find(|t| t.name == name)
            .or_else(|| self.deferred_by_name.get(name).map(|&idx| &self.deferred[idx].definition))
    }

    /// Returns the source label (e.g. `"mcp:github"`) for a deferred tool if known.
    pub fn source_label(&self, name: &str) -> Option<&str> {
        self.deferred_by_name
            .get(name)
            .map(|&idx| self.deferred[idx].source_label.as_str())
    }

    /// Returns the JSON schemas sent to the provider on the current turn.
    /// Activated tools are appended in activation order so earlier schemas stay cache-stable.
    pub fn active_tool_definitions(&self) -> Vec<ToolDefinition> {
        let mut out = self.core_tools.clone();
        if !self.deferred.is_empty() {
            out.push(tool_search_definition(self.deferred.len()));
        }
        for name in &self.activated_order {
            if let Some(&idx) = self.deferred_by_name.get(name) {
                out.push(self.deferred[idx].definition.clone());
            }
        }
        out
    }

    /// Searches dormant + activated deferred tools for `query`, activates matches, and returns a concise report.
    pub fn search_and_activate(&mut self, query: &str, max_results: usize) -> (String, Vec<String>) {
        if self.deferred.is_empty() {
            return (
                "No deferred or external MCP tools are currently connected.".to_string(),
                Vec::new(),
            );
        }

        let trimmed = query.trim();
        let limit = max_results.clamp(1, 20);
        let match_all = trimmed.is_empty() || trimmed == "*" || trimmed.eq_ignore_ascii_case("all");
        let terms: Vec<String> = trimmed
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|t| !t.is_empty())
            .map(|t| t.to_ascii_lowercase())
            .collect();

        let mut scored: Vec<(usize, usize)> = self
            .deferred
            .iter()
            .enumerate()
            .filter_map(|(idx, tool)| {
                if match_all {
                    return Some((1, idx));
                }
                let name_l = tool.definition.name.to_ascii_lowercase();
                let src_l = tool.source_label.to_ascii_lowercase();
                let desc_l = tool.definition.description.to_ascii_lowercase();
                let kw_l: Vec<String> = tool
                    .keywords
                    .iter()
                    .map(|k| k.to_ascii_lowercase())
                    .collect();

                let mut score = 0usize;
                for term in &terms {
                    if name_l == *term {
                        score += 100;
                    } else if name_l.contains(term) {
                        score += 30;
                    } else if src_l.contains(term) {
                        score += 20;
                    } else if kw_l.iter().any(|k| k.contains(term)) {
                        score += 15;
                    } else if desc_l.contains(term) {
                        score += 8;
                    }
                }
                if score > 0 {
                    // Boost primary entry-point tools (e.g. open/snapshot/screenshot) over secondary actions
                    if name_l.ends_with("__open")
                        || name_l.ends_with("__navigate")
                        || name_l.ends_with("__snapshot")
                        || name_l.ends_with("__screenshot")
                        || name_l.ends_with("__status")
                    {
                        score += 12;
                    }
                    Some((score, idx))
                } else {
                    None
                }
            })
            .collect();

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0).then_with(|| {
                self.deferred[a.1]
                    .definition
                    .name
                    .cmp(&self.deferred[b.1].definition.name)
            })
        });
        let total_matches = scored.len();
        let remaining_names: Vec<String> = scored
            .iter()
            .skip(limit)
            .map(|(_, idx)| self.deferred[*idx].definition.name.clone())
            .collect();
        scored.truncate(limit);

        if scored.is_empty() {
            let mut sources: Vec<String> = self
                .deferred
                .iter()
                .map(|d| d.source_label.clone())
                .collect();
            sources.sort();
            sources.dedup();
            return (
                format!(
                    "No deferred tools matched `{trimmed}` ({} deferred tools across: {}). Try broader keywords or `*`.",
                    self.deferred.len(),
                    sources.join(", ")
                ),
                Vec::new(),
            );
        }

        let mut newly_activated = Vec::new();
        let mut lines = Vec::with_capacity(scored.len() + 2);
        lines.push(format!(
            "Matched {} tool(s) ({} shown, {} total deferred available):",
            total_matches,
            scored.len(),
            self.deferred.len()
        ));

        for (_, idx) in scored {
            let name = self.deferred[idx].definition.name.clone();
            let desc = self.deferred[idx].definition.description.clone();
            let source = self.deferred[idx].source_label.clone();
            let newly_enabled = self.activated_set.insert(name.clone());
            if newly_enabled {
                self.activated_order.push(name.clone());
                newly_activated.push(name.clone());
            }
            let status = if newly_enabled {
                "activated"
            } else {
                "already active"
            };
            let req_hint = self.deferred[idx]
                .definition
                .parameters
                .get("required")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    let keys: Vec<&str> = arr.iter().filter_map(|k| k.as_str()).collect();
                    if keys.is_empty() {
                        String::new()
                    } else {
                        format!(" [required: {}]", keys.join(", "))
                    }
                })
                .unwrap_or_default();
            lines.push(format!("- `{name}` [{source}] ({status}){req_hint}: {desc}"));
        }

        if !remaining_names.is_empty() {
            lines.push(format!(
                "+{} more matching tool(s) not shown: {} — call `tool_search` with a higher `max_results` or a specific tool name.",
                remaining_names.len(),
                remaining_names.join(", ")
            ));
        }

        (lines.join("\n"), newly_activated)
    }
}

/// Canonical schema for the `tool_search` discovery meta-tool.
pub fn tool_search_definition(deferred_count: usize) -> ToolDefinition {
    ToolDefinition {
        name: TOOL_SEARCH_NAME.into(),
        description: format!(
            "Search and activate up to N deferred external/MCP tools on demand ({deferred_count} deferred tool(s) available). Use keywords like server name or capability, or `*` to list all."
        ),
        parameters: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Keywords matching tool name, MCP server, or capability (or `*` to list)."
                },
                "max_results": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 20,
                    "description": "Maximum number of matching tools to activate (default 12)."
                }
            },
            "required": ["query"]
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_tool(name: &str, desc: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: desc.into(),
            parameters: json!({ "type": "object", "properties": {} }),
        }
    }

    #[test]
    fn tool_search_activates_append_only_preserving_prefix_order() {
        let mut reg = ToolRegistry::new(vec![dummy_tool("read_file", "read text")]);
        reg.register_deferred(DeferredTool {
            definition: dummy_tool("mcp__github__create_issue", "Create a GitHub issue"),
            source_label: "mcp:github".into(),
            keywords: vec!["issue".into(), "github".into()],
            read_only_hint: false,
        });
        reg.register_deferred(DeferredTool {
            definition: dummy_tool("mcp__postgres__query", "Run read-only SQL query"),
            source_label: "mcp:postgres".into(),
            keywords: vec!["sql".into(), "database".into()],
            read_only_hint: true,
        });

        let initial_names: Vec<String> = reg
            .active_tool_definitions()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(initial_names, vec!["read_file", "tool_search"]);

        let (msg1, added1) = reg.search_and_activate("sql", 5);
        assert!(msg1.contains("mcp__postgres__query"));
        assert_eq!(added1, vec!["mcp__postgres__query"]);

        let (_msg2, added2) = reg.search_and_activate("github", 5);
        assert_eq!(added2, vec!["mcp__github__create_issue"]);

        // Prefix order stays deterministic: core -> tool_search -> postgres -> github
        let final_names: Vec<String> = reg
            .active_tool_definitions()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(
            final_names,
            vec![
                "read_file",
                "tool_search",
                "mcp__postgres__query",
                "mcp__github__create_issue",
            ]
        );
        assert_eq!(reg.read_only_hint("mcp__postgres__query"), Some(true));
    }
}
