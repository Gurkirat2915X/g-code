//! Background Services inspector & control modal (`/services` or header `⚙ N svc` pill).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use g_code_core::{ServiceManager, ServiceSnapshot};

use crate::app::UiHitboxes;
use crate::widgets::{self, Theme};

/// UI state for the interactive `/services` modal overlay.
#[derive(Debug, Default)]
pub struct ServicesModalState {
    pub open: bool,
    pub selected_idx: usize,
    pub status_line: String,
}

impl ServicesModalState {
    pub fn open_modal(&mut self) {
        self.open = true;
        self.selected_idx = 0;
        self.status_line.clear();
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn move_up(&mut self) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
    }

    pub fn move_down(&mut self, count: usize) {
        if self.selected_idx + 1 < count {
            self.selected_idx += 1;
        }
    }

    pub fn clamp(&mut self, count: usize) {
        if count == 0 {
            self.selected_idx = 0;
        } else if self.selected_idx >= count {
            self.selected_idx = count - 1;
        }
    }

    pub fn selected_name<'a>(&mut self, list: &'a [ServiceSnapshot]) -> Option<&'a str> {
        self.clamp(list.len());
        list.get(self.selected_idx).map(|s| s.name.as_str())
    }
}

/// Renders the `/services` modal overlay showing tracked processes, tail logs, and controls.
pub fn render_services_modal(
    frame: &mut Frame,
    modal: &mut ServicesModalState,
    manager: &ServiceManager,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let snapshots = manager.snapshots();
    modal.clamp(snapshots.len());

    let inner = widgets::render_modal_shell(
        frame,
        " Background Services ",
        84,
        78,
        54,
        102,
        14,
        28,
        theme,
        &mut hitboxes.services_modal,
    );

    let sections = Layout::vertical([
        Constraint::Length(1), // Summary + status
        Constraint::Length(1), // Divider
        Constraint::Min(6),    // List + log tail
        Constraint::Length(1), // Divider
        Constraint::Length(1), // Action buttons
    ])
    .split(inner);

    let running = snapshots.iter().filter(|s| s.status.is_running()).count();
    let mut header_spans = vec![Span::styled(
        format!("{running} running · {} total", snapshots.len()),
        theme.title_bold(if running > 0 {
            theme.success
        } else {
            theme.text_dim
        }),
    )];
    if !modal.status_line.is_empty() {
        header_spans.push(Span::raw("  ·  "));
        header_spans.push(Span::styled(
            modal.status_line.clone(),
            Style::default().fg(theme.accent_soft),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(header_spans)), sections[0]);
    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[1].width, theme)),
        sections[1],
    );

    let body = sections[2];
    if snapshots.is_empty() {
        let empty = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                "No background services have been started in this session.",
                Style::default().fg(theme.text),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Ask g-code to start a dev server (for example `npm run dev`) using the `service` tool.",
                Style::default().fg(theme.muted),
            )),
        ])
        .wrap(Wrap { trim: false });
        frame.render_widget(empty, body);
    } else {
        let list_h = (snapshots.len() as u16).clamp(2, (body.height / 2).max(2));
        let body_chunks = Layout::vertical([
            Constraint::Length(list_h),
            Constraint::Length(1),
            Constraint::Min(3),
        ])
        .split(body);

        let visible = body_chunks[0].height.max(1) as usize;
        let offset = if modal.selected_idx >= visible {
            modal.selected_idx + 1 - visible
        } else {
            0
        };
        let mut list_lines = Vec::new();
        for (vis_row, (idx, svc)) in snapshots
            .iter()
            .enumerate()
            .skip(offset)
            .take(visible)
            .enumerate()
        {
            let row_y = body_chunks[0].y + vis_row as u16;
            hitboxes.services_rows.push((
                Rect::new(body_chunks[0].x, row_y, body_chunks[0].width, 1),
                idx,
            ));

            let selected = idx == modal.selected_idx;
            let prefix = if selected { "▸ " } else { "  " };
            let status_color = if svc.status.is_running() {
                theme.success
            } else if svc.status.label().starts_with("exited") {
                theme.warning
            } else {
                theme.muted
            };
            let pid_str = svc
                .pid
                .map(|p| format!("pid {p}"))
                .unwrap_or_else(|| "-".into());
            let name_style = if selected {
                theme.pill_active()
            } else {
                theme.title_bold(theme.text)
            };

            list_lines.push(Line::from(vec![
                Span::styled(prefix, Style::default().fg(theme.accent)),
                Span::styled(format!(" {} ", svc.name), name_style),
                Span::raw("  "),
                Span::styled(
                    format!("[{}]", svc.status.label()),
                    Style::default().fg(status_color),
                ),
                Span::styled(
                    format!(
                        "  {pid_str}  {}s  {} lines",
                        svc.uptime_secs, svc.log_line_count
                    ),
                    Style::default().fg(theme.text_dim),
                ),
                Span::styled(
                    format!("  │ {}", svc.command),
                    Style::default().fg(theme.muted),
                ),
            ]));
        }
        frame.render_widget(Paragraph::new(list_lines), body_chunks[0]);

        frame.render_widget(
            Paragraph::new(widgets::divider_line(body_chunks[1].width, theme)),
            body_chunks[1],
        );

        let selected = &snapshots[modal.selected_idx];
        let log_area = body_chunks[2];
        let max_tail = log_area.height.saturating_sub(1).max(1) as usize;
        let tail = manager
            .logs(&selected.name, max_tail, None)
            .map(|r| r.lines)
            .unwrap_or_default();

        let mut log_lines = vec![Line::from(Span::styled(
            format!("Recent Logs — {} (cwd: {})", selected.name, selected.cwd),
            theme.title_bold(theme.accent_soft),
        ))];
        if tail.is_empty() {
            log_lines.push(Line::from(Span::styled(
                "(no output captured yet)",
                Style::default().fg(theme.muted),
            )));
        } else {
            let max_cols = log_area.width as usize;
            for line in tail {
                let clean = widgets::sanitize_terminal_text(&line);
                let clipped = widgets::truncate_preview_line(&clean, max_cols);
                log_lines.push(Line::from(Span::styled(
                    clipped,
                    Style::default().fg(theme.text_dim),
                )));
            }
        }
        frame.render_widget(Paragraph::new(log_lines), log_area);
    }

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[3].width, theme)),
        sections[3],
    );

    let footer = if snapshots.is_empty() {
        widgets::action_strip(
            &[("[Close Esc]", "svc_close")],
            sections[4].x,
            sections[4].y,
            "  ·  ",
            theme,
            &mut hitboxes.services_actions,
        )
    } else {
        widgets::action_strip(
            &[
                ("[Restart R]", "svc_restart"),
                ("[Stop K]", "svc_stop"),
                ("[Close Esc]", "svc_close"),
            ],
            sections[4].x,
            sections[4].y,
            "  ·  ",
            theme,
            &mut hitboxes.services_actions,
        )
    };
    frame.render_widget(Paragraph::new(footer), sections[4]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_empty_services_modal_with_close_hitbox() {
        let mut term = Terminal::new(TestBackend::new(90, 26)).unwrap();
        let mut modal = ServicesModalState::default();
        modal.open_modal();
        let manager = ServiceManager::new();
        let theme = Theme::default();
        let mut hitboxes = UiHitboxes::default();

        term.draw(|f| {
            render_services_modal(f, &mut modal, &manager, &theme, &mut hitboxes);
        })
        .unwrap();

        assert!(hitboxes.services_modal.is_some());
        assert_eq!(hitboxes.services_actions.len(), 1);
        assert_eq!(hitboxes.services_actions[0].1, "svc_close");
    }
}
