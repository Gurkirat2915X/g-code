//! Two-pane searchable Provider + Model selector modal (`Ctrl+M` / `/model`).

use std::collections::BTreeMap;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::UiHitboxes;
use crate::widgets::{self, TextInput, Theme};
use g_code_core::{AppConfig, AuthStore, ModelInfo};

const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Active pane focus inside the two-pane Model Switcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerFocus {
    Providers,
    Models,
}

/// Cached model fetch state for a single provider profile.
#[derive(Debug, Clone)]
pub enum CatalogEntry {
    Loading,
    Loaded(Vec<ModelInfo>),
    Error(String),
}

/// Interactive two-pane selector: searchable Provider panel (left) + searchable Model panel (right).
#[derive(Debug)]
pub struct ModelPickerState {
    pub open: bool,
    pub pick_default_mode: bool,
    pub return_to_setup: bool,
    pub focus: PickerFocus,
    pub providers: Vec<String>,
    pub provider_has_key: BTreeMap<String, bool>,
    pub provider_search: TextInput,
    pub selected_provider: String,
    pub free_only: bool,
    pub search: TextInput,
    pub selected_idx: usize,
    pub cache: BTreeMap<String, CatalogEntry>,
}

impl ModelPickerState {
    /// Initializes picker providers from `config` and tracks which have keys configured.
    pub fn new(config: &AppConfig, dotenv: &BTreeMap<String, String>, auth: &AuthStore) -> Self {
        let mut state = Self {
            open: false,
            pick_default_mode: false,
            return_to_setup: false,
            focus: PickerFocus::Models,
            providers: Vec::new(),
            provider_has_key: BTreeMap::new(),
            provider_search: TextInput::default(),
            selected_provider: String::new(),
            free_only: true,
            search: TextInput::default(),
            selected_idx: 0,
            cache: BTreeMap::new(),
        };
        state.sync_providers(config, dotenv, auth);
        state
    }

    /// Refreshes provider list & key badges after config/setup changes.
    pub fn sync_providers(
        &mut self,
        config: &AppConfig,
        dotenv: &BTreeMap<String, String>,
        auth: &AuthStore,
    ) {
        self.providers = config.profiles.keys().cloned().collect();

        self.provider_has_key.clear();
        for name in &self.providers {
            let has_key = config.profiles[name]
                .resolve_api_key_with_sources(name, dotenv, auth)
                .is_ok();
            self.provider_has_key.insert(name.clone(), has_key);
        }

        if self.selected_provider.is_empty() || !self.providers.contains(&self.selected_provider) {
            self.selected_provider = self.providers.first().cloned().unwrap_or_default();
        }
    }

    /// Returns the currently selected provider filter name.
    pub fn active_provider(&self) -> &str {
        &self.selected_provider
    }

    /// Opens the modal focused on `profile` and pre-filled with model `initial_query`.
    pub fn open_for(&mut self, profile: &str, initial_query: &str) {
        if self.providers.iter().any(|p| p == profile) {
            self.selected_provider = profile.to_string();
        }
        self.provider_search.clear();
        self.search.set(initial_query);
        self.focus = PickerFocus::Models;
        self.selected_idx = 0;
        self.pick_default_mode = false;
        self.return_to_setup = false;
        self.auto_adjust_free_filter();
        self.clamp_selection();
        self.open = true;
    }

    /// Opens the modal in default-model selection mode for `profile`.
    pub fn open_for_default(&mut self, profile: &str, return_to_setup: bool) {
        self.open_for(profile, "");
        self.pick_default_mode = true;
        self.return_to_setup = return_to_setup;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.pick_default_mode = false;
        self.return_to_setup = false;
    }

    pub fn toggle_focus(&mut self) {
        self.focus = match self.focus {
            PickerFocus::Providers => PickerFocus::Models,
            PickerFocus::Models => PickerFocus::Providers,
        };
    }

    pub fn needs_fetch(&self, profile: &str) -> bool {
        !self.cache.contains_key(profile)
    }

    pub fn set_loading(&mut self, profile: &str) {
        self.cache
            .insert(profile.to_string(), CatalogEntry::Loading);
    }

