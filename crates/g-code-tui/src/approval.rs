//! Interactive tool-approval prompt overlay and shared colored diff renderer.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use g_code_core::PolicyDecision;

use crate::app::{PendingApproval, UiHitboxes};
use crate::widgets::{self, Theme};

/// Renders colored unified diff lines (`+`, `-`, `@@`, headers) for both modals and tool cards.
pub fn render_diff_lines(diff: &str, theme: &Theme) -> Vec<Line<'static>> {
    diff.lines()
        .map(|raw| {
            let clean = widgets::sanitize_terminal_text(raw);
            let style = if clean.starts_with("+++") || clean.starts_with("---") {
                Style::default()
                    .fg(theme.text_dim)
                    .bg(theme.surface)
                    .add_modifier(Modifier::BOLD)
            } else if clean.starts_with("@@") {
                Style::default()
                    .fg(theme.accent_soft)
                    .add_modifier(Modifier::BOLD)
            } else if clean.starts_with('+') {
                Style::default().fg(theme.success).bg(theme.diff_add_bg)
            } else if clean.starts_with('-') {
                Style::default().fg(theme.error).bg(theme.diff_del_bg)
            } else {
                Style::default().fg(theme.text_dim)
            };
            Line::from(Span::styled(clean, style))
        })
        .collect()
}

/// Renders the interactive approval dialog displaying the pending tool summary, diff/command preview, and action strip.
pub fn render_approval_modal(
    frame: &mut Frame,
    pending: &PendingApproval,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let inner = widgets::render_modal_shell(
        frame,
        " Approval Required ",
        82,
        70,
        56,
        104,
        12,
        28,
        theme,
        &mut hitboxes.approval_modal,
    );

    let sections = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);

    let header = vec![
        Line::from(vec![
            Span::styled("Tool: ", Style::default().fg(theme.muted)),
            Span::styled(
                pending.preview.tool_name.clone(),
                theme.title_bold(theme.warning),
            ),
            Span::styled("  ·  ", Style::default().fg(theme.muted)),
            Span::styled(
                pending.preview.summary.clone(),
                theme.title_bold(theme.text),
            ),
        ]),
        widgets::divider_line(sections[0].width, theme),
    ];
    frame.render_widget(Paragraph::new(header), sections[0]);

    let max_body_lines = sections[1].height as usize;
    let body_width = sections[1].width as usize;
    let mut body_lines: Vec<Line<'static>> = match &pending.preview.detail {
        Some(detail) if pending.preview.tool_name == "run_command" => {
            let mut v = vec![Line::from(Span::styled(
                "Shell command:",
                Style::default().fg(theme.muted),
            ))];
            for line in detail.lines() {
                let clean = widgets::sanitize_terminal_text(line);
                let clipped = widgets::truncate_preview_line(&format!("  $ {clean}"), body_width);
                v.push(Line::from(Span::styled(
                    clipped,
                    Style::default().fg(theme.accent_soft),
                )));
            }
            v
        }
        Some(detail) => render_diff_lines(detail, theme)
            .into_iter()
            .map(|line| {
                Line::from(
                    line.spans
                        .into_iter()
                        .map(|span| {
                            Span::styled(
                                widgets::truncate_preview_line(span.content.as_ref(), body_width),
                                span.style,
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect(),
        None => vec![Line::from(Span::styled(
            "(no additional preview)",
            Style::default().fg(theme.muted),
        ))],
    };
    if body_lines.len() > max_body_lines && max_body_lines > 0 {
        let extra = body_lines.len() - (max_body_lines - 1);
        body_lines.truncate(max_body_lines - 1);
        body_lines.push(Line::from(Span::styled(
            format!("... ({extra} more lines hidden)"),
            Style::default().fg(theme.muted),
        )));
    }
    frame.render_widget(Paragraph::new(body_lines), sections[1]);

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[2].width, theme)),
        sections[2],
    );

    let session_hint_raw = pending
        .preview
        .session_key
        .strip_prefix("tool:")
        .unwrap_or(&pending.preview.session_key);
    let session_hint: String = if session_hint_raw.chars().count() > 24 {
        let truncated: String = session_hint_raw.chars().take(21).collect();
        format!("{truncated}...")
    } else {
        session_hint_raw.to_string()
    };
    let always_label = format!("[Always ({session_hint}) A]");

    let strip = widgets::action_strip(
        &[
            ("[Allow Y]", "approve_once"),
            (&always_label, "approve_session"),
            ("[Deny N]", "approve_deny"),
            ("[Cancel Stream Esc]", "approve_cancel"),
        ],
        sections[3].x,
        sections[3].y,
        "  ·  ",
        theme,
        &mut hitboxes.approval_actions,
    );
    frame.render_widget(Paragraph::new(strip), sections[3]);
}

/// Maps key characters (`y`/`a`/`n`) cleanly onto approval action names.
pub fn approval_action_for_char(ch: char) -> Option<&'static str> {
    match ch {
        'y' | 'Y' => Some("approve_once"),
        'a' | 'A' => Some("approve_session"),
        'n' | 'N' => Some("approve_deny"),
        _ => None,
    }
}

// Keep unused-warning clean if `PolicyDecision` isn't imported directly elsewhere in approval tests.
const _: fn() = || {
    let _ = std::mem::size_of::<PolicyDecision>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use tokio::sync::oneshot;

    #[test]
    fn renders_diff_colors_and_approval_hitboxes() {
        let (tx, _rx) = oneshot::channel();
        let pending = PendingApproval {
            call_id: "call_1".into(),
            preview: g_code_core::ApprovalPreview {
                tool_name: "edit_file".into(),
                summary: "Edit file: src/lib.rs".into(),
                detail: Some("--- a/src/lib.rs\n+++ b/src/lib.rs\n-let x = 1;\n+let x = 2;".into()),
                session_key: "tool:edit_file".into(),
            },
            reply_tx: tx,
        };
        let mut hitboxes = UiHitboxes::default();
        let mut term = Terminal::new(TestBackend::new(90, 24)).unwrap();
        term.draw(|f| {
            render_approval_modal(f, &pending, &Theme::default(), &mut hitboxes);
        })
        .unwrap();

        assert!(hitboxes.approval_modal.is_some());
        assert_eq!(hitboxes.approval_actions.len(), 4);
        assert_eq!(approval_action_for_char('y'), Some("approve_once"));
        assert_eq!(approval_action_for_char('a'), Some("approve_session"));
        assert_eq!(approval_action_for_char('n'), Some("approve_deny"));
    }
}
