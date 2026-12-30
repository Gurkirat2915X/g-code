//! Multi-provider setup, custom OpenAI endpoint creation, live key testing, and global save wizard.

use std::collections::BTreeMap;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use g_code_core::{
    AppConfig, AuthStore, WEB_SEARCH_BACKENDS, WebSearchConfig, WebSearchProvider,
    resolve_web_key_with_source,
};

use crate::app::UiHitboxes;
use crate::widgets::{self, TextInput, Theme};

/// Live validation state for one provider key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyTestStatus {
    Idle,
    Testing,
    Valid(usize),
    Invalid(String),
}

/// Active step inside the Setup Wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomField {
    Name,
    BaseUrl,
    DefaultModel,
    ApiKey,
}

/// Highlighted row inside the Setup Wizard Browse list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupRow<'a> {
    LlmProvider(&'a str),
    AddCustomProvider,
    WebSearchBackend(&'a str),
}

impl CustomField {
    pub fn next(self) -> Self {
        match self {
            Self::Name => Self::BaseUrl,
            Self::BaseUrl => Self::DefaultModel,
            Self::DefaultModel => Self::ApiKey,
            Self::ApiKey => Self::Name,
        }
    }
}

/// Interactive mode inside the Setup Wizard modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupMode {
    Browse,
    EditingKey {
        profile: String,
        input: TextInput,
    },
    AddingCustom {
        field: CustomField,
        name: TextInput,
        base_url: TextInput,
        default_model: TextInput,
        api_key: TextInput,
    },
}

/// State for `g-code setup` / `/setup` / first-boot provider onboarding.
#[derive(Debug)]
pub struct SetupWizardState {
    pub open: bool,
    pub first_boot: bool,
    pub default_explicitly_chosen: bool,
    pub providers: Vec<String>,
    pub selected_idx: usize,
    pub mode: SetupMode,
    pub test_results: BTreeMap<String, KeyTestStatus>,
    pub status_line: String,
}

impl Default for SetupWizardState {
    fn default() -> Self {
        Self {
            open: false,
            first_boot: false,
            default_explicitly_chosen: false,
            providers: Vec::new(),
            selected_idx: 0,
            mode: SetupMode::Browse,
            test_results: BTreeMap::new(),
            status_line: "Configure API keys for one or more providers, test them live, and save."
                .into(),
        }
    }
}

impl SetupWizardState {
    /// Opens the wizard populated from `config`.
    pub fn open_with(&mut self, config: &AppConfig, first_boot: bool) {
        self.sync_providers(config);
        self.first_boot = first_boot;
        self.default_explicitly_chosen = false;
        self.selected_idx = 0;
        self.mode = SetupMode::Browse;
        self.status_line = if first_boot {
            "First-boot setup: add an API key (or Import OpenCode) and press Test Key.".into()
        } else {
            "Configure providers, test keys live, or add custom OpenAI-compatible endpoints.".into()
        };
        self.open = true;
    }

    pub fn close(&mut self) {
        self.mode = SetupMode::Browse;
        self.open = false;
    }

    pub fn sync_providers(&mut self, config: &AppConfig) {
        self.providers = config.profiles.keys().cloned().collect();
        let max_idx = self.max_row_idx();
        if self.selected_idx > max_idx {
            self.selected_idx = max_idx;
        }
    }

    pub fn max_row_idx(&self) -> usize {
        self.providers.len() + WEB_SEARCH_BACKENDS.len()
    }

