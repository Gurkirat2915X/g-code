//! Bottom-right 200k context ring indicator and detailed Token Breakdown modal (`Ctrl+U` / `/usage`).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{AppState, ChatRole};
use crate::widgets::{self, Theme};

/// Baseline context window shown in the TUI gauge (`200k` tokens).
pub const CONTEXT_WINDOW_LIMIT: u64 = 200_000;

/// Estimated token breakdown across the active conversation's parts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ContextBreakdown {
    pub system_tokens: u64,
    pub user_tokens: u64,
    pub thinking_tokens: u64,
    pub reply_tokens: u64,
    pub draft_tokens: u64,
}

impl ContextBreakdown {
    pub fn total(&self) -> u64 {
        self.system_tokens
            + self.user_tokens
            + self.thinking_tokens
            + self.reply_tokens
            + self.draft_tokens
    }
}

/// Estimates token count (~4 chars/token) cleanly for context composition bars.
pub fn estimate_tokens(text: &str) -> u64 {
    let chars = if text.is_ascii() {
        text.len()
    } else {
        text.chars().count()
    } as u64;
    if chars == 0 { 0 } else { chars.div_ceil(4) }
}

/// Computes live context token composition from `state`.
pub fn compute_context_breakdown(state: &AppState, system_prompt: &str) -> ContextBreakdown {
    let image_count: u64 = state
        .history
        .iter()
        .flat_map(|m| m.content.iter())
        .filter(|b| matches!(b, g_code_core::ContentBlock::Image { .. }))
        .count() as u64;
    let draft_images: u64 = state.pending_images.len() as u64;
    let mut bd = ContextBreakdown {
        system_tokens: estimate_tokens(system_prompt),
        draft_tokens: estimate_tokens(&state.composer.text) + draft_images * 1600,
        user_tokens: image_count * 1600,
        ..Default::default()
    };
    for entry in &state.entries {
        match entry.role {
            ChatRole::User => bd.user_tokens += estimate_tokens(&entry.content),
            ChatRole::Assistant => {
                bd.thinking_tokens += estimate_tokens(&entry.thinking);
                bd.reply_tokens += estimate_tokens(&entry.content);
            }
            ChatRole::System => {}
        }
    }
    bd
}

pub(crate) fn compute_context_breakdown_cached(
    state: &mut AppState,
    system_prompt: &str,
) -> ContextBreakdown {
    let sys_ptr = system_prompt.as_ptr() as usize;
    let sys_len = system_prompt.len();
    if state.usage_cache.system_ptr != sys_ptr || state.usage_cache.system_len != sys_len {
        state.usage_cache.system_ptr = sys_ptr;
        state.usage_cache.system_len = sys_len;
        state.usage_cache.system_tokens = estimate_tokens(system_prompt);
    }
    compute_cached_with_sys(state)
}

pub(crate) fn compute_state_breakdown_cached(state: &mut AppState) -> ContextBreakdown {
    let sys_ptr = state.cached_system_prompt.as_ptr() as usize;
    let sys_len = state.cached_system_prompt.len();
    if state.usage_cache.system_ptr != sys_ptr || state.usage_cache.system_len != sys_len {
        state.usage_cache.system_ptr = sys_ptr;
        state.usage_cache.system_len = sys_len;
        state.usage_cache.system_tokens = estimate_tokens(&state.cached_system_prompt);
    }
    compute_cached_with_sys(state)
}

