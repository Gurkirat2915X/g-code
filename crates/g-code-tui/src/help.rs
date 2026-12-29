//! Context-sensitive `Ctrl+H` shortcuts & options dialog for every TUI screen.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::UiHitboxes;
use crate::widgets::{self, Theme};

/// Identifies which screen is active when the user invokes `Ctrl+H` / `[☰ Options]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenContext {
    Chat,
    ModelPicker,
    SessionPicker,
    SetupWizard,
}

/// Single shortcut/command row rendered inside the contextual Options dialog.
#[derive(Debug, Clone, Copy)]
pub struct ShortcutEntry {
    pub keys: &'static str,
    pub desc: &'static str,
    pub command: Option<&'static str>,
}

const CHAT_SHORTCUTS: &[ShortcutEntry] = &[
    ShortcutEntry {
        keys: "Enter",
        desc: "Send prompt or run /command",
        command: None,
    },
    ShortcutEntry {
        keys: "Tab",
        desc: "Autocomplete /command",
        command: None,
    },
    ShortcutEntry {
        keys: "Ctrl+A · Shift+←→",
        desc: "Select all or highlight prompt text",
        command: None,
    },
    ShortcutEntry {
        keys: "Alt+V  /image",
        desc: "Paste clipboard image/file (or drag path / Ctrl+V)",
        command: None,
    },
    ShortcutEntry {
        keys: "Ctrl+M  /model",
        desc: "Open provider + model picker",
        command: Some("/model"),
    },
    ShortcutEntry {
        keys: "/mcp",
        desc: "Manage rmcp MCP servers, workspace trust & tools",
        command: Some("/mcp"),
    },
    ShortcutEntry {
        keys: "/skills",
        desc: "Browse & invoke local/global SKILL.md skills",
        command: Some("/skills"),
    },
    ShortcutEntry {
        keys: "Ctrl+S  /sessions",
        desc: "Resume or manage saved chats",
        command: Some("/sessions"),
    },
    ShortcutEntry {
        keys: "/services",
        desc: "Inspect, restart, or stop background services",
        command: Some("/services"),
    },
    ShortcutEntry {
        keys: "/setup",
        desc: "Configure providers, custom endpoints & API keys",
        command: Some("/setup"),
    },
    ShortcutEntry {
        keys: "/settings",
        desc: "Max steps, search provider, sound & key links",
        command: Some("/settings"),
    },
    ShortcutEntry {
        keys: "/g-space",
        desc: "Browse & install optional extensions",
        command: Some("/g-space"),
    },
    ShortcutEntry {
        keys: "/g-hub",
        desc: "Launch G-HUB desktop app if installed",
        command: Some("/g-hub"),
    },
    ShortcutEntry {
        keys: "/checkpoints",
        desc: "Rollback picker for saved turn checkpoints",
        command: Some("/checkpoints"),
    },
    ShortcutEntry {
        keys: "/undo  /redo",
        desc: "Undo or redo last turn snapshot",
        command: None,
    },
    ShortcutEntry {
        keys: "/agents",
        desc: "Inspect running & recent background subagents",
        command: Some("/agents"),
    },
    ShortcutEntry {
        keys: "/todos",
        desc: "Show the agent's tracked session todo list",
        command: None,
    },
    ShortcutEntry {
        keys: "/review",
        desc: "Run read-only critic review on git diff",
        command: Some("/review"),
    },
    ShortcutEntry {
        keys: "/whatsnew",
        desc: "Show release notes for this version",
        command: Some("/whatsnew"),
    },
    ShortcutEntry {
        keys: "Ctrl+P  /secret",
        desc: "Toggle Secret / Normal mode (stealth, no saving)",
        command: Some("/secret"),
    },
    ShortcutEntry {
        keys: "Ctrl+T  /thinking",
        desc: "Expand or minimize thinking blocks",
        command: Some("/thinking"),
    },
    ShortcutEntry {
        keys: "Ctrl+U  /usage",
        desc: "Open 200k context & token breakdown",
        command: Some("/usage"),
    },
    ShortcutEntry {
        keys: "/ask  /auto  /yolo",
        desc: "Switch tool approval mode (Ask / Auto-edit / Yolo)",
        command: None,
    },
    ShortcutEntry {
        keys: "Ctrl+L  /new  /clear",
        desc: "Start a new chat session",
        command: Some("/new"),
    },
    ShortcutEntry {
        keys: "/compact",
        desc: "Summarize older turns (/compact [focus])",
        command: None,
    },
    ShortcutEntry {
        keys: "PgUp / PgDn / Wheel",
        desc: "Scroll chat transcript",
        command: None,
    },
    ShortcutEntry {
        keys: "Ctrl+H  F1  /help",
        desc: "Toggle this options dialog",
        command: None,
    },
    ShortcutEntry {
        keys: "/whatsnew",
        desc: "Show What's New release notes for this version",
        command: Some("/whatsnew"),
    },
    ShortcutEntry {
        keys: "/update",
        desc: "Check for newer release & auto-install",
        command: Some("/update"),
    },
    ShortcutEntry {
        keys: "Ctrl+C  /exit  /quit",
        desc: "Cancel stream or exit g-code",
        command: Some("/exit"),
    },
];