    pub fn set_loaded(&mut self, profile: &str, models: Vec<ModelInfo>) {
        self.cache
            .insert(profile.to_string(), CatalogEntry::Loaded(models));
        if profile == self.selected_provider {
            self.auto_adjust_free_filter();
        }
        self.clamp_selection();
    }

    pub fn set_error(&mut self, profile: &str, err: String) {
        self.cache
            .insert(profile.to_string(), CatalogEntry::Error(err));
    }

    /// Returns providers matching `provider_search`.
    pub fn filtered_providers(&self) -> Vec<&str> {
        let q = self.provider_search.text.trim().to_lowercase();
        self.providers
            .iter()
            .map(String::as_str)
            .filter(|name| q.is_empty() || name.to_lowercase().contains(&q))
            .collect()
    }

    pub fn select_provider(&mut self, profile: &str) {
        if self.providers.iter().any(|p| p == profile) {
            self.selected_provider = profile.to_string();
            self.selected_idx = 0;
            self.auto_adjust_free_filter();
            self.clamp_selection();
        }
    }

    pub fn next_provider(&mut self) -> &str {
        let list: Vec<String> = self
            .filtered_providers()
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        if !list.is_empty() {
            let pos = list
                .iter()
                .position(|p| p == &self.selected_provider)
                .map(|i| (i + 1) % list.len())
                .unwrap_or(0);
            self.selected_provider = list[pos].clone();
            self.selected_idx = 0;
            self.auto_adjust_free_filter();
            self.clamp_selection();
        }
        self.active_provider()
    }

    pub fn prev_provider(&mut self) -> &str {
        let list: Vec<String> = self
            .filtered_providers()
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        if !list.is_empty() {
            let pos = list
                .iter()
                .position(|p| p == &self.selected_provider)
                .map(|i| if i == 0 { list.len() - 1 } else { i - 1 })
                .unwrap_or(0);
            self.selected_provider = list[pos].clone();
            self.selected_idx = 0;
            self.auto_adjust_free_filter();
            self.clamp_selection();
        }
        self.active_provider()
    }

    /// Shows paid models automatically when the active provider has only paid entries.
    fn auto_adjust_free_filter(&mut self) {
        if self.free_only
            && let Some(CatalogEntry::Loaded(models)) = self.cache.get(&self.selected_provider)
            && !models.is_empty()
            && models.iter().all(|m| !m.is_free)
        {
            self.free_only = false;
        }
    }

    pub fn toggle_free_only(&mut self) {
        self.free_only = !self.free_only;
        self.selected_idx = 0;
        self.clamp_selection();
    }

    pub fn move_up(&mut self) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        let count = self.filtered_models().len();
        if self.selected_idx + 1 < count {
            self.selected_idx += 1;
        }
    }

    /// Returns models for `selected_provider` matching `free_only` and multi-token model search.
    pub fn filtered_models(&self) -> Vec<&ModelInfo> {
        let Some(CatalogEntry::Loaded(models)) = self.cache.get(self.active_provider()) else {
            return Vec::new();
        };
        let tokens: Vec<String> = self
            .search
            .text
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .collect();

        models
            .iter()
            .filter(|m| !self.free_only || m.is_free)
            .filter(|m| {
                if tokens.is_empty() {
                    return true;
                }
                let id_lower = m.id.to_lowercase();
                let name_lower = m.name.as_deref().unwrap_or("").to_lowercase();
                tokens
                    .iter()
                    .all(|tok| id_lower.contains(tok) || name_lower.contains(tok))
            })
            .collect()
    }

    /// Returns `(provider_profile, model_id)` for the currently highlighted row.
    pub fn selected_target(&self) -> Option<(String, String)> {
        let filtered = self.filtered_models();
        let chosen = filtered.get(self.selected_idx)?;
        Some((self.active_provider().to_string(), chosen.id.clone()))
    }

    fn clamp_selection(&mut self) {
        let count = self.filtered_models().len();
        if count == 0 {
            self.selected_idx = 0;
        } else if self.selected_idx >= count {
            self.selected_idx = count - 1;
        }
    }
}