fn compute_cached_with_sys(state: &mut AppState) -> ContextBreakdown {
    let prefix_end = state.entries.len().saturating_sub(1);
    if prefix_end < state.usage_cache.prefix_count {
        state.usage_cache.invalidate_entries();
    }
    while state.usage_cache.prefix_count < prefix_end {
        let entry = &state.entries[state.usage_cache.prefix_count];
        match entry.role {
            ChatRole::User => state.usage_cache.prefix_user += estimate_tokens(&entry.content),
            ChatRole::Assistant => {
                state.usage_cache.prefix_thinking += estimate_tokens(&entry.thinking);
                state.usage_cache.prefix_reply += estimate_tokens(&entry.content);
            }
            ChatRole::System => {}
        }
        state.usage_cache.prefix_count += 1;
    }

    if state.history.len() < state.usage_cache.prefix_history_count {
        state.usage_cache.prefix_history_count = 0;
        state.usage_cache.prefix_image_count = 0;
    }
    while state.usage_cache.prefix_history_count < state.history.len() {
        let imgs = state.history[state.usage_cache.prefix_history_count]
            .content
            .iter()
            .filter(|b| matches!(b, g_code_core::ContentBlock::Image { .. }))
            .count() as u64;
        state.usage_cache.prefix_image_count += imgs;
        state.usage_cache.prefix_history_count += 1;
    }

    let draft_len = state.composer.text.len();
    if draft_len != state.usage_cache.last_draft_len {
        state.usage_cache.last_draft_len = draft_len;
        state.usage_cache.last_draft_tokens = estimate_tokens(&state.composer.text);
    }

    let draft_images: u64 = state.pending_images.len() as u64;
    let hist_images: u64 = state.usage_cache.prefix_image_count;
    let mut bd = ContextBreakdown {
        system_tokens: state.usage_cache.system_tokens,
        user_tokens: state.usage_cache.prefix_user + hist_images * 1600,
        thinking_tokens: state.usage_cache.prefix_thinking,
        reply_tokens: state.usage_cache.prefix_reply,
        draft_tokens: state.usage_cache.last_draft_tokens + draft_images * 1600,
    };
    if let Some(last) = state.entries.last()
        && !state.entries.is_empty()
        && state.usage_cache.prefix_count < state.entries.len()
    {
        match last.role {
            ChatRole::User => {
                if last.content.len() != state.usage_cache.last_content_len {
                    state.usage_cache.last_content_len = last.content.len();
                    state.usage_cache.last_content_tokens = estimate_tokens(&last.content);
                }
                bd.user_tokens += state.usage_cache.last_content_tokens;
            }
            ChatRole::Assistant => {
                if last.thinking.len() != state.usage_cache.last_thinking_len {
                    state.usage_cache.last_thinking_len = last.thinking.len();
                    state.usage_cache.last_thinking_tokens = estimate_tokens(&last.thinking);
                }
                if last.content.len() != state.usage_cache.last_content_len {
                    state.usage_cache.last_content_len = last.content.len();
                    state.usage_cache.last_content_tokens = estimate_tokens(&last.content);
                }
                bd.thinking_tokens += state.usage_cache.last_thinking_tokens;
                bd.reply_tokens += state.usage_cache.last_content_tokens;
            }
            ChatRole::System => {}
        }
    }
    bd
}

fn total_tokens_from_breakdown(state: &AppState, bd: &ContextBreakdown) -> u64 {
    match state.last_usage {
        Some(u) if !state.entries.is_empty() => {
            u.total().saturating_add(bd.draft_tokens).max(bd.total())
        }
        _ if !state.entries.is_empty() || !state.composer.text.is_empty() => bd.total(),
        _ => 0,
    }
}

/// Returns total active context tokens (latest provider count + unsent draft, or live estimate).
pub fn current_context_tokens(state: &AppState, system_prompt: &str) -> u64 {
    let bd = compute_context_breakdown(state, system_prompt);
    total_tokens_from_breakdown(state, &bd)
}

/// Formats compact counts (`850` -> `"850"`, `1420` -> `"1.4k"`, `200000` -> `"200k"`).
pub fn format_compact_tokens(n: u64) -> String {
    if n >= 100_000 {
        format!("{}k", n / 1_000)
    } else if n >= 1_000 {
        let tenths = (n % 1_000) / 100;
        if tenths == 0 {
            format!("{}k", n / 1_000)
        } else {
            format!("{}.{}k", n / 1_000, tenths)
        }
    } else {
        n.to_string()
    }
}

/// Selects a circle progress glyph (`○ ◔ ◑ ◕ ●`) for `pct` of 200k context.
pub fn context_ring_glyph(pct: f64) -> &'static str {
    if pct <= 0.2 {
        "○"
    } else if pct < 25.0 {
        "◔"
    } else if pct < 50.0 {
        "◑"
    } else if pct < 85.0 {
        "◕"
    } else {
        "●"
    }
}

/// Returns the compact circle badge label & display color for the footer right edge.
pub fn footer_context_badge(
    state: &AppState,
    system_prompt: &str,
    theme: &Theme,
) -> (String, String, ratatui::style::Color) {
    let limit = active_context_limit(&state.active_model);
    format_context_badge(current_context_tokens(state, system_prompt), limit, theme)
}

