//! Model Context Protocol (MCP) server status, workspace trust, and tool inspector modal (`/mcp`).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use g_code_core::{
    McpPreset, McpServerSnapshot, McpServerStatus, browser_mcp_presets, command_exists_on_path,
};

use crate::app::UiHitboxes;
use crate::widgets::{self, Theme};

/// UI state for the interactive `/mcp` modal overlay.
#[derive(Debug, Default)]
pub struct McpModalState {
    pub open: bool,
    pub selected_idx: usize,
    pub status_line: String,
    pub snapshots: Vec<McpServerSnapshot>,
    pub preset_picker_open: bool,
    pub preset_idx: usize,
    pub presets: Vec<(McpPreset, bool)>,
}

impl McpModalState {
    pub fn open_with(&mut self, snapshots: Vec<McpServerSnapshot>) {
        self.open = true;
        self.snapshots = snapshots;
        self.preset_picker_open = false;
        self.refresh_presets();
        self.clamp();
        self.status_line.clear();
    }

    pub fn refresh_presets(&mut self) {
        self.presets = browser_mcp_presets()
            .into_iter()
            .map(|p| {
                let ready = command_exists_on_path(p.prerequisite_cmd);
                (p, ready)
            })
            .collect();
        if !self.presets.is_empty() && self.preset_idx >= self.presets.len() {
            self.preset_idx = self.presets.len() - 1;
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.preset_picker_open = false;
    }

    pub fn move_up(&mut self) {
        if self.preset_picker_open {
            self.preset_idx = self.preset_idx.saturating_sub(1);
        } else {
            self.selected_idx = self.selected_idx.saturating_sub(1);
        }
    }

    pub fn move_down(&mut self) {
        if self.preset_picker_open {
            if self.preset_idx + 1 < self.presets.len() {
                self.preset_idx += 1;
            }
        } else if self.selected_idx + 1 < self.snapshots.len() {
            self.selected_idx += 1;
        }
    }

    pub fn select_row(&mut self, idx: usize) {
        if self.preset_picker_open {
            if idx < self.presets.len() {
                self.preset_idx = idx;
            }
        } else if idx < self.snapshots.len() {
            self.selected_idx = idx;
        }
        self.status_line.clear();
    }

    pub fn clamp(&mut self) {
        if self.snapshots.is_empty() {
            self.selected_idx = 0;
        } else if self.selected_idx >= self.snapshots.len() {
            self.selected_idx = self.snapshots.len() - 1;
        }
        if self.presets.is_empty() {
            self.preset_idx = 0;
        } else if self.preset_idx >= self.presets.len() {
            self.preset_idx = self.presets.len() - 1;
        }
    }

    pub fn selected_server_name(&self) -> Option<&str> {
        self.snapshots
            .get(self.selected_idx)
            .map(|s| s.name.as_str())
    }

    pub fn selected_preset(&self) -> Option<(&McpPreset, bool)> {
        self.presets
            .get(self.preset_idx)
            .map(|(p, ready)| (p, *ready))
    }

    pub fn has_untrusted(&self) -> bool {
        self.snapshots
            .iter()
            .any(|s| s.status == McpServerStatus::NeedsTrust)
    }
}

/// Renders the `/mcp` overlay showing configured servers, trust state, discovered tools, and controls.
pub fn render_mcp_modal(
    frame: &mut Frame,
    modal: &mut McpModalState,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    modal.clamp();

    let inner = widgets::render_modal_shell(
        frame,
        " MCP Servers & Tools (rmcp) ",
        86,
        80,
        54,
        104,
        15,
        30,
        theme,
        &mut hitboxes.mcp_modal,
    );

    let sections = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(6),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);

    let connected = modal
        .snapshots
        .iter()
        .filter(|s| matches!(s.status, McpServerStatus::Connected { .. }))
        .count();
    let total_tools: usize = modal.snapshots.iter().map(|s| s.tools.len()).sum();