const PICKER_SHORTCUTS: &[ShortcutEntry] = &[
    ShortcutEntry {
        keys: "Type / ← / →",
        desc: "Edit search box in active pane (Providers or Models)",
        command: None,
    },
    ShortcutEntry {
        keys: "Tab / Ctrl+←/→",
        desc: "Switch focus between Providers & Models panes",
        command: Some("picker:focus"),
    },
    ShortcutEntry {
        keys: "Ctrl+↑ / Ctrl+↓",
        desc: "Switch provider directly without leaving Models",
        command: Some("picker:next_provider"),
    },
    ShortcutEntry {
        keys: "↑ / ↓ / Wheel",
        desc: "Select item in focused pane",
        command: None,
    },
    ShortcutEntry {
        keys: "Enter",
        desc: "Enter Models pane or apply highlighted model",
        command: Some("picker:use"),
    },
    ShortcutEntry {
        keys: "Ctrl+D",
        desc: "Set highlighted model as global default",
        command: Some("picker:set_default"),
    },
    ShortcutEntry {
        keys: "Ctrl+A",
        desc: "Add or configure providers (Setup Wizard)",
        command: Some("picker:setup"),
    },
    ShortcutEntry {
        keys: "Ctrl+F",
        desc: "Toggle Free-only models filter",
        command: Some("picker:free"),
    },
    ShortcutEntry {
        keys: "Ctrl+R",
        desc: "Refresh live catalog from provider",
        command: Some("picker:refresh"),
    },
    ShortcutEntry {
        keys: "Ctrl+H / Esc",
        desc: "Close dialog or model picker",
        command: Some("picker:close"),
    },
];

const SESSIONS_SHORTCUTS: &[ShortcutEntry] = &[
    ShortcutEntry {
        keys: "Type",
        desc: "Search saved chats by title, model, or folder",
        command: None,
    },
    ShortcutEntry {
        keys: "Ctrl+F",
        desc: "Toggle This-folder-only filter",
        command: Some("sess:cwd"),
    },
    ShortcutEntry {
        keys: "↑ / ↓ / Wheel",
        desc: "Select saved chat session",
        command: None,
    },
    ShortcutEntry {
        keys: "Enter",
        desc: "Resume highlighted session",
        command: Some("sess:resume"),
    },
    ShortcutEntry {
        keys: "Del",
        desc: "Delete highlighted session from disk",
        command: Some("sess:delete"),
    },
    ShortcutEntry {
        keys: "Ctrl+N",
        desc: "Start a brand new chat session",
        command: Some("sess:new"),
    },
    ShortcutEntry {
        keys: "Esc",
        desc: "Close session picker",
        command: Some("sess:close"),
    },
];

const SETUP_SHORTCUTS: &[ShortcutEntry] = &[
    ShortcutEntry {
        keys: "↑ / ↓",
        desc: "Select provider or '+ Add custom provider'",
        command: None,
    },
    ShortcutEntry {
        keys: "Enter",
        desc: "Edit API key or add custom provider",
        command: Some("setup:edit"),
    },
    ShortcutEntry {
        keys: "Ctrl+T",
        desc: "Test highlighted provider key live (/models)",
        command: Some("setup:test"),
    },
    ShortcutEntry {
        keys: "Ctrl+D",
        desc: "Set default provider & choose its default model",
        command: Some("setup:default"),
    },
    ShortcutEntry {
        keys: "Ctrl+I",
        desc: "Import keys from OpenCode auth.json (if present)",
        command: Some("setup:import"),
    },
    ShortcutEntry {
        keys: "Esc",
        desc: "Save config/keys globally & close wizard",
        command: Some("setup:save"),
    },
];

/// State for the context-sensitive `Ctrl+H` help & options overlay.
#[derive(Debug, Clone)]
pub struct HelpModalState {
    pub open: bool,
    pub context: ScreenContext,
    pub selected_idx: usize,
}

impl Default for HelpModalState {
    fn default() -> Self {
        Self {
            open: false,
            context: ScreenContext::Chat,
            selected_idx: 0,
        }
    }
}