pub(crate) fn footer_context_badge_for_state(
    state: &mut AppState,
    theme: &Theme,
) -> (String, String, ratatui::style::Color) {
    let bd = compute_state_breakdown_cached(state);
    let used = total_tokens_from_breakdown(state, &bd);
    let limit = active_context_limit(&state.active_model);
    format_context_badge(used, limit, theme)
}

fn active_context_limit(model: &str) -> u64 {
    g_code_core::infer_context_window(model).max(1)
}

fn format_context_badge(
    used: u64,
    limit: u64,
    theme: &Theme,
) -> (String, String, ratatui::style::Color) {
    let pct = ((used as f64) / (limit as f64) * 100.0).min(100.0);
    let ring = context_ring_glyph(pct);
    let color = if pct >= 80.0 {
        theme.error
    } else if pct >= 50.0 {
        theme.warning
    } else if used > 0 {
        theme.accent_soft
    } else {
        theme.muted
    };
    let text = format!(
        " {} {}/{} ({:.0}%) ",
        ring,
        format_compact_tokens(used),
        format_compact_tokens(limit),
        pct.round()
    );
    (ring.to_string(), text, color)
}

/// Renders the detailed 200k Context & Token Usage breakdown modal (`Ctrl+U` / click circle).
pub fn render_usage_modal(
    frame: &mut Frame,
    state: &mut AppState,
    system_prompt: &str,
    theme: &Theme,
) {
    let bd = if system_prompt.is_empty() {
        compute_state_breakdown_cached(state)
    } else {
        compute_context_breakdown_cached(state, system_prompt)
    };
    render_usage_modal_with_breakdown(frame, state, bd, theme);
}

pub(crate) fn render_usage_modal_for_state(
    frame: &mut Frame,
    state: &mut AppState,
    theme: &Theme,
) {
    let bd = compute_state_breakdown_cached(state);
    render_usage_modal_with_breakdown(frame, state, bd, theme);
}

