//! Gemini CLI-style `/checkpoints` (`/rollback`) modal for restoring files + chat to any saved turn.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::UndoCheckpoint;
use crate::widgets::{self, Theme};

/// UI state for the `/checkpoints` rollback picker modal.
#[derive(Debug, Default)]
pub struct CheckpointsModalState {
    pub open: bool,
    pub selected_idx: usize,
    pub modal_rect: Option<Rect>,
    /// `(row_rect, undo_stack_index)` for mouse click rollback.
    pub row_rects: Vec<(Rect, usize)>,
}

impl CheckpointsModalState {
    pub fn open_modal(&mut self, total: usize) {
        self.open = true;
        self.selected_idx = 0;
        self.clamp(total);
    }

    pub fn close(&mut self) {
        self.open = false;
        self.modal_rect = None;
        self.row_rects.clear();
    }

    pub fn clamp(&mut self, total: usize) {
        if total == 0 {
            self.selected_idx = 0;
        } else {
            self.selected_idx = self.selected_idx.min(total - 1);
        }
    }

    pub fn move_up(&mut self) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
    }

    pub fn move_down(&mut self, total: usize) {
        if total > 0 && self.selected_idx + 1 < total {
            self.selected_idx += 1;
        }
    }

    /// Maps the currently highlighted visual row (newest-first) back to `undo_stack` index.
    pub fn selected_stack_index(&self, total: usize) -> Option<usize> {
        if total == 0 {
            return None;
        }
        let rev = self.selected_idx.min(total - 1);
        Some(total - 1 - rev)
    }
}

/// Renders the `/checkpoints` rollback modal listing saved `undo_stack` turns newest-first.
pub fn render_checkpoints_modal(
    frame: &mut Frame,
    modal: &mut CheckpointsModalState,
    undo_stack: &[UndoCheckpoint],
    is_streaming: bool,
    theme: &Theme,
) {
    modal.row_rects.clear();
    modal.modal_rect = None;

    let mut modal_rect = None;
    let inner = widgets::render_modal_shell(
        frame,
        " ↺ Rollback Checkpoints ",
        76,
        68,
        54,
        88,
        12,
        22,
        theme,
        &mut modal_rect,
    );
    modal.modal_rect = modal_rect;

    let sections = Layout::vertical([
        Constraint::Min(4),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);

    let total = undo_stack.len();
    modal.clamp(total);

    if total == 0 {
        let empty = Paragraph::new(vec![
            Line::default(),
            Line::from(Span::styled(
                "  No checkpoints saved yet.",
                Style::default().fg(theme.text_dim),
            )),
            Line::from(Span::styled(
                "  Send a prompt to automatically capture a restore point.",
                Style::default().fg(theme.muted),
            )),
        ]);
        frame.render_widget(empty, sections[0]);
    } else {
        let max_rows = sections[0].height as usize;
        let scroll = modal.selected_idx.saturating_sub(max_rows.saturating_sub(1));
        for (row_offset, rev_idx) in (scroll..total).take(max_rows).enumerate() {
            let stack_idx = total - 1 - rev_idx;
            let cp = &undo_stack[stack_idx];
            let selected = rev_idx == modal.selected_idx;

            let label = checkpoint_preview(cp);
            let sha_tag = match cp.tree_sha.as_deref() {
                Some(sha) => format!(" sha: {}", &sha[..sha.len().min(7)]),
                None => " chat only".to_string(),
            };
            let turn_num = format!("#{:<2} ", stack_idx + 1);
            let marker = if selected { "▸ " } else { "  " };

            let avail = sections[0]
                .width
                .saturating_sub(
                    (marker.chars().count()
                        + turn_num.chars().count()
                        + sha_tag.chars().count()
                        + 3) as u16,
                ) as usize;
            let preview = if label.chars().count() > avail && avail > 1 {
                let cut: String = label.chars().take(avail - 1).collect();
                format!("\"{cut}…\"")
            } else {
                format!("\"{label}\"")
            };

            let row_bg = if selected {
                theme.surface
            } else {
                ratatui::style::Color::Reset
            };
            let line = Line::from(vec![
                Span::styled(
                    marker,
                    Style::default()
                        .fg(if selected { theme.accent_soft } else { theme.muted })
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    turn_num,
                    Style::default()
                        .fg(if selected { theme.accent } else { theme.muted })
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    preview,
                    Style::default()
                        .fg(if selected { theme.text } else { theme.text_dim })
                        .bg(row_bg),
                ),
                Span::styled(
                    sha_tag,
                    Style::default().fg(theme.muted).bg(row_bg),
                ),
            ]);
            let row_rect = Rect::new(
                sections[0].x,
                sections[0].y + row_offset as u16,
                sections[0].width,
                1,
            );
            frame.render_widget(
                Paragraph::new(line).style(Style::default().bg(row_bg)),
                row_rect,
            );
            modal.row_rects.push((row_rect, stack_idx));
        }
    }

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[1].width, theme)),
        sections[1],
    );
    let footer = if is_streaming {
        Line::from(Span::styled(
            "Stop the active run first to restore a checkpoint · Esc Close",
            Style::default().fg(theme.warning),
        ))
    } else {
        Line::from(vec![
            Span::styled(
                "Enter / Click",
                Style::default()
                    .fg(theme.accent_soft)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                " Restore files + chat · ",
                Style::default().fg(theme.text_dim),
            ),
            Span::styled(
                "↑↓",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Select · ", Style::default().fg(theme.text_dim)),
            Span::styled(
                "Esc",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Close", Style::default().fg(theme.text_dim)),
        ])
    };
    frame.render_widget(Paragraph::new(footer), sections[2]);
}

fn checkpoint_preview(cp: &UndoCheckpoint) -> String {
    cp.entries
        .iter()
        .rev()
        .find(|e| e.role == crate::app::ChatRole::User)
        .map(|e| e.content.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Initial state (empty chat)".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{ChatEntry, ChatRole};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_checkpoints_modal_newest_first_with_hitboxes() {
        let mut term = Terminal::new(TestBackend::new(84, 22)).unwrap();
        let mut modal = CheckpointsModalState::default();
        let stack = vec![
            UndoCheckpoint {
                tree_sha: Some("1111111aaaa".into()),
                history: Vec::new(),
                entries: vec![ChatEntry {
                    role: ChatRole::User,
                    thinking: String::new(),
                    content: "first prompt".into(),
                    tool_calls: Vec::new(),
                }],
            },
            UndoCheckpoint {
                tree_sha: Some("2222222bbbb".into()),
                history: Vec::new(),
                entries: vec![ChatEntry {
                    role: ChatRole::User,
                    thinking: String::new(),
                    content: "second prompt".into(),
                    tool_calls: Vec::new(),
                }],
            },
        ];
        modal.open_modal(stack.len());
        let theme = Theme::default();
        term.draw(|f| render_checkpoints_modal(f, &mut modal, &stack, false, &theme))
            .unwrap();
        assert_eq!(modal.row_rects.len(), 2);
        assert_eq!(modal.row_rects[0].1, 1); // newest first
        assert_eq!(modal.selected_stack_index(stack.len()), Some(1));
    }
}