/// Renders the two-pane Provider + Model switcher overlay and registers click hitboxes.
pub fn render_picker(
    frame: &mut Frame,
    picker: &ModelPickerState,
    active_profile: &str,
    active_model: &str,
    tick_count: usize,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let modal_title = if picker.pick_default_mode {
        format!(" Pick Default Model ({}) ", picker.active_provider())
    } else {
        " Model Switcher ".to_string()
    };
    let inner = widgets::render_modal_shell(
        frame,
        &modal_title,
        84,
        78,
        52,
        104,
        14,
        28,
        theme,
        &mut hitboxes.picker_modal,
    );

    let rows = Layout::vertical([Constraint::Min(6), Constraint::Length(1)]).split(inner);
    let panes =
        Layout::horizontal([Constraint::Percentage(30), Constraint::Percentage(70)]).split(rows[0]);

    hitboxes.picker_provider_panel = Some(panes[0]);
    hitboxes.picker_model_panel = Some(panes[1]);

    render_provider_pane(frame, panes[0], picker, theme, hitboxes);
    render_model_pane(
        frame,
        panes[1],
        picker,
        active_profile,
        active_model,
        tick_count,
        theme,
        hitboxes,
    );
    render_picker_footer(frame, rows[1], theme, hitboxes);
}

fn render_provider_pane(
    frame: &mut Frame,
    area: Rect,
    picker: &ModelPickerState,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let focused = picker.focus == PickerFocus::Providers;
    let border = if focused { theme.accent } else { theme.muted };
    let title = if focused {
        " ● Providers [Tab ⇄] "
    } else {
        " Providers [Tab ⇄] "
    };
    let block = widgets::rounded_panel(Some((title, border)), border, 1);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let sections = Layout::vertical([
        Constraint::Length(1), // Filter input
        Constraint::Length(1), // Divider
        Constraint::Min(2),    // Provider list
        Constraint::Length(1), // Divider
        Constraint::Length(1), // + Add Provider button
    ])
    .split(inner);

    let label = "Filter: ";
    let lw = label.chars().count() as u16;
    hitboxes.picker_provider_search = Some(Rect::new(
        sections[0].x + lw,
        sections[0].y,
        sections[0].width.saturating_sub(lw),
        1,
    ));

    let search_line = if picker.provider_search.text.is_empty() {
        Line::from(vec![
            Span::styled(label, Style::default().fg(theme.accent)),
            Span::styled("filter...", Style::default().fg(theme.muted)),
        ])
    } else {
        Line::from(vec![
            Span::styled(label, Style::default().fg(theme.accent)),
            Span::styled(
                picker.provider_search.text.clone(),
                Style::default().fg(theme.text),
            ),
        ])
    };
    frame.render_widget(Paragraph::new(search_line), sections[0]);

    if focused {
        let cx = sections[0].x
            + lw
            + (picker.provider_search.cursor as u16).min(sections[0].width.saturating_sub(lw + 1));
        frame.set_cursor_position(Position::new(cx, sections[0].y));
    }

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[1].width, theme)),
        sections[1],
    );

    let filtered = picker.filtered_providers();
    let mut lines = Vec::new();
    for (row_idx, name) in filtered
        .iter()
        .take(sections[2].height as usize)
        .enumerate()
    {
        let row_y = sections[2].y + row_idx as u16;
        hitboxes.picker_provider_tabs.push((
            Rect::new(sections[2].x, row_y, sections[2].width, 1),
            (*name).to_string(),
        ));

        let is_selected = *name == picker.selected_provider;
        let has_key = picker.provider_has_key.get(*name).copied().unwrap_or(false);
        let key_dot = if has_key { "●" } else { "○" };
        let key_color = if has_key { theme.success } else { theme.muted };
        let prefix = if is_selected { "▸ " } else { "  " };
        let name_style = if is_selected {
            theme.pill_active()
        } else {
            Style::default().fg(theme.text)
        };

        lines.push(Line::from(vec![
            Span::styled(prefix, Style::default().fg(theme.accent)),
            Span::styled(format!("{key_dot} "), Style::default().fg(key_color)),
            Span::styled((*name).to_string(), name_style),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), sections[2]);

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[3].width, theme)),
        sections[3],
    );

    let add_label = "+ Add Provider (Ctrl+A)";
    let add_w = (add_label.chars().count() as u16).min(sections[4].width);
    hitboxes.picker_add_provider_btn = Some(Rect::new(sections[4].x, sections[4].y, add_w, 1));
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            add_label,
            theme.title_bold(theme.accent),
        ))),
        sections[4],
    );
}

