//! Modern borderless-transcript + rounded-composer `ratatui` renderer for `g-code`.

use std::collections::VecDeque;
use std::hash::{Hash, Hasher};

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, Clear, Padding, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
};

use g_code_core::PermissionMode;

use crate::app::{
    AppState, CHAT_SYSTEM_PROMPT, CachedEntryRender, ChatEntry, ChatRole, ToolCallCard,
    ToolCardStatus, UiHitboxes,
};
use crate::approval;
use crate::help;
use crate::markdown;
use crate::picker;
use crate::services_ui;
use crate::sessions;
use crate::setup;
use crate::splash::LOGO_LINES;
use crate::usage;
use crate::widgets::{self, Theme};

const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Renders top status bar, transcript (or empty hero card), command palette, composer, footer, and active overlays.
pub fn render(frame: &mut Frame, state: &mut AppState) {
    state.hitboxes = UiHitboxes::default();
    let theme = Theme::for_mode(state.secret_mode);

    let matches = state.matching_commands();

    let chunks = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(6),
        Constraint::Length(3),
        Constraint::Length(1),
    ])
    .split(frame.area());

    render_header(frame, chunks[0], state, &theme);

    if state.entries.is_empty() {
        render_empty_welcome(frame, chunks[1], state, &theme);
    } else {
        render_chat(frame, chunks[1], state, &theme);
    }

    render_composer(frame, chunks[2], state, &theme);
    render_footer(frame, chunks[3], state, &theme);

    let any_modal = state.picker.open
        || state.sessions_picker.open
        || state.setup.open
        || state.help.open
        || state.usage_open
        || state.services_modal.open
        || state.pending_approval.is_some();

    if !matches.is_empty() && !any_modal {
        const FIXED_PALETTE_H: u16 = 8;
        let palette_h = FIXED_PALETTE_H.min(chunks[1].height);
        if palette_h >= 4 {
            let anchor_y = chunks[2].y.saturating_sub(palette_h);
            let palette_w = chunks[2].width.min(78).max(32.min(chunks[2].width));
            let palette_area = Rect::new(chunks[2].x, anchor_y, palette_w, palette_h);
            render_command_palette(
                frame,
                palette_area,
                &matches,
                state.command_selected_idx,
                &theme,
                &mut state.hitboxes,
            );
        }
    }

    if state.picker.open {
        picker::render_picker(
            frame,
            &state.picker,
            &state.active_profile,
            &state.active_model,
            state.tick_count,
            &theme,
            &mut state.hitboxes,
        );
    }

    if state.sessions_picker.open {
        sessions::render_sessions(
            frame,
            &state.sessions_picker,
            state.active_session_id.as_deref(),
            &theme,
            &mut state.hitboxes,
        );
    }

    if state.setup.open {
        setup::render_setup(
            frame,
            &state.setup,
            &state.config,
            &state.dotenv,
            &state.auth,
            &theme,
            &mut state.hitboxes,
        );
    }

    if state.help.open {
        help::render_help(frame, &state.help, &theme, &mut state.hitboxes);
    }

    if state.usage_open {
        usage::render_usage_modal(frame, state, CHAT_SYSTEM_PROMPT, &theme);
    }

    if state.services_modal.open {
        services_ui::render_services_modal(
            frame,
            &mut state.services_modal,
            &state.services,
            &theme,
            &mut state.hitboxes,
        );
    }

    if let Some(pending) = &state.pending_approval {
        approval::render_approval_modal(frame, pending, &theme, &mut state.hitboxes);
    }
}

