//! Context budgeting, non-destructive wire micro-compaction, and structured LLM summarization.

use tokio::sync::watch;

use crate::model::{CompletionRequest, ContentBlock, Message, ProviderEvent, Role};
use crate::provider::LlmProvider;

/// Default assumed context window used for auto-compaction budgeting (`200k` tokens).
pub const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;
/// Auto-compaction threshold percentage (`75%` -> `150k/200k`).
pub const AUTO_COMPACT_THRESHOLD_PCT: u64 = 75;
/// Maximum automatic compaction retries per agent run before yielding to the user.
pub const MAX_AUTO_COMPACT_RETRIES: usize = 2;
/// Minimum trailing clean turns retained verbatim after structured compaction.
pub const COMPACT_KEEP_RECENT_MESSAGES: usize = 6;
/// Number of recent messages exempt from wire micro-compaction.
pub const MICRO_COMPACT_KEEP_RECENT_MESSAGES: usize = 6;
/// Tool results older than the recent window and larger than this byte cap are stubbed on the wire.
pub const MICRO_COMPACT_MAX_RESULT_BYTES: usize = 1024;
const MAX_TRANSCRIPT_ITEM_CHARS: usize = 800;

/// Estimates token count (~4 UTF-8 chars per token) for a single text slice.
pub fn estimate_text_tokens(text: &str) -> u64 {
    let chars = if text.is_ascii() {
        text.len()
    } else {
        text.chars().count()
    } as u64;
    if chars == 0 { 0 } else { chars.div_ceil(4) }
}

/// Estimates token usage for one canonical [`Message`].
pub fn estimate_message_tokens(msg: &Message) -> u64 {
    let mut total = 4; // message framing overhead
    for block in &msg.content {
        match block {
            ContentBlock::Text { text } => total += estimate_text_tokens(text),
            ContentBlock::Thinking { thinking } => total += estimate_text_tokens(thinking),
            ContentBlock::ToolCall { name, arguments, .. } => {
                total += estimate_text_tokens(name);
                total += estimate_text_tokens(&arguments.to_string());
            }
            ContentBlock::ToolResult { content, .. } => {
                total += estimate_text_tokens(content);
            }
            ContentBlock::Image { .. } => {
                total += 1600;
            }
        }
    }
    total
}

/// Estimates total prompt tokens across `system_prompt` and `messages`.
pub fn estimate_history_tokens(system_prompt: &str, messages: &[Message]) -> u64 {
    let mut total = estimate_text_tokens(system_prompt);
    for msg in messages {
        total += estimate_message_tokens(msg);
    }
    total
}

/// Returns `true` when context usage reaches `AUTO_COMPACT_THRESHOLD_PCT` (`75%`) and there is
/// enough history to compact without collapsing the immediate active turn.
pub fn should_auto_compact(
    system_prompt: &str,
    messages: &[Message],
    last_input_tokens: u64,
    context_window: u64,
) -> bool {
    if context_window == 0 || messages.len() <= COMPACT_KEEP_RECENT_MESSAGES {
        return false;
    }
    let threshold = context_window.saturating_mul(AUTO_COMPACT_THRESHOLD_PCT) / 100;
    let estimated = estimate_history_tokens(system_prompt, messages);
    last_input_tokens.max(estimated) >= threshold
}