fn render_model_pane(
    frame: &mut Frame,
    area: Rect,
    picker: &ModelPickerState,
    active_profile: &str,
    active_model: &str,
    tick_count: usize,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let focused = picker.focus == PickerFocus::Models;
    let border = if focused { theme.accent } else { theme.muted };
    let title = if focused {
        format!(" ● Models ({}) [Tab ⇄] ", picker.active_provider())
    } else {
        format!(" Models ({}) [Tab ⇄] ", picker.active_provider())
    };
    let block = widgets::rounded_panel(Some((&title, border)), border, 1);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let sections = Layout::vertical([
        Constraint::Length(1), // Free toggle + Refresh
        Constraint::Length(1), // Model search input
        Constraint::Length(1), // Divider
        Constraint::Min(2),    // Model list
    ])
    .split(inner);

    // Controls row
    let free_label = if picker.free_only {
        " Free only: ON "
    } else {
        " Free only: OFF "
    };
    let refresh_label = " ↻ Refresh ";
    let mut x = sections[0].x;
    let fw = free_label.chars().count() as u16;
    hitboxes.picker_free_toggle = Some(Rect::new(x, sections[0].y, fw, 1));
    x += fw + 2;
    let rw = refresh_label.chars().count() as u16;
    hitboxes.picker_refresh_btn = Some(Rect::new(x, sections[0].y, rw, 1));

    let ctrl_line = Line::from(vec![
        Span::styled(
            free_label,
            if picker.free_only {
                theme.pill_success()
            } else {
                theme.pill_inactive()
            },
        ),
        Span::raw("  "),
        Span::styled(refresh_label, Style::default().fg(theme.accent)),
    ]);
    frame.render_widget(Paragraph::new(ctrl_line), sections[0]);

    // Search row
    let label = "Search: ";
    let lw = label.chars().count() as u16;
    hitboxes.picker_search_area = Some(Rect::new(
        sections[1].x + lw,
        sections[1].y,
        sections[1].width.saturating_sub(lw),
        1,
    ));
    let search_line = if picker.search.text.is_empty() {
        Line::from(vec![
            Span::styled(label, Style::default().fg(theme.accent)),
            Span::styled(
                "search models (e.g. nem 30b, qwen, glm)...",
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

    if focused {
        let cx = sections[1].x
            + lw
            + (picker.search.cursor as u16).min(sections[1].width.saturating_sub(lw + 1));
        frame.set_cursor_position(Position::new(cx, sections[1].y));
    }

    frame.render_widget(
        Paragraph::new(widgets::divider_line(sections[2].width, theme)),
        sections[2],
    );

    // Model list
    let provider = picker.active_provider();
    let entry = picker.cache.get(provider);
    let mut lines = Vec::new();
    let list_area = sections[3];

    match entry {
        None | Some(CatalogEntry::Loading) => {
            let spinner = SPINNER_FRAMES[tick_count % SPINNER_FRAMES.len()];
            lines.push(Line::from(Span::styled(
                format!("{spinner} Fetching live models from {provider}..."),
                Style::default().fg(theme.accent),
            )));
        }
        Some(CatalogEntry::Error(err)) => {
            lines.push(Line::from(Span::styled(
                format!("Error: {err}"),
                Style::default().fg(theme.error),
            )));
            lines.push(Line::from(Span::styled(
                "Click ↻ Refresh or Ctrl+R, or switch provider on the left.",
                Style::default().fg(theme.muted),
            )));
        }
        Some(CatalogEntry::Loaded(all)) => {
            let filtered = picker.filtered_models();
            lines.push(Line::from(Span::styled(
                format!("Showing {} of {} models:", filtered.len(), all.len()),
                Style::default().fg(theme.muted),
            )));

            if filtered.is_empty() {
                lines.push(Line::from(Span::styled(
                    "No matching models. Clear search or toggle Free only.",
                    Style::default().fg(theme.warning),
                )));
            } else {
                let visible_rows = list_area.height.saturating_sub(1).max(1) as usize;
                let scroll_offset = if picker.selected_idx >= visible_rows {
                    picker.selected_idx + 1 - visible_rows
                } else {
                    0
                };

                for (vis_row, (idx, model)) in filtered
                    .iter()
                    .enumerate()
                    .skip(scroll_offset)
                    .take(visible_rows)
                    .enumerate()
                {
                    let row_y = list_area.y + 1 + vis_row as u16;
                    hitboxes
                        .picker_model_rows
                        .push((Rect::new(list_area.x, row_y, list_area.width, 1), idx));

                    let is_selected = idx == picker.selected_idx;
                    let is_current = provider == active_profile && model.id == active_model;
                    let prefix = if is_selected { "▸ " } else { "  " };
                    let active_mark = if is_current { " ● active" } else { "" };
                    let free_tag = if model.is_free { " [free]" } else { " [paid]" };

                    let id_style = if is_selected {
                        theme.pill_active()
                    } else {
                        Style::default().fg(theme.text)
                    };

                    lines.push(Line::from(vec![
                        Span::styled(prefix, Style::default().fg(theme.accent)),
                        Span::styled(model.id.clone(), id_style),
                        Span::styled(
                            free_tag,
                            Style::default().fg(if model.is_free {
                                theme.success
                            } else {
                                theme.muted
                            }),
                        ),
                        Span::styled(active_mark, Style::default().fg(theme.warning)),
                    ]));
                }
            }
        }
    }

    frame.render_widget(Paragraph::new(lines), list_area);
}

fn render_picker_footer(frame: &mut Frame, area: Rect, theme: &Theme, hitboxes: &mut UiHitboxes) {
    widgets::render_options_footer(frame, area, false, theme, &mut hitboxes.footer_actions);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_picker() -> ModelPickerState {
        let cfg = AppConfig::default();
        let auth = AuthStore::default();
        let dotenv = BTreeMap::new();
        let mut picker = ModelPickerState::new(&cfg, &dotenv, &auth);
        picker.set_loaded(
            "nvidia",
            vec![
                ModelInfo {
                    id: "nvidia/nemotron-3.5-bolt-e4b".into(),
                    name: None,
                    is_free: true,
                },
                ModelInfo {
                    id: "nvidia/nemotron-3.5-lightning-30b-a3b".into(),
                    name: None,
                    is_free: true,
                },
            ],
        );
        picker.set_loaded(
            "openrouter",
            vec![
                ModelInfo {
                    id: "nvidia/nemotron-3.5-super-vl:free".into(),
                    name: Some("Nemotron Free".into()),
                    is_free: true,
                },
                ModelInfo {
                    id: "anthropic/claude-sonnet-4.6".into(),
                    name: Some("Claude Sonnet 4.6".into()),
                    is_free: false,
                },
            ],
        );
        picker
    }

    #[test]
    fn filters_providers_and_models_with_independent_search_boxes() {
        let mut picker = sample_picker();
        picker.open_for("nvidia", "");

        for ch in "open".chars() {
            picker.provider_search.insert_char(ch);
        }
        assert_eq!(
            picker.filtered_providers(),
            vec!["openai", "opencode-go", "openrouter"]
        );
        for ch in "r".chars() {
            picker.provider_search.insert_char(ch);
        }
        assert_eq!(picker.filtered_providers(), vec!["openrouter"]);
        picker.provider_search.clear();

        for ch in "nem 30b".chars() {
            picker.search.insert_char(ch);
        }
        let filtered = picker.filtered_models();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "nvidia/nemotron-3.5-lightning-30b-a3b");

        picker.search.clear();
        assert_eq!(picker.next_provider(), "openai");
        assert_eq!(picker.next_provider(), "opencode-go");
        assert_eq!(picker.next_provider(), "openrouter");
        assert_eq!(picker.filtered_models().len(), 1);

        picker.toggle_free_only();
        assert_eq!(picker.filtered_models().len(), 2);
        assert!(!picker.free_only);

        picker.toggle_free_only();
        assert!(picker.free_only);
        picker.select_provider("anthropic");
        assert_eq!(picker.active_provider(), "anthropic");
        assert!(picker.free_only);
        picker.set_loaded(
            "anthropic",
            vec![ModelInfo {
                id: "claude-sonnet-4-6".into(),
                name: Some("Claude Sonnet 4.6".into()),
                is_free: false,
            }],
        );
        assert!(!picker.free_only);
        assert_eq!(picker.filtered_models().len(), 1);
    }
}
