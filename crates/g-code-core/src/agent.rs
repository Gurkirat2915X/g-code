//! Autonomous multi-step agent loop orchestrating LLM streaming, tool calls, and policy checks.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};

use crate::compact::{
    COMPACT_KEEP_RECENT_MESSAGES, DEFAULT_CONTEXT_WINDOW, MAX_AUTO_COMPACT_RETRIES,
    MICRO_COMPACT_KEEP_RECENT_MESSAGES, compact_messages_with_provider, compact_wire_history,
    estimate_history_tokens, should_auto_compact,
};
use crate::mcp::McpManager;
use crate::model::{
    CompletionRequest, ContentBlock, Message, ProviderEvent, StopReason, TokenUsage,
};
use crate::openai_compat::HttpPool;
use crate::policy::{ApprovalPreview, PolicyDecision, PolicyEngine};
use crate::provider::{LlmProvider, ProviderError, StreamAccumulator};
use crate::services::ServiceManager;
use crate::todo::{TodoItem, exec_todowrite, format_todo_list};
use crate::tools::{
    ToolExecutionOutput, ToolRuntimeContext, execute_tool_with_runtime, summarize_tool_target,
    tool_definitions,
};
use crate::toolset::{DeferredTool, TOOL_SEARCH_NAME, ToolRegistry};
use crate::web::WebSearchConfig;

/// Runtime settings for one autonomous [`run_agent_loop`] invocation.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub model: String,
    pub system_prompt: String,
    pub max_steps: usize,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub context_window: u64,
    pub auto_compact: bool,
    pub global_skills_dir: Option<PathBuf>,
    pub deferred_tools: Vec<DeferredTool>,
    pub mcp_manager: Option<Arc<McpManager>>,
    pub http_pool: Option<HttpPool>,
    pub web_search: WebSearchConfig,
    pub todos: Vec<TodoItem>,
    pub hooks: crate::hooks::HookConfig,
    pub trace: Option<crate::trace::TraceWriter>,
    pub is_subagent: bool,
    /// When `true`, restricts the agent to chat-only tools (`web_search`, `web_fetch`, `wait`).
    pub chat_only: bool,
}

impl AgentConfig {
    pub fn new(model: impl Into<String>, system_prompt: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            system_prompt: system_prompt.into(),
            max_steps: 24,
            max_tokens: Some(8192),
            temperature: None,
            context_window: DEFAULT_CONTEXT_WINDOW,
            auto_compact: true,
            global_skills_dir: None,
            deferred_tools: Vec::new(),
            mcp_manager: None,
            http_pool: None,
            web_search: WebSearchConfig::default(),
            todos: Vec::new(),
            hooks: crate::hooks::HookConfig::default(),
            trace: None,
            is_subagent: false,
            chat_only: false,
        }
    }
}

/// Interactive response chosen by the user when a tool requires approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    AllowOnce,
    AllowSession,
    Deny(String),
}

/// Pending approval request sent from the agent loop to the UI.
pub struct ApprovalRequest {
    pub call_id: String,
    pub preview: ApprovalPreview,
    pub reply_tx: oneshot::Sender<ApprovalDecision>,
}

impl fmt::Debug for ApprovalRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalRequest")
            .field("call_id", &self.call_id)
            .field("preview", &self.preview)
            .finish()
    }
}

/// Live progress snapshot for a spawned child subagent (`task` tool).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentSnapshot {
    pub id: String,
    pub role: String,
    pub label: String,
    pub step: usize,
    pub max_steps: usize,
    pub running: bool,
    pub is_error: bool,
    pub last_tool: String,
    pub summary: String,
    /// Recent live tool activity entries (`⠋`/`✓`/`✗`) capped for memory safety.
    pub activity_log: Vec<String>,
    /// Live tail preview of the subagent's streaming text or final summary.
    pub output_preview: String,
}

/// Incremental UI/persistence events emitted by [`run_agent_loop`].
#[derive(Debug)]
pub enum AgentUiEvent {
    ThinkingDelta(String),
    TextDelta(String),
    Usage(TokenUsage),
    ToolStarted {
        id: String,
        name: String,
        target: String,
    },
    ToolOutputDelta {
        id: String,
        delta: String,
    },
    ApprovalNeeded(ApprovalRequest),
    ToolFinished {
        id: String,
        name: String,
        summary: String,
        output: String,
        diff: Option<String>,
        is_error: bool,
    },
    SubagentUpdated(SubagentSnapshot),
    TodosUpdated(Vec<TodoItem>),
    MessageProduced(Message),
    ContextCompacted {
        summary: String,
        compacted_messages: Vec<Message>,
        dropped_count: usize,
        kept_count: usize,
    },
    StatusNotice(String),
    Completed {
        stop_reason: StopReason,
        steps: usize,
    },
    Cancelled {
        steps: usize,
    },
    Failed(String),
}