    pub fn move_up(&mut self) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        if self.selected_idx < self.max_row_idx() {
            self.selected_idx += 1;
        }
    }

    /// Returns the typed row currently highlighted in the Setup Wizard.
    pub fn selected_row(&self) -> SetupRow<'_> {
        if let Some(p) = self.providers.get(self.selected_idx) {
            SetupRow::LlmProvider(p.as_str())
        } else if self.selected_idx == self.providers.len() {
            SetupRow::AddCustomProvider
        } else {
            let ws_idx = (self.selected_idx - self.providers.len() - 1)
                .min(WEB_SEARCH_BACKENDS.len() - 1);
            SetupRow::WebSearchBackend(WEB_SEARCH_BACKENDS[ws_idx])
        }
    }

    /// Returns `Some(profile_name)` if an LLM provider row is highlighted, or `None` otherwise.
    pub fn selected_provider(&self) -> Option<&str> {
        match self.selected_row() {
            SetupRow::LlmProvider(p) => Some(p),
            SetupRow::AddCustomProvider | SetupRow::WebSearchBackend(_) => None,
        }
    }

    /// Returns `Some(backend)` when a Web Search API key row (`tavily`/`brave`/`exa`) is highlighted.
    pub fn selected_web_search(&self) -> Option<&str> {
        match self.selected_row() {
            SetupRow::WebSearchBackend(b) => Some(b),
            _ => None,
        }
    }

    /// Returns the target key name (`profile` or web search `backend`) if an editable key row is selected.
    pub fn selected_key_target(&self) -> Option<&str> {
        match self.selected_row() {
            SetupRow::LlmProvider(p) | SetupRow::WebSearchBackend(p) => Some(p),
            SetupRow::AddCustomProvider => None,
        }
    }

    pub fn begin_edit_selected(&mut self, existing_key: Option<&str>) {
        if let Some(profile) = self.selected_key_target().map(ToOwned::to_owned) {
            let mut input = TextInput::default();
            if let Some(k) = existing_key {
                input.set(k);
            }
            self.mode = SetupMode::EditingKey { profile, input };
        } else {
            let mut base_url = TextInput::default();
            base_url.set("https://api.groq.com/openai/v1");
            self.mode = SetupMode::AddingCustom {
                field: CustomField::Name,
                name: TextInput::default(),
                base_url,
                default_model: TextInput::default(),
                api_key: TextInput::default(),
            };
        }
    }

    pub fn set_testing(&mut self, profile: &str) {
        self.test_results
            .insert(profile.to_string(), KeyTestStatus::Testing);
        self.status_line = format!("Testing {profile}...");
    }

    pub fn set_test_result(&mut self, profile: &str, result: Result<usize, String>) {
        let is_web = WEB_SEARCH_BACKENDS.contains(&profile);
        match result {
            Ok(count) => {
                self.test_results
                    .insert(profile.to_string(), KeyTestStatus::Valid(count));
                self.status_line = if is_web {
                    format!("✓ {profile} search key verified")
                } else {
                    format!("✓ {profile} verified ({count} models available)")
                };
            }
            Err(err) => {
                self.test_results
                    .insert(profile.to_string(), KeyTestStatus::Invalid(err.clone()));
                self.status_line = format!("✗ {profile} test failed: {err}");
            }
        }
    }
}

/// Renders the multi-provider Setup & Key Test Wizard modal.
pub fn render_setup(
    frame: &mut Frame,
    setup: &SetupWizardState,
    config: &AppConfig,
    dotenv: &BTreeMap<String, String>,
    auth: &AuthStore,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let title = if setup.first_boot {
        " Welcome to g-code — First-Boot Setup "
    } else {
        " Provider & API Key Setup "
    };

    let inner = widgets::render_modal_shell(
        frame,
        title,
        82,
        82,
        54,
        96,
        19,
        28,
        theme,
        &mut hitboxes.setup_modal,
    );

    let sections = Layout::vertical([
        Constraint::Length(1), // Status / instructions
        Constraint::Length(1), // Divider
        Constraint::Min(6),    // Body
        Constraint::Length(1), // Divider
        Constraint::Length(1), // Action footer
    ])
    .split(inner);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            setup.status_line.clone(),
            Style::default().fg(theme.text_dim),
        ))),
        sections[0],
    );
    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[1].width, theme)),
        sections[1],
    );

    match &setup.mode {
        SetupMode::Browse => {
            render_browse_body(
                frame,
                sections[2],
                setup,
                config,
                dotenv,
                auth,
                theme,
                hitboxes,
            );
        }
        SetupMode::EditingKey { profile, input } => {
            render_edit_key_body(frame, sections[2], profile, input, theme);
        }
        SetupMode::AddingCustom {
            field,
            name,
            base_url,
            default_model,
            api_key,
        } => {
            render_custom_body(
                frame,
                sections[2],
                *field,
                name,
                base_url,
                default_model,
                api_key,
                theme,
            );
        }
    }

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[3].width, theme)),
        sections[3],
    );

    render_setup_footer(frame, sections[4], setup, theme, hitboxes);
}

