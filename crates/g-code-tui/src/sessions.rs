//! Session Resume Picker modal (`Ctrl+S` / `/sessions` / `g-code -r`).

use std::path::Path;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use g_code_core::{SessionSummary, format_relative_age};

use crate::app::UiHitboxes;
use crate::widgets::{self, TextInput, Theme};

/// State for browsing, searching, resuming, and deleting persisted JSONL sessions.
#[derive(Debug, Default)]
pub struct SessionPickerState {
    pub open: bool,
    pub search: TextInput,
    pub cwd_only: bool,
    pub selected_idx: usize,
    pub sessions: Vec<SessionSummary>,
    pub current_cwd: String,
    pub now_secs: u64,
}

impl SessionPickerState {
    pub fn open_with(&mut self, sessions: Vec<SessionSummary>, current_cwd: String, now_secs: u64) {
        self.sessions = sessions;
        self.current_cwd = current_cwd;
        self.now_secs = now_secs;
        self.search.clear();
        self.selected_idx = 0;
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn toggle_cwd_only(&mut self) {
        self.cwd_only = !self.cwd_only;
        self.selected_idx = 0;
        self.clamp_selection();
    }

    pub fn move_up(&mut self) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        let len = self.filtered_sessions().len();
        if self.selected_idx + 1 < len {
            self.selected_idx += 1;
        }
    }

    pub fn filtered_sessions(&self) -> Vec<&SessionSummary> {
        let tokens: Vec<String> = self
            .search
            .text
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .collect();

        self.sessions
            .iter()
            .filter(|s| !self.cwd_only || s.cwd.eq_ignore_ascii_case(&self.current_cwd))
            .filter(|s| {
                if tokens.is_empty() {
                    return true;
                }
                let haystack = format!(
                    "{} {} {} {}",
                    s.title.to_lowercase(),
                    s.profile.to_lowercase(),
                    s.model.to_lowercase(),
                    s.cwd.to_lowercase()
                );
                tokens.iter().all(|tok| haystack.contains(tok))
            })
            .collect()
    }

    pub fn selected_session_id(&self) -> Option<String> {
        self.filtered_sessions()
            .get(self.selected_idx)
            .map(|s| s.id.clone())
    }

    pub fn remove_by_id(&mut self, id: &str) {
        self.sessions.retain(|s| s.id != id);
        self.clamp_selection();
    }

    fn clamp_selection(&mut self) {
        let count = self.filtered_sessions().len();
        if count == 0 {
            self.selected_idx = 0;
        } else if self.selected_idx >= count {
            self.selected_idx = count - 1;
        }
    }
}