/// Runs the multi-step agent loop until final answer, cancellation, error, or step limit.
pub async fn run_agent_loop(
    provider: Arc<dyn LlmProvider>,
    cwd: PathBuf,
    config: AgentConfig,
    mut history: Vec<Message>,
    policy: Arc<Mutex<PolicyEngine>>,
    services: Arc<ServiceManager>,
    tx: mpsc::UnboundedSender<AgentUiEvent>,
    mut cancel_rx: watch::Receiver<bool>,
) {
    let base_defs = if config.chat_only {
        tool_definitions()
            .into_iter()
            .filter(|d| is_chat_only_tool(&d.name))
            .collect()
    } else {
        tool_definitions()
    };
    let mut registry = ToolRegistry::new(base_defs);
    registry.extend_deferred(config.deferred_tools.clone());

    let mut last_input_tokens: u64 = 0;
    let mut auto_compact_retries: usize = 0;
    let mut loop_detector = LoopDetector::new();
    let mut todos = config.todos.clone();
    let path_rules = if config.is_subagent {
        Vec::new()
    } else {
        crate::rules::load_path_rules(&cwd)
    };
    let mut injected_rules: std::collections::HashSet<String> = std::collections::HashSet::new();
    if !config.is_subagent && !config.hooks.session_start.is_empty() {
        let cmds = config.hooks.session_start.clone();
        let cwd_h = cwd.clone();
        report_hook_outcome(
            "SessionStart",
            tokio::task::spawn_blocking(move || {
                crate::hooks::run_event_hooks(&cmds, "session_start", &cwd_h)
            })
            .await,
            &tx,
        );
    }

    let effective_context_window = if config.context_window == DEFAULT_CONTEXT_WINDOW {
        infer_context_window(&config.model)
    } else {
        config.context_window
    };
    let mut wrap_up_nudged = false;
    let mut made_code_edits = false;
    let mut ran_verification = false;
    let mut verify_nudged = false;
    let mut bg_subagents: HashMap<String, BgSubagent> = HashMap::new();

    for step in 0..config.max_steps {
        if *cancel_rx.borrow() {
            cancel_bg_subagents(&mut bg_subagents);
            run_stop_hook(&config, &cwd, &tx).await;
            let _ = tx.send(AgentUiEvent::Cancelled { steps: step });
            return;
        }

        // Poll finished background subagents and surface a Claude Code-style completion notice.
        let mut finished_notices = Vec::new();
        for sub in bg_subagents.values_mut() {
            if sub.cached_result.is_none()
                && let Some(rx) = sub.result_rx.as_mut()
            {
                match rx.try_recv() {
                    Ok(res) => {
                        sub.cached_result = Some(res);
                        sub.result_rx = None;
                    }
                    Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                        sub.cached_result = Some(ToolExecutionOutput::err(
                            "task",
                            "Background subagent terminated unexpectedly.",
                        ));
                        sub.result_rx = None;
                    }
                    Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
                }
            }
            if sub.cached_result.is_some() && !sub.notified_done {
                sub.notified_done = true;
                let ok = !sub
                    .cached_result
                    .as_ref()
                    .is_some_and(|r| r.is_error);
                let state = if ok { "completed" } else { "stopped with error" };
                finished_notices.push(format!(
                    "- Background subagent `{}` (\"{}\", role=`{}`) {state}. Call `task_control(action=\"output\", id=\"{}\")` to read its result.",
                    sub.id, sub.label, sub.role, sub.id
                ));
            }
        }
        if !finished_notices.is_empty() {
            history.push(Message::user(format!(
                "[background subagent update]\n{}",
                finished_notices.join("\n")
            )));
        }

        if !wrap_up_nudged && config.max_steps >= 4 && step + 2 == config.max_steps {
            wrap_up_nudged = true;
            history.push(Message::user(
                "[harness notice] You have 2 steps remaining. Wrap up promptly: summarize completed changes, verification status, and any remaining blocker.",
            ));
        }

        if config.auto_compact
            && auto_compact_retries < MAX_AUTO_COMPACT_RETRIES
            && should_auto_compact(
                &config.system_prompt,
                &history,
                last_input_tokens,
                effective_context_window,
            )
        {
            let _ = tx.send(AgentUiEvent::StatusNotice(
                "Context reached 75% — compacting earlier turns…".into(),
            ));
            run_pre_compact_hook(&config, &cwd, &tx).await;
            let obs = crate::compact::extract_observations(&history, 24);
            let obs_note = if obs.is_empty() {
                None
            } else {
                Some(format!(
                    "Preserve these observed facts:\n{}",
                    obs.join("\n")
                ))
            };
            match compact_messages_with_provider(
                provider.as_ref(),
                &config.model,
                Some(&config.system_prompt),
                &history,
                obs_note.as_deref(),
                COMPACT_KEEP_RECENT_MESSAGES,
                &cancel_rx,
            )
            .await
            {
                Ok(outcome) => {
                    let kept_count = outcome.compacted_messages.len().saturating_sub(1);
                    history = outcome.compacted_messages.clone();
                    last_input_tokens = estimate_history_tokens(&config.system_prompt, &history);
                    auto_compact_retries += 1;
                    let _ = tx.send(AgentUiEvent::ContextCompacted {
                        summary: outcome.summary,
                        compacted_messages: outcome.compacted_messages,
                        dropped_count: outcome.dropped_count,
                        kept_count,
                    });
                }
                Err(err) => {
                    auto_compact_retries += 1;
                    let _ = tx.send(AgentUiEvent::StatusNotice(format!(
                        "Auto-compaction failed: {err} — continuing with full history."
                    )));
                }
            }
        }

        let wire_history = compact_wire_history(&history, MICRO_COMPACT_KEEP_RECENT_MESSAGES);
        let tools = registry.active_tool_definitions();
        let mut req = CompletionRequest::new(config.model.clone(), wire_history)
            .with_system(config.system_prompt.clone())
            .with_tools(tools);
        if let Some(max_tokens) = config.max_tokens {
            req = req.with_max_tokens(max_tokens);
        }
        if let Some(temp) = config.temperature {
            req = req.with_temperature(temp);
        }

        let llm_started = std::time::Instant::now();
        let stream_res = stream_chat_with_retry(provider.as_ref(), &req, &tx, &mut cancel_rx).await;
        let Some(stream_res) = stream_res else {
            run_stop_hook(&config, &cwd, &tx).await;
            let _ = tx.send(AgentUiEvent::Cancelled { steps: step });
            return;
        };

        let mut stream = match stream_res {
            Ok(s) => s,
            Err(err) => {
                if is_context_overflow_error(&err)
                    && config.auto_compact
                    && auto_compact_retries < MAX_AUTO_COMPACT_RETRIES
                    && history.len() > COMPACT_KEEP_RECENT_MESSAGES
                {
                    let _ = tx.send(AgentUiEvent::StatusNotice(
                        "Context window limit hit — compacting history and retrying…".into(),
                    ));
                    auto_compact_retries += 1;
                    if let Ok(outcome) = compact_messages_with_provider(
                        provider.as_ref(),
                        &config.model,
                        Some(&config.system_prompt),
                        &history,
                        None,
                        COMPACT_KEEP_RECENT_MESSAGES,
                        &cancel_rx,
                    )
                    .await
                    {
                        let kept_count = outcome.compacted_messages.len().saturating_sub(1);
                        history = outcome.compacted_messages.clone();
                        last_input_tokens =
                            estimate_history_tokens(&config.system_prompt, &history);
                        let _ = tx.send(AgentUiEvent::ContextCompacted {
                            summary: outcome.summary,
                            compacted_messages: outcome.compacted_messages,
                            dropped_count: outcome.dropped_count,
                            kept_count,
                        });
                        continue;
                    }
                }
                let _ = tx.send(AgentUiEvent::Failed(err.to_string()));
                return;
            }
        };

        let mut acc = StreamAccumulator::new();
        let mut stop_reason = StopReason::EndTurn;
        let mut step_usage: Option<TokenUsage> = None;

        loop {
            let next_item = tokio::select! {
                item = stream.recv() => item,
                _ = wait_for_cancel(&mut cancel_rx) => {
                    let _ = tx.send(AgentUiEvent::Cancelled { steps: step });
                    return;
                }
            };

            let Some(item) = next_item else {
                break;
            };

            match item {
                Ok(ev) => {
                    acc.push(&ev);
                    match ev {
                        ProviderEvent::ThinkingDelta(delta) => {
                            let _ = tx.send(AgentUiEvent::ThinkingDelta(delta));
                        }
                        ProviderEvent::TextDelta(delta) => {
                            let _ = tx.send(AgentUiEvent::TextDelta(delta));
                        }
                        ProviderEvent::Usage(usage) => {
                            last_input_tokens = last_input_tokens.max(usage.input_tokens);
                            step_usage = Some(usage.clone());
                            let _ = tx.send(AgentUiEvent::Usage(usage));
                        }
                        ProviderEvent::Done(reason) => {
                            stop_reason = reason;
                        }
                        ProviderEvent::ToolCallStart { .. }
                        | ProviderEvent::ToolCallArgsDelta { .. } => {}
                    }
                }
                Err(err) => {
                    let _ = tx.send(AgentUiEvent::Failed(err.to_string()));
                    return;
                }
            }
        }

        let assistant_msg = match acc.finish() {
            Ok(m) => m,
            Err(err) => {
                let _ = tx.send(AgentUiEvent::Failed(format!(
                    "Malformed tool arguments from model: {err}"
                )));
                return;
            }
        };

        let tool_calls: Vec<(String, String, Value)> = assistant_msg
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                } => Some((id.clone(), name.clone(), arguments.clone())),
                _ => None,
            })
            .collect();

        if !assistant_msg.content.is_empty() {
            history.push(assistant_msg.clone());
            let _ = tx.send(AgentUiEvent::MessageProduced(assistant_msg));
        }

        if let Some(tw) = config.trace.as_ref() {
            let (in_tok, cache_tok, out_tok) = step_usage
                .as_ref()
                .map(|u| (u.input_tokens, u.cached_tokens, u.output_tokens))
                .unwrap_or((0, 0, 0));
            let tw = tw.clone();
            let span = crate::trace::TraceSpan {
                timestamp_ms: 0,
                session_id: String::new(),
                kind: "llm_turn".into(),
                name: format!("step-{}", step + 1),
                duration_ms: llm_started.elapsed().as_millis() as u64,
                input_tokens: in_tok,
                cached_tokens: cache_tok,
                output_tokens: out_tok,
                is_error: false,
                detail: config.model.clone(),
            };
            // TraceWriter::record re-opens the JSONL per event; keep the blocking
            // fs work off the async loop.
            let _ = tokio::task::spawn_blocking(move || tw.record(span)).await;
        }

        if tool_calls.is_empty() {
            if !config.is_subagent
                && made_code_edits
                && !ran_verification
                && !verify_nudged
                && step + 2 < config.max_steps
            {
                verify_nudged = true;
                history.push(Message::user(
                    "[verify sensor] You edited code files in this turn without running a build, typecheck, or test command. Run a quick verification command now (or briefly state why verification was skipped).",
                ));
                continue;
            }
            cancel_bg_subagents(&mut bg_subagents);
            run_stop_hook(&config, &cwd, &tx).await;
            let _ = tx.send(AgentUiEvent::Completed {
                stop_reason,
                steps: step + 1,
            });
            return;
        }

        let mut turn_sig_counts: std::collections::HashMap<u64, usize> =
            std::collections::HashMap::new();
        let mut idx = 0usize;
        while idx < tool_calls.len() {
            if *cancel_rx.borrow() {
                cancel_bg_subagents(&mut bg_subagents);
                emit_cancelled_tool_results(&tool_calls[idx..], &mut history, &tx);
                let _ = tx.send(AgentUiEvent::Cancelled { steps: step + 1 });
                return;
            }

            // Concurrent fast-path for contiguous runs of auto-allowed read-only tools and read-only subagents.
            let batch_end = if config.chat_only
                || !config.hooks.pre_tool_use.is_empty()
                || !config.hooks.post_tool_use.is_empty()
            {
                idx
            } else {
                let mut end = idx;
                let guard = policy.lock().unwrap_or_else(|e| e.into_inner());
                while end < tool_calls.len() {
                    let (_, ref n, ref a) = tool_calls[end];
                    let safe_task = n == "task"
                        && !config.is_subagent
                        && is_parallel_read_only_subagent(a);
                    let safe_read = is_parallel_safe_read_tool(n, a)
                        && matches!(
                            guard.evaluate_with_hint(&cwd, n, a, registry.read_only_hint(n)),
                            PolicyDecision::Allow
                        );
                    if safe_task || safe_read {
                        end += 1;
                    } else {
                        break;
                    }
                }
                end
            };
            if batch_end > idx + 1 {
                let batch = &tool_calls[idx..batch_end];
                let mut join_set = tokio::task::JoinSet::new();
                for (offset, (call_id, name, arguments)) in batch.iter().enumerate() {
                    let _ = tx.send(AgentUiEvent::ToolStarted {
                        id: call_id.clone(),
                        name: name.clone(),
                        target: summarize_tool_target(name, arguments),
                    });
                    let cwd_c = cwd.clone();
                    let name_c = name.clone();
                    let args_c = arguments.clone();
                    let call_id_c = call_id.clone();
                    let services_c = Arc::clone(&services);
                    let cfg_c = config.clone();
                    let provider_c = Arc::clone(&provider);
                    let policy_c = Arc::clone(&policy);
                    let tx_c = tx.clone();
                    let cancel_c = cancel_rx.clone();
                    join_set.spawn(async move {
                        let out = if name_c == "task" {
                            let sub_prompt = args_c
                                .get("prompt")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            if sub_prompt.is_empty() {
                                ToolExecutionOutput::err("task", "Missing required string `prompt`.")
                            } else {
                                let role = args_c
                                    .get("role")
                                    .and_then(Value::as_str)
                                    .unwrap_or("explore")
                                    .to_string();
                                let label = args_c
                                    .get("label")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.trim().is_empty())
                                    .map(|s| s.trim().to_string())
                                    .unwrap_or_else(|| sub_prompt.chars().take(36).collect());
                                let sub_steps = args_c
                                    .get("max_steps")
                                    .and_then(Value::as_u64)
                                    .map(|n| (n as usize).clamp(1, 12))
                                    .unwrap_or(8);
                                run_subagent(
                                    &call_id_c,
                                    &role,
                                    label,
                                    provider_c,
                                    cwd_c,
                                    &cfg_c,
                                    policy_c,
                                    services_c,
                                    &sub_prompt,
                                    sub_steps,
                                    &tx_c,
                                    cancel_c,
                                )
                                .await
                            }
                        } else {
                            execute_tool_with_runtime(
                                &cwd_c,
                                &name_c,
                                &args_c,
                                ToolRuntimeContext {
                                    output_tx: None,
                                    services: Some(&services_c),
                                    global_skills_dir: cfg_c.global_skills_dir.as_deref(),
                                    http_pool: cfg_c.http_pool.as_ref(),
                                    web_search: Some(&cfg_c.web_search),
                                },
                            )
                            .await
                        };
                        (offset, out)
                    });
                }
                let mut results: Vec<Option<ToolExecutionOutput>> = vec![None; batch.len()];
                loop {
                    tokio::select! {
                        joined = join_set.join_next() => match joined {
                            Some(Ok((offset, out))) => results[offset] = Some(out),
                            Some(Err(err)) => {
                                let _ = tx.send(AgentUiEvent::StatusNotice(format!(
                                    "Parallel read task failed: {err}"
                                )));
                            }
                            None => break,
                        },
                        _ = wait_for_cancel(&mut cancel_rx) => {
                            join_set.abort_all();
                            cancel_bg_subagents(&mut bg_subagents);
                            emit_cancelled_tool_results(&tool_calls[idx..], &mut history, &tx);
                            let _ = tx.send(AgentUiEvent::Cancelled { steps: step + 1 });
                            return;
                        }
                    }
                }
                for (offset, (call_id, name, arguments)) in batch.iter().enumerate() {
                    let sig = tool_call_signature(name, arguments);
                    *turn_sig_counts.entry(sig).or_insert(0) += 1;
                    loop_detector.record(sig);
                    let result = results[offset].take().unwrap_or_else(|| {
                        ToolExecutionOutput::err(name.clone(), "Parallel tool execution panicked.")
                    });
                    emit_tool_result(
                        call_id,
                        name,
                        result,
                        &cwd,
                        config.trace.as_ref(),
                        &mut history,
                        &tx,
                    )
                    .await;
                }
                idx = batch_end;
                continue;
            }

            let (call_id, name, arguments) = &tool_calls[idx];
            idx += 1;

            let _ = tx.send(AgentUiEvent::ToolStarted {
                id: call_id.clone(),
                name: name.clone(),
                target: summarize_tool_target(name, arguments),
            });

            // Per-turn duplicate call guard & sliding-window doom-loop detection.
            let sig = tool_call_signature(name, arguments);
            let same_turn_count = {
                let entry = turn_sig_counts.entry(sig).or_insert(0);
                *entry += 1;
                *entry
            };
            if same_turn_count > 2 || loop_detector.record_and_check(sig) {
                let schema_hint = format_tool_schema_hint(&registry, name);
                let nudge = format!(
                    "Loop guard triggered: `{name}` was called repeatedly with the same arguments without making progress. Do NOT repeat this call — change strategy, fix the arguments{schema_hint}, or report the blocker to the user."
                );
                let _ = tx.send(AgentUiEvent::StatusNotice(format!(
                    "Loop guard paused repeated `{name}` call"
                )));
                emit_tool_result(
                    call_id,
                    name,
                    ToolExecutionOutput::err(format!("{name} (loop guard)"), nudge),
                    &cwd,
                    config.trace.as_ref(),
                    &mut history,
                    &tx,
                )
                .await;
                continue;
            }

            if !config.is_subagent && !config.hooks.pre_tool_use.is_empty() {
                let hook_cfg = config.hooks.clone();
                let cwd_h = cwd.clone();
                let name_h = name.clone();
                let target_h = summarize_tool_target(name, arguments);
                // A panicking PreToolUse hook is a user-configured gate: fail closed
                // (deny the tool call) instead of letting it pass unchecked.
                let outcome = match tokio::task::spawn_blocking(move || {
                    crate::hooks::run_pre_tool_hooks(&hook_cfg, &cwd_h, &name_h, &target_h)
                })
                .await
                {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        let _ = tx.send(AgentUiEvent::StatusNotice(format!(
                            "PreToolUse hook panicked — denying `{name}`: {err}"
                        )));
                        crate::hooks::HookOutcome::Blocked(format!(
                            "PreToolUse hook panicked: {err}"
                        ))
                    }
                };
                if let crate::hooks::HookOutcome::Blocked(reason) = outcome {
                    emit_tool_result(
                        call_id,
                        name,
                        ToolExecutionOutput::err(
                            format!("{name} blocked by hook"),
                            format!("Blocked by PreToolUse hook: {reason}"),
                        ),
                        &cwd,
                        config.trace.as_ref(),
                        &mut history,
                        &tx,
                    )
                    .await;
                    continue;
                }
            }

            if name == "todowrite" {
                let out = exec_todowrite(&mut todos, arguments);
                if !out.is_error {
                    let _ = tx.send(AgentUiEvent::TodosUpdated(todos.clone()));
                }
                emit_tool_result(
                    call_id,
                    name,
                    out,
                    &cwd,
                    config.trace.as_ref(),
                    &mut history,
                    &tx,
                )
                .await;
                continue;
            }
            if name == "todoread" {
                let body = format_todo_list(&todos);
                emit_tool_result(
                    call_id,
                    name,
                    ToolExecutionOutput::ok("todoread", body, None),
                    &cwd,
                    config.trace.as_ref(),
                    &mut history,
                    &tx,
                )
                .await;
                continue;
            }
            if config.chat_only && !is_chat_only_tool(name) {
                emit_tool_result(
                    call_id,
                    name,
                    ToolExecutionOutput::err(
                        name,
                        format!(
                            "Tool `{name}` is disabled in Chat mode. Switch to coding mode with /code."
                        ),
                    ),
                    &cwd,
                    config.trace.as_ref(),
                    &mut history,
                    &tx,
                )
                .await;
                continue;
            }
            if name == "task_control" {
                let out = handle_task_control(arguments, &mut bg_subagents).await;
                emit_tool_result(
                    call_id,
                    name,
                    out,
                    &cwd,
                    config.trace.as_ref(),
                    &mut history,
                    &tx,
                )
                .await;
                continue;
            }
            if name == "task" {
                let out = if config.is_subagent {
                    ToolExecutionOutput::err(
                        "task",
                        "Subagents cannot spawn nested `task` subagents.",
                    )
                } else {
                    let sub_prompt = arguments
                        .get("prompt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if sub_prompt.is_empty() {
                        ToolExecutionOutput::err("task", "Missing required string `prompt`.")
                    } else {
                        let role = arguments
                            .get("role")
                            .and_then(Value::as_str)
                            .unwrap_or("explore");
                        let label = arguments
                            .get("label")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(|s| s.trim().to_string())
                            .unwrap_or_else(|| {
                                let preview: String = sub_prompt.chars().take(36).collect();
                                preview
                            });
                        let sub_steps = arguments
                            .get("max_steps")
                            .and_then(Value::as_u64)
                            .map(|n| (n as usize).clamp(1, 12))
                            .unwrap_or(8);
                        let use_worktree = role.eq_ignore_ascii_case("general")
                            && arguments
                                .get("worktree")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                        let run_in_bg = arguments
                            .get("run_in_background")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let (sub_cwd, created_worktree) = if use_worktree {
                            // `git worktree add` is a blocking subprocess; keep it off the async loop.
                            let cwd_w = cwd.clone();
                            let call_id_w = call_id.clone();
                            let created =
                                tokio::task::spawn_blocking(move || {
                                    create_temp_worktree(&cwd_w, &call_id_w)
                                })
                                .await
                                .ok()
                                .flatten();
                            match created {
                                Some(wt) => (wt.clone(), Some(wt)),
                                None => (cwd.clone(), None),
                            }
                        } else {
                            (cwd.clone(), None)
                        };
                        if run_in_bg {
                            let bg_id = call_id.to_string();
                            let (sub_cancel_tx, sub_cancel_rx) = watch::channel(false);
                            let (res_tx, res_rx) = tokio::sync::oneshot::channel();
                            let bg_id_c = bg_id.clone();
                            let role_c = role.to_string();
                            let label_c = label.clone();
                            let prompt_c = sub_prompt.to_string();
                            let cwd_parent = cwd.clone();
                            let cfg_c = config.clone();
                            let provider_c = Arc::clone(&provider);
                            let policy_c = Arc::clone(&policy);
                            let services_c = Arc::clone(&services);
                            let tx_c = tx.clone();
                            tokio::spawn(async move {
                                let mut sub_out = run_subagent(
                                    &bg_id_c,
                                    &role_c,
                                    label_c,
                                    provider_c,
                                    sub_cwd,
                                    &cfg_c,
                                    policy_c,
                                    services_c,
                                    &prompt_c,
                                    sub_steps,
                                    &tx_c,
                                    sub_cancel_rx,
                                )
                                .await;
                                if let Some(wt) = created_worktree {
                                    let summary =
                                        tokio::task::spawn_blocking(move || {
                                            cleanup_temp_worktree(&cwd_parent, &wt)
                                        })
                                        .await
                                        .unwrap_or_default();
                                    if !summary.is_empty() {
                                        sub_out
                                            .output
                                            .push_str(&format!("\n\n[worktree] {summary}"));
                                    }
                                }
                                let _ = res_tx.send(sub_out);
                            });
                            if let Some(prev) = bg_subagents.insert(
                                bg_id.clone(),
                                BgSubagent {
                                    id: bg_id.clone(),
                                    role: role.to_string(),
                                    label: label.clone(),
                                    cancel_tx: sub_cancel_tx,
                                    result_rx: Some(res_rx),
                                    cached_result: None,
                                    notified_done: false,
                                },
                            ) {
                                let _ = prev.cancel_tx.send(true);
                            }
                            ToolExecutionOutput::ok(
                                format!("task bg:{bg_id}"),
                                format!(
                                    "Started background subagent `{bg_id}` (\"{label}\", role=`{role}`). Keep working — you'll be notified when it finishes, or call `task_control(action=\"output\", id=\"{bg_id}\", wait=true)` to wait for its result."
                                ),
                                None,
                            )
                        } else {
                            let mut sub_out = run_subagent(
                                call_id,
                                role,
                                label,
                                Arc::clone(&provider),
                                sub_cwd.clone(),
                                &config,
                                Arc::clone(&policy),
                                Arc::clone(&services),
                                sub_prompt,
                                sub_steps,
                                &tx,
                                cancel_rx.clone(),
                            )
                            .await;
                            if let Some(wt) = created_worktree {
                                let cwd_w = cwd.clone();
                                let summary = tokio::task::spawn_blocking(move || {
                                    cleanup_temp_worktree(&cwd_w, &wt)
                                })
                                .await
                                .unwrap_or_default();
                                if !summary.is_empty() {
                                    sub_out
                                        .output
                                        .push_str(&format!("\n\n[worktree] {summary}"));
                                }
                            }
                            sub_out
                        }
                    }
                };
                emit_tool_result(
                    call_id,
                    name,
                    out,
                    &cwd,
                    config.trace.as_ref(),
                    &mut history,
                    &tx,
                )
                .await;
                continue;
            }

            if name == TOOL_SEARCH_NAME {
                let query = arguments
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or("*");
                let max_results = arguments
                    .get("max_results")
                    .and_then(Value::as_u64)
                    .unwrap_or(8) as usize;
                let (report, activated) = registry.search_and_activate(query, max_results);
                let summary = if activated.is_empty() {
                    format!("tool_search `{query}` (no new tools)")
                } else {
                    format!(
                        "tool_search `{query}` -> activated {} tool(s)",
                        activated.len()
                    )
                };
                let _ = tx.send(AgentUiEvent::ToolFinished {
                    id: call_id.clone(),
                    name: name.clone(),
                    summary,
                    output: report.clone(),
                    diff: None,
                    is_error: false,
                });
                let tool_msg = Message::tool_result(call_id.clone(), report, false);
                history.push(tool_msg.clone());
                let _ = tx.send(AgentUiEvent::MessageProduced(tool_msg));
                continue;
            }

            let decision = {
                let guard = policy.lock().unwrap_or_else(|e| e.into_inner());
                guard.evaluate_with_hint(
                    &cwd,
                    name,
                    arguments,
                    registry.read_only_hint(name),
                )
            };

            let outcome = match decision {
                PolicyDecision::Allow => {
                    run_cancellable_tool(
                        &cwd,
                        call_id,
                        name,
                        arguments,
                        &services,
                        &config,
                        &tx,
                        &mut cancel_rx,
                    )
                    .await
                }
                PolicyDecision::Deny(reason) => Some(ToolExecutionOutput {
                    summary: format!("{name} denied"),
                    output: format!("Denied by policy: {reason}"),
                    is_error: true,
                    diff: None,
                    image: None,
                }),
                PolicyDecision::AskUser(preview) => {
                    let session_key = preview.session_key.clone();
                    let (reply_tx, reply_rx) = oneshot::channel();
                    let _ = tx.send(AgentUiEvent::ApprovalNeeded(ApprovalRequest {
                        call_id: call_id.clone(),
                        preview,
                        reply_tx,
                    }));

                    let approved = tokio::select! {
                        reply = reply_rx => match reply {
                            Ok(ApprovalDecision::AllowOnce) => Some(true),
                            Ok(ApprovalDecision::AllowSession) => {
                                policy
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .allow_for_session(session_key);
                                Some(true)
                            }
                            Ok(ApprovalDecision::Deny(reason)) => {
                                let _ = tx.send(AgentUiEvent::ToolFinished {
                                    id: call_id.clone(),
                                    name: name.clone(),
                                    summary: format!("{name} denied"),
                                    output: format!("User denied execution: {reason}"),
                                    diff: None,
                                    is_error: true,
                                });
                                let tool_msg = Message::tool_result(
                                    call_id.clone(),
                                    format!("User denied execution: {reason}"),
                                    true,
                                );
                                history.push(tool_msg.clone());
                                let _ = tx.send(AgentUiEvent::MessageProduced(tool_msg));
                                Some(false)
                            }
                            Err(_) => None,
                        },
                        _ = wait_for_cancel(&mut cancel_rx) => None,
                    };

                    match approved {
                        Some(true) => {
                            run_cancellable_tool(
                                &cwd,
                                call_id,
                                name,
                                arguments,
                                &services,
                                &config,
                                &tx,
                                &mut cancel_rx,
                            )
                            .await
                        }
                        Some(false) => continue,
                        None => {
                            cancel_bg_subagents(&mut bg_subagents);
                            emit_cancelled_tool_results(&tool_calls[idx - 1..], &mut history, &tx);
                            let _ = tx.send(AgentUiEvent::Cancelled { steps: step + 1 });
                            return;
                        }
                    }
                }
            };

            let Some(mut result) = outcome else {
                cancel_bg_subagents(&mut bg_subagents);
                emit_cancelled_tool_results(&tool_calls[idx - 1..], &mut history, &tx);
                let _ = tx.send(AgentUiEvent::Cancelled { steps: step + 1 });
                return;
            };

            // Attach expected JSON schema keys when an MCP tool call fails so smaller models self-correct.
            if result.is_error && name.starts_with("mcp__") {
                let hint = format_tool_schema_hint(&registry, name);
                if !hint.is_empty() {
                    result.output.push_str(&format!("\nExpected args{hint}"));
                }
            }

            if !config.is_subagent && !config.hooks.post_tool_use.is_empty() {
                let hook_cfg = config.hooks.clone();
                let cwd_h = cwd.clone();
                let name_h = name.clone();
                let target_h = summarize_tool_target(name, arguments);
                let is_err = result.is_error;
                report_hook_outcome(
                    "PostToolUse",
                    tokio::task::spawn_blocking(move || {
                        crate::hooks::run_post_tool_hooks(
                            &hook_cfg,
                            &cwd_h,
                            &name_h,
                            &target_h,
                            is_err,
                        )
                    })
                    .await,
                    &tx,
                );
            }
            if !path_rules.is_empty()
                && matches!(name.as_str(), "read_file" | "edit_file" | "write_file")
                && let Some(p) = arguments.get("path").and_then(Value::as_str)
            {
                let mut extra = Vec::new();
                for rule in crate::rules::matching_rules(&path_rules, p) {
                    if injected_rules.insert(rule.source.clone()) {
                        extra.push(format!(
                            "<rule source=\"{}\">\n{}\n</rule>",
                            rule.source, rule.body
                        ));
                    }
                }
                if !extra.is_empty() {
                    result.output.push_str(&format!("\n\n{}", extra.join("\n")));
                }
            }

            if matches!(name.as_str(), "edit_file" | "write_file" | "apply_patch")
                && !result.is_error
            {
                made_code_edits = true;
            }
            if name == "run_command" && !result.is_error {
                let cmd_l = arguments
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if cmd_l.contains("test")
                    || cmd_l.contains("check")
                    || cmd_l.contains("build")
                    || cmd_l.contains("pytest")
                    || cmd_l.contains("tsc")
                    || cmd_l.contains("lint")
                {
                    ran_verification = true;
                }
            }
            emit_tool_result(
                call_id,
                name,
                result,
                &cwd,
                config.trace.as_ref(),
                &mut history,
                &tx,
            )
            .await;
        }
    }

    cancel_bg_subagents(&mut bg_subagents);
    run_stop_hook(&config, &cwd, &tx).await;
    let _ = tx.send(AgentUiEvent::Failed(format!(
        "Agent reached the step limit ({} steps).",
        config.max_steps
    )));
}