fn render_browse_body(
    frame: &mut Frame,
    area: Rect,
    setup: &SetupWizardState,
    config: &AppConfig,
    dotenv: &BTreeMap<String, String>,
    auth: &AuthStore,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let mut lines = Vec::new();
    let def_label = if config.default_profile.trim().is_empty() {
        "(not configured)".to_string()
    } else {
        let def_model = config
            .profiles
            .get(&config.default_profile)
            .map(|p| p.default_model.as_str())
            .filter(|m| !m.trim().is_empty())
            .unwrap_or("(unset)");
        format!("{} / {def_model}", config.default_profile)
    };
    let def_row_y = area.y;
    hitboxes
        .setup_actions
        .push((Rect::new(area.x, def_row_y, area.width, 1), "setup_default_current"));
    lines.push(Line::from(vec![
        Span::styled("Default model  ", theme.title_bold(theme.accent_soft)),
        Span::styled(
            def_label,
            Style::default().fg(if config.default_profile.trim().is_empty() {
                theme.muted
            } else {
                theme.warning
            }),
        ),
        Span::styled("  [Ctrl+D: change]", Style::default().fg(theme.muted)),
    ]));
    lines.push(Line::default());
    for (idx, name) in setup.providers.iter().enumerate() {
        let row_y = area.y + lines.len() as u16;
        if row_y >= area.y + area.height {
            break;
        }
        hitboxes
            .setup_rows
            .push((Rect::new(area.x, row_y, area.width, 1), idx));

        let is_selected = idx == setup.selected_idx;
        let is_default = config.default_profile == *name;
        let prefix = if is_selected { "▸ " } else { "  " };
        let def_badge = if is_default {
            " [default]".to_string()
        } else {
            String::new()
        };

        let key_badge = match config
            .profiles
            .get(name)
            .and_then(|p| p.resolve_api_key_with_sources(name, dotenv, auth).ok())
        {
            Some((k, src)) => format!("{} ({})", mask_key(&k), src.label()),
            None => "missing key".into(),
        };

        let test_span = match setup.test_results.get(name) {
            Some(KeyTestStatus::Testing) => {
                Span::styled("  [testing...]", Style::default().fg(theme.accent))
            }
            Some(KeyTestStatus::Valid(n)) => Span::styled(
                format!("  [✓ {n} models]"),
                Style::default().fg(theme.success),
            ),
            Some(KeyTestStatus::Invalid(_)) => {
                Span::styled("  [✗ failed]", Style::default().fg(theme.error))
            }
            None | Some(KeyTestStatus::Idle) => Span::raw(""),
        };

        let name_style = if is_selected {
            theme.pill_active()
        } else {
            theme.title_bold(theme.text)
        };

        lines.push(Line::from(vec![
            Span::styled(prefix, Style::default().fg(theme.accent)),
            Span::styled(format!("{name:<12}"), name_style),
            Span::raw("  "),
            Span::styled(
                key_badge,
                Style::default().fg(
                    if config
                        .profiles
                        .get(name)
                        .is_some_and(|p| p.resolve_api_key_with_sources(name, dotenv, auth).is_ok())
                    {
                        theme.success
                    } else {
                        theme.muted
                    },
                ),
            ),
            Span::styled(def_badge, Style::default().fg(theme.warning)),
            test_span,
        ]));
    }

    // Middle row: + Add custom provider
    let add_idx = setup.providers.len();
    let add_y = area.y + lines.len() as u16;
    if add_y < area.y + area.height {
        hitboxes
            .setup_rows
            .push((Rect::new(area.x, add_y, area.width, 1), add_idx));
        let is_selected = setup.selected_idx == add_idx;
        let prefix = if is_selected { "▸ " } else { "  " };
        let style = if is_selected {
            theme.pill_active()
        } else {
            Style::default().fg(theme.accent)
        };
        lines.push(Line::from(vec![
            Span::styled(prefix, Style::default().fg(theme.accent)),
            Span::styled("+ Add custom OpenAI-compatible provider", style),
        ]));
    }

    // Web Search section (global auth.json + config.toml [web_search])
    let ws_cfg = WebSearchConfig::resolve_with_settings(&config.web_search, dotenv, auth);
    let pref_note = if config.web_search.provider == WebSearchProvider::Auto {
        format!("auto -> {}", ws_cfg.active_backend_label())
    } else {
        config.web_search.provider.as_str().to_string()
    };
    if (lines.len() as u16) + 2 < area.height {
        lines.push(Line::default());
        lines.push(Line::from(vec![
            Span::styled(
                "Web Search API Keys",
                theme.title_bold(theme.accent_soft),
            ),
            Span::styled(
                format!("  (global auth.json · [web_search]: {pref_note})"),
                Style::default().fg(theme.muted),
            ),
        ]));
    }

    for (ws_offset, backend) in WEB_SEARCH_BACKENDS.iter().enumerate() {
        let row_y = area.y + lines.len() as u16;
        if row_y >= area.y + area.height {
            break;
        }
        let idx = setup.providers.len() + 1 + ws_offset;
        hitboxes
            .setup_rows
            .push((Rect::new(area.x, row_y, area.width, 1), idx));

        let is_selected = setup.selected_idx == idx;
        let prefix = if is_selected { "▸ " } else { "  " };
        let resolved = resolve_web_key_with_source(backend, &config.web_search, dotenv, auth);
        let (key_badge, has_key) = match resolved {
            Some((k, src)) => (format!("{} ({src})", mask_key(&k)), true),
            None => ("not set (optional fallback: duckduckgo)".into(), false),
        };
        let pref_badge = if config.web_search.provider.as_str() == *backend {
            " [preferred]"
        } else {
            ""
        };
        let test_span = match setup.test_results.get(*backend) {
            Some(KeyTestStatus::Testing) => {
                Span::styled("  [testing...]", Style::default().fg(theme.accent))
            }
            Some(KeyTestStatus::Valid(_)) => {
                Span::styled("  [✓ ok]", Style::default().fg(theme.success))
            }
            Some(KeyTestStatus::Invalid(_)) => {
                Span::styled("  [✗ failed]", Style::default().fg(theme.error))
            }
            None | Some(KeyTestStatus::Idle) => Span::raw(""),
        };
        let name_style = if is_selected {
            theme.pill_active()
        } else {
            theme.title_bold(theme.text)
        };
        lines.push(Line::from(vec![
            Span::styled(prefix, Style::default().fg(theme.accent)),
            Span::styled(format!("{backend:<12}"), name_style),
            Span::raw("  "),
            Span::styled(
                key_badge,
                Style::default().fg(if has_key { theme.success } else { theme.muted }),
            ),
            Span::styled(pref_badge, Style::default().fg(theme.warning)),
            test_span,
        ]));
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_edit_key_body(
    frame: &mut Frame,
    area: Rect,
    profile: &str,
    input: &TextInput,
    theme: &Theme,
) {
    let masked: String = mask_edit_input(&input.text);
    let prefix = "API Key: ";
    let lines = vec![
        Line::from(Span::styled(
            format!("Editing API key for provider '{profile}'"),
            theme.title_bold(theme.accent),
        )),
        Line::default(),
        Line::from(vec![
            Span::styled(prefix, Style::default().fg(theme.accent)),
            Span::styled(
                if masked.is_empty() {
                    "(paste key, Enter to save, Esc to go back)".into()
                } else {
                    masked
                },
                Style::default().fg(if input.text.is_empty() {
                    theme.muted
                } else {
                    theme.text
                }),
            ),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines), area);

    let cx = area.x
        + prefix.chars().count() as u16
        + (input.cursor as u16).min(area.width.saturating_sub(12));
    frame.set_cursor_position(Position::new(cx, area.y + 2));
}

fn render_custom_body(
    frame: &mut Frame,
    area: Rect,
    field: CustomField,
    name: &TextInput,
    base_url: &TextInput,
    default_model: &TextInput,
    api_key: &TextInput,
    theme: &Theme,
) {
    let rows = [
        (
            CustomField::Name,
            "Provider ID  : ",
            name.text.as_str(),
            name.cursor,
            "e.g. groq, ollama",
        ),
        (
            CustomField::BaseUrl,
            "Base URL     : ",
            base_url.text.as_str(),
            base_url.cursor,
            "https://api.groq.com/openai/v1",
        ),
        (
            CustomField::DefaultModel,
            "Default Model: ",
            default_model.text.as_str(),
            default_model.cursor,
            "e.g. llama-3.3-70b-versatile",
        ),
        (
            CustomField::ApiKey,
            "API Key      : ",
            "",
            api_key.cursor,
            "optional if local/env",
        ),
    ];

    let mut lines = vec![Line::from(Span::styled(
        "Add Custom OpenAI-Compatible Provider (Tab between fields, Enter to save)",
        theme.title_bold(theme.accent),
    ))];

    let mut cursor_pos = None;
    for (idx, (f, label, val, cur, placeholder)) in rows.iter().enumerate() {
        let active = *f == field;
        let display = if *f == CustomField::ApiKey && !api_key.text.is_empty() {
            mask_edit_input(&api_key.text)
        } else if val.is_empty() {
            (*placeholder).to_string()
        } else {
            (*val).to_string()
        };
        let is_placeholder = if *f == CustomField::ApiKey {
            api_key.text.is_empty()
        } else {
            val.is_empty()
        };
        let y = area.y + 1 + idx as u16;
        if active {
            let lw = label.chars().count() as u16 + 2;
            cursor_pos = Some(Position::new(
                area.x + lw + (*cur as u16).min(area.width.saturating_sub(lw + 1)),
                y,
            ));
        }

        lines.push(Line::from(vec![
            Span::styled(
                if active { "▸ " } else { "  " },
                Style::default().fg(theme.accent),
            ),
            Span::styled(
                *label,
                if active {
                    theme.title_bold(theme.accent)
                } else {
                    Style::default().fg(theme.text_dim)
                },
            ),
            Span::styled(
                display,
                Style::default().fg(if is_placeholder {
                    theme.muted
                } else {
                    theme.text
                }),
            ),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), area);
    if let Some(pos) = cursor_pos {
        frame.set_cursor_position(pos);
    }
}

fn render_setup_footer(
    frame: &mut Frame,
    area: Rect,
    setup: &SetupWizardState,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    match setup.mode {
        SetupMode::Browse => {
            let line = widgets::action_strip(
                &[
                    ("[Edit ↵]", "setup_edit"),
                    ("[Test ^T]", "setup_test"),
                    ("[Default ^D]", "setup_default"),
                    ("[Import ^I]", "setup_import"),
                    ("[Save Esc]", "setup_save"),
                ],
                area.x,
                area.y,
                " · ",
                theme,
                &mut hitboxes.setup_actions,
            );
            frame.render_widget(Paragraph::new(line), area);
        }
        SetupMode::EditingKey { .. } | SetupMode::AddingCustom { .. } => {
            let line = widgets::action_strip(
                &[("[Save ↵]", "setup_commit"), ("[Back Esc]", "setup_back")],
                area.x,
                area.y,
                " · ",
                theme,
                &mut hitboxes.setup_actions,
            );
            frame.render_widget(Paragraph::new(line), area);
        }
    }
}

fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        "••••••••".into()
    } else {
        let head: String = chars.iter().take(4).collect();
        let tail: String = chars.iter().skip(chars.len() - 4).collect();
        format!("{head}••••{tail}")
    }
}

fn mask_edit_input(key: &str) -> String {
    let len = key.chars().count();
    if len <= 4 {
        "•".repeat(len)
    } else {
        let tail: String = key.chars().skip(len - 4).collect();
        format!("{}{}", "•".repeat(len - 4), tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_wizard_edits_custom_provider_and_tracks_test_status() {
        let mut cfg = AppConfig::default();
        let mut wizard = SetupWizardState::default();
        wizard.open_with(&cfg, true);

        assert_eq!(wizard.selected_provider(), Some("anthropic"));
        wizard.move_down();
        assert_eq!(wizard.selected_provider(), Some("nvidia"));
        wizard.set_testing("nvidia");
        assert_eq!(
            wizard.test_results.get("nvidia"),
            Some(&KeyTestStatus::Testing)
        );
        wizard.set_test_result("nvidia", Ok(14));
        assert_eq!(
            wizard.test_results.get("nvidia"),
            Some(&KeyTestStatus::Valid(14))
        );

        // Move down to `+ Add custom provider`
        wizard.selected_idx = wizard.providers.len();
        assert_eq!(wizard.selected_provider(), None);
        wizard.begin_edit_selected(None);
        assert!(matches!(wizard.mode, SetupMode::AddingCustom { .. }));

        cfg.upsert_custom_openai_profile("groq", "https://api.groq.com/openai/v1", "llama-3.3-70b");
        wizard.sync_providers(&cfg);
        assert!(wizard.providers.contains(&"groq".to_string()));

        // Navigate below `+ Add custom provider` into Web Search rows.
        wizard.selected_idx = wizard.providers.len() + 1;
        assert_eq!(wizard.selected_web_search(), Some("tavily"));
        assert_eq!(wizard.selected_key_target(), Some("tavily"));
        wizard.begin_edit_selected(Some("tvly-test"));
        assert!(matches!(
            wizard.mode,
            SetupMode::EditingKey { ref profile, .. } if profile == "tavily"
        ));
    }
}
