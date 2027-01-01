//! Claude Code-style split-pane sub-agents inspector modal (`/agents` / `/subagents`).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use g_code_core::SubagentSnapshot;

use crate::widgets::{self, Theme};

/// UI state for the `/agents` sub-agent activity overlay.
#[derive(Debug, Default)]
pub struct SubagentsModalState {
    pub open: bool,
    pub selected_idx: usize,
    pub detail_scroll: u16,
    pub detail_max_scroll: u16,
    pub modal_rect: Option<Rect>,
    pub close_rect: Option<Rect>,
    pub row_rects: Vec<(Rect, usize)>,
}

impl SubagentsModalState {
    pub fn open_modal(&mut self) {
        self.open = true;
        self.selected_idx = 0;
        self.detail_scroll = 0;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn move_up(&mut self) {
        if self.selected_idx > 0 {
            self.selected_idx -= 1;
            self.detail_scroll = 0;
        }
    }

    pub fn move_down(&mut self, len: usize) {
        if self.selected_idx + 1 < len {
            self.selected_idx += 1;
            self.detail_scroll = 0;
        }
    }

    pub fn scroll_detail_up(&mut self, lines: u16) {
        self.detail_scroll = self.detail_scroll.saturating_sub(lines);
    }

    pub fn scroll_detail_down(&mut self, lines: u16) {
        self.detail_scroll = self
            .detail_scroll
            .saturating_add(lines)
            .min(self.detail_max_scroll);
    }

    pub fn clamp(&mut self, len: usize) {
        if len == 0 {
            self.selected_idx = 0;
        } else if self.selected_idx >= len {
            self.selected_idx = len - 1;
        }
    }
}

fn role_icon(role: &str) -> &'static str {
    match role {
        "review" => "◈",
        "plan" => "◇",
        "general" => "✦",
        _ => "◎",
    }
}

/// Renders the `/agents` modal displaying running & recent child subagents with live activity.
pub fn render_subagents_modal(
    frame: &mut Frame,
    modal: &mut SubagentsModalState,
    subagents: &[SubagentSnapshot],
    theme: &Theme,
) {
    modal.clamp(subagents.len());
    modal.row_rects.clear();
    modal.close_rect = None;

    let mut shell_rect = None;
    let inner = widgets::render_modal_shell(
        frame,
        " ✦ Sub-Agents (task) ",
        88,
        82,
        58,
        112,
        16,
        30,
        theme,
        &mut shell_rect,
    );
    modal.modal_rect = shell_rect;

    let sections = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(6),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);

    let running = subagents.iter().filter(|s| s.running).count();
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!("{running} running · {} total in this session", subagents.len()),
            theme.title_bold(if running > 0 {
                theme.accent_soft
            } else {
                theme.text_dim
            }),
        ))),
        sections[0],
    );
    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[1].width, theme)),
        sections[1],
    );

    let body = sections[2];
    if subagents.is_empty() {
        let empty = Paragraph::new(vec![
            Line::default(),
            Line::from(Span::styled(
                "No subagents have been spawned in this session.",
                Style::default().fg(theme.text),
            )),
            Line::default(),
            Line::from(Span::styled(
                "Roles: ◎ explore (read-only) · ◈ review · ◇ plan · ✦ general (supports worktree / background).",
                Style::default().fg(theme.muted),
            )),
        ])
        .wrap(Wrap { trim: false });
        frame.render_widget(empty, body);
    } else if body.width >= 72 {
        // Split two-pane Claude Code-style view: left list | right live inspector
        let cols = Layout::horizontal([
            Constraint::Length(28),
            Constraint::Length(1),
            Constraint::Min(24),
        ])
        .split(body);

        render_agent_list(frame, cols[0], modal, subagents, theme);

        // Vertical divider
        let vdiv: Vec<Line<'static>> = (0..cols[1].height)
            .map(|_| Line::from(Span::styled("│", Style::default().fg(theme.muted))))
            .collect();
        frame.render_widget(Paragraph::new(vdiv), cols[1]);

        if let Some(sel) = subagents.get(modal.selected_idx) {
            render_agent_detail(frame, cols[2], modal, sel, theme);
        }
    } else {
        // Compact stacked fallback for narrow terminals
        let list_h = (subagents.len() as u16).clamp(2, (body.height / 2).max(2));
        let rows = Layout::vertical([
            Constraint::Length(list_h),
            Constraint::Length(1),
            Constraint::Min(3),
        ])
        .split(body);
        render_agent_list(frame, rows[0], modal, subagents, theme);
        frame.render_widget(
            Paragraph::new(widgets::divider_line(rows[1].width, theme)),
            rows[1],
        );
        if let Some(sel) = subagents.get(modal.selected_idx) {
            render_agent_detail(frame, rows[2], modal, sel, theme);
        }
    }

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[3].width, theme)),
        sections[3],
    );

    let mut close_actions = Vec::new();
    let footer = widgets::action_strip(
        &[("[Close Esc]", "subagents:close")],
        sections[4].x,
        sections[4].y,
        "  ·  ",
        theme,
        &mut close_actions,
    );
    modal.close_rect = close_actions.first().map(|(r, _)| *r);
    let mut hint_spans = footer.spans;
    hint_spans.push(Span::styled(
        "  ·  ↑↓ Select  ·  J/K or Wheel Scroll log",
        Style::default().fg(theme.muted),
    ));
    frame.render_widget(Paragraph::new(Line::from(hint_spans)), sections[4]);
}