/// Infers an approximate context window (tokens) from common model family names.
pub fn infer_context_window(model: &str) -> u64 {
    let lower = model.to_ascii_lowercase();
    // All Gemini generations have ~1M context; match the family name so e.g.
    // `gemini-1.5-*` is not caught by the "mini" heuristic below ("gemini"
    // contains "mini") and starved of 96% of its real budget.
    if lower.contains("gpt-4.1") || lower.contains("gemini") {
        1_000_000
    } else if lower.contains("claude") || lower.contains("sonnet") || lower.contains("opus") {
        200_000
    } else if (lower.contains("8b") || lower.contains("7b") || lower.contains("mini"))
        && !lower.contains("gemini")
    {
        32_000
    } else if lower.contains("30b") || lower.contains("32b") || lower.contains("qwen") {
        128_000
    } else {
        DEFAULT_CONTEXT_WINDOW
    }
}

async fn run_pre_compact_hook(
    config: &AgentConfig,
    cwd: &PathBuf,
    tx: &mpsc::UnboundedSender<AgentUiEvent>,
) {
    if !config.is_subagent && !config.hooks.pre_compact.is_empty() {
        let cmds = config.hooks.pre_compact.clone();
        let cwd_h = cwd.clone();
        report_hook_outcome(
            "PreCompact",
            tokio::task::spawn_blocking(move || {
                crate::hooks::run_event_hooks(&cmds, "pre_compact", &cwd_h)
            })
            .await,
            tx,
        );
    }
}

