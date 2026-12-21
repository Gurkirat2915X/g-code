//! Structured session todo scratchpad (`todowrite` / `todoread`) surviving auto-compaction.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::ToolDefinition;
use crate::tools::ToolExecutionOutput;

/// Progress state for one tracked agent task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

impl TodoStatus {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Pending => "○",
            Self::InProgress => "◐",
            Self::Completed => "●",
        }
    }
}

/// One structured task item maintained by `todowrite` / `todoread`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub status: TodoStatus,
}

/// Returns canonical JSON schemas for `todowrite` and `todoread`.
pub fn todo_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "todowrite".into(),
            description: "Replace the structured session todo list to track multi-step tasks cleanly across turns and compaction.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "content": { "type": "string" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] }
                            },
                            "required": ["id", "content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        },
        ToolDefinition {
            name: "todoread".into(),
            description: "Read the current structured session todo list.".into(),
            parameters: json!({
                "type": "object",
                "properties": {}
            }),
        },
    ]
}

/// Updates `store` from a `todowrite` argument object.
pub fn exec_todowrite(store: &mut Vec<TodoItem>, args: &Value) -> ToolExecutionOutput {
    let Some(raw) = args.get("todos") else {
        return ToolExecutionOutput::err("todowrite", "Missing required array parameter `todos`.");
    };
    let parsed: Vec<TodoItem> = match serde_json::from_value(raw.clone()) {
        Ok(list) => list,
        Err(err) => {
            return ToolExecutionOutput::err("todowrite", format!("Invalid `todos` array: {err}"));
        }
    };
    *store = parsed;
    let body = format_todo_list(store);
    ToolExecutionOutput::ok(format!("todowrite ({} items)", store.len()), body, None)
}

/// Formats `store` for `todoread` or `/todos`.
pub fn format_todo_list(store: &[TodoItem]) -> String {
    if store.is_empty() {
        return "No todo items tracked.".into();
    }
    let done = store
        .iter()
        .filter(|t| t.status == TodoStatus::Completed)
        .count();
    let mut out = format!("Todos ({done}/{} completed):\n", store.len());
    for item in store {
        out.push_str(&format!(
            "  {} [{}] {}\n",
            item.status.symbol(),
            item.id,
            item.content
        ));
    }
    out.trim_end().to_string()
}

/// Compact one-line summary for TUI display.
pub fn format_todo_summary_badge(store: &[TodoItem]) -> Option<String> {
    if store.is_empty() {
        return None;
    }
    let done = store
        .iter()
        .filter(|t| t.status == TodoStatus::Completed)
        .count();
    Some(format!("☑ {done}/{}", store.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todowrite_and_read_roundtrip() {
        let mut store = Vec::new();
        let out = exec_todowrite(
            &mut store,
            &json!({
                "todos": [
                    { "id": "1", "content": "Inspect code", "status": "completed" },
                    { "id": "2", "content": "Apply fix", "status": "in_progress" }
                ]
            }),
        );
        assert!(!out.is_error);
        assert_eq!(store.len(), 2);
        assert_eq!(format_todo_summary_badge(&store).as_deref(), Some("☑ 1/2"));
        assert!(format_todo_list(&store).contains("● [1] Inspect code"));
    }
}