/// Renders the Resume Session modal and registers click hitboxes.
pub fn render_sessions(
    frame: &mut Frame,
    picker: &SessionPickerState,
    active_session_id: Option<&str>,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let inner = widgets::render_modal_shell(
        frame,
        " Resume Chat Session ",
        80,
        74,
        48,
        96,
        12,
        24,
        theme,
        &mut hitboxes.sessions_modal,
    );

    let sections = Layout::vertical([
        Constraint::Length(1), // Folder toggle + New Chat
        Constraint::Length(1), // Search
        Constraint::Length(1), // Divider
        Constraint::Min(4),    // List
        Constraint::Length(1), // Footer
    ])
    .split(inner);

    let cwd_label = if picker.cwd_only {
        " This folder only: ON "
    } else {
        " This folder only: OFF "
    };
    let new_label = " + New Chat ";
    let mut x = sections[0].x;
    let cw = cwd_label.chars().count() as u16;
    hitboxes.sessions_cwd_toggle = Some(Rect::new(x, sections[0].y, cw, 1));
    x += cw + 2;
    let nw = new_label.chars().count() as u16;
    hitboxes.sessions_new_btn = Some(Rect::new(x, sections[0].y, nw, 1));

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                cwd_label,
                if picker.cwd_only {
                    theme.pill_active()
                } else {
                    theme.pill_inactive()
                },
            ),
            Span::raw("  "),
            Span::styled(new_label, theme.pill_success()),
        ])),
        sections[0],
    );

    let label = "Search: ";
    let lw = label.chars().count() as u16;
    hitboxes.sessions_search_area = Some(Rect::new(
        sections[1].x + lw,
        sections[1].y,
        sections[1].width.saturating_sub(lw),
        1,
    ));
    let search_line = if picker.search.text.is_empty() {
        Line::from(vec![
            Span::styled(label, Style::default().fg(theme.accent)),
            Span::styled(
                "search saved chats by title, model, or folder...",
                Style::default().fg(theme.muted),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(label, Style::default().fg(theme.accent)),
            Span::styled(picker.search.text.clone(), Style::default().fg(theme.text)),
        ])
    };
    frame.render_widget(Paragraph::new(search_line), sections[1]);

    let cx = sections[1].x
        + lw
        + (picker.search.cursor as u16).min(sections[1].width.saturating_sub(lw + 1));
    frame.set_cursor_position(Position::new(cx, sections[1].y));

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[2].width, theme)),
        sections[2],
    );

    let filtered = picker.filtered_sessions();
    let list_area = sections[3];
    let mut lines = Vec::new();
    if filtered.is_empty() {
        lines.push(Line::from(Span::styled(
            "No saved sessions yet. Start typing in chat to save one automatically.",
            Style::default().fg(theme.muted),
        )));
    } else {
        let visible = list_area.height.max(1) as usize;
        let offset = if picker.selected_idx >= visible {
            picker.selected_idx + 1 - visible
        } else {
            0
        };
        for (vis_row, (idx, sess)) in filtered
            .iter()
            .enumerate()
            .skip(offset)
            .take(visible)
            .enumerate()
        {
            let row_y = list_area.y + vis_row as u16;
            hitboxes
                .sessions_rows
                .push((Rect::new(list_area.x, row_y, list_area.width, 1), idx));

            let is_selected = idx == picker.selected_idx;
            let is_active = active_session_id == Some(sess.id.as_str());
            let prefix = if is_selected { "▸ " } else { "  " };
            let age = format_relative_age(sess.updated_at, picker.now_secs);
            let folder = Path::new(&sess.cwd)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&sess.cwd);
            let active_tag = if is_active { " ● current" } else { "" };

            let title_style = if is_selected {
                theme.pill_active()
            } else {
                Style::default().fg(theme.text)
            };

            lines.push(Line::from(vec![
                Span::styled(prefix, Style::default().fg(theme.accent)),
                Span::styled(sess.title.clone(), title_style),
                Span::styled(
                    format!(
                        "  ({} · {} msgs · {age} · {folder})",
                        sess.profile, sess.turn_count
                    ),
                    Style::default().fg(theme.muted),
                ),
                Span::styled(active_tag, Style::default().fg(theme.warning)),
            ]));
        }
    }
    frame.render_widget(Paragraph::new(lines), list_area);

    widgets::render_options_footer(
        frame,
        sections[4],
        false,
        theme,
        &mut hitboxes.footer_actions,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_sessions_by_cwd_and_search_tokens() {
        let mut picker = SessionPickerState::default();
        picker.open_with(
            vec![
                SessionSummary {
                    id: "1".into(),
                    title: "Rust async server".into(),
                    created_at: 100,
                    updated_at: 200,
                    cwd: r"C:\Github\g-code".into(),
                    profile: "nvidia".into(),
                    model: "nemotron".into(),
                    turn_count: 4,
                },
                SessionSummary {
                    id: "2".into(),
                    title: "OpenRouter chat".into(),
                    created_at: 100,
                    updated_at: 150,
                    cwd: r"C:\Other".into(),
                    profile: "openrouter".into(),
                    model: "glm".into(),
                    turn_count: 2,
                },
            ],
            r"C:\Github\g-code".into(),
            260,
        );

        assert_eq!(picker.filtered_sessions().len(), 2);
        picker.toggle_cwd_only();
        assert_eq!(picker.filtered_sessions().len(), 1);
        assert_eq!(picker.selected_session_id().as_deref(), Some("1"));

        picker.toggle_cwd_only();
        picker.search.set("glm");
        assert_eq!(picker.filtered_sessions().len(), 1);
        assert_eq!(picker.selected_session_id().as_deref(), Some("2"));
    }
}