async fn run_stop_hook(
    config: &AgentConfig,
    cwd: &PathBuf,
    tx: &mpsc::UnboundedSender<AgentUiEvent>,
) {
    if !config.is_subagent && !config.hooks.stop.is_empty() {
        let cmds = config.hooks.stop.clone();
        let cwd_h = cwd.clone();
        report_hook_outcome(
            "Stop",
            tokio::task::spawn_blocking(move || {
                crate::hooks::run_event_hooks(&cmds, "stop", &cwd_h)
            })
            .await,
            tx,
        );
    }
}

/// Surfaces event-hook exit-2 blocks and hook panics through the UI status line
/// instead of silently discarding the hook result.
fn report_hook_outcome(
    event: &str,
    outcome: Result<crate::hooks::HookOutcome, tokio::task::JoinError>,
    tx: &mpsc::UnboundedSender<AgentUiEvent>,
) {
    match outcome {
        Ok(crate::hooks::HookOutcome::Continue) => {}
        Ok(crate::hooks::HookOutcome::Blocked(reason)) => {
            let _ = tx.send(AgentUiEvent::StatusNotice(format!(
                "{event} hook blocked: {reason}"
            )));
        }
        Err(err) => {
            let _ = tx.send(AgentUiEvent::StatusNotice(format!(
                "{event} hook panicked: {err}"
            )));
        }
    }
}

