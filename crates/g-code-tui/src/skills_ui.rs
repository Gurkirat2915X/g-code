//! Local & Global Agent Skills inspector modal (`/skills`).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use g_code_core::{SkillCatalog, SkillScope};

use crate::app::UiHitboxes;
use crate::widgets::{self, Theme};

/// UI state for the interactive `/skills` modal overlay.
#[derive(Debug, Default)]
pub struct SkillsModalState {
    pub open: bool,
    pub selected_idx: usize,
    pub status_line: String,
}

impl SkillsModalState {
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

    pub fn selected_name<'a>(&mut self, catalog: &'a SkillCatalog) -> Option<&'a str> {
        self.clamp(catalog.entries.len());
        catalog
            .entries
            .get(self.selected_idx)
            .map(|e| e.name.as_str())
    }
}

/// Renders the `/skills` overlay displaying discovered project & global skills and controls.
pub fn render_skills_modal(
    frame: &mut Frame,
    modal: &mut SkillsModalState,
    catalog: &SkillCatalog,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    modal.clamp(catalog.entries.len());

    let inner = widgets::render_modal_shell(
        frame,
        " Agent Skills (Local & Global) ",
        84,
        78,
        54,
        102,
        15,
        28,
        theme,
        &mut hitboxes.skills_modal,
    );

    let sections = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(6),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);

    let local_count = catalog
        .entries
        .iter()
        .filter(|e| e.scope == SkillScope::Workspace)
        .count();
    let global_count = catalog.entries.len().saturating_sub(local_count);

    let mut header_spans = vec![Span::styled(
        format!("{local_count} project · {global_count} global skill(s)"),
        theme.title_bold(if catalog.entries.is_empty() {
            theme.text_dim
        } else {
            theme.success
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
    if catalog.entries.is_empty() {
        let empty = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                "No SKILL.md files found for this workspace or user profile.",
                Style::default().fg(theme.text),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Project roots: .g-code/skills/<name>/SKILL.md · .agents/skills · .claude/skills",
                Style::default().fg(theme.muted),
            )),
            Line::from(Span::styled(
                "Global roots : <config>/skills/<name>/SKILL.md · ~/.agents/skills · ~/.claude/skills",
                Style::default().fg(theme.muted),
            )),
        ])
        .wrap(Wrap { trim: false });
        frame.render_widget(empty, body);
    } else {
        let list_h = (catalog.entries.len() as u16).clamp(2, (body.height / 2).max(2));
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
        for (vis_row, (idx, entry)) in catalog
            .entries
            .iter()
            .enumerate()
            .skip(offset)
            .take(visible)
            .enumerate()
        {
            let row_y = body_chunks[0].y + vis_row as u16;
            hitboxes.skills_rows.push((
                Rect::new(body_chunks[0].x, row_y, body_chunks[0].width, 1),
                idx,
            ));

            let selected = idx == modal.selected_idx;
            let prefix = if selected { "▸ " } else { "  " };
            let scope_color = match entry.scope {
                SkillScope::Workspace => theme.success,
                SkillScope::Global => theme.accent_soft,
            };
            let name_style = if selected {
                theme.pill_active()
            } else {
                theme.title_bold(theme.text)
            };

            list_lines.push(Line::from(vec![
                Span::styled(prefix, Style::default().fg(theme.accent)),
                Span::styled(format!(" /{} ", entry.name), name_style),
                Span::raw(" "),
                Span::styled(
                    format!("[{} · {}]", entry.scope.label(), entry.source_kind),
                    Style::default().fg(scope_color),
                ),
                Span::raw("  "),
                Span::styled(
                    widgets::truncate_preview_line(&entry.description, 52),
                    Style::default().fg(theme.text_dim),
                ),
            ]));
        }
        frame.render_widget(Paragraph::new(list_lines), body_chunks[0]);
        frame.render_widget(
            Paragraph::new(widgets::divider_line(body_chunks[1].width, theme)),
            body_chunks[1],
        );

        if let Some(sel) = catalog.entries.get(modal.selected_idx) {
            let mut detail_lines = vec![
                Line::from(vec![
                    Span::styled("Path   : ", Style::default().fg(theme.muted)),
                    Span::styled(
                        sel.skill_file.display().to_string(),
                        Style::default().fg(theme.text),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Invoke : ", Style::default().fg(theme.muted)),
                    Span::styled(
                        format!("/{} [task]  or automatic `load_skill`", sel.name),
                        Style::default().fg(theme.accent_soft),
                    ),
                ]),
            ];
            if !sel.allowed_tools.is_empty() {
                detail_lines.push(Line::from(vec![
                    Span::styled("Tools  : ", Style::default().fg(theme.muted)),
                    Span::styled(
                        sel.allowed_tools.join(", "),
                        Style::default().fg(theme.text_dim),
                    ),
                ]));
            }
            detail_lines.push(Line::from(Span::styled(
                sel.description.clone(),
                Style::default().fg(theme.text_dim),
            )));
            frame.render_widget(
                Paragraph::new(detail_lines).wrap(Wrap { trim: false }),
                body_chunks[2],
            );
        }
    }

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[3].width, theme)),
        sections[3],
    );

    let actions: &[(&str, &str)] = if catalog.entries.is_empty() {
        &[("[Refresh R]", "skills:refresh"), ("[Close Esc]", "skills:close")]
    } else {
        &[
            ("[Insert /skill ↵]", "skills:use"),
            ("[Refresh R]", "skills:refresh"),
            ("[Close Esc]", "skills:close"),
        ]
    };
    let footer = widgets::action_strip(
        actions,
        sections[4].x,
        sections[4].y,
        "  ·  ",
        theme,
        &mut hitboxes.skills_actions,
    );
    frame.render_widget(Paragraph::new(footer), sections[4]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::path::PathBuf;

    #[test]
    fn renders_skills_modal_with_discovered_entries_and_hitboxes() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut modal = SkillsModalState {
            open: true,
            selected_idx: 0,
            status_line: String::new(),
        };
        let catalog = SkillCatalog {
            entries: vec![g_code_core::SkillEntry {
                name: "deploy".into(),
                description: "Deploy release artifact".into(),
                scope: SkillScope::Workspace,
                source_kind: ".g-code",
                skill_file: PathBuf::from(".g-code/skills/deploy/SKILL.md"),
                base_dir: PathBuf::from(".g-code/skills/deploy"),
                license: None,
                compatibility: None,
                allowed_tools: vec!["run_command".into()],
            }],
        };
        let theme = Theme::default();
        let mut hitboxes = UiHitboxes::default();

        term.draw(|f| render_skills_modal(f, &mut modal, &catalog, &theme, &mut hitboxes))
            .unwrap();

        assert!(hitboxes.skills_modal.is_some());
        assert_eq!(hitboxes.skills_rows.len(), 1);
        assert!(hitboxes.skills_actions.len() >= 2);
    }
}
