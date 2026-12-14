//! Modern borderless-transcript + rounded-composer `ratatui` renderer for `g-code`.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, Padding, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
};

use crate::app::{AppState, CHAT_SYSTEM_PROMPT, ChatRole, UiHitboxes};
use crate::help;
use crate::markdown;
use crate::picker;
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
    let palette_height = if matches.is_empty() {
        0
    } else {
        (matches.len() as u16) + 2
    };

    let chunks = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(6),
        Constraint::Length(palette_height),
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

    if !matches.is_empty() {
        render_command_palette(frame, chunks[2], &matches, &theme, &mut state.hitboxes);
    }

    render_composer(frame, chunks[3], state, &theme);
    render_footer(frame, chunks[4], state, &theme);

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

    let thinking_badge = if state.show_thinking {
        "expanded"
    } else {
        "minimized"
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
    let thinking_text = format!("thinking:{thinking_badge}");

    let model_x = area.x + brand_w + 2;
    let model_w = model_text.chars().count() as u16;
    state.hitboxes.model_badge = Some(Rect::new(model_x, area.y, model_w, 1));

    let thinking_x = model_x + model_w + 2 + status_text.chars().count() as u16 + 5;
    let thinking_w = thinking_text.chars().count() as u16;
    state.hitboxes.thinking_badge = Some(Rect::new(thinking_x, area.y, thinking_w, 1));

    let top_row = Rect::new(area.x, area.y, area.width, 1);
    let header_cols = Layout::horizontal([
        Constraint::Min(1),
        Constraint::Length(version_w.min(area.width)),
    ])
    .split(top_row);

    let bar = Line::from(vec![
        Span::styled(brand, theme.pill_active()),
        Span::raw("  "),
        Span::styled(model_text, theme.title_bold(theme.text)),
        Span::raw("  "),
        Span::styled(status_text, Style::default().fg(status_color)),
        Span::raw("  ·  "),
        Span::styled(thinking_text, Style::default().fg(theme.muted)),
    ]);

    frame.render_widget(Paragraph::new(bar), header_cols[0]);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            version_text,
            theme.title_bold(theme.accent_soft),
        ))),
        header_cols[1],
    );

    if area.height > 1 {
        let div_row = Rect::new(area.x, area.y + 1, area.width, 1);
        frame.render_widget(Paragraph::new(widgets::divider_line(area.width, theme)), div_row);
    }
}