fn render_agent_list(
    frame: &mut Frame,
    area: Rect,
    modal: &mut SubagentsModalState,
    subagents: &[SubagentSnapshot],
    theme: &Theme,
) {
    let visible = area.height.max(1) as usize;
    let offset = if modal.selected_idx >= visible {
        modal.selected_idx + 1 - visible
    } else {
        0
    };
    let mut lines = Vec::new();
    for (vis_row, (idx, sa)) in subagents
        .iter()
        .enumerate()
        .skip(offset)
        .take(visible)
        .enumerate()
    {
        let row_y = area.y + vis_row as u16;
        modal
            .row_rects
            .push((Rect::new(area.x, row_y, area.width, 1), idx));
        let selected = idx == modal.selected_idx;
        let icon = role_icon(&sa.role);
        let status_glyph = if sa.running {
            ("●", theme.accent_soft)
        } else if sa.is_error {
            ("✗", theme.error)
        } else {
            ("✓", theme.success)
        };
        let label_w = area.width.saturating_sub(11) as usize;
        let bg = if selected {
            theme.surface
        } else {
            ratatui::style::Color::Reset
        };
        lines.push(Line::from(vec![
            Span::styled(
                if selected { "▸ " } else { "  " },
                Style::default().fg(theme.accent).bg(bg),
            ),
            Span::styled(
                format!("{icon} "),
                Style::default()
                    .fg(if selected { theme.accent_soft } else { theme.accent })
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:<label_w$}", widgets::truncate_preview_line(&sa.label, label_w)),
                Style::default()
                    .fg(if selected { theme.text } else { theme.text_dim })
                    .bg(bg),
            ),
            Span::styled(
                format!(" {}/{} ", sa.step, sa.max_steps),
                Style::default().fg(theme.muted).bg(bg),
            ),
            Span::styled(status_glyph.0, Style::default().fg(status_glyph.1).bg(bg)),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_agent_detail(
    frame: &mut Frame,
    area: Rect,
    modal: &mut SubagentsModalState,
    sel: &SubagentSnapshot,
    theme: &Theme,
) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let (badge, badge_style) = if sel.running {
        (" running ", theme.pill_active())
    } else if sel.is_error {
        (" error ", theme.pill_error())
    } else {
        (" done ", theme.pill_success())
    };
    lines.push(Line::from(vec![
        Span::styled(
            format!("{} {} ", role_icon(&sel.role), sel.role),
            theme.title_bold(theme.accent_soft),
        ),
        Span::styled("· ", Style::default().fg(theme.muted)),
        Span::styled(sel.label.clone(), theme.title_bold(theme.text)),
        Span::raw("  "),
        Span::styled(badge, badge_style),
    ]));

    // Thin step progress bar
    let bar_w = (area.width as usize).saturating_sub(14).clamp(10, 32);
    let filled = if sel.max_steps == 0 {
        0
    } else {
        ((sel.step.min(sel.max_steps) * bar_w) / sel.max_steps).min(bar_w)
    };
    let bar_color = if sel.is_error {
        theme.error
    } else if sel.running {
        theme.accent_soft
    } else {
        theme.success
    };
    lines.push(Line::from(vec![
        Span::styled("━".repeat(filled), Style::default().fg(bar_color)),
        Span::styled(
            "─".repeat(bar_w.saturating_sub(filled)),
            Style::default().fg(theme.surface),
        ),
        Span::styled(
            format!("  step {}/{}", sel.step, sel.max_steps),
            Style::default().fg(theme.text_dim),
        ),
    ]));
    lines.push(Line::default());

    // Live Activity feed
    lines.push(Line::from(Span::styled(
        "Live Activity",
        theme.title_bold(theme.accent),
    )));
    if sel.activity_log.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("  {}", sel.summary),
            Style::default().fg(theme.text_dim),
        )));
    } else {
        for entry in &sel.activity_log {
            let color = if entry.starts_with('✓') {
                theme.success
            } else if entry.starts_with('✗') {
                theme.error
            } else {
                theme.accent_soft
            };
            lines.push(Line::from(Span::styled(
                format!("  {entry}"),
                Style::default().fg(color),
            )));
        }
    }

    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "Output",
        theme.title_bold(theme.accent),
    )));
    let preview = if !sel.output_preview.trim().is_empty() {
        sel.output_preview.trim()
    } else {
        sel.summary.as_str()
    };
    for p_line in preview.lines() {
        lines.push(Line::from(Span::styled(
            format!("  {p_line}"),
            Style::default().fg(theme.text),
        )));
    }

    // Clamp scrolling to the actual content length so the pane never runs past
    // the end into blank space (mirrors the release-notes modal pattern).
    let (total_rows, _) = crate::ui::measure_wrapped_lines(&lines, area.width.max(1) as usize);
    modal.detail_max_scroll = total_rows.saturating_sub(area.height);
    if modal.detail_scroll > modal.detail_max_scroll {
        modal.detail_scroll = modal.detail_max_scroll;
    }

    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((modal.detail_scroll, 0)),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_subagents_modal_with_running_entry() {
        let mut term = Terminal::new(TestBackend::new(96, 28)).unwrap();
        let mut modal = SubagentsModalState::default();
        modal.open_modal();
        let items = vec![SubagentSnapshot {
            id: "t1".into(),
            role: "explore".into(),
            label: "Audit auth module".into(),
            step: 3,
            max_steps: 8,
            running: true,
            is_error: false,
            last_tool: "grep 'token'".into(),
            summary: "running grep 'token'".into(),
            activity_log: vec![
                "✓ list_files src/".into(),
                "⠋ grep 'token'".into(),
            ],
            output_preview: "Inspecting auth token flow...".into(),
        }];
        let theme = Theme::default();
        term.draw(|f| render_subagents_modal(f, &mut modal, &items, &theme))
            .unwrap();
        assert!(modal.modal_rect.is_some());
        assert_eq!(modal.row_rects.len(), 1);
    }
}
