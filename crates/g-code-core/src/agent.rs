//! Autonomous multi-step agent loop orchestrating LLM streaming, tool calls, and policy checks.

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
    let mut registry = ToolRegistry::new(tool_definitions());
    registry.extend_deferred(config.deferred_tools.clone());

    let mut last_input_tokens: u64 = 0;
    let mut auto_compact_retries: usize = 0;

    for step in 0..config.max_steps {
        if *cancel_rx.borrow() {
            let _ = tx.send(AgentUiEvent::Cancelled { steps: step });
            return;
        }

        if config.auto_compact
            && auto_compact_retries < MAX_AUTO_COMPACT_RETRIES
            && should_auto_compact(
                &config.system_prompt,
                &history,
                last_input_tokens,
                config.context_window,
            )
        {
            let _ = tx.send(AgentUiEvent::StatusNotice(
                "Context reached 75% — compacting earlier turns…".into(),
            ));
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
                last_input_tokens = estimate_history_tokens(&config.system_prompt, &history);
                auto_compact_retries += 1;
                let _ = tx.send(AgentUiEvent::ContextCompacted {
                    summary: outcome.summary,
                    compacted_messages: outcome.compacted_messages,
                    dropped_count: outcome.dropped_count,
                    kept_count,
                });
            } else {
                auto_compact_retries += 1;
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

        let stream_res = tokio::select! {
            res = provider.stream_chat(req) => res,
            _ = wait_for_cancel(&mut cancel_rx) => {
                let _ = tx.send(AgentUiEvent::Cancelled { steps: step });
                return;
            }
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

        if tool_calls.is_empty() {
            let _ = tx.send(AgentUiEvent::Completed {
                stop_reason,
                steps: step + 1,
            });
            return;
        }

        for (idx, (call_id, name, arguments)) in tool_calls.iter().enumerate() {
            if *cancel_rx.borrow() {
                emit_cancelled_tool_results(&tool_calls[idx..], &mut history, &tx);
                let _ = tx.send(AgentUiEvent::Cancelled { steps: step + 1 });
                return;
            }

            let _ = tx.send(AgentUiEvent::ToolStarted {
                id: call_id.clone(),
                name: name.clone(),
                target: summarize_tool_target(name, arguments),
            });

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
                let guard = policy.lock().expect("policy mutex poisoned");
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
                                    .expect("policy mutex poisoned")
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
                            emit_cancelled_tool_results(&tool_calls[idx..], &mut history, &tx);
                            let _ = tx.send(AgentUiEvent::Cancelled { steps: step + 1 });
                            return;
                        }
                    }
                }
            };

            let Some(result) = outcome else {
                emit_cancelled_tool_results(&tool_calls[idx..], &mut history, &tx);
                let _ = tx.send(AgentUiEvent::Cancelled { steps: step + 1 });
                return;
            };

            let _ = tx.send(AgentUiEvent::ToolFinished {
                id: call_id.clone(),
                name: name.clone(),
                summary: result.summary.clone(),
                output: result.output.clone(),
                diff: result.diff.clone(),
                is_error: result.is_error,
            });

            let mut tool_msg = Message::tool_result(call_id.clone(), result.output, result.is_error);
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
    }

    let _ = tx.send(AgentUiEvent::Failed(format!(
        "Agent reached the step limit ({} steps).",
        config.max_steps
    )));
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
}