async fn emit_tool_result(
    call_id: &str,
    name: &str,
    result: ToolExecutionOutput,
    cwd: &PathBuf,
    trace: Option<&crate::trace::TraceWriter>,
    history: &mut Vec<Message>,
    tx: &mpsc::UnboundedSender<AgentUiEvent>,
) {
    // Spill-to-disk writes and the per-event trace file re-open are blocking fs
    // work; run them off the async event loop.
    let output = result.output;
    let cwd_c = cwd.clone();
    let call_id_c = call_id.to_string();
    let trace_span = trace.map(|tw| {
        (
            tw.clone(),
            crate::trace::TraceSpan {
                timestamp_ms: 0,
                session_id: String::new(),
                kind: "tool".into(),
                name: name.to_string(),
                duration_ms: 0,
                input_tokens: 0,
                cached_tokens: 0,
                output_tokens: 0,
                is_error: result.is_error,
                detail: result.summary.clone(),
            },
        )
    });
    let (final_output, _spilled) = tokio::task::spawn_blocking(move || {
        let (final_output, spilled) = crate::sandbox::spill_or_truncate_output(
            &cwd_c,
            &call_id_c,
            &output,
            crate::sandbox::DEFAULT_SPILL_THRESHOLD_BYTES,
        );
        if let Some((tw, span)) = trace_span {
            tw.record(span);
        }
        (final_output, spilled)
    })
    .await
    .unwrap_or_else(|err| {
        let _ = tx.send(AgentUiEvent::StatusNotice(format!(
            "Saving `{name}` output failed: {err}"
        )));
        (String::new(), None)
    });
    let _ = tx.send(AgentUiEvent::ToolFinished {
        id: call_id.to_string(),
        name: name.to_string(),
        summary: result.summary.clone(),
        output: final_output.clone(),
        diff: result.diff.clone(),
        is_error: result.is_error,
    });

    let mut tool_msg = Message::tool_result(call_id.to_string(), final_output, result.is_error);
    if let Some(img) = result.image {
        tool_msg.content.push(ContentBlock::Image {
            media_type: img.media_type,
            data_base64: img.data_base64,
            label: Some(img.label),
        });
    }
    history.push(tool_msg.clone());
    let _ = tx.send(AgentUiEvent::MessageProduced(tool_msg));
}

fn create_temp_worktree(cwd: &PathBuf, call_id: &str) -> Option<PathBuf> {
    let safe_id: String = call_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    let wt_dir = cwd.join(".g-code").join("worktrees").join(safe_id);
    if let Some(parent) = wt_dir.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut add_cmd = std::process::Command::new(crate::sysbin::resolve("git"));
    add_cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        add_cmd.creation_flags(0x0800_0000);
    }
    let status = add_cmd
        .arg("-C")
        .arg(cwd)
        .args(["worktree", "add", "--detach"])
        .arg(&wt_dir)
        .status()
        .ok()?;
    if status.success() {
        Some(wt_dir)
    } else {
        None
    }
}

fn cleanup_temp_worktree(cwd: &PathBuf, wt_dir: &PathBuf) -> String {
    let mut stat_cmd = std::process::Command::new(crate::sysbin::resolve("git"));
    stat_cmd.stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        stat_cmd.creation_flags(0x0800_0000);
    }
    let diff_stat = stat_cmd
        .arg("-C")
        .arg(wt_dir)
        .args(["status", "--short"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let mut rm_cmd = std::process::Command::new(crate::sysbin::resolve("git"));
    rm_cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        rm_cmd.creation_flags(0x0800_0000);
    }
    let _ = rm_cmd
        .arg("-C")
        .arg(cwd)
        .args(["worktree", "remove", "--force"])
        .arg(wt_dir)
        .status();
    if diff_stat.is_empty() {
        "clean worktree removed".into()
    } else {
        format!("worktree removed; changed files:\n{diff_stat}")
    }
}

struct BgSubagent {
    id: String,
    role: String,
    label: String,
    cancel_tx: watch::Sender<bool>,
    result_rx: Option<tokio::sync::oneshot::Receiver<ToolExecutionOutput>>,
    cached_result: Option<ToolExecutionOutput>,
    notified_done: bool,
}

fn cancel_bg_subagents(bg: &mut HashMap<String, BgSubagent>) {
    for sub in bg.values_mut() {
        if sub.cached_result.is_none() {
            let _ = sub.cancel_tx.send(true);
        }
    }
}

async fn handle_task_control(
    args: &Value,
    bg: &mut HashMap<String, BgSubagent>,
) -> ToolExecutionOutput {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("list")
        .trim()
        .to_ascii_lowercase();
    match action.as_str() {
        "list" => {
            if bg.is_empty() {
                return ToolExecutionOutput::ok(
                    "task_control list (0)",
                    "No background subagents spawned in this turn.",
                    None,
                );
            }
            let mut rows = Vec::with_capacity(bg.len() + 1);
            rows.push(format!("{} background subagent(s):", bg.len()));
            for sub in bg.values_mut() {
                if sub.cached_result.is_none()
                    && let Some(rx) = sub.result_rx.as_mut()
                    && let Ok(res) = rx.try_recv()
                {
                    sub.cached_result = Some(res);
                    sub.result_rx = None;
                }
                let status = match &sub.cached_result {
                    None => "running",
                    Some(r) if r.is_error => "error",
                    Some(_) => "done",
                };
                rows.push(format!(
                    "- `{}` [{}] (role=`{}`) — {}",
                    sub.id, status, sub.role, sub.label
                ));
            }
            ToolExecutionOutput::ok(
                format!("task_control list ({})", bg.len()),
                rows.join("\n"),
                None,
            )
        }
        "output" => {
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if id.is_empty() {
                return ToolExecutionOutput::err("task_control", "Missing required string `id`.");
            }
            let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(false);
            let timeout_secs = args
                .get("timeout_secs")
                .and_then(Value::as_u64)
                .unwrap_or(30)
                .clamp(1, 120);
            let Some(sub) = bg.get_mut(id) else {
                return ToolExecutionOutput::err(
                    "task_control",
                    format!("Unknown background subagent `{id}`."),
                );
            };
            if let Some(cached) = &sub.cached_result {
                return cached.clone();
            }
            if let Some(mut rx) = sub.result_rx.take() {
                if wait {
                    match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), &mut rx)
                        .await
                    {
                        Ok(Ok(res)) => {
                            sub.cached_result = Some(res.clone());
                            sub.notified_done = true;
                            return res;
                        }
                        Ok(Err(_)) => {
                            let err = ToolExecutionOutput::err(
                                "task",
                                "Background subagent terminated unexpectedly.",
                            );
                            sub.cached_result = Some(err.clone());
                            sub.notified_done = true;
                            return err;
                        }
                        Err(_) => {
                            sub.result_rx = Some(rx);
                            return ToolExecutionOutput::ok(
                                format!("task_control waiting {id}"),
                                format!(
                                    "Background subagent `{id}` is still running after {timeout_secs}s. Continue working or check again later."
                                ),
                                None,
                            );
                        }
                    }
                } else {
                    match rx.try_recv() {
                        Ok(res) => {
                            sub.cached_result = Some(res.clone());
                            sub.notified_done = true;
                            return res;
                        }
                        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                            sub.result_rx = Some(rx);
                            return ToolExecutionOutput::ok(
                                format!("task_control running {id}"),
                                format!(
                                    "Background subagent `{id}` (\"{}\") is still running. Pass `wait: true` to block until it finishes.",
                                    sub.label
                                ),
                                None,
                            );
                        }
                        Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                            let err = ToolExecutionOutput::err(
                                "task",
                                "Background subagent terminated unexpectedly.",
                            );
                            sub.cached_result = Some(err.clone());
                            sub.notified_done = true;
                            return err;
                        }
                    }
                }
            }
            ToolExecutionOutput::err("task_control", format!("No result handle for `{id}`."))
        }
        "stop" => {
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if id.is_empty() {
                return ToolExecutionOutput::err("task_control", "Missing required string `id`.");
            }
            let Some(sub) = bg.get_mut(id) else {
                return ToolExecutionOutput::err(
                    "task_control",
                    format!("Unknown background subagent `{id}`."),
                );
            };
            let _ = sub.cancel_tx.send(true);
            ToolExecutionOutput::ok(
                format!("task_control stop {id}"),
                format!("Sent cancellation signal to background subagent `{id}`."),
                None,
            )
        }
        other => ToolExecutionOutput::err(
            "task_control",
            format!("Unknown action `{other}`. Use `list`, `output`, or `stop`."),
        ),
    }
}

/// Returns `true` for tools allowed in lightweight Chat mode (no filesystem or shell access).
pub fn is_chat_only_tool(name: &str) -> bool {
    matches!(name, "web_search" | "web_fetch" | "wait")
}

fn is_parallel_read_only_subagent(args: &Value) -> bool {
    let role = args
        .get("role")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    let worktree = args
        .get("worktree")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    matches!(
        role.as_deref(),
        None | Some("" | "explore" | "review" | "plan")
    ) || (role.as_deref() == Some("general") && worktree)
}