fn render_usage_modal_with_breakdown(
    frame: &mut Frame,
    state: &mut AppState,
    bd: ContextBreakdown,
    theme: &Theme,
) {
    let mut modal_box = None;
    let inner = widgets::render_modal_shell(
        frame,
        " ✦ Token & Context Breakdown ",
        78,
        96,
        58,
        92,
        18,
        28,
        theme,
        &mut modal_box,
    );
    state.hitboxes.usage_modal = modal_box;

    let sections = Layout::vertical([
        Constraint::Min(10),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);

    let limit = active_context_limit(&state.active_model);
    let used = total_tokens_from_breakdown(state, &bd);
    let pct = ((used as f64) / (limit as f64) * 100.0).min(100.0);
    let remaining = limit.saturating_sub(used);
    let ring = context_ring_glyph(pct);
    let gauge_color = if pct >= 80.0 {
        theme.error
    } else if pct >= 50.0 {
        theme.warning
    } else {
        theme.accent_soft
    };

    let bar_w = (sections[0].width as usize).saturating_sub(6).clamp(24, 58);
    let mut lines: Vec<Line<'static>> = vec![
        Line::from(vec![
            Span::styled(format!("{ring} Context  "), theme.title_bold(gauge_color)),
            Span::styled(
                format!(
                    "{} / {}",
                    format_compact_tokens(used),
                    format_compact_tokens(limit)
                ),
                theme.title_bold(theme.text),
            ),
            Span::styled(
                format!(" ({pct:.1}%)"),
                Style::default().fg(gauge_color),
            ),
            Span::styled(
                format!("   ·   Free: {}", format_compact_tokens(remaining)),
                Style::default().fg(theme.text_dim),
            ),
        ]),
        stacked_context_bar(&bd, bar_w, limit, theme),
        Line::from(Span::styled(
            if state.active_profile.trim().is_empty() && state.active_model.trim().is_empty() {
                "  (no provider configured)".to_string()
            } else {
                format!("  {}:{}", state.active_profile, state.active_model)
            },
            Style::default().fg(theme.muted),
        )),
        widgets::divider_line(sections[0].width, theme),
    ];

    // Section 1: Last Turn (Provider Reported)
    let mut last_hdr = vec![Span::styled(
        "Last Turn ",
        theme.title_bold(theme.accent),
    )];
    if let Some(u) = state.last_usage
        && u.cached_tokens > 0
    {
        let cache_pct = (u.cached_tokens as f64 / u.input_tokens.max(1) as f64) * 100.0;
        last_hdr.push(Span::styled(
            format!(" cache {cache_pct:.0}% "),
            theme.pill_success(),
        ));
    }
    lines.push(Line::from(last_hdr));

    if let Some(u) = state.last_usage {
        let total = u.total().max(1);
        let in_pct = (u.input_tokens as f64 / total as f64) * 100.0;
        let out_pct = (u.output_tokens as f64 / total as f64) * 100.0;
        let stop = state
            .last_stop
            .as_ref()
            .map(|s| format!("{s:?}"))
            .unwrap_or_else(|| "—".into());

        lines.push(metric_bar_line(
            "  Input",
            u.input_tokens,
            in_pct,
            theme.accent_soft,
            theme,
        ));
        if u.cached_tokens > 0 {
            let cache_pct = (u.cached_tokens as f64 / u.input_tokens.max(1) as f64) * 100.0;
            lines.push(metric_bar_line(
                "    └ Cached",
                u.cached_tokens,
                cache_pct,
                theme.success,
                theme,
            ));
        }
        lines.push(metric_bar_line(
            "  Output",
            u.output_tokens,
            out_pct,
            theme.success,
            theme,
        ));
        if u.reasoning_tokens > 0 {
            let r_pct = (u.reasoning_tokens as f64 / u.output_tokens.max(1) as f64) * 100.0;
            lines.push(metric_bar_line(
                "    ├ Thinking",
                u.reasoning_tokens,
                r_pct,
                theme.warning,
                theme,
            ));
            let a_pct = (100.0 - r_pct).max(0.0);
            lines.push(metric_bar_line(
                "    └ Answer",
                u.answer_tokens(),
                a_pct,
                theme.text,
                theme,
            ));
        }
        lines.push(Line::from(Span::styled(
            format!(
                "  Total: {} tok   ·   Stop: {stop}",
                format_commas(u.total())
            ),
            Style::default().fg(theme.text_dim),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "  No provider usage reported yet — send a prompt for exact counts.",
            Style::default().fg(theme.muted),
        )));
    }

    // Section 2: Session Totals
    lines.push(Line::from(Span::styled(
        "Session Totals",
        theme.title_bold(theme.accent),
    )));
    let ses_total = state.session_usage.total();
    let avg = if state.session_turns > 0 {
        ses_total / state.session_turns as u64
    } else {
        0
    };
    lines.push(Line::from(vec![
        Span::styled("  Turns ", Style::default().fg(theme.muted)),
        Span::styled(
            format!("{}   ", state.session_turns),
            theme.title_bold(theme.text),
        ),
        Span::styled("In ", Style::default().fg(theme.muted)),
        Span::styled(
            format!("{}   ", format_compact_tokens(state.session_usage.input_tokens)),
            Style::default().fg(theme.accent_soft),
        ),
        Span::styled("Out ", Style::default().fg(theme.muted)),
        Span::styled(
            format!("{}   ", format_compact_tokens(state.session_usage.output_tokens)),
            Style::default().fg(theme.success),
        ),
        Span::styled("Total ", Style::default().fg(theme.muted)),
        Span::styled(
            format!("{}   ", format_compact_tokens(ses_total)),
            theme.title_bold(theme.text),
        ),
        Span::styled(
            format!("Avg/turn {}", format_compact_tokens(avg)),
            Style::default().fg(theme.text_dim),
        ),
    ]));

    // Section 3: Estimated Context Composition
    lines.push(Line::from(Span::styled(
        "Estimated Breakdown  (~4 chars/tok)",
        theme.title_bold(theme.accent),
    )));
    let ctx_total = bd.total().max(1);
    for (dot, label, count, color) in [
        ("●", "System", bd.system_tokens, theme.muted),
        ("●", "User", bd.user_tokens, theme.accent_soft),
        ("●", "Thinking", bd.thinking_tokens, theme.warning),
        ("●", "Replies", bd.reply_tokens, theme.success),
        ("●", "Draft", bd.draft_tokens, theme.accent),
    ] {
        let p = (count as f64 / ctx_total as f64) * 100.0;
        lines.push(metric_bar_line(
            &format!("  {dot} {label}"),
            count,
            p,
            color,
            theme,
        ));
    }

    frame.render_widget(Paragraph::new(lines), sections[0]);
    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[1].width, theme)),
        sections[1],
    );

    let footer = widgets::action_strip(
        &[("[Close Esc / Ctrl+U]", "usage_close")],
        sections[2].x,
        sections[2].y,
        " · ",
        theme,
        &mut Vec::new(),
    );
    let close_w = "[Close Esc / Ctrl+U]".chars().count() as u16;
    state.hitboxes.usage_close_btn = Some(Rect::new(
        sections[2].x,
        sections[2].y,
        close_w.min(sections[2].width),
        1,
    ));
    frame.render_widget(Paragraph::new(footer), sections[2]);
}