fn render_header(frame: &mut Frame, area: Rect, state: &mut AppState, theme: &Theme) {
    let spinner = if state.is_streaming {
        SPINNER_FRAMES[state.tick_count % SPINNER_FRAMES.len()]
    } else {
        "●"
    };
    let status_color = if state.is_streaming {
        theme.accent
    } else if state.status_notice.starts_with("Missing") || state.status_notice == "Error" {
        theme.error
    } else {
        theme.success
    };

    let brand = if state.secret_mode {
        " G-CODE · SECRET "
    } else {
        " G-CODE "
    };
    let brand_w = brand.chars().count() as u16;
    state.hitboxes.secret_badge = Some(Rect::new(area.x, area.y, brand_w, 1));

    let version_text = format!(" v{}", env!("CARGO_PKG_VERSION"));
    let version_w = version_text.chars().count() as u16;

    let model_text = format!("{}:{}", state.active_profile, state.active_model);
    let status_text = format!("{spinner} {}", state.status_notice);
    let mode_text = format!("[Mode: {}]", state.permission_mode.label());
    let mode_color = match state.permission_mode {
        PermissionMode::Ask => theme.accent_soft,
        PermissionMode::Auto => theme.warning,
        PermissionMode::Yolo => theme.error,
    };

    let mode_x = area.x + brand_w + 2;
    let mode_w = mode_text.chars().count() as u16;
    state.hitboxes.mode_badge = Some(Rect::new(mode_x, area.y, mode_w, 1));

    let model_x = mode_x + mode_w + 2;
    let model_w = model_text.chars().count() as u16;
    state.hitboxes.model_badge = Some(Rect::new(model_x, area.y, model_w, 1));

    let top_row = Rect::new(area.x, area.y, area.width, 1);
    let header_cols = Layout::horizontal([
        Constraint::Min(1),
        Constraint::Length(version_w.min(area.width)),
    ])
    .split(top_row);

    let running_svcs = state.services.running_count();
    let mut bar_spans = vec![
        Span::styled(brand, theme.pill_active()),
        Span::raw("  "),
        Span::styled(mode_text, theme.title_bold(mode_color)),
        Span::raw("  "),
        Span::styled(model_text, theme.title_bold(theme.text)),
    ];
    if running_svcs > 0 {
        let svc_text = format!(" ⚙ {running_svcs} svc ");
        let svc_x = model_x + model_w + 2;
        let svc_w = svc_text.chars().count() as u16;
        let avail_end = header_cols[0].x + header_cols[0].width;
        if svc_x < avail_end {
            state.hitboxes.services_badge =
                Some(Rect::new(svc_x, area.y, svc_w.min(avail_end - svc_x), 1));
        }
        bar_spans.push(Span::raw("  "));
        bar_spans.push(Span::styled(svc_text, theme.pill_success()));
    }
    bar_spans.push(Span::raw("  "));
    bar_spans.push(Span::styled(status_text, Style::default().fg(status_color)));
    let bar = Line::from(bar_spans);

    frame.render_widget(Paragraph::new(bar), header_cols[0]);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            version_text,
            theme.title_bold(theme.accent_soft),
        ))),
        header_cols[1],
    );

    if area.height > 1 {
        let cwd_row = Rect::new(area.x, area.y + 1, area.width, 1);
        let prefix = " dir  ";
        let max_path = (area.width as usize).saturating_sub(prefix.len() + 1);
        let cwd_display = truncate_path_middle(&state.current_cwd, max_path);
        let cwd_line = Line::from(vec![
            Span::styled(prefix, Style::default().fg(theme.muted)),
            Span::styled(cwd_display, Style::default().fg(theme.text_dim)),
        ]);
        frame.render_widget(Paragraph::new(cwd_line), cwd_row);
    }

    if area.height > 2 {
        let div_row = Rect::new(area.x, area.y + 2, area.width, 1);
        frame.render_widget(
            Paragraph::new(widgets::divider_line(area.width, theme)),
            div_row,
        );
    }
}

fn truncate_path_middle(path: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let total = path.chars().count();
    if total <= max_chars {
        return path.to_string();
    }
    if max_chars <= 3 {
        return path.chars().take(max_chars).collect();
    }
    let keep = max_chars - 1;
    let head = keep / 3;
    let tail = keep - head;
    let start: String = path.chars().take(head).collect();
    let end: String = path.chars().skip(total - tail).collect();
    format!("{start}…{end}")
}

fn render_empty_welcome(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let vertical = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(13),
        Constraint::Fill(1),
    ])
    .split(area);

    let mut lines: Vec<Line<'static>> = LOGO_LINES
        .iter()
        .enumerate()
        .map(|(idx, row)| {
            let color = if idx < 3 {
                theme.accent
            } else {
                theme.accent_soft
            };
            Line::from(Span::styled((*row).to_string(), theme.title_bold(color)))
        })
        .collect();

    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled("Active model: ", Style::default().fg(theme.muted)),
        Span::styled(
            format!("{}:{}", state.active_profile, state.active_model),
            theme.title_bold(theme.text),
        ),
    ]));

    let (mode_color, mode_desc) = match state.permission_mode {
        PermissionMode::Ask => (
            theme.accent_soft,
            "reads auto-allowed · prompts on edits & shell",
        ),
        PermissionMode::Auto => (
            theme.warning,
            "workspace edits auto-allowed · prompts on shell",
        ),
        PermissionMode::Yolo => (theme.error, "all workspace tools & shell auto-approved"),
    };
    lines.push(Line::from(vec![
        Span::styled("Permission mode: ", Style::default().fg(theme.muted)),
        Span::styled(state.permission_mode.label(), theme.title_bold(mode_color)),
        Span::styled(
            format!(" — {mode_desc} (/ask · /auto · /yolo)"),
            Style::default().fg(theme.text_dim),
        ),
    ]));

    let sub = if state.secret_mode {
        "Secret Mode active — stealth theme enabled, not saved (Ctrl+P or /normal to exit)"
    } else {
        "Type a prompt below, Ctrl+H for Options, or Ctrl+S to resume a saved chat"
    };
    lines.push(Line::from(Span::styled(
        sub,
        Style::default().fg(if state.secret_mode {
            theme.accent_soft
        } else {
            theme.text_dim
        }),
    )));

    frame.render_widget(widgets::centered_paragraph(lines), vertical[1]);
}