/// Non-destructively shrinks oversized historical `ToolResult` payloads in a cloned wire slice
/// while leaving stored transcripts, UI cards, and recent `keep_recent` messages untouched.
pub fn compact_wire_history(messages: &[Message], keep_recent: usize) -> Vec<Message> {
    if messages.len() <= keep_recent {
        return messages.to_vec();
    }
    let cutoff = messages.len().saturating_sub(keep_recent);
    messages
        .iter()
        .enumerate()
        .map(|(idx, msg)| {
            if idx >= cutoff || msg.role != Role::Tool {
                return msg.clone();
            }
            let new_blocks = msg
                .content
                .iter()
                .map(|block| match block {
                    ContentBlock::ToolResult {
                        tool_call_id,
                        content,
                        is_error,
                    } if content.len() > MICRO_COMPACT_MAX_RESULT_BYTES => {
                        let first_line = content
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(120)
                            .collect::<String>();
                        ContentBlock::ToolResult {
                            tool_call_id: tool_call_id.clone(),
                            content: format!(
                                "[compacted earlier tool output: {} bytes; preview: {:?}; re-run tool if full output is needed]",
                                content.len(),
                                first_line
                            ),
                            is_error: *is_error,
                        }
                    }
                    other => other.clone(),
                })
                .collect();
            Message {
                role: msg.role,
                content: new_blocks,
            }
        })
        .collect()
}

/// Finds a safe split index in `messages` so that `messages[split..]` begins cleanly on a
/// plain [`Role::User`] turn without stranding any `ToolCall` / `ToolResult` pair across the cut.
pub fn find_safe_compaction_split(messages: &[Message], keep_recent: usize) -> usize {
    if messages.len() <= 2 {
        return 0;
    }
    let desired = messages.len().saturating_sub(keep_recent);
    let is_clean_user = |idx: usize| -> bool {
        let msg = &messages[idx];
        msg.role == Role::User
            && !msg
                .content
                .iter()
                .any(|b| matches!(b, ContentBlock::ToolResult { .. }))
    };

    for idx in (1..=desired).rev() {
        if is_clean_user(idx) {
            return idx;
        }
    }
    for idx in (desired + 1)..messages.len().saturating_sub(1) {
        if is_clean_user(idx) {
            return idx;
        }
    }
    0
}

fn clip_summary_snippet(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(max_chars).collect();
    format!("{head}… [+{0} chars truncated]", count - max_chars)
}

/// Formats an older `messages` prefix into a compact bounded transcript for summarization.
pub fn format_messages_for_summary(messages: &[Message]) -> String {
    let mut out = String::new();
    for msg in messages {
        let role_label = match msg.role {
            Role::System => "SYSTEM",
            Role::User => "USER",
            Role::Assistant => "ASSISTANT",
            Role::Tool => "TOOL",
        };
        for block in &msg.content {
            match block {
                ContentBlock::Text { text } if !text.trim().is_empty() => {
                    out.push_str(role_label);
                    out.push_str(": ");
                    out.push_str(&clip_summary_snippet(text, MAX_TRANSCRIPT_ITEM_CHARS));
                    out.push('\n');
                }
                ContentBlock::ToolCall { name, arguments, .. } => {
                    out.push_str("TOOL_CALL ");
                    out.push_str(name);
                    out.push('(');
                    out.push_str(&clip_summary_snippet(
                        &arguments.to_string(),
                        MAX_TRANSCRIPT_ITEM_CHARS / 2,
                    ));
                    out.push_str(")\n");
                }
                ContentBlock::ToolResult {
                    content, is_error, ..
                } => {
                    out.push_str(if *is_error {
                        "TOOL_ERROR: "
                    } else {
                        "TOOL_RESULT: "
                    });
                    out.push_str(&clip_summary_snippet(content, MAX_TRANSCRIPT_ITEM_CHARS / 2));
                    out.push('\n');
                }
                ContentBlock::Image {
                    label, media_type, ..
                } => {
                    out.push_str(&format!(
                        "[IMAGE attached: {} ({})]\n",
                        label.as_deref().unwrap_or("image"),
                        media_type
                    ));
                }
                _ => {}
            }
        }
    }
    out
}