fn stacked_context_bar(
    bd: &ContextBreakdown,
    width: usize,
    limit: u64,
    theme: &Theme,
) -> Line<'static> {
    let denom = limit.max(bd.total()).max(1) as f64;
    let segments = [
        (bd.system_tokens, theme.muted),
        (bd.user_tokens, theme.accent_soft),
        (bd.thinking_tokens, theme.warning),
        (bd.reply_tokens, theme.success),
        (bd.draft_tokens, theme.accent),
    ];
    let mut spans = vec![Span::raw("  ")];
    let mut used_cells = 0usize;
    for (tokens, color) in segments {
        if tokens == 0 || used_cells >= width {
            continue;
        }
        let raw = ((tokens as f64 / denom) * width as f64).round() as usize;
        let cells = raw.max(1).min(width.saturating_sub(used_cells));
        spans.push(Span::styled("━".repeat(cells), Style::default().fg(color)));
        used_cells += cells;
    }
    let free_cells = width.saturating_sub(used_cells);
    if free_cells > 0 {
        spans.push(Span::styled(
            "─".repeat(free_cells),
            Style::default().fg(theme.surface),
        ));
    }
    Line::from(spans)
}

fn format_commas(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

fn metric_bar_line(
    label: &str,
    tokens: u64,
    pct: f64,
    color: ratatui::style::Color,
    theme: &Theme,
) -> Line<'static> {
    let w = 18usize;
    let filled = (((pct.clamp(0.0, 100.0) / 100.0) * w as f64).round() as usize).min(w);
    let mut spans = vec![
        Span::styled(format!("{label:<18} "), Style::default().fg(theme.text)),
        Span::styled("━".repeat(filled), Style::default().fg(color)),
    ];
    if filled < w {
        spans.push(Span::styled(
            "─".repeat(w - filled),
            Style::default().fg(theme.surface),
        ));
    }
    spans.push(Span::styled(
        format!("  {:>8} tok ({:>5.1}%)", format_commas(tokens), pct),
        Style::default().fg(theme.text_dim),
    ));
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::TuiLaunchOptions;
    use g_code_core::{AppConfig, AppPaths, AuthStore, TokenUsage};
    use std::collections::BTreeMap;

    #[test]
    fn formats_200k_circle_badge_and_breakdown() {
        assert_eq!(context_ring_glyph(0.0), "○");
        assert_eq!(context_ring_glyph(12.0), "◔");
        assert_eq!(context_ring_glyph(35.0), "◑");
        assert_eq!(context_ring_glyph(65.0), "◕");
        assert_eq!(context_ring_glyph(92.0), "●");
        assert_eq!(format_compact_tokens(788), "788");
        assert_eq!(format_compact_tokens(1_450), "1.4k");
        assert_eq!(format_compact_tokens(200_000), "200k");

        let mut state = AppState::new(
            AppConfig::default(),
            BTreeMap::new(),
            AuthStore::default(),
            AppPaths::detect(),
            r"C:\Github\g-code".into(),
            false,
            &TuiLaunchOptions::default(),
        );
        state.last_usage = Some(TokenUsage {
            input_tokens: 49_000,
            output_tokens: 1_000,
            cached_tokens: 10_000,
            reasoning_tokens: 400,
        });
        state.entries.push(crate::app::ChatEntry {
            role: crate::app::ChatRole::User,
            thinking: String::new(),
            content: "Explain Rust lifetimes".into(),
            tool_calls: Vec::new(),
        });
        let (ring, badge, _) = footer_context_badge(&state, "System", &Theme::default());
        assert_eq!(ring, "◑");
        assert!(badge.contains("50k/200k (25%)"));
    }
}