fn render_chat(frame: &mut Frame, area: Rect, state: &mut AppState, theme: &Theme) {
    let inner_width = area.width.saturating_sub(5).max(1);
    let inner_height = area.height.max(1);
    let spinner = SPINNER_FRAMES[state.tick_count % SPINNER_FRAMES.len()];
    let entries_len = state.entries.len();

    if state.render_cache.len() > entries_len {
        state.render_cache.truncate(entries_len);
    } else if state.render_cache.len() < entries_len {
        state.render_cache.resize(entries_len, None);
    }

    let mut active_entry_render: Option<(
        usize,
        Vec<Line<'static>>,
        Option<usize>,
        Vec<(usize, usize)>,
    )> = None;
    let mut total_line_hint = entries_len.saturating_sub(1);

    for (idx, entry) in state.entries.iter().enumerate() {
        let is_active = state.is_streaming && idx + 1 == entries_len;
        let has_running_tool = entry
            .tool_calls
            .iter()
            .any(|t| t.status == ToolCardStatus::Running);
        let cacheable = !is_active && !has_running_tool;
        let tool_sig = compute_tool_sig(&entry.tool_calls);

        if cacheable {
            let hit = state.render_cache[idx].as_ref().is_some_and(|c| {
                c.role == entry.role
                    && c.md_width == inner_width
                    && c.show_thinking == state.show_thinking
                    && c.secret_mode == state.secret_mode
                    && c.thinking_len == entry.thinking.len()
                    && c.content_len == entry.content.len()
                    && c.tool_sig == tool_sig
            });
            if !hit {
                let (rendered, thinking_header_rel, tool_header_rels) = render_entry_lines(
                    entry,
                    false,
                    spinner,
                    state.show_thinking,
                    inner_width,
                    theme,
                );
                state.render_cache[idx] = Some(CachedEntryRender {
                    role: entry.role,
                    md_width: inner_width,
                    show_thinking: state.show_thinking,
                    secret_mode: state.secret_mode,
                    thinking_len: entry.thinking.len(),
                    content_len: entry.content.len(),
                    tool_sig,
                    lines: rendered,
                    thinking_header_rel,
                    tool_header_rels,
                });
            }
            if let Some(c) = &state.render_cache[idx] {
                total_line_hint += c.lines.len();
            }
        } else {
            state.render_cache[idx] = None;
            let (rendered, thinking_header_rel, tool_header_rels) = render_entry_lines(
                entry,
                is_active,
                spinner,
                state.show_thinking,
                inner_width,
                theme,
            );
            total_line_hint += rendered.len();
            active_entry_render = Some((idx, rendered, thinking_header_rel, tool_header_rels));
        }
    }

    let mut lines: Vec<Line<'_>> = Vec::with_capacity(total_line_hint);
    let mut thinking_header_indices: Vec<usize> = Vec::new();
    let mut tool_header_indices: Vec<(usize, usize, usize)> = Vec::new();

    for idx in 0..entries_len {
        if idx > 0 {
            lines.push(Line::default());
        }
        let base_idx = lines.len();
        if let Some(cached) = &state.render_cache[idx] {
            if let Some(rel) = cached.thinking_header_rel {
                thinking_header_indices.push(base_idx + rel);
            }
            for &(rel, tool_idx) in &cached.tool_header_rels {
                tool_header_indices.push((base_idx + rel, idx, tool_idx));
            }
            for line in &cached.lines {
                lines.push(borrow_line(line));
            }
        } else if let Some((active_idx, rendered, thinking_rel, tool_rels)) = &active_entry_render
            && *active_idx == idx
        {
            if let Some(rel) = *thinking_rel {
                thinking_header_indices.push(base_idx + rel);
            }
            for &(rel, tool_idx) in tool_rels {
                tool_header_indices.push((base_idx + rel, idx, tool_idx));
            }
            for line in rendered {
                lines.push(borrow_line(line));
            }
        }
    }

    let (total_lines, line_positions) = measure_wrapped_lines(&lines, inner_width as usize);
    let max_scroll = total_lines.saturating_sub(inner_height);
    let clamped_from_bottom = if max_scroll == 0 {
        0
    } else {
        state.scroll_from_bottom.min(max_scroll)
    };
    let scroll_y = max_scroll.saturating_sub(clamped_from_bottom);

    let content_area = Rect::new(area.x, area.y, area.width.saturating_sub(1), area.height);
    let paragraph = Paragraph::new(Text::from(lines))
        .block(Block::default().padding(Padding::horizontal(2)))
        .wrap(Wrap { trim: false })
        .scroll((scroll_y, 0));

    frame.render_widget(paragraph, content_area);

    state.clamp_scroll(max_scroll);

    for line_idx in thinking_header_indices {
        if let Some(&visual_row) = line_positions.get(line_idx)
            && visual_row >= scroll_y
            && (visual_row - scroll_y) < area.height
        {
            let screen_y = area.y + (visual_row - scroll_y);
            state.hitboxes.thinking_rows.push(Rect::new(
                area.x,
                screen_y,
                area.width.saturating_sub(1),
                1,
            ));
        }
    }

    for (line_idx, entry_idx, tool_idx) in tool_header_indices {
        if let Some(&visual_row) = line_positions.get(line_idx)
            && visual_row >= scroll_y
            && (visual_row - scroll_y) < area.height
        {
            let screen_y = area.y + (visual_row - scroll_y);
            state.hitboxes.tool_card_rows.push((
                Rect::new(area.x, screen_y, area.width.saturating_sub(1), 1),
                entry_idx,
                tool_idx,
            ));
        }
    }

    if max_scroll > 0 {
        state.hitboxes.scrollbar_track = Some(Rect::new(
            area.x + area.width.saturating_sub(1),
            area.y,
            1,
            area.height,
        ));
        let mut scrollbar_state =
            ScrollbarState::new(max_scroll as usize).position(scroll_y as usize);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None);
        frame.render_stateful_widget(scrollbar, area, &mut scrollbar_state);
    }
}