fn render_empty_welcome(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let vertical = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(12),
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
    let md_width = Some(inner_width as usize);
    let thinking_md_width = Some(inner_width.saturating_sub(2).max(1) as usize);

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut thinking_header_indices: Vec<usize> = Vec::new();
    let spinner = SPINNER_FRAMES[state.tick_count % SPINNER_FRAMES.len()];

    for (idx, entry) in state.entries.iter().enumerate() {
        if idx > 0 {
            lines.push(Line::default());
        }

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
                let is_active = state.is_streaming && idx + 1 == state.entries.len();
                let icon = if is_active { spinner } else { "◆" };

                lines.push(Line::from(vec![
                    Span::styled(format!("{icon} "), theme.title_bold(theme.success)),
                    Span::styled("g-code", theme.title_bold(theme.success)),
                ]));

                if !entry.thinking.is_empty() {
                    let thought_lines = entry.thinking.lines().count().max(1);
                    thinking_header_indices.push(lines.len());
                    if state.show_thinking {
                        lines.push(Line::from(Span::styled(
                            format!("│ ▾ thinking ({thought_lines} lines · click or Ctrl+T to minimize)"),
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
                            format!(
                                "│ {spinner} thinking ({thought_lines} lines · click or Ctrl+T to expand)"
                            ),
                            Style::default()
                                .fg(theme.muted)
                                .add_modifier(Modifier::ITALIC),
                        )));
                    } else {
                        lines.push(Line::from(Span::styled(
                            format!(
                                "│ ▸ thinking minimized ({thought_lines} lines · click or Ctrl+T to expand)"
                            ),
                            Style::default().fg(theme.muted),
                        )));
                    }
                }

                if entry.content.is_empty() && is_active {
                    lines.push(Line::from(Span::styled(
                        "  generating response...",
                        Style::default().fg(theme.muted),
                    )));
                } else {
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
    }

    let (total_lines, line_positions) = measure_wrapped_lines(&lines, inner_width as usize);
    let max_scroll = total_lines.saturating_sub(inner_height);
    state.clamp_scroll(max_scroll);
    let from_bottom = state.scroll_from_bottom;
    let scroll_y = max_scroll.saturating_sub(from_bottom);

    for line_idx in thinking_header_indices {
        if let Some(&visual_row) = line_positions.get(line_idx) {
            if visual_row >= scroll_y && (visual_row - scroll_y) < area.height {
                let screen_y = area.y + (visual_row - scroll_y);
                state
                    .hitboxes
                    .thinking_rows
                    .push(Rect::new(area.x, screen_y, area.width.saturating_sub(1), 1));
            }
        }
    }

    let content_area = Rect::new(area.x, area.y, area.width.saturating_sub(1), area.height);
    let paragraph = Paragraph::new(Text::from(lines))
        .block(Block::default().padding(Padding::horizontal(2)))
        .wrap(Wrap { trim: false })
        .scroll((scroll_y, 0));

    frame.render_widget(paragraph, content_area);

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

fn render_command_palette(
    frame: &mut Frame,
    area: Rect,
    matches: &[(&'static str, &'static str)],
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let lines: Vec<Line<'static>> = matches
        .iter()
        .enumerate()
        .map(|(idx, (cmd, desc))| {
            let row_y = area.y + 1 + idx as u16;
            hitboxes.command_rows.push((
                Rect::new(area.x + 1, row_y, area.width.saturating_sub(2), 1),
                *cmd,
            ));
            Line::from(vec![
                Span::styled(format!("  {cmd:<11}"), theme.title_bold(theme.accent)),
                Span::styled((*desc).to_string(), Style::default().fg(theme.text_dim)),
            ])
        })
        .collect();

    let block = widgets::rounded_panel(
        Some((" Commands (Click or Tab to complete) ", theme.accent)),
        theme.muted,
        0,
    );
    frame.render_widget(Paragraph::new(lines).block(block), area);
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
        let placeholder = if state.secret_mode {
            "Secret Mode (not saved) — ask anything or / for commands..."
        } else {
            "Ask anything or type / for commands..."
        };
        let ph_len = widgets::str_display_width(placeholder);
        let pad = inner_w
            .saturating_sub(prefix_len + ph_len + btn_w)
            .max(1);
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
        usage::footer_context_badge(state, CHAT_SYSTEM_PROMPT, theme);
    let badge_w = (badge_text.chars().count() as u16).min(area.width.saturating_sub(24));

    let cols = Layout::horizontal([
        Constraint::Min(1),
        Constraint::Length(badge_w),
    ])
    .split(Rect::new(area.x + 1, area.y, area.width.saturating_sub(2), 1));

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
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        if text.is_empty() {
            total += 1;
            continue;
        }
        let mut col = 0usize;
        let mut rows = 1usize;
        for word in text.split_inclusive(' ') {
            let w = word.chars().count();
            if col > 0 && col + w > width {
                rows += 1;
                col = 0;
            }
            if w > width {
                let extra = (w - 1) / width;
                rows += extra;
                col = w - extra * width;
            } else {
                col += w;
            }
        }
        total += rows;
    }
    (total.min(u16::MAX as usize) as u16, starts)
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
        assert!(top_line.trim_end().ends_with(&expected_ver), "got: {top_line}");
        assert!(!top_line.contains("tokens"), "top header should stay clean: {top_line}");

        let bottom_line: String = (0..98).map(|x| buf[(x, 25)].symbol()).collect();
        assert!(bottom_line.contains("200k"), "footer should show 200k ring: {bottom_line}");

        // Clicking the bottom-right 200k ring opens the token breakdown modal.
        let badge = state.hitboxes.usage_badge.expect("usage badge hitbox registered");
        assert!(!state.usage_open);
        assert!(state.handle_left_click(badge.x + 1, badge.y).is_some());
        assert!(state.usage_open);

        term.draw(|f| render(f, &mut state)).unwrap();
        let modal = state.hitboxes.usage_modal.expect("usage modal hitbox registered");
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
}
