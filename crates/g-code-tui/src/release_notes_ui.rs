//! Post-update GitHub Release Notes ("What's New") modal (`/whatsnew` / auto-shown after update).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap};

use g_code_core::PendingReleaseNotes;

use crate::app::UiHitboxes;
use crate::markdown;
use crate::widgets::{self, Theme};

/// Fallback highlights shown when `/whatsnew` is opened on a fresh install of `v0.3.0`.
pub const BUILTIN_RELEASE_NOTES_BODY: &str = r#"### Highlights in v0.3.0
- **Official `rmcp` MCP Integration**: Connect global `[mcp.servers]` and project `.mcp.json` servers (stdio + Streamable HTTP) with workspace trust checks and `/mcp` inspector.
- **Dynamic Toolsets & Compaction**: Deferred MCP tools activate on demand via `tool_search`; auto-compacts at 75% context (`150k/200k`) plus manual `/compact [focus]` and lossless `G-CODE.md` instruction loading.
- **Local & Global Agent Skills**: Discover `.g-code/skills`, `.agents/skills`, and `.claude/skills` (`SKILL.md`), browse with `/skills`, or invoke `/<skill>` directly.
- **Multimodal Vision & Clipboard Paste**: Attach images with `Ctrl+V`, `/image <path>`, drag-and-drop file paste, or agent `read_file` on PNG/JPEG/WebP/GIF images.
- **Viewport Virtualization & Transcript Paging**: Smooth `O(viewport)` chat rendering and 40-entry history paging with `"↑ Load earlier messages"`.
- **Post-Update Release Notes**: Automatically displays GitHub release notes right after self-update restarts (reopen anytime with `/whatsnew`)."#;

/// UI state for the "What's New" release notes overlay.
#[derive(Debug, Default)]
pub struct ReleaseNotesModalState {
    pub open: bool,
    pub notes: Option<PendingReleaseNotes>,
    pub scroll: u16,
    pub max_scroll: u16,
}

impl ReleaseNotesModalState {
    pub fn open_with(&mut self, notes: PendingReleaseNotes) {
        self.open = true;
        self.notes = Some(notes);
        self.scroll = 0;
        self.max_scroll = 0;
    }

    pub fn open_for_version(&mut self, version: &str, saved: Option<PendingReleaseNotes>) {
        let notes = saved.unwrap_or_else(|| PendingReleaseNotes {
            from_version: String::new(),
            to_version: version.to_string(),
            tag_name: format!("v{version}"),
            title: format!("g-code v{version}"),
            body: BUILTIN_RELEASE_NOTES_BODY.to_string(),
            html_url: "https://github.com/Gurkirat2915X/g-code/releases".to_string(),
            installed_at_secs: 0,
        });
        self.open_with(notes);
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn scroll_up(&mut self, lines: u16) {
        self.scroll = self.scroll.saturating_sub(lines);
    }

    pub fn scroll_down(&mut self, lines: u16) {
        self.scroll = self.scroll.saturating_add(lines).min(self.max_scroll);
    }
}

/// Renders the centered GitHub Release Notes modal cleanly.
pub fn render_release_notes_modal(
    frame: &mut Frame,
    modal: &mut ReleaseNotesModalState,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let Some(notes) = modal.notes.clone() else {
        modal.open = false;
        return;
    };

    let title = format!(" What's New — {} ", notes.tag_name);
    let inner = widgets::render_modal_shell(
        frame,
        &title,
        82,
        78,
        52,
        96,
        14,
        28,
        theme,
        &mut hitboxes.release_notes_modal,
    );

    let sections = Layout::vertical([
        Constraint::Length(2), // Version + URL header
        Constraint::Length(1), // Divider
        Constraint::Min(5),    // Scrollable markdown body
        Constraint::Length(1), // Divider
        Constraint::Length(1), // Action strip
    ])
    .split(inner);

    let version_line = if notes.from_version.is_empty() {
        Line::from(vec![
            Span::styled(notes.title.clone(), theme.title_bold(theme.accent)),
            Span::styled(
                format!("  (v{})", notes.to_version),
                Style::default().fg(theme.text_dim),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(notes.title.clone(), theme.title_bold(theme.accent)),
            Span::styled(
                format!("  updated v{} → v{}", notes.from_version, notes.to_version),
                Style::default().fg(theme.success),
            ),
        ])
    };
    let url_line = Line::from(Span::styled(
        widgets::truncate_preview_line(&notes.html_url, sections[0].width as usize),
        Style::default().fg(theme.muted),
    ));
    frame.render_widget(Paragraph::new(vec![version_line, url_line]), sections[0]);
    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[1].width, theme)),
        sections[1],
    );

    let body_area = sections[2];
    let md_w = body_area.width.saturating_sub(2).max(16);
    let md_lines =
        markdown::render_markdown_with_width(&notes.body, Style::default(), Some(md_w as usize));
    let total_rows = md_lines.len().min(u16::MAX as usize) as u16;
    modal.max_scroll = total_rows.saturating_sub(body_area.height);
    modal.scroll = modal.scroll.min(modal.max_scroll);

    frame.render_widget(
        Paragraph::new(md_lines)
            .wrap(Wrap { trim: false })
            .scroll((modal.scroll, 0)),
        body_area,
    );
    if modal.max_scroll > 0 {
        let mut sb = ScrollbarState::new(modal.max_scroll as usize).position(modal.scroll as usize);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None),
            body_area,
            &mut sb,
        );
    }

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[3].width, theme)),
        sections[3],
    );

    let mut actions = Vec::new();
    let strip = widgets::action_strip(
        &[("[Got it Esc / ↵]", "whatsnew:close")],
        sections[4].x,
        sections[4].y,
        "  ·  ",
        theme,
        &mut actions,
    );
    hitboxes.release_notes_close_btn = actions.into_iter().next().map(|(r, _)| r);
    frame.render_widget(Paragraph::new(strip), sections[4]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_release_notes_modal_and_close_hitbox() {
        let mut term = Terminal::new(TestBackend::new(96, 28)).unwrap();
        let mut modal = ReleaseNotesModalState::default();
        modal.open_with(PendingReleaseNotes {
            from_version: "0.2.1".into(),
            to_version: "0.3.0".into(),
            tag_name: "v0.3.0".into(),
            title: "g-code v0.3.0".into(),
            body: "## New\n- Official `rmcp` MCP\n- Image paste".into(),
            html_url: "https://github.com/Gurkirat2915X/g-code/releases/tag/v0.3.0".into(),
            installed_at_secs: 100,
        });
        let theme = Theme::default();
        let mut hitboxes = UiHitboxes::default();

        term.draw(|f| render_release_notes_modal(f, &mut modal, &theme, &mut hitboxes))
            .unwrap();

        assert!(hitboxes.release_notes_modal.is_some());
        assert!(hitboxes.release_notes_close_btn.is_some());
        let buf = term.backend().buffer();
        let screen: String = (0..28)
            .map(|y| (0..96).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen.contains("v0.2.1"));
        assert!(screen.contains("v0.3.0"));
        assert!(screen.contains("rmcp"));
    }
}