fn is_parallel_safe_read_tool(name: &str, args: &Value) -> bool {
    matches!(
        name,
        "read_file" | "list_files" | "grep" | "lsp" | "web_search" | "load_skill"
    ) || (name == "service"
        && matches!(
            args.get("action").and_then(Value::as_str),
            Some("logs" | "list")
        ))
}

fn tool_call_signature(name: &str, args: &Value) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in name.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash ^= b':' as u64;
    hash = hash.wrapping_mul(0x100000001b3);
    let canon = canonical_json_string(args);
    for b in canon.as_bytes() {
        if !b.is_ascii_whitespace() {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    hash
}

fn canonical_json_string(val: &Value) -> String {
    match val {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{k}:{}", canonical_json_string(&map[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(arr) => {
            let parts: Vec<String> = arr.iter().map(canonical_json_string).collect();
            format!("[{}]", parts.join(","))
        }
        other => other.to_string(),
    }
}

struct LoopDetector {
    recent: std::collections::VecDeque<u64>,
}

impl LoopDetector {
    fn new() -> Self {
        Self {
            recent: std::collections::VecDeque::with_capacity(10),
        }
    }

    fn record(&mut self, sig: u64) {
        if self.recent.len() >= 10 {
            self.recent.pop_front();
        }
        self.recent.push_back(sig);
    }

    fn record_and_check(&mut self, sig: u64) -> bool {
        self.record(sig);
        let len = self.recent.len();
        // 3 identical consecutive calls (A, A, A).
        if len >= 3
            && self.recent[len - 1] == self.recent[len - 2]
            && self.recent[len - 2] == self.recent[len - 3]
        {
            return true;
        }
        // 2-step cycle repeated 3 times (A, B, A, B, A, B).
        if len >= 6
            && self.recent[len - 1] == self.recent[len - 3]
            && self.recent[len - 3] == self.recent[len - 5]
            && self.recent[len - 2] == self.recent[len - 4]
            && self.recent[len - 4] == self.recent[len - 6]
        {
            return true;
        }
        false
    }
}

fn format_tool_schema_hint(registry: &ToolRegistry, name: &str) -> String {
    let Some(def) = registry.tool_definition(name) else {
        return String::new();
    };
    let req: Vec<&str> = def
        .parameters
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let props: Vec<&str> = def
        .parameters
        .get("properties")
        .and_then(Value::as_object)
        .map(|m| m.keys().map(String::as_str).collect())
        .unwrap_or_default();
    if req.is_empty() && props.is_empty() {
        String::new()
    } else if req.is_empty() {
        format!(" (properties: {})", props.join(", "))
    } else {
        format!(
            " (required: [{}]; properties: [{}])",
            req.join(", "),
            props.join(", ")
        )
    }
}

fn is_transient_provider_error(err: &ProviderError) -> bool {
    match err {
        ProviderError::HttpStatus { status, .. } => {
            matches!(status, 429 | 500 | 502 | 503 | 504 | 529)
        }
        ProviderError::Transport(_) => true,
        _ => false,
    }
}

async fn stream_chat_with_retry(
    provider: &dyn LlmProvider,
    req: &CompletionRequest,
    tx: &mpsc::UnboundedSender<AgentUiEvent>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Option<Result<crate::provider::ProviderStream, ProviderError>> {
    const BACKOFF_MS: [u64; 3] = [600, 1500, 3000];
    let mut attempt = 0usize;
    loop {
        let res = tokio::select! {
            res = provider.stream_chat(req.clone()) => res,
            _ = wait_for_cancel(cancel_rx) => return None,
        };
        match res {
            Ok(s) => return Some(Ok(s)),
            Err(err) if is_transient_provider_error(&err) && attempt < BACKOFF_MS.len() => {
                let delay_ms = BACKOFF_MS[attempt];
                attempt += 1;
                let _ = tx.send(AgentUiEvent::StatusNotice(format!(
                    "Transient provider error — retrying in {}ms ({attempt}/{})…",
                    delay_ms,
                    BACKOFF_MS.len()
                )));
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => {}
                    _ = wait_for_cancel(cancel_rx) => return None,
                }
            }
            Err(err) => return Some(Err(err)),
        }
    }
}

fn run_subagent<'a>(
    call_id: &'a str,
    role: &'a str,
    label: String,
    provider: Arc<dyn LlmProvider>,
    cwd: PathBuf,
    parent_cfg: &'a AgentConfig,
    parent_policy: Arc<Mutex<PolicyEngine>>,
    services: Arc<ServiceManager>,
    prompt: &'a str,
    max_steps: usize,
    parent_tx: &'a mpsc::UnboundedSender<AgentUiEvent>,
    cancel_rx: watch::Receiver<bool>,
) -> crate::provider::BoxFuture<'a, ToolExecutionOutput> {
    Box::pin(async move {
    let norm_role = match role.trim().to_ascii_lowercase().as_str() {
        "review" => "review",
        "plan" => "plan",
        "general" => "general",
        _ => "explore",
    };
    let role_prompt = match norm_role {
        "review" => "You are a concise read-only code review subagent. Audit observed code for bugs, edge cases, regressions, and security issues. Return prioritized findings with file paths and line numbers.",
        "plan" => "You are a concise read-only planning subagent. Inspect the codebase and return a crisp, ordered implementation plan with exact file paths and verification steps.",
        "general" => "You are a focused subagent worker. Complete the delegated subtask cleanly and return a concise summary of changes and verification results.",
        _ => "You are a concise read-only research subagent. Use read_file, list_files, grep, web_search, and web_fetch to gather observed facts and return a tight summary with exact file paths and line numbers.",
    };
    let mut sub_cfg = AgentConfig::new(
        parent_cfg.model.clone(),
        format!("{role_prompt}\n\nWorkspace: {}", cwd.display()),
    );
    sub_cfg.max_steps = max_steps;
    sub_cfg.global_skills_dir = parent_cfg.global_skills_dir.clone();
    sub_cfg.http_pool = parent_cfg.http_pool.clone();
    sub_cfg.web_search = parent_cfg.web_search.clone();
    sub_cfg.mcp_manager = if norm_role == "general" {
        parent_cfg.mcp_manager.clone()
    } else {
        None
    };
    sub_cfg.is_subagent = true;

    let sub_policy = if norm_role == "general" {
        parent_policy
    } else {
        let mut p = PolicyEngine::new(crate::policy::PermissionMode::Ask);
        p.read_only_sandbox = true;
        Arc::new(Mutex::new(p))
    };

    let mut snap = SubagentSnapshot {
        id: call_id.to_string(),
        role: norm_role.to_string(),
        label: label.clone(),
        step: 0,
        max_steps,
        running: true,
        is_error: false,
        last_tool: String::new(),
        summary: "starting...".into(),
        activity_log: Vec::new(),
        output_preview: String::new(),
    };
    let _ = parent_tx.send(AgentUiEvent::SubagentUpdated(snap.clone()));

    let (sub_tx, mut sub_rx) = mpsc::unbounded_channel();
    let sub_history = vec![Message::user(prompt)];
    let mut loop_fut: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
        Box::pin(run_agent_loop(
        provider,
        cwd,
        sub_cfg,
        sub_history,
        sub_policy,
        services,
        sub_tx,
        cancel_rx,
    ));

    let mut final_text = String::new();
    let mut error_msg: Option<String> = None;
    let mut loop_done = false;
    while !loop_done {
        tokio::select! {
            _ = &mut loop_fut => {
                loop_done = true;
            }
            ev = sub_rx.recv() => {
                let Some(ev) = ev else { break; };
                match ev {
                    AgentUiEvent::TextDelta(d) => {
                        final_text.push_str(&d);
                        let tail_start = final_text
                            .len()
                            .saturating_sub(1200);
                        let safe_start = (tail_start..=final_text.len())
                            .find(|&i| final_text.is_char_boundary(i))
                            .unwrap_or(final_text.len());
                        snap.output_preview = final_text[safe_start..].to_string();
                        if d.contains('\n') || final_text.len() % 120 < d.len() {
                            let _ = parent_tx.send(AgentUiEvent::SubagentUpdated(snap.clone()));
                        }
                    }
                    AgentUiEvent::ToolStarted { name, target, .. } => {
                        snap.step = (snap.step + 1).min(max_steps);
                        snap.last_tool = if target.is_empty() {
                            name
                        } else {
                            format!("{name} {target}")
                        };
                        snap.summary = format!("running {}", snap.last_tool);
                        if snap.activity_log.len() >= 40 {
                            snap.activity_log.remove(0);
                        }
                        snap.activity_log.push(format!("⠋ {}", snap.last_tool));
                        let _ = parent_tx.send(AgentUiEvent::SubagentUpdated(snap.clone()));
                    }
                    AgentUiEvent::ToolFinished {
                        name,
                        summary,
                        is_error,
                        ..
                    } => {
                        let glyph = if is_error { "✗" } else { "✓" };
                        let entry_text = if summary.trim().is_empty() {
                            name
                        } else {
                            summary.trim().to_string()
                        };
                        if let Some(last) = snap.activity_log.last_mut()
                            && last.starts_with("⠋ ")
                        {
                            *last = format!("{glyph} {entry_text}");
                        } else {
                            if snap.activity_log.len() >= 40 {
                                snap.activity_log.remove(0);
                            }
                            snap.activity_log.push(format!("{glyph} {entry_text}"));
                        }
                        let _ = parent_tx.send(AgentUiEvent::SubagentUpdated(snap.clone()));
                    }
                    AgentUiEvent::ApprovalNeeded(req) => {
                        // Forward approval requests from `general` subagents to the user.
                        let _ = parent_tx.send(AgentUiEvent::ApprovalNeeded(req));
                    }
                    AgentUiEvent::Failed(e) => error_msg = Some(e),
                    AgentUiEvent::Cancelled { .. } => error_msg = Some("Subagent cancelled.".into()),
                    _ => {}
                }
            }
        }
    }
    while let Ok(ev) = sub_rx.try_recv() {
        match ev {
            AgentUiEvent::TextDelta(d) => final_text.push_str(&d),
            AgentUiEvent::Failed(e) => error_msg = Some(e),
            AgentUiEvent::Cancelled { .. } => error_msg = Some("Subagent cancelled.".into()),
            _ => {}
        }
    }

    snap.running = false;
    if let Some(err) = error_msg {
        snap.is_error = true;
        snap.summary = err.chars().take(120).collect();
        let _ = parent_tx.send(AgentUiEvent::SubagentUpdated(snap));
        ToolExecutionOutput::err(
            format!("task [{norm_role}] {label}"),
            format!("Subagent stopped: {err}\n{final_text}"),
        )
    } else if final_text.trim().is_empty() {
        snap.summary = "done (empty summary)".into();
        let _ = parent_tx.send(AgentUiEvent::SubagentUpdated(snap));
        ToolExecutionOutput::ok(
            format!("task [{norm_role}] {label}"),
            "Subagent finished with no summary text.",
            None,
        )
    } else {
        let trimmed = final_text.trim();
        snap.summary = trimmed.lines().next().unwrap_or("").chars().take(120).collect();
        snap.output_preview = trimmed.chars().take(2000).collect();
        let _ = parent_tx.send(AgentUiEvent::SubagentUpdated(snap));
        ToolExecutionOutput::ok(format!("task [{norm_role}] {label}"), trimmed, None)
    }
    })
}