/// Builds a structured 6-section handoff summarization prompt with optional user `focus`.
pub fn build_summarization_prompt(transcript: &str, focus: Option<&str>) -> String {
    let mut prompt = String::from(
        "Summarize the earlier conversation turns below into a concise, factual engineering handoff so the coding agent can continue seamlessly without losing technical details.\n\
         Include exact file paths, symbol names, config values, commands run, test outcomes, and unfinished tasks.\n\
         Use this exact Markdown structure:\n\
         ### 1. Goal & Scope\n\
         ### 2. Key Decisions & Constraints\n\
         ### 3. Files Read, Modified, & Created\n\
         ### 4. Commands & Verification Results\n\
         ### 5. Unresolved Errors / Open Questions\n\
         ### 6. Next Steps\n",
    );
    if let Some(focus) = focus.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str("\nAdditional preservation priority from user: ");
        prompt.push_str(focus);
        prompt.push('\n');
    }
    prompt.push_str("\n<earlier_transcript>\n");
    prompt.push_str(transcript);
    prompt.push_str("\n</earlier_transcript>");
    prompt
}

/// Wraps a structured compaction summary into a synthetic [`Role::User`] context seed.
pub fn build_compacted_seed_message(summary: &str) -> Message {
    Message::user(format!(
        "[Compacted Earlier Context — authoritative summary of prior turns]\n\n{}",
        summary.trim()
    ))
}

/// Result of running [`compact_messages_with_provider`].
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionOutcome {
    pub summary: String,
    pub kept_from_index: usize,
    pub compacted_messages: Vec<Message>,
    pub dropped_count: usize,
}

/// Summarizes the older prefix of `messages` via `provider` and returns `[seed, tail...]`.
pub async fn compact_messages_with_provider(
    provider: &dyn LlmProvider,
    model: &str,
    workspace_context: Option<&str>,
    messages: &[Message],
    focus: Option<&str>,
    keep_recent: usize,
    cancel_rx: &watch::Receiver<bool>,
) -> Result<CompactionOutcome, String> {
    if *cancel_rx.borrow() {
        return Err("compaction cancelled".to_string());
    }
    let split = find_safe_compaction_split(messages, keep_recent);
    if split == 0 {
        return Err("conversation is too short to compact earlier turns".to_string());
    }

    let transcript = format_messages_for_summary(&messages[..split]);
    if transcript.trim().is_empty() {
        return Err("earlier turns contain no text to compact".to_string());
    }

    let prompt = build_summarization_prompt(&transcript, focus);
    let mut req = CompletionRequest {
        model: model.to_string(),
        system: Some(
            match workspace_context {
                Some(ws) if !ws.trim().is_empty() => format!(
                    "You write terse, accurate technical context handoffs for coding agents.\nWorkspace: {}",
                    ws.lines().next().unwrap_or("")
                ),
                _ => "You write terse, accurate technical context handoffs for coding agents."
                    .to_string(),
            },
        ),
        messages: vec![Message::user(prompt)],
        tools: Vec::new(),
        max_tokens: Some(2048),
        temperature: Some(0.1),
    };
    req.messages.shrink_to_fit();

    let mut stream = provider
        .stream_chat(req)
        .await
        .map_err(|e| format!("compaction request failed: {e}"))?;

    let mut summary = String::new();
    while let Some(item) = stream.recv().await {
        if *cancel_rx.borrow() {
            return Err("compaction cancelled".to_string());
        }
        match item {
            Ok(ProviderEvent::TextDelta(delta)) => summary.push_str(&delta),
            Ok(ProviderEvent::Done(_)) => break,
            Ok(_) => {}
            Err(err) => return Err(format!("compaction failed: {err}")),
        }
    }

    let summary = summary.trim().to_string();
    if summary.is_empty() {
        return Err("provider returned an empty compaction summary".to_string());
    }

    let mut compacted_messages = Vec::with_capacity(1 + messages.len().saturating_sub(split));
    compacted_messages.push(build_compacted_seed_message(&summary));
    compacted_messages.extend(messages[split..].iter().cloned());

    Ok(CompactionOutcome {
        summary,
        kept_from_index: split,
        compacted_messages,
        dropped_count: split,
    })
}