fn borrow_line<'a>(line: &'a Line<'static>) -> Line<'a> {
    if line.spans.is_empty() {
        return Line::default();
    }
    Line::from(
        line.spans
            .iter()
            .map(|s| Span::styled(s.content.as_ref(), s.style))
            .collect::<Vec<_>>(),
    )
}

fn compute_tool_sig(tool_calls: &[ToolCallCard]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    tool_calls.len().hash(&mut hasher);
    for t in tool_calls {
        t.name.len().hash(&mut hasher);
        t.target.len().hash(&mut hasher);
        t.summary.len().hash(&mut hasher);
        t.output.len().hash(&mut hasher);
        t.diff.as_ref().map(String::len).hash(&mut hasher);
        t.expanded.hash(&mut hasher);
        let status_code: u8 = match t.status {
            ToolCardStatus::Running => 0,
            ToolCardStatus::Done => 1,
            ToolCardStatus::Error => 2,
        };
        status_code.hash(&mut hasher);
    }
    hasher.finish()
}

fn render_entry_lines(
    entry: &ChatEntry,
    is_active: bool,
    spinner: &str,
    show_thinking: bool,
    inner_width: u16,
    theme: &Theme,
) -> (Vec<Line<'static>>, Option<usize>, Vec<(usize, usize)>) {
    let md_width = Some(inner_width as usize);
    let thinking_md_width = Some(inner_width.saturating_sub(2).max(1) as usize);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut thinking_header_rel = None;
    let mut tool_header_rels = Vec::new();

    match entry.role {
        ChatRole::User => {
            lines.push(Line::from(vec![
                Span::styled("▎ ", Style::default().fg(theme.accent)),
                Span::styled("You", theme.title_bold(theme.accent)),
            ]));
            for raw in entry.content.split('\n') {
                lines.push(Line::from(vec![
                    Span::styled("▎ ", Style::default().fg(theme.accent)),
                    Span::styled(raw.to_string(), Style::default().fg(theme.text)),
                ]));
            }
        }
        ChatRole::Assistant => {
            let icon = if is_active { spinner } else { "◆" };

            lines.push(Line::from(vec![
                Span::styled(format!("{icon} "), theme.title_bold(theme.success)),
                Span::styled("g-code", theme.title_bold(theme.success)),
            ]));

            if !entry.thinking.is_empty() {
                let thought_lines = entry.thinking.lines().count().max(1);
                thinking_header_rel = Some(lines.len());
                if show_thinking {
                    lines.push(Line::from(Span::styled(
                        format!("│ ▾ thinking ({thought_lines} lines)"),
                        Style::default()
                            .fg(theme.muted)
                            .add_modifier(Modifier::ITALIC),
                    )));
                    let thinking_style = Style::default()
                        .fg(theme.muted)
                        .add_modifier(Modifier::ITALIC);
                    for mut md_line in markdown::render_markdown_with_width(
                        &entry.thinking,
                        thinking_style,
                        thinking_md_width,
                    ) {
                        md_line
                            .spans
                            .insert(0, Span::styled("│ ", Style::default().fg(theme.muted)));
                        lines.push(md_line);
                    }
                } else if is_active && entry.content.is_empty() {
                    lines.push(Line::from(Span::styled(
                        format!("│ {spinner} thinking ({thought_lines} lines)"),
                        Style::default()
                            .fg(theme.muted)
                            .add_modifier(Modifier::ITALIC),
                    )));
                } else {
                    lines.push(Line::from(Span::styled(
                        format!("│ ▸ thinking ({thought_lines} lines)"),
                        Style::default().fg(theme.muted),
                    )));
                }
            }

            if !entry.tool_calls.is_empty() {
                for (tool_idx, tool) in entry.tool_calls.iter().enumerate() {
                    let arrow = if tool.expanded { "▾" } else { "▸" };
                    let (badge, badge_color) = match tool.status {
                        ToolCardStatus::Running => (spinner, theme.accent),
                        ToolCardStatus::Done => ("✓", theme.success),
                        ToolCardStatus::Error => ("✗", theme.error),
                    };
                    let label = if tool.summary.is_empty() {
                        if tool.target.is_empty() {
                            tool.name.clone()
                        } else {
                            format!("{} {}", tool.name, tool.target)
                        }
                    } else {
                        tool.summary.clone()
                    };
                    tool_header_rels.push((lines.len(), tool_idx));
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("│ {arrow} ⚙ "),
                            Style::default().fg(theme.accent_soft),
                        ),
                        Span::styled(label, Style::default().fg(theme.text_dim)),
                        Span::styled(format!("  {badge}"), Style::default().fg(badge_color)),
                    ]));

                    if tool.expanded {
                        if let Some(diff) = &tool.diff {
                            for mut dline in approval::render_diff_lines(diff, theme) {
                                dline.spans.insert(
                                    0,
                                    Span::styled("│   ", Style::default().fg(theme.muted)),
                                );
                                lines.push(dline);
                            }
                        } else if !tool.output.is_empty() {
                            if tool.status == ToolCardStatus::Running {
                                let mut tail: VecDeque<&str> = VecDeque::with_capacity(24);
                                let mut total_out_lines = 0usize;
                                for raw in tool.output.lines() {
                                    total_out_lines += 1;
                                    if tail.len() == 24 {
                                        tail.pop_front();
                                    }
                                    tail.push_back(raw);
                                }
                                if total_out_lines > 24 {
                                    lines.push(Line::from(Span::styled(
                                        format!("│   ... ({} earlier lines)", total_out_lines - 24),
                                        Style::default().fg(theme.muted),
                                    )));
                                }
                                for raw in tail {
                                    lines.push(Line::from(vec![
                                        Span::styled("│   ", Style::default().fg(theme.muted)),
                                        Span::styled(
                                            raw.to_string(),
                                            Style::default().fg(theme.muted),
                                        ),
                                    ]));
                                }
                            } else {
                                let mut shown = 0usize;
                                let mut extra = 0usize;
                                for raw in tool.output.lines() {
                                    if shown < 24 {
                                        lines.push(Line::from(vec![
                                            Span::styled("│   ", Style::default().fg(theme.muted)),
                                            Span::styled(
                                                raw.to_string(),
                                                Style::default().fg(theme.muted),
                                            ),
                                        ]));
                                        shown += 1;
                                    } else {
                                        extra += 1;
                                    }
                                }
                                if extra > 0 {
                                    lines.push(Line::from(Span::styled(
                                        format!("│   ... ({extra} more lines)"),
                                        Style::default().fg(theme.muted),
                                    )));
                                }
                            }
                        }
                    }
                }
            }

            if entry.content.is_empty() && is_active {
                let placeholder = if entry.tool_calls.is_empty() {
                    "  generating response..."
                } else {
                    "  running tools..."
                };
                lines.push(Line::from(Span::styled(
                    placeholder,
                    Style::default().fg(theme.muted),
                )));
            } else if !entry.content.is_empty() {
                lines.extend(markdown::render_markdown_with_width(
                    &entry.content,
                    Style::default(),
                    md_width,
                ));
            }
        }
        ChatRole::System => {
            for (line_idx, raw) in entry.content.split('\n').enumerate() {
                let prefix = if line_idx == 0 { "ℹ " } else { "  " };
                lines.push(Line::from(vec![
                    Span::styled(prefix, Style::default().fg(theme.warning)),
                    Span::styled(raw.to_string(), Style::default().fg(theme.text_dim)),
                ]));
            }
        }
    }

    (lines, thinking_header_rel, tool_header_rels)
}