impl HelpModalState {
    /// Toggles the help dialog for `ctx` (closes if already open on that screen).
    pub fn toggle(&mut self, ctx: ScreenContext) {
        if self.open && self.context == ctx {
            self.open = false;
        } else {
            self.context = ctx;
            self.selected_idx = 0;
            self.open = true;
        }
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn entries(&self) -> &'static [ShortcutEntry] {
        match self.context {
            ScreenContext::Chat => CHAT_SHORTCUTS,
            ScreenContext::ModelPicker => PICKER_SHORTCUTS,
            ScreenContext::SessionPicker => SESSIONS_SHORTCUTS,
            ScreenContext::SetupWizard => SETUP_SHORTCUTS,
        }
    }

    pub fn move_up(&mut self) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        let len = self.entries().len();
        if self.selected_idx + 1 < len {
            self.selected_idx += 1;
        }
    }

    pub fn selected_command(&self) -> Option<&'static str> {
        self.entries()
            .get(self.selected_idx)
            .and_then(|e| e.command)
    }
}

/// Renders the contextual `Ctrl+H` options/shortcuts modal and registers click hitboxes.
pub fn render_help(
    frame: &mut Frame,
    help: &HelpModalState,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let title = match help.context {
        ScreenContext::Chat => " Chat Options & Shortcuts ",
        ScreenContext::ModelPicker => " Model Picker Options & Shortcuts ",
        ScreenContext::SessionPicker => " Session Picker Options & Shortcuts ",
        ScreenContext::SetupWizard => " Setup Wizard Options & Shortcuts ",
    };

    let inner = widgets::render_modal_shell(
        frame,
        title,
        72,
        72,
        46,
        80,
        12,
        22,
        theme,
        &mut hitboxes.help_modal,
    );

    let sections = Layout::vertical([
        Constraint::Min(4),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);

    let entries = help.entries();
    let visible = sections[0].height.max(1) as usize;
    let scroll = if help.selected_idx >= visible {
        help.selected_idx + 1 - visible
    } else {
        0
    };

    let mut lines = Vec::new();
    for (vis_row, (idx, entry)) in entries
        .iter()
        .enumerate()
        .skip(scroll)
        .take(visible)
        .enumerate()
    {
        let row_y = sections[0].y + vis_row as u16;
        hitboxes
            .help_rows
            .push((Rect::new(sections[0].x, row_y, sections[0].width, 1), idx));

        let is_selected = idx == help.selected_idx;
        let prefix = if is_selected { "▸ " } else { "  " };
        let key_style = if is_selected {
            theme.pill_active()
        } else {
            theme.title_bold(theme.accent)
        };
        let desc_style = if is_selected {
            Style::default().fg(theme.text)
        } else {
            Style::default().fg(theme.text_dim)
        };
        let runnable = if entry.command.is_some() { "  ↵" } else { "" };

        lines.push(Line::from(vec![
            Span::styled(prefix, Style::default().fg(theme.accent)),
            Span::styled(format!("{:<22}", entry.keys), key_style),
            Span::raw("  "),
            Span::styled(entry.desc, desc_style),
            Span::styled(runnable, Style::default().fg(theme.muted)),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), sections[0]);

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[1].width, theme)),
        sections[1],
    );

    let mut footer_items = vec![("[Close Esc]", "help_close")];
    if help.selected_command().is_some() {
        footer_items.insert(0, ("[Run ↵]", "help_run"));
    }
    let mut footer_hits = Vec::new();
    let footer_line = widgets::action_strip(
        &footer_items,
        sections[2].x,
        sections[2].y,
        "  ·  ",
        theme,
        &mut footer_hits,
    );
    for (rect, action) in footer_hits {
        if action == "help_close" {
            hitboxes.help_close_btn = Some(rect);
        } else if action == "help_run" {
            hitboxes.help_run_btn = Some(rect);
        }
    }
    frame.render_widget(Paragraph::new(footer_line), sections[2]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_switches_entries_by_screen_context_and_toggles() {
        let mut help = HelpModalState::default();
        assert!(!help.open);

        help.toggle(ScreenContext::Chat);
        assert!(help.open);
        assert!(help.entries().iter().any(|e| e.command == Some("/model")));

        help.toggle(ScreenContext::ModelPicker);
        assert!(help.open);
        assert!(help.entries().iter().any(|e| e.keys.contains("Ctrl+F")));

        help.toggle(ScreenContext::SessionPicker);
        assert!(help.open);
        assert!(
            help.entries()
                .iter()
                .any(|e| e.command == Some("sess:resume"))
        );

        help.toggle(ScreenContext::SetupWizard);
        assert!(help.open);
        assert!(
            help.entries()
                .iter()
                .any(|e| e.command == Some("setup:test"))
        );

        help.toggle(ScreenContext::SetupWizard);
        assert!(!help.open);
    }
}