/// Extracts dense, append-only Observational Memory bullets from older messages so key
/// tool targets, errors, and user constraints survive repeated context compactions.
pub fn extract_observations(messages: &[Message], max_items: usize) -> Vec<String> {
    let mut obs = Vec::new();
    for msg in messages {
        if obs.len() >= max_items {
            break;
        }
        match msg.role {
            Role::User => {
                let first = msg.text();
                let line = first.lines().next().unwrap_or("").trim();
                if !line.is_empty() {
                    let clip: String = line.chars().take(120).collect();
                    obs.push(format!("- [user] {clip}"));
                }
            }
            Role::Assistant => {
                for b in &msg.content {
                    if obs.len() >= max_items {
                        break;
                    }
                    if let ContentBlock::ToolCall { name, arguments, .. } = b {
                        let target = crate::tools::summarize_tool_target(name, arguments);
                        if target.is_empty() {
                            obs.push(format!("- [tool] {name}"));
                        } else {
                            obs.push(format!("- [tool] {name} {target}"));
                        }
                    }
                }
            }
            Role::Tool => {
                for b in &msg.content {
                    if obs.len() >= max_items {
                        break;
                    }
                    if let ContentBlock::ToolResult {
                        content,
                        is_error: true,
                        ..
                    } = b
                    {
                        let line = content
                            .lines()
                            .next()
                            .unwrap_or("")
                            .trim()
                            .chars()
                            .take(100)
                            .collect::<String>();
                        if !line.is_empty() {
                            obs.push(format!("- [error] {line}"));
                        }
                    }
                }
            }
            Role::System => {}
        }
    }
    obs
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_micro_compaction_shrinks_only_old_large_tool_results() {
        let big = "x".repeat(3000);
        let mut msgs = vec![
            Message::user("old turn"),
            Message {
                role: Role::Tool,
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: "c1".into(),
                    content: big.clone(),
                    is_error: false,
                }],
            },
        ];
        for i in 0..6 {
            msgs.push(Message::user(format!("recent {i}")));
        }

        let compacted = compact_wire_history(&msgs, 6);
        assert_eq!(compacted.len(), msgs.len());
        match &compacted[1].content[0] {
            ContentBlock::ToolResult { content, .. } => {
                assert!(content.contains("compacted earlier tool output: 3000 bytes"));
                assert!(content.len() < 300);
            }
            _ => panic!("expected ToolResult"),
        }
        // Original messages remain untouched
        match &msgs[1].content[0] {
            ContentBlock::ToolResult { content, .. } => assert_eq!(content.len(), 3000),
            _ => panic!("expected ToolResult"),
        }
    }

    #[test]
    fn split_never_orphans_tool_call_and_tool_result() {
        let msgs = vec![
            Message::user("first"),
            Message::assistant_text("reply 1"),
            Message::user("second"),
            Message {
                role: Role::Assistant,
                content: vec![ContentBlock::ToolCall {
                    id: "tc1".into(),
                    name: "read_file".into(),
                    arguments: json!({"path": "a.rs"}),
                }],
            },
            Message {
                role: Role::Tool,
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: "tc1".into(),
                    content: "ok".into(),
                    is_error: false,
                }],
            },
            Message::assistant_text("done"),
        ];

        // keep_recent=2 would point at idx 4 (Role::Tool), so splitter must walk back to idx 2
        let split = find_safe_compaction_split(&msgs, 2);
        assert_eq!(split, 2);
        assert_eq!(msgs[split].role, Role::User);
    }

    #[test]
    fn auto_compact_triggers_at_75_percent_threshold() {
        let mut msgs = Vec::new();
        for i in 0..10 {
            msgs.push(Message::user(format!("msg {i}")));
        }
        assert!(!should_auto_compact("sys", &msgs, 149_999, 200_000));
        assert!(should_auto_compact("sys", &msgs, 150_000, 200_000));
        assert!(!should_auto_compact("sys", &msgs[..4], 180_000, 200_000));
    }
}