fn render_command_palette(
    frame: &mut Frame,
    area: Rect,
    matches: &[(&'static str, &'static str)],
    selected_idx: usize,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    frame.render_widget(Clear, area);

    let visible_rows = area.height.saturating_sub(2) as usize;
    let total = matches.len();
    let selected = selected_idx.min(total.saturating_sub(1));
    let scroll = if visible_rows > 0 && selected >= visible_rows {
        selected + 1 - visible_rows
    } else {
        0
    };

    let lines: Vec<Line<'static>> = matches
        .iter()
        .enumerate()
        .skip(scroll)
        .take(visible_rows)
        .enumerate()
        .map(|(vis_row, (_real_idx, (cmd, desc)))| {
            let is_sel = scroll + vis_row == selected;
            let row_y = area.y + 1 + vis_row as u16;
            hitboxes.command_rows.push((
                Rect::new(area.x + 1, row_y, area.width.saturating_sub(2), 1),
                *cmd,
            ));
            let prefix = if is_sel { "▸ " } else { "  " };
            if is_sel {
                Line::from(vec![
                    Span::styled(prefix, theme.title_bold(theme.accent)),
                    Span::styled(format!("{cmd:<11}"), theme.pill_active()),
                    Span::raw(" "),
                    Span::styled((*desc).to_string(), Style::default().fg(theme.text)),
                ])
            } else {
                Line::from(vec![
                    Span::styled(prefix, Style::default().fg(theme.muted)),
                    Span::styled(format!("{cmd:<11}"), theme.title_bold(theme.accent)),
                    Span::raw(" "),
                    Span::styled((*desc).to_string(), Style::default().fg(theme.text_dim)),
                ])
            }
        })
        .collect();

    let title = format!(
        " Commands ({}/{}) · ↑↓ Scroll · Tab/↵ Pick ",
        selected + 1,
        total
    );
    let block = widgets::rounded_panel(Some((&title, theme.accent)), theme.accent, 0);
    frame.render_widget(Paragraph::new(lines).block(block), area);

    if total > visible_rows && visible_rows > 0 {
        let mut sb_state = ScrollbarState::new(total.saturating_sub(visible_rows)).position(scroll);
        let sb = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None);
        let inner_track = Rect::new(
            area.x,
            area.y + 1,
            area.width,
            area.height.saturating_sub(2),
        );
        frame.render_stateful_widget(sb, inner_track, &mut sb_state);
    }
}