    let mut header_spans = vec![Span::styled(
        format!(
            "{connected}/{} server(s) connected · {total_tools} deferred tool(s)",
            modal.snapshots.len()
        ),
        theme.title_bold(if connected > 0 {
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
    if modal.preset_picker_open {
        let list_h = (modal.presets.len() as u16).clamp(2, 6);
        let body_chunks = Layout::vertical([
            Constraint::Length(list_h),
            Constraint::Length(1),
            Constraint::Min(3),
        ])
        .split(body);

        let mut list_lines = Vec::new();
        for (idx, (preset, ready)) in modal.presets.iter().enumerate() {
            let row_y = body_chunks[0].y + idx as u16;
            if row_y < body_chunks[0].y + body_chunks[0].height {
                hitboxes.mcp_rows.push((
                    Rect::new(body_chunks[0].x, row_y, body_chunks[0].width, 1),
                    idx,
                ));
            }
            let selected = idx == modal.preset_idx;
            let already_added = modal.snapshots.iter().any(|s| s.name == preset.id);
            let badge = if already_added {
                ("[configured]", theme.success)
            } else if *ready {
                ("[CLI ready]", theme.success)
            } else {
                ("[missing CLI]", theme.warning)
            };
            let prefix = if selected { "▸ " } else { "  " };
            let name_style = if selected {
                theme.pill_active()
            } else {
                theme.title_bold(theme.text)
            };
            list_lines.push(Line::from(vec![
                Span::styled(prefix, Style::default().fg(theme.accent)),
                Span::styled(format!(" {} ", preset.id), name_style),
                Span::raw("  "),
                Span::styled(preset.display_name, Style::default().fg(theme.text)),
                Span::raw("  "),
                Span::styled(badge.0, Style::default().fg(badge.1)),
            ]));
        }
        frame.render_widget(Paragraph::new(list_lines), body_chunks[0]);
        frame.render_widget(
            Paragraph::new(widgets::divider_line(body_chunks[1].width, theme)),
            body_chunks[1],
        );
        if let Some((preset, ready)) = modal.selected_preset() {
            let cmd = preset.server_config.command.as_deref().unwrap_or("");
            let args = preset.server_config.args.join(" ");
            let detail_lines = vec![
                Line::from(vec![
                    Span::styled("Summary   : ", Style::default().fg(theme.muted)),
                    Span::styled(preset.summary, Style::default().fg(theme.text)),
                ]),
                Line::from(vec![
                    Span::styled("Command   : ", Style::default().fg(theme.muted)),
                    Span::styled(
                        format!("{cmd} {args}").trim().to_string(),
                        Style::default().fg(theme.accent_soft),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Setup     : ", Style::default().fg(theme.muted)),
                    Span::styled(
                        preset.install_hint,
                        Style::default().fg(if ready { theme.text_dim } else { theme.warning }),
                    ),
                ]),
            ];
            frame.render_widget(
                Paragraph::new(detail_lines).wrap(Wrap { trim: false }),
                body_chunks[2],
            );
        }
    } else if modal.snapshots.is_empty() {
        let empty = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                "No MCP servers configured for this workspace or user profile.",
                Style::default().fg(theme.text),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Press [B] for one-click Browser MCP presets (Playwright, OpenCode Browse, DevTools),",
                Style::default().fg(theme.accent_soft),
            )),
            Line::from(Span::styled(
                "or add `[mcp.servers.<name>]` in config.toml / project `.mcp.json` (`mcpServers`).",
                Style::default().fg(theme.muted),
            )),
            Line::from(Span::styled(
                "Connected tools are kept deferred until activated on demand via `tool_search`.",
                Style::default().fg(theme.muted),
            )),
        ])
        .wrap(Wrap { trim: false });
        frame.render_widget(empty, body);
    } else {
        let list_h = (modal.snapshots.len() as u16).clamp(2, (body.height / 2).max(2));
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
        for (vis_row, (idx, srv)) in modal
            .snapshots
            .iter()
            .enumerate()
            .skip(offset)
            .take(visible)
            .enumerate()
        {
            let row_y = body_chunks[0].y + vis_row as u16;
            hitboxes.mcp_rows.push((
                Rect::new(body_chunks[0].x, row_y, body_chunks[0].width, 1),
                idx,
            ));

            let selected = idx == modal.selected_idx;
            let prefix = if selected { "▸ " } else { "  " };
            let status_color = match &srv.status {
                McpServerStatus::Connected { .. } => theme.success,
                McpServerStatus::NeedsTrust | McpServerStatus::Connecting => theme.warning,
                McpServerStatus::Failed(_) => theme.error,
                McpServerStatus::Disabled | McpServerStatus::Disconnected => theme.muted,
            };
            let name_style = if selected {
                theme.pill_active()
            } else {
                theme.title_bold(theme.text)
            };

            list_lines.push(Line::from(vec![
                Span::styled(prefix, Style::default().fg(theme.accent)),
                Span::styled(format!(" {} ", srv.name), name_style),
                Span::raw("  "),
                Span::styled(
                    format!("[{}]", srv.status.label()),
                    Style::default().fg(status_color),
                ),
                Span::styled(
                    format!("  ({})", srv.source.label()),
                    Style::default().fg(theme.text_dim),
                ),
            ]));
        }
        frame.render_widget(Paragraph::new(list_lines), body_chunks[0]);
        frame.render_widget(
            Paragraph::new(widgets::divider_line(body_chunks[1].width, theme)),
            body_chunks[1],
        );

        if let Some(sel) = modal.snapshots.get(modal.selected_idx) {
            let mut detail_lines = vec![
                Line::from(vec![
                    Span::styled("Transport : ", Style::default().fg(theme.muted)),
                    Span::styled(
                        widgets::truncate_preview_line(&sel.transport_summary, 72),
                        Style::default().fg(theme.text),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Source    : ", Style::default().fg(theme.muted)),
                    Span::styled(
                        format!(
                            "{}{}",
                            sel.source.label(),
                            if sel.auto_allow { " · auto-allow" } else { "" }
                        ),
                        Style::default().fg(theme.text_dim),
                    ),
                ]),
            ];
            if sel.status == McpServerStatus::NeedsTrust {
                detail_lines.push(Line::from(Span::styled(
                    "Untrusted workspace stdio server — review command above and press [T] to trust.",
                    Style::default().fg(theme.warning),
                )));
            } else if !sel.tools.is_empty() {
                let sample: Vec<&str> = sel
                    .tools
                    .iter()
                    .take(8)
                    .map(|t| t.qualified_name.as_str())
                    .collect();
                let extra = sel.tools.len().saturating_sub(sample.len());
                let extra_txt = if extra > 0 {
                    format!(" (+{extra} more)")
                } else {
                    String::new()
                };
                detail_lines.push(Line::from(vec![
                    Span::styled("Tools     : ", Style::default().fg(theme.muted)),
                    Span::styled(
                        format!("{}{extra_txt}", sample.join(", ")),
                        Style::default().fg(theme.accent_soft),
                    ),
                ]));
            }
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

    let mut actions: Vec<(&str, &str)> = Vec::new();
    if modal.preset_picker_open {
        actions.push(("[Add & Connect Enter]", "mcp:add_preset"));
        actions.push(("[Back Esc]", "mcp:presets_back"));
    } else {
        actions.push(("[+ Browser MCP B]", "mcp:presets"));
        if modal.has_untrusted() {
            actions.push(("[Trust Workspace T]", "mcp:trust"));
        }
        if !modal.snapshots.is_empty() {
            actions.push(("[Reconnect R]", "mcp:reconnect"));
        }
        actions.push(("[Reload All A]", "mcp:reload"));
        actions.push(("[Close Esc]", "mcp:close"));
    }

    let footer = widgets::action_strip(
        &actions,
        sections[4].x,
        sections[4].y,
        "  ·  ",
        theme,
        &mut hitboxes.mcp_actions,
    );
    frame.render_widget(Paragraph::new(footer), sections[4]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use g_code_core::McpServerSource;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_mcp_modal_with_trust_action_and_hitboxes() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut modal = McpModalState::default();
        modal.open_with(vec![McpServerSnapshot {
            name: "fs".into(),
            source: McpServerSource::WorkspaceMcpJson,
            transport_summary: "stdio: npx server-filesystem .".into(),
            status: McpServerStatus::NeedsTrust,
            tools: Vec::new(),
            auto_allow: false,
        }]);
        let theme = Theme::default();
        let mut hitboxes = UiHitboxes::default();

        term.draw(|f| render_mcp_modal(f, &mut modal, &theme, &mut hitboxes))
            .unwrap();

        assert!(hitboxes.mcp_modal.is_some());
        assert_eq!(hitboxes.mcp_rows.len(), 1);
        assert!(hitboxes.mcp_actions.iter().any(|(_, a)| *a == "mcp:trust"));
        assert!(hitboxes.mcp_actions.iter().any(|(_, a)| *a == "mcp:presets"));

        modal.preset_picker_open = true;
        modal.refresh_presets();
        let mut preset_hb = UiHitboxes::default();
        term.draw(|f| render_mcp_modal(f, &mut modal, &theme, &mut preset_hb))
            .unwrap();
        assert_eq!(preset_hb.mcp_rows.len(), 3);
        assert!(preset_hb.mcp_actions.iter().any(|(_, a)| *a == "mcp:add_preset"));
    }
}