fn is_context_overflow_error(err: &ProviderError) -> bool {
    let ProviderError::HttpStatus { status, body } = err else {
        return false;
    };
    if !matches!(status, 400 | 413) {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("context length")
        || lower.contains("context_length")
        || lower.contains("maximum context")
        || lower.contains("prompt is too long")
        || lower.contains("too many tokens")
}

async fn run_cancellable_tool(
    cwd: &PathBuf,
    call_id: &str,
    name: &str,
    arguments: &Value,
    services: &ServiceManager,
    config: &AgentConfig,
    ui_tx: &mpsc::UnboundedSender<AgentUiEvent>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Option<ToolExecutionOutput> {
    if let Some(mcp) = config
        .mcp_manager
        .as_deref()
        .filter(|_| name.starts_with("mcp__"))
    {
        let mut mcp_fut = Box::pin(mcp.call_tool(name, arguments.clone()));
        return tokio::select! {
            out = &mut mcp_fut => Some(out),
            _ = wait_for_cancel(cancel_rx) => None,
        };
    }

    let (stream_tx, mut stream_rx) = mpsc::unbounded_channel();
    let cid = call_id.to_string();
    let ui_forward = ui_tx.clone();
    let forwarder = tokio::spawn(async move {
        while let Some(delta) = stream_rx.recv().await {
            let _ = ui_forward.send(AgentUiEvent::ToolOutputDelta {
                id: cid.clone(),
                delta,
            });
        }
    });

    let result = {
        let mut exec_fut = Box::pin(execute_tool_with_runtime(
            cwd,
            name,
            arguments,
            ToolRuntimeContext {
                output_tx: Some(stream_tx),
                services: Some(services),
                global_skills_dir: config.global_skills_dir.as_deref(),
                http_pool: config.http_pool.as_ref(),
                web_search: Some(&config.web_search),
            },
        ));
        tokio::select! {
            out = &mut exec_fut => Some(out),
            _ = wait_for_cancel(cancel_rx) => None,
        }
    };
    let _ = forwarder.await;
    result
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    loop {
        if *cancel_rx.borrow() {
            return;
        }
        if cancel_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

fn emit_cancelled_tool_results(
    pending: &[(String, String, Value)],
    history: &mut Vec<Message>,
    tx: &mpsc::UnboundedSender<AgentUiEvent>,
) {
    for (call_id, name, _) in pending {
        let _ = tx.send(AgentUiEvent::ToolFinished {
            id: call_id.clone(),
            name: name.clone(),
            summary: format!("{name} cancelled"),
            output: "Cancelled by user.".into(),
            diff: None,
            is_error: true,
        });
        let msg = Message::tool_result(call_id.clone(), "Cancelled by user.", true);
        history.push(msg.clone());
        let _ = tx.send(AgentUiEvent::MessageProduced(msg));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::PermissionMode;
    use crate::provider::{BoxFuture, ProviderError, ProviderStream};
    use serde_json::json;
    use std::collections::VecDeque;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct MockProvider {
        turns: Arc<std::sync::Mutex<VecDeque<Vec<ProviderEvent>>>>,
    }

    impl MockProvider {
        fn new(turns: Vec<Vec<ProviderEvent>>) -> Self {
            Self {
                turns: Arc::new(std::sync::Mutex::new(VecDeque::from(turns))),
            }
        }
    }

    impl LlmProvider for MockProvider {
        fn id(&self) -> &str {
            "mock"
        }

        fn stream_chat(
            &self,
            _request: CompletionRequest,
        ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
            let events = self
                .turns
                .lock()
                .expect("mock mutex")
                .pop_front()
                .unwrap_or_else(|| vec![ProviderEvent::Done(StopReason::EndTurn)]);
            Box::pin(async move {
                let (tx, rx) = mpsc::channel(events.len().max(1));
                for ev in events {
                    let _ = tx.send(Ok(ev)).await;
                }
                Ok(rx)
            })
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("g_code_agent_{tag}_{nanos}"));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[tokio::test]
    async fn executes_read_tool_then_completes_final_answer() {
        let cwd = temp_dir("read_loop");
        fs::write(cwd.join("notes.txt"), "rust-agent-ok\n").unwrap();

        let provider: Arc<dyn LlmProvider> = Arc::new(MockProvider::new(vec![
            vec![
                ProviderEvent::TextDelta("Checking file...".into()),
                ProviderEvent::ToolCallStart {
                    index: 0,
                    id: "call_1".into(),
                    name: "read_file".into(),
                },
                ProviderEvent::ToolCallArgsDelta {
                    index: 0,
                    delta: r#"{"path":"notes.txt"}"#.into(),
                },
                ProviderEvent::Done(StopReason::ToolUse),
            ],
            vec![
                ProviderEvent::TextDelta("Found rust-agent-ok.".into()),
                ProviderEvent::Done(StopReason::EndTurn),
            ],
        ]));

        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let policy = Arc::new(Mutex::new(PolicyEngine::new(PermissionMode::Ask)));
        let services = Arc::new(ServiceManager::new());

        run_agent_loop(
            provider,
            cwd.clone(),
            AgentConfig::new("mock-model", "sys"),
            vec![Message::user("Read notes.txt")],
            policy,
            services,
            tx,
            cancel_rx,
        )
        .await;

        let mut finished_tools = Vec::new();
        let mut final_stop = None;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentUiEvent::ToolFinished {
                    name,
                    output,
                    is_error,
                    ..
                } => {
                    finished_tools.push((name, output, is_error));
                }
                AgentUiEvent::Completed { stop_reason, steps } => {
                    final_stop = Some((stop_reason, steps));
                }
                AgentUiEvent::ApprovalNeeded(_) => {
                    panic!("read_file inside workspace should auto-allow")
                }
                _ => {}
            }
        }

        assert_eq!(finished_tools.len(), 1);
        assert_eq!(finished_tools[0].0, "read_file");
        assert!(!finished_tools[0].2);
        assert!(finished_tools[0].1.contains("rust-agent-ok"));
        assert_eq!(final_stop, Some((StopReason::EndTurn, 2)));

        let _ = fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    async fn prompts_on_write_in_ask_mode_and_honors_allow_or_deny() {
        let cwd = temp_dir("approval");

        let provider: Arc<dyn LlmProvider> = Arc::new(MockProvider::new(vec![
            vec![
                ProviderEvent::ToolCallStart {
                    index: 0,
                    id: "w1".into(),
                    name: "write_file".into(),
                },
                ProviderEvent::ToolCallArgsDelta {
                    index: 0,
                    delta: json!({"path": "out.txt", "content": "hello\n"}).to_string(),
                },
                ProviderEvent::Done(StopReason::ToolUse),
            ],
            vec![
                ProviderEvent::TextDelta("Done.".into()),
                ProviderEvent::Done(StopReason::EndTurn),
            ],
        ]));

        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let policy = Arc::new(Mutex::new(PolicyEngine::new(PermissionMode::Ask)));
        let services = Arc::new(ServiceManager::new());

        let handle = tokio::spawn(run_agent_loop(
            provider,
            cwd.clone(),
            AgentConfig::new("mock-model", "sys"),
            vec![Message::user("Create out.txt")],
            policy,
            services,
            tx,
            cancel_rx,
        ));

        let mut saw_completed = false;
        while let Some(ev) = rx.recv().await {
            match ev {
                AgentUiEvent::ApprovalNeeded(req) => {
                    assert_eq!(req.preview.tool_name, "write_file");
                    let _ = req.reply_tx.send(ApprovalDecision::AllowOnce);
                }
                AgentUiEvent::Completed { .. } => {
                    saw_completed = true;
                    break;
                }
                _ => {}
            }
        }

        handle.await.unwrap();
        assert!(saw_completed);
        assert_eq!(fs::read_to_string(cwd.join("out.txt")).unwrap(), "hello\n");

        let _ = fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    async fn deny_sends_error_tool_result_and_auto_allows_workspace_write() {
        let cwd = temp_dir("deny_and_auto");

        // 1. Deny write_file in Ask mode -> file should not be created, loop continues cleanly.
        let deny_provider: Arc<dyn LlmProvider> = Arc::new(MockProvider::new(vec![
            vec![
                ProviderEvent::ToolCallStart {
                    index: 0,
                    id: "w_deny".into(),
                    name: "write_file".into(),
                },
                ProviderEvent::ToolCallArgsDelta {
                    index: 0,
                    delta: json!({"path": "blocked.txt", "content": "nope"}).to_string(),
                },
                ProviderEvent::Done(StopReason::ToolUse),
            ],
            vec![
                ProviderEvent::TextDelta("Understood, skipped write.".into()),
                ProviderEvent::Done(StopReason::EndTurn),
            ],
        ]));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let policy = Arc::new(Mutex::new(PolicyEngine::new(PermissionMode::Ask)));
        let services = Arc::new(ServiceManager::new());

        let handle = tokio::spawn(run_agent_loop(
            deny_provider,
            cwd.clone(),
            AgentConfig::new("mock-model", "sys"),
            vec![Message::user("Create blocked.txt")],
            policy,
            services.clone(),
            tx,
            cancel_rx,
        ));

        let mut saw_error_result = false;
        while let Some(ev) = rx.recv().await {
            match ev {
                AgentUiEvent::ApprovalNeeded(req) => {
                    let _ = req
                        .reply_tx
                        .send(ApprovalDecision::Deny("not allowed".into()));
                }
                AgentUiEvent::ToolFinished { is_error, .. } => saw_error_result = is_error,
                AgentUiEvent::Completed { .. } => break,
                _ => {}
            }
        }
        handle.await.unwrap();
        assert!(saw_error_result);
        assert!(!cwd.join("blocked.txt").exists());

        // 2. Auto mode writes workspace file without prompting.
        let auto_provider: Arc<dyn LlmProvider> = Arc::new(MockProvider::new(vec![
            vec![
                ProviderEvent::ToolCallStart {
                    index: 0,
                    id: "w_auto".into(),
                    name: "write_file".into(),
                },
                ProviderEvent::ToolCallArgsDelta {
                    index: 0,
                    delta: json!({"path": "auto.txt", "content": "yes"}).to_string(),
                },
                ProviderEvent::Done(StopReason::ToolUse),
            ],
            vec![ProviderEvent::Done(StopReason::EndTurn)],
        ]));
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let (_cancel_tx2, cancel_rx2) = watch::channel(false);
        let auto_policy = Arc::new(Mutex::new(PolicyEngine::new(PermissionMode::Auto)));
        run_agent_loop(
            auto_provider,
            cwd.clone(),
            AgentConfig::new("mock-model", "sys"),
            vec![Message::user("Create auto.txt")],
            auto_policy,
            services,
            tx2,
            cancel_rx2,
        )
        .await;
        while let Ok(ev) = rx2.try_recv() {
            if matches!(ev, AgentUiEvent::ApprovalNeeded(_)) {
                panic!("Auto mode must not prompt for workspace write_file");
            }
        }
        assert_eq!(fs::read_to_string(cwd.join("auto.txt")).unwrap(), "yes");

        let _ = fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    async fn tool_search_activates_deferred_tool_without_prompt() {
        let cwd = std::env::temp_dir().join("g_code_agent_tool_search");
        let _ = fs::create_dir_all(&cwd);

        let provider: Arc<dyn LlmProvider> = Arc::new(MockProvider::new(vec![
            vec![
                ProviderEvent::ToolCallStart {
                    index: 0,
                    id: "ts1".into(),
                    name: TOOL_SEARCH_NAME.into(),
                },
                ProviderEvent::ToolCallArgsDelta {
                    index: 0,
                    delta: json!({"query": "github"}).to_string(),
                },
                ProviderEvent::Done(StopReason::ToolUse),
            ],
            vec![
                ProviderEvent::TextDelta("Activated.".into()),
                ProviderEvent::Done(StopReason::EndTurn),
            ],
        ]));

        let mut cfg = AgentConfig::new("mock-model", "sys");
        cfg.deferred_tools.push(DeferredTool {
            definition: crate::model::ToolDefinition {
                name: "mcp__github__list_issues".into(),
                description: "List GitHub issues".into(),
                parameters: json!({"type": "object", "properties": {}}),
            },
            source_label: "mcp:github".into(),
            keywords: vec!["github".into(), "issues".into()],
            read_only_hint: true,
        });

        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let policy = Arc::new(Mutex::new(PolicyEngine::new(PermissionMode::Ask)));
        let services = Arc::new(ServiceManager::new());

        run_agent_loop(
            provider,
            cwd.clone(),
            cfg,
            vec![Message::user("Find github tools")],
            policy,
            services,
            tx,
            cancel_rx,
        )
        .await;

        let mut output = String::new();
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentUiEvent::ApprovalNeeded(_) => panic!("tool_search must auto-allow"),
                AgentUiEvent::ToolFinished {
                    name,
                    output: out,
                    is_error,
                    ..
                } if name == TOOL_SEARCH_NAME => {
                    assert!(!is_error);
                    output = out;
                }
                _ => {}
            }
        }
        assert!(output.contains("mcp__github__list_issues"));
        let _ = fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    async fn auto_compact_triggers_at_75_percent_usage_during_loop() {
        let cwd = std::env::temp_dir().join("g_code_agent_compact");
        let _ = fs::create_dir_all(&cwd);

        // Turn 1: emits high Usage (>75% of 1000 = 750) + tool call so loop advances to step 1.
        // Step 1 pre-flight calls summarizer -> Provider consumes turn 2 for summary -> then step 1 consumes turn 3!
        let provider: Arc<dyn LlmProvider> = Arc::new(MockProvider::new(vec![
            vec![
                ProviderEvent::Usage(TokenUsage {
                    input_tokens: 800,
                    output_tokens: 20,
                    ..Default::default()
                }),
                ProviderEvent::ToolCallStart {
                    index: 0,
                    id: "lf1".into(),
                    name: "list_files".into(),
                },
                ProviderEvent::ToolCallArgsDelta {
                    index: 0,
                    delta: "{}".into(),
                },
                ProviderEvent::Done(StopReason::ToolUse),
            ],
            vec![
                ProviderEvent::TextDelta("### 1. Goal\nCompacted summary.".into()),
                ProviderEvent::Done(StopReason::EndTurn),
            ],
            vec![
                ProviderEvent::TextDelta("All clear after compact.".into()),
                ProviderEvent::Done(StopReason::EndTurn),
            ],
        ]));

        let mut cfg = AgentConfig::new("mock-model", "sys");
        cfg.context_window = 1000;

        let mut history = Vec::new();
        for i in 0..8 {
            history.push(Message::user(format!("user turn {i}")));
        }

        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let policy = Arc::new(Mutex::new(PolicyEngine::new(PermissionMode::Ask)));
        let services = Arc::new(ServiceManager::new());

        run_agent_loop(provider, cwd.clone(), cfg, history, policy, services, tx, cancel_rx).await;

        let mut compacted_summary = None;
        while let Ok(ev) = rx.try_recv() {
            if let AgentUiEvent::ContextCompacted { summary, .. } = ev {
                compacted_summary = Some(summary);
            }
        }
        assert_eq!(
            compacted_summary.as_deref(),
            Some("### 1. Goal\nCompacted summary.")
        );
        let _ = fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    async fn mcp_tool_call_completes_without_forwarder_deadlock() {
        let cwd = std::env::temp_dir().join("g_code_agent_mcp_no_deadlock");
        let _ = fs::create_dir_all(&cwd);

        let mut cfg = AgentConfig::new("mock-model", "sys");
        cfg.mcp_manager = Some(Arc::new(McpManager::new()));
        let services = Arc::new(ServiceManager::new());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);

        let out = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            run_cancellable_tool(
                &cwd,
                "call_mcp_1",
                "mcp__browse__status",
                &json!({}),
                &services,
                &cfg,
                &ui_tx,
                &mut cancel_rx,
            ),
        )
        .await
        .expect("MCP tool dispatch must not deadlock waiting on stream_tx drop")
        .expect("expected ToolExecutionOutput");

        assert!(out.is_error);
        assert!(out.output.contains("not connected"));
        let _ = fs::remove_dir_all(&cwd);
    }

    #[test]
    fn loop_detector_catches_repeated_and_cyclic_calls() {
        let mut det = LoopDetector::new();
        let a = tool_call_signature("mcp__browse__execute", &json!({ "command": "x" }));
        let b = tool_call_signature("mcp__browse__status", &json!({}));

        assert!(!det.record_and_check(a));
        assert!(!det.record_and_check(a));
        assert!(det.record_and_check(a)); // 3rd identical call triggers!

        let mut cyc = LoopDetector::new();
        assert!(!cyc.record_and_check(a));
        assert!(!cyc.record_and_check(b));
        assert!(!cyc.record_and_check(a));
        assert!(!cyc.record_and_check(b));
        assert!(!cyc.record_and_check(a));
        assert!(cyc.record_and_check(b)); // A-B-A-B-A-B cycle triggers!
    }

    #[test]
    fn infer_context_window_budgets_gemini_models_at_1m_not_mini_32k() {
        // "gemini" contains "mini" but must not hit the small-model 32k budget.
        assert_eq!(infer_context_window("gemini-1.5-flash"), 1_000_000);
        assert_eq!(infer_context_window("google/gemini-2.0-flash"), 1_000_000);
        assert_eq!(infer_context_window("gemini-3-pro"), 1_000_000);
        // Non-gemini "mini" models still get the small budget.
        assert_eq!(infer_context_window("phi-3-mini"), 32_000);
        // Unrelated families keep their existing budgets.
        assert_eq!(infer_context_window("claude-sonnet-4-6"), 200_000);
        assert_eq!(infer_context_window("gpt-4.1-mini"), 1_000_000);
    }
}
