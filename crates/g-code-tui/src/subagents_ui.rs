//! Interactive sub-agents inspector modal (`/agents` / `/subagents`).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use g_code_core::SubagentSnapshot;

use crate::widgets::{self, Theme};

/// UI state for the `/agents` sub-agent activity overlay.
#[derive(Debug, Default)]
pub struct SubagentsModalState {
    pub open: bool,
    pub selected_idx: usize,
    pub modal_rect: Option<Rect>,
    pub close_rect: Option<Rect>,
    pub row_rects: Vec<(Rect, usize)>,
}

impl SubagentsModalState {
    pub fn open_modal(&mut self) {
        self.open = true;
        self.selected_idx = 0;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn move_up(&mut self) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
    }

    pub fn move_down(&mut self, len: usize) {
        if self.selected_idx + 1 < len {
            self.selected_idx += 1;
        }
    }

    pub fn clamp(&mut self, len: usize) {
        if len == 0 {
            self.selected_idx = 0;
        } else if self.selected_idx >= len {
            self.selected_idx = len - 1;
        }
    }
}

/// Renders the `/agents` modal displaying running & recent child subagents.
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
        " Sub-Agents (task) ",
        82,
        74,
        52,
        96,
        13,
        26,
        theme,
        &mut shell_rect,
    );
    modal.modal_rect = shell_rect;

    let sections = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);

    let running = subagents.iter().filter(|s| s.running).count();
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!("{running} running · {} total in this session", subagents.len()),
            theme.title_bold(if running > 0 {
                theme.accent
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
                "The agent automatically uses `task` with roles: explore, review, plan, general.",
                Style::default().fg(theme.muted),
            )),
        ])
        .wrap(Wrap { trim: false });
        frame.render_widget(empty, body);
    } else {
        let list_h = (subagents.len() as u16).clamp(2, (body.height / 2).max(2));
        let chunks = Layout::vertical([
            Constraint::Length(list_h),
            Constraint::Length(1),
            Constraint::Min(2),
        ])
        .split(body);

        let visible = chunks[0].height.max(1) as usize;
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
            let row_y = chunks[0].y + vis_row as u16;
            modal
                .row_rects
                .push((Rect::new(chunks[0].x, row_y, chunks[0].width, 1), idx));
            let selected = idx == modal.selected_idx;
            let status_badge = if sa.running {
                ("[running]", theme.accent)
            } else if sa.is_error {
                ("[error]", theme.error)
            } else {
                ("[done]", theme.success)
            };
            lines.push(Line::from(vec![
                Span::styled(
                    if selected { "▸ " } else { "  " },
                    Style::default().fg(theme.accent),
                ),
                Span::styled(
                    format!(" {} ", sa.role),
                    if selected {
                        theme.pill_active()
                    } else {
                        theme.title_bold(theme.accent_soft)
                    },
                ),
                Span::raw("  "),
                Span::styled(
                    widgets::truncate_preview_line(&sa.label, 38),
                    Style::default().fg(theme.text),
                ),
                Span::raw("  "),
                Span::styled(
                    format!("step {}/{}", sa.step, sa.max_steps),
                    Style::default().fg(theme.text_dim),
                ),
                Span::raw("  "),
                Span::styled(status_badge.0, Style::default().fg(status_badge.1)),
            ]));
        }
        frame.render_widget(Paragraph::new(lines), chunks[0]);
        frame.render_widget(
            Paragraph::new(widgets::divider_line(chunks[1].width, theme)),
            chunks[1],
        );

        if let Some(sel) = subagents.get(modal.selected_idx) {
            let detail = vec![
                Line::from(vec![
                    Span::styled("Last tool : ", Style::default().fg(theme.muted)),
                    Span::styled(
                        if sel.last_tool.is_empty() {
                            "-".into()
                        } else {
                            sel.last_tool.clone()
                        },
                        Style::default().fg(theme.accent_soft),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Status    : ", Style::default().fg(theme.muted)),
                    Span::styled(sel.summary.clone(), Style::default().fg(theme.text)),
                ]),
            ];
            frame.render_widget(Paragraph::new(detail).wrap(Wrap { trim: false }), chunks[2]);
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
    frame.render_widget(Paragraph::new(footer), sections[4]);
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
        }];
        let theme = Theme::default();
        term.draw(|f| render_subagents_modal(f, &mut modal, &items, &theme))
            .unwrap();
        assert!(modal.modal_rect.is_some());
        assert_eq!(modal.row_rects.len(), 1);
    }
}