fn render_composer(frame: &mut Frame, area: Rect, state: &mut AppState, theme: &Theme) {
    let prefix = "❯ ";
    let prefix_len = widgets::str_display_width(prefix);
    let btn_label = if state.is_streaming {
        " Cancel ■ "
    } else {
        " Send ↵ "
    };
    let btn_w = widgets::str_display_width(btn_label);

    let inner_w = area.width.saturating_sub(4).max(1) as usize;
    let avail_for_input = inner_w.saturating_sub(prefix_len + btn_w + 1).max(1);

    let (h_scroll, clipped, clipped_cols, cursor_col_abs) =
        state.composer.visible_window(avail_for_input);

    state.hitboxes.composer_text_area = Some(Rect::new(
        area.x + 2 + prefix_len as u16,
        area.y + 1,
        avail_for_input as u16,
        1,
    ));
    state.hitboxes.composer_h_scroll = h_scroll;

    let btn_x = area.x + area.width.saturating_sub(2 + btn_w as u16);
    state.hitboxes.send_or_cancel_btn = Some(Rect::new(btn_x, area.y + 1, btn_w as u16, 1));

    let border_color = if state.is_streaming {
        theme.muted
    } else {
        theme.accent
    };

    let btn_style = if state.is_streaming {
        theme.pill_warning()
    } else if state.composer.text.trim().is_empty() {
        Style::default().fg(theme.muted)
    } else {
        theme.pill_active()
    };

    let line = if state.composer.text.is_empty() && !state.is_streaming {
        let mode_label = state.permission_mode.label();
        let placeholder = if state.secret_mode {
            format!(
                "Secret Mode (not saved, Mode: {mode_label}) — ask anything or / for commands..."
            )
        } else {
            format!("Ask anything (Mode: {mode_label}) or type / for commands...")
        };
        let ph_len = widgets::str_display_width(&placeholder);
        let pad = inner_w.saturating_sub(prefix_len + ph_len + btn_w).max(1);
        Line::from(vec![
            Span::styled(prefix, theme.title_bold(theme.accent)),
            Span::styled(placeholder, Style::default().fg(theme.muted)),
            Span::raw(" ".repeat(pad)),
            Span::styled(btn_label, btn_style),
        ])
    } else {
        let pad = inner_w
            .saturating_sub(prefix_len + clipped_cols + btn_w)
            .max(1);
        Line::from(vec![
            Span::styled(prefix, theme.title_bold(border_color)),
            Span::styled(clipped, Style::default().fg(theme.text)),
            Span::raw(" ".repeat(pad)),
            Span::styled(btn_label, btn_style),
        ])
    };

    let block = widgets::rounded_panel(None, border_color, 1);
    frame.render_widget(Paragraph::new(line).block(block), area);

    let cursor_col = prefix_len + cursor_col_abs.saturating_sub(h_scroll);
    let cursor_x = area.x + 2 + (cursor_col as u16).min(avail_for_input as u16 + prefix_len as u16);
    let cursor_y = area.y + 1;
    frame.set_cursor_position(Position::new(cursor_x, cursor_y));
}

fn render_footer(frame: &mut Frame, area: Rect, state: &mut AppState, theme: &Theme) {
    let (_, badge_text, badge_color) =
        usage::footer_context_badge_cached(state, CHAT_SYSTEM_PROMPT, theme);
    let badge_w = (badge_text.chars().count() as u16).min(area.width.saturating_sub(24));

    let cols = Layout::horizontal([Constraint::Min(1), Constraint::Length(badge_w)]).split(
        Rect::new(area.x + 1, area.y, area.width.saturating_sub(2), 1),
    );

    widgets::render_options_footer(
        frame,
        cols[0],
        state.is_streaming,
        theme,
        &mut state.hitboxes.footer_actions,
    );

    if badge_w > 0 {
        state.hitboxes.usage_badge = Some(cols[1]);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                badge_text,
                Style::default().fg(badge_color),
            ))),
            cols[1],
        );
    }
}

