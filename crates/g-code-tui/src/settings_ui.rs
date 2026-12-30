//! Interactive `/settings` deep-space modal for `g-code` TUI.

use std::collections::BTreeMap;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};

use g_code_core::{
    AppConfig, AppPaths, AuthStore, WEB_SEARCH_BACKENDS, WebSearchProvider,
    resolve_web_key_with_source,
};

use crate::app::UiHitboxes;
use crate::widgets::Theme;

/// Number of interactive rows in the `/settings` modal.
pub const SETTINGS_ROW_COUNT: usize = 12;

const SEARCH_PROVIDERS: [WebSearchProvider; 5] = [
    WebSearchProvider::Auto,
    WebSearchProvider::DuckDuckGo,
    WebSearchProvider::Tavily,
    WebSearchProvider::Brave,
    WebSearchProvider::Exa,
];

/// Cycles `web_search.provider` forward or backward.
pub fn cycle_search_provider(cur: WebSearchProvider, forward: bool) -> WebSearchProvider {
    let idx = SEARCH_PROVIDERS
        .iter()
        .position(|p| *p == cur)
        .unwrap_or(0);
    let next = if forward {
        (idx + 1) % SEARCH_PROVIDERS.len()
    } else {
        (idx + SEARCH_PROVIDERS.len() - 1) % SEARCH_PROVIDERS.len()
    };
    SEARCH_PROVIDERS[next]
}

fn mask_short(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return "••••".to_string();
    }
    let head: String = chars.iter().take(4).collect();
    let tail: String = chars.iter().skip(chars.len() - 4).collect();
    format!("{head}••{tail}")
}

fn truncate_left(path: &str, max_chars: usize) -> String {
    let count = path.chars().count();
    if count <= max_chars || max_chars <= 3 {
        return path.to_string();
    }
    let skip = count - (max_chars - 1);
    let tail: String = path.chars().skip(skip).collect();
    format!("…{tail}")
}

/// Renders the `/settings` modal centered over the TUI chat view.
pub fn render_settings_modal(
    frame: &mut Frame,
    config: &AppConfig,
    dotenv: &BTreeMap<String, String>,
    auth: &AuthStore,
    paths: &AppPaths,
    selected: usize,
    theme: &Theme,
    hitboxes: &mut UiHitboxes,
) {
    let area = frame.area();
    let w = area.width.saturating_sub(4).clamp(48.min(area.width), 78.min(area.width));
    let h = area.height.saturating_sub(4).clamp(22.min(area.height), 27.min(area.height));
    let rect = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    hitboxes.settings_modal = Some(rect);
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " ✦ Settings ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(Color::Rgb(11, 13, 26)));

    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let chunks = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(8),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(4),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .split(inner);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                " Shared with G-HUB ",
                Style::default()
                    .fg(Color::Rgb(16, 20, 34))
                    .bg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if config.default_profile.trim().is_empty() {
                    "  profile: (none)".to_string()
                } else {
                    format!("  profile: {}", config.default_profile)
                },
                Style::default().fg(Color::Rgb(140, 150, 195)),
            ),
        ])),
        chunks[0],
    );

    // Accurate web search key check using the exact same resolver as /setup
    let search_key_badge = match config.web_search.provider {
        WebSearchProvider::Tavily | WebSearchProvider::Brave | WebSearchProvider::Exa => {
            let name = config.web_search.provider.as_str();
            if let Some((k, src)) =
                resolve_web_key_with_source(name, &config.web_search, dotenv, auth)
            {
                format!("{} · {src}", mask_short(&k))
            } else {
                "no key — press Enter on Search keys".to_string()
            }
        }
        WebSearchProvider::DuckDuckGo => "free".to_string(),
        WebSearchProvider::Auto => "auto".to_string(),
    };

    // Count configured LLM provider keys
    let total_providers = config.profiles.len();
    let configured_providers = config
        .profiles
        .iter()
        .filter(|(name, profile)| {
            auth.get_key(name).is_some_and(|v| !v.trim().is_empty())
                || dotenv
                    .get(&profile.api_key_env)
                    .is_some_and(|v| !v.trim().is_empty())
                || std::env::var(&profile.api_key_env)
                    .is_ok_and(|v| !v.trim().is_empty())
        })
        .count();

    // Summarize configured web search keys (`tavily`, `brave`, `exa`)
    let configured_ws: Vec<String> = WEB_SEARCH_BACKENDS
        .iter()
        .filter_map(|b| {
            resolve_web_key_with_source(b, &config.web_search, dotenv, auth)
                .map(|(k, _)| format!("{b}: {}", mask_short(&k)))
        })
        .collect();
    let ws_summary = if configured_ws.is_empty() {
        "none set  [Enter: edit]".to_string()
    } else {
        format!("{}  [Enter: edit]", configured_ws.join(" · "))
    };

    let bool_badge = |v: bool| if v { "ON" } else { "OFF" };
    let pref_rows: [(&str, String); 8] = [
        ("Max agent steps", format!("{}  (←/→)", config.max_steps)),
        (
            "Web search provider",
            format!(
                "{}  [{search_key_badge}]  (←/→)",
                config.web_search.provider.as_str()
            ),
        ),
        ("Sound notifications", bool_badge(config.sound.enabled).to_string()),
        ("Sound on startup", bool_badge(config.sound.startup).to_string()),
        ("Sound on complete", bool_badge(config.sound.complete).to_string()),
        ("Sound on error", bool_badge(config.sound.error).to_string()),
        ("Sound on permission", bool_badge(config.sound.permission).to_string()),
        ("Sound on tool", bool_badge(config.sound.tool).to_string()),
    ];

    let render_row = |idx: usize, label: &str, val: String, accent_val: Color| {
        let active = idx == selected;
        let marker = if active { "▸ " } else { "  " };
        let fg = if active {
            Color::Rgb(125, 207, 255)
        } else {
            Color::Rgb(192, 202, 245)
        };
        let bg = if active {
            Color::Rgb(24, 30, 52)
        } else {
            Color::Rgb(11, 13, 26)
        };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(theme.accent).bg(bg)),
            Span::styled(
                format!("{label:<24}"),
                Style::default().fg(fg).bg(bg).add_modifier(if active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
            ),
            Span::styled(val, Style::default().fg(accent_val).bg(bg)),
        ])
    };

    let pref_lines: Vec<Line<'static>> = pref_rows
        .iter()
        .enumerate()
        .map(|(i, (l, v))| {
            if (i as u16) < chunks[1].height {
                hitboxes.settings_rows.push((
                    Rect::new(chunks[1].x, chunks[1].y + i as u16, chunks[1].width, 1),
                    i,
                ));
            }
            render_row(i, l, v.clone(), Color::Rgb(115, 218, 202))
        })
        .collect();
    frame.render_widget(Paragraph::new(pref_lines), chunks[1]);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(Color::Rgb(44, 52, 86)),
        ))),
        chunks[2],
    );

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "  Keys & Extensions  (press Enter to edit / open)",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))),
        chunks[3],
    );

    let def_model = config
        .profiles
        .get(&config.default_profile)
        .map(|p| p.default_model.as_str())
        .unwrap_or("(unset)");
    let key_rows: [(&str, String); 4] = [
        (
            "Default model",
            if config.default_profile.trim().is_empty() {
                "(not configured)  [Enter: change]".to_string()
            } else {
                format!("{} / {def_model}  [Enter: change]", config.default_profile)
            },
        ),
        (
            "Providers & API keys",
            format!("{configured_providers}/{total_providers} configured  [Enter: /setup]"),
        ),
        ("Web search API keys", ws_summary),
        ("g-space modules", "install / manage  [Enter: /g-space]".to_string()),
    ];
    let key_lines: Vec<Line<'static>> = key_rows
        .iter()
        .enumerate()
        .map(|(offset, (l, v))| {
            if (offset as u16) < chunks[4].height {
                hitboxes.settings_rows.push((
                    Rect::new(chunks[4].x, chunks[4].y + offset as u16, chunks[4].width, 1),
                    8 + offset,
                ));
            }
            render_row(8 + offset, l, v.clone(), Color::Rgb(224, 175, 104))
        })
        .collect();
    frame.render_widget(Paragraph::new(key_lines), chunks[4]);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(Color::Rgb(44, 52, 86)),
        ))),
        chunks[5],
    );

    let path_max = (inner.width as usize).saturating_sub(12);
    let path_lines = vec![
        Line::from(vec![
            Span::styled("  config   ", Style::default().fg(Color::Rgb(140, 150, 195))),
            Span::styled(
                truncate_left(&paths.config_file().to_string_lossy(), path_max),
                Style::default().fg(Color::Rgb(169, 177, 214)),
            ),
        ]),
        Line::from(vec![
            Span::styled("  auth     ", Style::default().fg(Color::Rgb(140, 150, 195))),
            Span::styled(
                truncate_left(&paths.auth_file().to_string_lossy(), path_max),
                Style::default().fg(Color::Rgb(169, 177, 214)),
            ),
        ]),
        Line::from(vec![
            Span::styled("  g-space  ", Style::default().fg(Color::Rgb(140, 150, 195))),
            Span::styled(
                truncate_left(&paths.gspace_modules_dir().to_string_lossy(), path_max),
                Style::default().fg(Color::Rgb(169, 177, 214)),
            ),
        ]),
    ];
    frame.render_widget(Paragraph::new(path_lines), chunks[6]);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("↑/↓", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)),
            Span::styled(" Select · ", Style::default().fg(Color::Rgb(140, 150, 195))),
            Span::styled("←/→/Space", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)),
            Span::styled(" Change & save · ", Style::default().fg(Color::Rgb(140, 150, 195))),
            Span::styled("Enter", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)),
            Span::styled(" Open · ", Style::default().fg(Color::Rgb(140, 150, 195))),
            Span::styled("Esc", Style::default().fg(Color::Rgb(187, 154, 247)).add_modifier(Modifier::BOLD)),
            Span::styled(" Close", Style::default().fg(Color::Rgb(140, 150, 195))),
        ])),
        chunks[7],
    );
}