fn measure_wrapped_lines(lines: &[Line<'_>], width: usize) -> (u16, Vec<u16>) {
    let mut total = 0usize;
    let mut starts = Vec::with_capacity(lines.len());
    for line in lines {
        starts.push(total.min(u16::MAX as usize) as u16);
        let mut col = 0usize;
        let mut rows = 1usize;
        let mut pending_w = 0usize;

        for span in &line.spans {
            let s = span.content.as_ref();
            if s.is_empty() {
                continue;
            }
            for piece in s.split_inclusive(' ') {
                let piece_w = if piece.is_ascii() {
                    piece.len()
                } else {
                    piece.chars().count()
                };
                pending_w += piece_w;
                if piece.ends_with(' ') {
                    apply_wrapped_word(pending_w, width, &mut col, &mut rows);
                    pending_w = 0;
                }
            }
        }
        if pending_w > 0 {
            apply_wrapped_word(pending_w, width, &mut col, &mut rows);
        }
        total += rows;
    }
    (total.min(u16::MAX as usize) as u16, starts)
}

#[inline]
fn apply_wrapped_word(w: usize, width: usize, col: &mut usize, rows: &mut usize) {
    if *col > 0 && *col + w > width {
        *rows += 1;
        *col = 0;
    }
    if w > width {
        let extra = (w - 1) / width;
        *rows += extra;
        *col = w - extra * width;
    } else {
        *col += w;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{AppState, TuiLaunchOptions};
    use g_code_core::{AppConfig, AppPaths, AuthStore};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::collections::BTreeMap;

    #[test]
    fn header_displays_version_at_top_right() {
        let mut term = Terminal::new(TestBackend::new(98, 26)).unwrap();
        let mut state = AppState::new(
            AppConfig::default(),
            BTreeMap::new(),
            AuthStore::default(),
            AppPaths::detect(),
            r"C:\Github\g-code".into(),
            false,
            &TuiLaunchOptions::default(),
        );
        state.last_usage = Some(g_code_core::TokenUsage {
            input_tokens: 1120,
            output_tokens: 310,
            cached_tokens: 640,
            reasoning_tokens: 95,
        });
        state.session_usage = state.last_usage.unwrap();
        state.session_turns = 1;
        term.draw(|f| render(f, &mut state)).unwrap();

        let buf = term.backend().buffer();
        let top_line: String = (0..98).map(|x| buf[(x, 0)].symbol()).collect();
        let expected_ver = format!("v{}", env!("CARGO_PKG_VERSION"));
        assert!(
            top_line.trim_end().ends_with(&expected_ver),
            "got: {top_line}"
        );
        assert!(
            !top_line.contains("tokens"),
            "top header should stay clean: {top_line}"
        );
        let dir_line: String = (0..98).map(|x| buf[(x, 1)].symbol()).collect();
        assert!(dir_line.contains(r"C:\Github\g-code"), "got: {dir_line}");

        let bottom_line: String = (0..98).map(|x| buf[(x, 25)].symbol()).collect();
        assert!(
            bottom_line.contains("200k"),
            "footer should show 200k ring: {bottom_line}"
        );

        // Clicking the bottom-right 200k ring opens the token breakdown modal.
        let badge = state
            .hitboxes
            .usage_badge
            .expect("usage badge hitbox registered");
        assert!(!state.usage_open);
        assert!(state.handle_left_click(badge.x + 1, badge.y).is_some());
        assert!(state.usage_open);

        term.draw(|f| render(f, &mut state)).unwrap();
        let modal = state
            .hitboxes
            .usage_modal
            .expect("usage modal hitbox registered");
        let modal_text: String = (modal.y..modal.y + modal.height)
            .map(|y| {
                (modal.x..modal.x + modal.width)
                    .map(|x| term.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(modal_text.contains("Token & Context Breakdown"));
        assert!(modal_text.contains("System prompt"));
        assert!(modal_text.contains("Composer draft"));
    }

    #[test]
    fn header_mode_badge_cycles_and_renders_collapsible_tool_cards() {
        let mut term = Terminal::new(TestBackend::new(98, 26)).unwrap();
        let mut dotenv = BTreeMap::new();
        dotenv.insert("NVIDIA_API_KEY".into(), "nvapi-test".into());
        let mut state = AppState::new(
            AppConfig::default(),
            dotenv,
            AuthStore::default(),
            AppPaths::detect(),
            r"C:\Github\g-code".into(),
            false,
            &TuiLaunchOptions::default(),
        );
        state.composer.set("Edit lib.rs");
        assert!(state.submit_input().is_some());
        state.on_agent_event(g_code_core::AgentUiEvent::ToolStarted {
            id: "c1".into(),
            name: "edit_file".into(),
            target: "src/lib.rs".into(),
        });
        state.on_agent_event(g_code_core::AgentUiEvent::ToolFinished {
            id: "c1".into(),
            name: "edit_file".into(),
            summary: "edit_file src/lib.rs".into(),
            output: "Applied edit".into(),
            diff: Some("--- a/src/lib.rs\n+++ b/src/lib.rs\n-let x = 1;\n+let x = 2;".into()),
            is_error: false,
        });
        state.on_agent_event(g_code_core::AgentUiEvent::TextDelta("Updated.".into()));
        state.on_agent_event(g_code_core::AgentUiEvent::Completed {
            stop_reason: g_code_core::StopReason::EndTurn,
            steps: 2,
        });

        term.draw(|f| render(f, &mut state)).unwrap();
        let buf = term.backend().buffer();
        let top_line: String = (0..98).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(top_line.contains("[Mode: Ask]"), "got: {top_line}");

        let mode_rect = state.hitboxes.mode_badge.expect("mode badge hitbox");
        state.handle_left_click(mode_rect.x, mode_rect.y);
        assert_eq!(state.permission_mode, PermissionMode::Auto);

        let (card_rect, entry_idx, tool_idx) = state.hitboxes.tool_card_rows[0];
        assert!(state.entries[entry_idx].tool_calls[tool_idx].expanded);
        state.handle_left_click(card_rect.x + 2, card_rect.y);
        assert!(!state.entries[entry_idx].tool_calls[tool_idx].expanded);
    }

    #[tokio::test]
    async fn header_renders_services_pill_when_running_and_opens_modal_on_click() {
        let mut term = Terminal::new(TestBackend::new(110, 26)).unwrap();
        let mut state = AppState::new(
            AppConfig::default(),
            BTreeMap::new(),
            AuthStore::default(),
            AppPaths::detect(),
            r"C:\Github\g-code".into(),
            false,
            &TuiLaunchOptions::default(),
        );
        let cmd = if cfg!(windows) {
            "Write-Output 'UI_SVC_UP'; Start-Sleep -Seconds 15"
        } else {
            "echo UI_SVC_UP; sleep 15"
        };
        let cwd = std::env::temp_dir();
        state
            .services
            .start("dev", cmd, &cwd, Some("UI_SVC_UP"), 4)
            .await
            .unwrap();

        term.draw(|f| render(f, &mut state)).unwrap();
        let buf = term.backend().buffer();
        let top_line: String = (0..110).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(top_line.contains("⚙ 1 svc"), "got: {top_line}");

        let badge = state
            .hitboxes
            .services_badge
            .expect("services badge hitbox registered");
        assert!(state.handle_left_click(badge.x + 1, badge.y).is_some());
        assert!(state.services_modal.open);

        term.draw(|f| render(f, &mut state)).unwrap();
        let modal = state
            .hitboxes
            .services_modal
            .expect("services modal hitbox");
        let modal_text: String = (modal.y..modal.y + modal.height)
            .map(|y| {
                (modal.x..modal.x + modal.width)
                    .map(|x| term.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(modal_text.contains("Background Services"));
        assert!(modal_text.contains("dev"));

        let _ = state.services.stop("dev").await;
        assert_eq!(state.services.running_count(), 0);
    }

    #[test]
    fn collapsed_thinking_renders_without_minimize_text() {
        let mut term = Terminal::new(TestBackend::new(90, 16)).unwrap();
        let mut state = AppState::new(
            AppConfig::default(),
            BTreeMap::new(),
            AuthStore::default(),
            AppPaths::detect(),
            r"C:\Github\g-code".into(),
            false,
            &TuiLaunchOptions::default(),
        );
        state.entries.push(crate::app::ChatEntry {
            role: ChatRole::Assistant,
            thinking: "line1\nline2".into(),
            content: "Ready.".into(),
            tool_calls: Vec::new(),
        });

        term.draw(|f| render(f, &mut state)).unwrap();
        let buf = term.backend().buffer();
        let full: String = (0..16)
            .map(|y| (0..90).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(full.contains("▸ thinking (2 lines)"), "got:\n{full}");
        assert!(!full.contains("minimized"));
        assert!(!full.contains("minimize"));
    }

    #[test]
    fn zero_alloc_measure_wrapped_lines_matches_span_concat_wrapping() {
        let lines = vec![
            Line::default(),
            Line::from(vec![
                Span::raw("hello "),
                Span::raw("world"),
                Span::raw("! "),
                Span::raw("supercalifragilistic"),
            ]),
            Line::from(vec![
                Span::raw("🚀 "),
                Span::raw("alpha  beta"),
                Span::raw(" gamma"),
            ]),
            Line::from(vec![Span::raw(""), Span::raw("exactwidth")]),
        ];
        let (rows, starts) = measure_wrapped_lines(&lines, 10);
        // Line 0: empty -> 1 row (start 0)
        // Line 1: "hello " (6) + "world! " (7 -> wraps, col=7) + "supercalifragilistic" (20 -> wraps at 0, 2 rows, col=10) -> 4 rows (start 1)
        // Line 2: "🚀 " (2) + "alpha " (6, col=8) + " " (1, col=9) + "beta " (5 -> wraps, col=5) + "gamma" (5, col=10) -> 2 rows (start 5)
        // Line 3: "exactwidth" (10 -> 1 row) (start 7)
        assert_eq!(starts, vec![0, 1, 5, 7]);
        assert_eq!(rows, 8);
    }

    #[test]
    fn render_cache_populates_reuses_and_invalidates_on_resize_or_clear() {
        let mut term = Terminal::new(TestBackend::new(90, 18)).unwrap();
        let mut state = AppState::new(
            AppConfig::default(),
            BTreeMap::new(),
            AuthStore::default(),
            AppPaths::detect(),
            r"C:\Github\g-code".into(),
            false,
            &TuiLaunchOptions::default(),
        );
        state.clear_chat();
        state.entries.push(ChatEntry {
            role: ChatRole::User,
            thinking: String::new(),
            content: "hi".into(),
            tool_calls: Vec::new(),
        });
        state.entries.push(ChatEntry {
            role: ChatRole::Assistant,
            thinking: "step".into(),
            content: "**bold** reply".into(),
            tool_calls: Vec::new(),
        });

        term.draw(|f| render(f, &mut state)).unwrap();
        assert_eq!(state.render_cache.len(), 2);
        assert!(state.render_cache[0].is_some());
        assert!(state.render_cache[1].is_some());
        let ptr_before = state.render_cache[1].as_ref().unwrap().lines.as_ptr();

        // Second draw at same width reuses cached Vec without reallocating.
        term.draw(|f| render(f, &mut state)).unwrap();
        assert_eq!(
            state.render_cache[1].as_ref().unwrap().lines.as_ptr(),
            ptr_before
        );

        // Resize updates md_width in cache.
        let mut narrow = Terminal::new(TestBackend::new(60, 18)).unwrap();
        narrow.draw(|f| render(f, &mut state)).unwrap();
        assert_eq!(state.render_cache[1].as_ref().unwrap().md_width, 55);

        state.clear_chat();
        assert!(state.render_cache.is_empty());
    }
}
