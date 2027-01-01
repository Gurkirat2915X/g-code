//! `g-space` -> `Modules` animated cosmic modal (`/g-space` or `/modules`).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};

use g_code_core::{AppConfig, AppPaths, GSpaceInstallStage};

use crate::widgets::{self, Theme};

/// Static catalog entry for an optional standalone `g-module` living under `g-space/modules/`.
pub struct GModuleSpec {
    pub name: &'static str,
    pub version: &'static str,
    pub icon: &'static str,
    pub accent_rgb: (u8, u8, u8),
    pub is_mcp: bool,
    pub summary: &'static str,
}

/// Built-in catalog of official `g-space / modules`.
pub const GSPACE_MODULES: &[GModuleSpec] = &[
    GModuleSpec {
        name: "g-code-browser",
        version: "0.1.0",
        icon: "◎",
        accent_rgb: (125, 207, 255),
        is_mcp: true,
        summary: "Lets the agent open websites, click buttons, check console errors, and take screenshots.",
    },
    GModuleSpec {
        name: "g-hub",
        version: "0.1.0",
        icon: "◈",
        accent_rgb: (187, 154, 247),
        is_mcp: false,
        summary: "Desktop GUI app for g-code (Chat, g-code, g-space) that connects to `g-code serve`.",
    },
];

/// Active full-screen install overlay state.
#[derive(Debug, Clone)]
pub struct GSpaceInstallState {
    pub module_name: String,
    pub icon: &'static str,
    pub accent_rgb: (u8, u8, u8),
    pub stage: GSpaceInstallStage,
    pub started_tick: usize,
}

/// Cached per-module disk state (installed flag + resolved display version),
/// loaded once per modal open and invalidated after install/uninstall actions
/// so the render loop never touches the filesystem per frame.
#[derive(Debug, Clone)]
pub struct GModuleDiskState {
    pub installed: bool,
    pub display_version: String,
}

/// UI state for the `/g-space` modal overlay.
#[derive(Debug, Default)]
pub struct GSpaceModalState {
    pub open: bool,
    pub selected_idx: usize,
    pub installing: Option<GSpaceInstallState>,
    pub module_cache: Vec<GModuleDiskState>,
    pub modal_rect: Option<Rect>,
    pub install_btn_rects: Vec<(Rect, usize)>,
    pub uninstall_btn_rects: Vec<(Rect, usize)>,
}

impl GSpaceModalState {
    pub fn open_modal(&mut self) {
        self.open = true;
        self.selected_idx = self.selected_idx.min(GSPACE_MODULES.len().saturating_sub(1));
        // Force a lazy reload of installed/version state on next render.
        self.module_cache.clear();
    }

    /// Reloads installed/version state from disk (called lazily once per modal
    /// open and after install/uninstall completions).
    pub fn refresh_module_cache(&mut self, paths: &AppPaths) {
        self.module_cache = GSPACE_MODULES
            .iter()
            .map(|m| {
                let installed = paths.gspace_module_bin(m.name).exists();
                let display_version = g_code_core::load_gmodule_manifest(paths, m.name)
                    .map(|man| man.tag.trim_start_matches('v').to_string())
                    .unwrap_or_else(|| m.version.to_string());
                GModuleDiskState {
                    installed,
                    display_version,
                }
            })
            .collect();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.installing = None;
        self.modal_rect = None;
        self.install_btn_rects.clear();
        self.uninstall_btn_rects.clear();
    }

    pub fn begin_install(&mut self, module_idx: usize, tick_count: usize) -> Option<&'static GModuleSpec> {
        let spec = GSPACE_MODULES.get(module_idx)?;
        self.selected_idx = module_idx;
        self.installing = Some(GSpaceInstallState {
            module_name: spec.name.to_string(),
            icon: spec.icon,
            accent_rgb: spec.accent_rgb,
            stage: GSpaceInstallStage::Connecting,
            started_tick: tick_count,
        });
        Some(spec)
    }

    pub fn is_installing_busy(&self) -> bool {
        matches!(
            self.installing.as_ref().map(|s| &s.stage),
            Some(
                GSpaceInstallStage::Connecting
                    | GSpaceInstallStage::Downloading { .. }
                    | GSpaceInstallStage::Installing
                    | GSpaceInstallStage::EnablingMcp
            )
        )
    }
}

/// Renders either the full-screen cosmic install animation or the `/g-space` catalog modal.
pub fn render_gspace_modal(
    frame: &mut Frame,
    modal: &mut GSpaceModalState,
    paths: &AppPaths,
    config: &AppConfig,
    tick_count: usize,
    theme: &Theme,
) {
    modal.install_btn_rects.clear();
    modal.uninstall_btn_rects.clear();
    modal.modal_rect = None;

    if let Some(inst) = modal.installing.clone() {
        render_gspace_installing_fullscreen(frame, &inst, tick_count);
        return;
    }

    // One disk load per modal open (or after install/uninstall); frames after
    // this read only the in-memory cache.
    if modal.module_cache.len() != GSPACE_MODULES.len() {
        modal.refresh_module_cache(paths);
    }

    let mut modal_rect = None;
    let inner = widgets::render_modal_shell(
        frame,
        " ✦ g-space · Modules ",
        84,
        74,
        56,
        100,
        15,
        26,
        theme,
        &mut modal_rect,
    );
    modal.modal_rect = modal_rect;

    let sections = Layout::vertical([
        Constraint::Length(3), // Animated starfield banner
        Constraint::Length(1), // Divider
        Constraint::Length(2), // Section + modules root path
        Constraint::Length(1), // Divider
        Constraint::Min(5),    // Modules list
        Constraint::Length(1), // Divider
        Constraint::Length(1), // Hints
    ])
    .split(inner);

    let banner = render_starfield_banner(sections[0].width as usize, tick_count);
    frame.render_widget(Paragraph::new(banner), sections[0]);
    frame.render_widget(
        Paragraph::new(cosmic_divider_line(sections[1].width, tick_count)),
        sections[1],
    );

    let root = paths.gspace_modules_dir();
    let header_lines = vec![
        Line::from(vec![
            Span::styled("Section  ", Style::default().fg(Color::Rgb(130, 140, 190))),
            Span::styled(
                " ✦ Modules ",
                Style::default()
                    .fg(Color::Rgb(20, 22, 38))
                    .bg(Color::Rgb(125, 207, 255))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("   {} module(s)", GSPACE_MODULES.len()),
                Style::default().fg(Color::Rgb(169, 177, 214)),
            ),
        ]),
        Line::from(vec![
            Span::styled("Path     ", Style::default().fg(Color::Rgb(130, 140, 190))),
            Span::styled(
                root.to_string_lossy().to_string(),
                Style::default().fg(Color::Rgb(187, 154, 247)),
            ),
        ]),
    ];
    frame.render_widget(Paragraph::new(header_lines), sections[2]);
    frame.render_widget(
        Paragraph::new(cosmic_divider_line(
            sections[3].width,
            tick_count.wrapping_add(12),
        )),
        sections[3],
    );

    let pulse_frames = ["●○○", "○●○", "○○●", "○●○"];
    let pulse = pulse_frames[(tick_count / 3) % pulse_frames.len()];
    let list_area = sections[4];
    let mut y = list_area.y;

    for (idx, m) in GSPACE_MODULES.iter().enumerate() {
        if y + 3 > list_area.y + list_area.height {
            break;
        }
        let (installed, display_version) = match modal.module_cache.get(idx) {
            Some(info) => (info.installed, info.display_version.clone()),
            None => (false, m.version.to_string()),
        };
        let mcp_enabled = config.mcp.servers.contains_key(m.name);
        let (r, g, b) = m.accent_rgb;
        let icon_color = Color::Rgb(r, g, b);

        let selected = idx == modal.selected_idx;
        let (btn_label, btn_style) = if installed && (!m.is_mcp || mcp_enabled) {
            (
                format!(" ✓ Installed {pulse} "),
                Style::default()
                    .fg(Color::Rgb(18, 30, 24))
                    .bg(Color::Rgb(115, 218, 202))
                    .add_modifier(Modifier::BOLD),
            )
        } else if installed && m.is_mcp {
            (
                " ⚡ Enable MCP ".to_string(),
                Style::default()
                    .fg(Color::Rgb(20, 22, 38))
                    .bg(Color::Rgb(187, 154, 247))
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            (
                " ↓ Install ".to_string(),
                Style::default()
                    .fg(Color::Rgb(16, 20, 34))
                    .bg(nebula_color(tick_count as f32 * 0.04))
                    .add_modifier(Modifier::BOLD),
            )
        };

        let marker = if selected { "▸ " } else { "  " };
        let header_line = Line::from(vec![
            Span::styled(
                marker,
                Style::default()
                    .fg(Color::Rgb(125, 207, 255))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" {} ", m.icon),
                Style::default()
                    .fg(Color::Rgb(18, 20, 34))
                    .bg(icon_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" {} ", m.name),
                Style::default()
                    .fg(icon_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("v{display_version}"),
                Style::default().fg(Color::Rgb(140, 150, 195)),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(header_line),
            Rect::new(list_area.x, y, list_area.width, 1),
        );

        let btn_w = btn_label.chars().count() as u16;
        let uninstall_label = " ✕ Uninstall ";
        let uninstall_w = uninstall_label.chars().count() as u16;
        let mut right_edge = list_area.x + list_area.width;

        if installed && list_area.width > btn_w + uninstall_w + 8 {
            right_edge = right_edge.saturating_sub(uninstall_w);
            let un_rect = Rect::new(right_edge, y, uninstall_w, 1);
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    uninstall_label,
                    Style::default()
                        .fg(Color::Rgb(247, 118, 142))
                        .bg(Color::Rgb(42, 24, 34))
                        .add_modifier(Modifier::BOLD),
                ))),
                un_rect,
            );
            modal.uninstall_btn_rects.push((un_rect, idx));
            right_edge = right_edge.saturating_sub(1);
        }

        if list_area.width > btn_w + 6 {
            let btn_rect = Rect::new(right_edge.saturating_sub(btn_w), y, btn_w, 1);
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(btn_label, btn_style))),
                btn_rect,
            );
            modal.install_btn_rects.push((btn_rect, idx));
        }

        let summary_rect = Rect::new(
            list_area.x + 4,
            y + 1,
            list_area.width.saturating_sub(4),
            2,
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                m.summary,
                Style::default().fg(Color::Rgb(192, 202, 245)),
            )))
            .wrap(Wrap { trim: false }),
            summary_rect,
        );

        y += 4;
    }

    frame.render_widget(
        Paragraph::new(cosmic_divider_line(
            sections[5].width,
            tick_count.wrapping_add(24),
        )),
        sections[5],
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "↑/↓",
                Style::default()
                    .fg(Color::Rgb(125, 207, 255))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Select · ", Style::default().fg(Color::Rgb(140, 150, 195))),
            Span::styled(
                "Enter/i",
                Style::default()
                    .fg(Color::Rgb(125, 207, 255))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Install · ", Style::default().fg(Color::Rgb(140, 150, 195))),
            Span::styled(
                "d",
                Style::default()
                    .fg(Color::Rgb(247, 118, 142))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Uninstall · ", Style::default().fg(Color::Rgb(140, 150, 195))),
            Span::styled(
                "Esc",
                Style::default()
                    .fg(Color::Rgb(187, 154, 247))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Close", Style::default().fg(Color::Rgb(140, 150, 195))),
        ])),
        sections[6],
    );
}

/// Full-screen deep-space nebula, parallax stars, comet, and ringed planet install overlay.
pub fn render_gspace_installing_fullscreen(
    frame: &mut Frame,
    inst: &GSpaceInstallState,
    tick: usize,
) {
    let area = frame.area();
    frame.render_widget(Clear, area);

    let w = area.width as usize;
    let h = area.height as usize;

    // Shooting star state (randomized spawn + smooth motion per cycle)
    let comet = comet_state(tick, w, h, 88, 44);
    let comet_active = comet.is_some();
    let (comet_x, comet_y) = comet.unwrap_or((0, 0));

    // Optional ringed planet in upper-right when terminal has room
    let show_planet = w >= 68 && h >= 18;
    let planet_cx = (w as i32).saturating_sub(14);
    let planet_cy = 6i32;

    // 1. Deep-space nebula backdrop with organic 3-layer parallax starfield
    let mut bg_lines = Vec::with_capacity(h);
    for row in 0..h {
        let mut spans = Vec::with_capacity(w);
        for col in 0..w {
            let bg = nebula_bg(col, row, w, h, tick);

            // Check ringed planet layer
            if show_planet
                && let Some((ch, fg)) = planet_cell(col as i32 - planet_cx, row as i32 - planet_cy)
            {
                spans.push(Span::styled(ch.to_string(), Style::default().fg(fg).bg(bg)));
                continue;
            }

            // Check shooting star / comet layer
            if comet_active
                && let Some((ch, fg)) =
                    comet_cell(col as i32, row as i32, comet_x, comet_y)
            {
                spans.push(Span::styled(ch.to_string(), Style::default().fg(fg).bg(bg)));
                continue;
            }

            // Organic 3-layer parallax stars (far dust, mid twinkle, bright hero)
            let far_x = (col + tick / 8) as u64;
            let mid_x = (col + tick / 4) as u64;
            let near_x = (col + tick / 2) as u64;
            let y = row as u64;

            if space_hash(near_x, y.wrapping_add(901)) % 380 == 0 {
                let c = hero_star_color(col, row, tick);
                let ch = if (tick / 6 + col + row) % 3 == 0 {
                    '✦'
                } else {
                    '✧'
                };
                spans.push(Span::styled(
                    ch.to_string(),
                    Style::default().fg(c).bg(bg).add_modifier(Modifier::BOLD),
                ));
            } else if space_hash(mid_x, y.wrapping_add(419)) % 120 == 0 {
                let c = star_color(col, row, tick);
                let ch = match space_hash(mid_x, y.wrapping_add(73)) % 3 {
                    0 => "*",
                    1 => "+",
                    _ => "·",
                };
                spans.push(Span::styled(ch, Style::default().fg(c).bg(bg)));
            } else if space_hash(far_x, y.wrapping_add(17)) % 55 == 0 {
                let lum = 95 + (space_hash(far_x, y) % 75) as u8;
                let ch = if space_hash(far_x, y.wrapping_add(31)) % 2 == 0 {
                    "."
                } else {
                    "·"
                };
                spans.push(Span::styled(
                    ch,
                    Style::default()
                        .fg(Color::Rgb(lum, lum.saturating_add(8), lum.saturating_add(28)))
                        .bg(bg),
                ));
            } else {
                spans.push(Span::styled(" ", Style::default().bg(bg)));
            }
        }
        bg_lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(bg_lines), area);

    // 2. Centered orbital card on translucent-feeling deep indigo
    let card_bg = Color::Rgb(11, 13, 26);
    let card_w = area
        .width
        .saturating_sub(6)
        .clamp(38.min(area.width), 66.min(area.width));
    let card_h = if failed_msg_len_hint(&inst.stage) {
        15u16
    } else {
        13u16
    }
    .min(area.height.saturating_sub(2));
    let card_x = area.x + (area.width.saturating_sub(card_w)) / 2;
    let card_y = area.y + (area.height.saturating_sub(card_h)) / 2;
    let card = Rect::new(card_x, card_y, card_w, card_h);
    frame.render_widget(Clear, card);

    let (ar, ag, ab) = inst.accent_rgb;
    let accent = Color::Rgb(ar, ag, ab);
    let orbit = ["◜", "◠", "◝", "◞", "◡", "◟"];
    let orb = orbit[(tick / 2) % orbit.len()];

    let (active_step, is_done, failed_msg) = match &inst.stage {
        GSpaceInstallStage::Connecting => (0usize, false, None),
        GSpaceInstallStage::Downloading { .. } => (1usize, false, None),
        GSpaceInstallStage::Installing => (2usize, false, None),
        GSpaceInstallStage::EnablingMcp => (3usize, false, None),
        GSpaceInstallStage::Done { .. } => (4usize, true, None),
        GSpaceInstallStage::Failed(msg) => (99usize, false, Some(msg.as_str())),
    };

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(cosmic_divider_line(card_w, tick));

    // Orbiting title line
    let title_str = if is_done {
        format!("  ✓  {} {} installed  ", inst.icon, inst.module_name)
    } else if failed_msg.is_some() {
        format!("  ✗  {} {} failed  ", inst.icon, inst.module_name)
    } else {
        format!("  {orb}  {} Installing {}  {orb}  ", inst.icon, inst.module_name)
    };
    let title_pad = (card_w as usize).saturating_sub(title_str.chars().count()) / 2;
    let title_color = if is_done {
        Color::Rgb(115, 218, 202)
    } else if failed_msg.is_some() {
        Color::Rgb(247, 118, 142)
    } else {
        nebula_color(tick as f32 * 0.06)
    };
    lines.push(Line::from(vec![
        Span::styled(" ".repeat(title_pad), Style::default().bg(card_bg)),
        Span::styled(
            title_str,
            Style::default()
                .fg(title_color)
                .bg(card_bg)
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::from(Span::styled(
        " ".repeat(card_w as usize),
        Style::default().bg(card_bg),
    )));

    // Sweeping rainbow progress bar
    let bar_w = (card_w as usize).saturating_sub(8).max(16);
    let fill = match &inst.stage {
        GSpaceInstallStage::Connecting => bar_w / 5,
        GSpaceInstallStage::Downloading { .. } => (bar_w * 55) / 100,
        GSpaceInstallStage::Installing => (bar_w * 80) / 100,
        GSpaceInstallStage::EnablingMcp => (bar_w * 92) / 100,
        GSpaceInstallStage::Done { .. } => bar_w,
        GSpaceInstallStage::Failed(_) => bar_w / 3,
    };
    let mut bar_spans = vec![Span::styled("    ", Style::default().bg(card_bg))];
    for i in 0..bar_w {
        if failed_msg.is_some() {
            let c = if i < fill {
                Color::Rgb(247, 118, 142)
            } else {
                Color::Rgb(42, 46, 68)
            };
            bar_spans.push(Span::styled("━", Style::default().fg(c).bg(card_bg)));
        } else if i < fill || is_done {
            let phase = (i as f32 / bar_w as f32) + tick as f32 * 0.05;
            bar_spans.push(Span::styled(
                "━",
                Style::default().fg(nebula_color(phase)).bg(card_bg),
            ));
        } else {
            bar_spans.push(Span::styled(
                "─",
                Style::default().fg(Color::Rgb(50, 56, 82)).bg(card_bg),
            ));
        }
    }
    lines.push(Line::from(bar_spans));
    lines.push(Line::from(Span::styled(
        " ".repeat(card_w as usize),
        Style::default().bg(card_bg),
    )));

    // 4-step live checklist
    let download_detail = match &inst.stage {
        GSpaceInstallStage::Downloading {
            asset_name,
            size_bytes,
        } if *size_bytes > 0 => {
            format!(
                "Downloading {asset_name} ({:.1} MB)",
                *size_bytes as f64 / 1_048_576.0
            )
        }
        GSpaceInstallStage::Downloading { asset_name, .. } => format!("Downloading {asset_name}"),
        _ => format!("Downloading {}", inst.module_name),
    };
    let final_step_label = if inst.module_name == "g-hub" {
        "Creating Desktop shortcut"
    } else {
        "Enabling MCP server"
    };
    let steps = [
        ("◎", "Connecting to GitHub"),
        ("↓", download_detail.as_str()),
        ("◈", "Installing to g-space"),
        ("✦", final_step_label),
    ];
    for (idx, (icon, label)) in steps.iter().enumerate() {
        let (marker, color) = if is_done || (failed_msg.is_none() && idx < active_step) {
            ("✓", Color::Rgb(115, 218, 202))
        } else if failed_msg.is_none() && idx == active_step {
            (orb, accent)
        } else {
            ("·", Color::Rgb(95, 102, 138))
        };
        lines.push(Line::from(vec![
            Span::styled("    ", Style::default().bg(card_bg)),
            Span::styled(
                format!("{marker} {icon}  "),
                Style::default()
                    .fg(color)
                    .bg(card_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                (*label).to_string(),
                Style::default().fg(color).bg(card_bg),
            ),
        ]));
    }

    if let Some(err) = failed_msg {
        lines.push(Line::from(Span::styled(
            format!("    {err}"),
            Style::default().fg(Color::Rgb(247, 118, 142)).bg(card_bg),
        )));
    }

    lines.push(Line::from(Span::styled(
        " ".repeat(card_w as usize),
        Style::default().bg(card_bg),
    )));
    let footer = if is_done {
        "    Ready! Press Esc or Enter to continue"
    } else if failed_msg.is_some() {
        "    Press Esc or Enter to return"
    } else {
        "    Please wait · keeping UI smooth in background"
    };
    lines.push(Line::from(Span::styled(
        footer,
        Style::default().fg(Color::Rgb(140, 150, 195)).bg(card_bg),
    )));
    lines.push(cosmic_divider_line(card_w, tick.wrapping_add(18)));

    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(card_bg))
            .wrap(Wrap { trim: false }),
        card,
    );
}

/// Deterministic `splitmix64` hash so stars scatter organically with zero grid patterns.
pub(crate) fn space_hash(x: u64, y: u64) -> u64 {
    let mut z = x
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(y.wrapping_mul(0xBF58_476D_1CE4_E5B9));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Layered deep-space nebula cloud background color.
pub(crate) fn nebula_bg(col: usize, row: usize, w: usize, h: usize, tick: usize) -> Color {
    let nx = col as f32 / w.max(1) as f32;
    let ny = row as f32 / h.max(1) as f32;
    let t = tick as f32 * 0.015;

    let wave1 = ((nx * 4.2 + ny * 2.1 + t).sin() * 0.5 + 0.5).powf(2.2);
    let wave2 = ((nx * 2.8 - ny * 3.7 - t * 0.8 + 1.5).sin() * 0.5 + 0.5).powf(2.6);
    let wave3 = (((nx - 0.5) * 3.5).powi(2) + ((ny - 0.45) * 2.8).powi(2))
        .sqrt()
        .clamp(0.0, 1.0);
    let vignette = 1.0 - wave3 * 0.45;

    let r = (7.0 + wave1 * 24.0 + wave2 * 8.0) * vignette;
    let g = (8.0 + wave1 * 10.0 + wave2 * 22.0) * vignette;
    let b = (20.0 + wave1 * 34.0 + wave2 * 28.0) * vignette;
    Color::Rgb(r as u8, g as u8, b as u8)
}

pub(crate) fn hero_star_color(col: usize, row: usize, tick: usize) -> Color {
    const HERO: [(u8, u8, u8); 4] = [
        (225, 240, 255), // Crisp starlight white-blue
        (145, 220, 255), // Electric ice blue
        (255, 225, 165), // Warm golden star
        (220, 185, 255), // Soft violet giant
    ];
    let idx = (space_hash(col as u64, row as u64) as usize) % HERO.len();
    let (r, g, b) = HERO[idx];
    let pulse = ((tick as f32 * 0.25 + col as f32).sin() * 0.18 + 0.82).clamp(0.6, 1.0);
    Color::Rgb(
        (r as f32 * pulse) as u8,
        (g as f32 * pulse) as u8,
        (b as f32 * pulse) as u8,
    )
}

/// Computes a smooth, randomized-spawn shooting star `(head_x, head_y)` for `tick`.
pub(crate) fn comet_state(
    tick: usize,
    w: usize,
    h: usize,
    period: usize,
    active_ticks: usize,
) -> Option<(i32, i32)> {
    if period == 0 || w == 0 || h == 0 {
        return None;
    }
    let cycle_idx = tick / period;
    let phase = tick % period;
    if phase >= active_ticks {
        return None;
    }
    let hx = space_hash(cycle_idx as u64, 0xC0DE_57A7);
    let hy = space_hash(cycle_idx as u64, 0x9E37_79B9);
    let start_x = ((w as f32) * (0.38 + (hx % 68) as f32 / 100.0)) as f32;
    let start_y = ((hy % (h / 3).max(2) as u64) as f32).min(h.saturating_sub(4) as f32);
    // Smooth 1:1 diagonal glide — matches the exact angle of `╱` so tail segments connect end-to-end
    let speed = 0.85 + ((hx >> 8) % 5) as f32 * 0.08;
    let t = phase as f32;
    let step = (t * speed).round() as i32;
    Some((start_x.round() as i32 - step, start_y.round() as i32 + step))
}

pub(crate) fn comet_cell(col: i32, row: i32, head_x: i32, head_y: i32) -> Option<(char, Color)> {
    let dx = col - head_x;
    let dy = head_y - row;
    if dx == 0 && dy == 0 {
        return Some(('✦', Color::Rgb(255, 252, 236)));
    }
    // Exact 1:1 diagonal tail trailing up-right behind a comet gliding down-left
    if dx > 0 && dx <= 7 && dy == dx {
        let fade = (1.0 - (dx as f32 / 8.0)).clamp(0.0, 1.0);
        let ch = match dx {
            1..=3 => '╱',
            4..=5 => '·',
            _ => '.',
        };
        return Some((
            ch,
            Color::Rgb(
                (145.0 * fade + 60.0) as u8,
                (212.0 * fade + 38.0) as u8,
                (255.0 * fade) as u8,
            ),
        ));
    }
    None
}

/// Subtle shaded planet sphere rendered cleanly without rings.
pub(crate) fn planet_cell(dx: i32, dy: i32) -> Option<(char, Color)> {
    // Aspect-corrected planet coordinates (terminal cells are ~2x taller than wide)
    let sx = dx as f32 / 2.0;
    let sy = dy as f32;
    let dist = (sx * sx + sy * sy).sqrt();

    if dist <= 2.65 {
        // Soft directional shading from upper-left
        let light = (-sx * 0.48 - sy * 0.52 + 1.25).clamp(0.0, 2.3);
        let (ch, color) = if light > 1.45 {
            ('▓', Color::Rgb(125, 155, 225))
        } else if light > 0.72 {
            ('▒', Color::Rgb(82, 96, 168))
        } else {
            ('░', Color::Rgb(42, 46, 94))
        };
        return Some((ch, color));
    }

    None
}

fn failed_msg_len_hint(stage: &GSpaceInstallStage) -> bool {
    matches!(stage, GSpaceInstallStage::Failed(_))
}

/// Nebula RGB gradient palette sampled smoothly for the animated title & dividers.
pub(crate) fn nebula_color(phase: f32) -> Color {
    const STOPS: [(u8, u8, u8); 4] = [
        (125, 207, 255), // Electric cyan
        (187, 154, 247), // Cosmic violet
        (247, 118, 142), // Nebula pink
        (122, 162, 247), // Deep star blue
    ];
    let p = phase.rem_euclid(1.0) * STOPS.len() as f32;
    let idx = p.floor() as usize % STOPS.len();
    let next = (idx + 1) % STOPS.len();
    let frac = p - p.floor();
    let lerp = |a: u8, b: u8| -> u8 { (a as f32 + (b as f32 - a as f32) * frac).round() as u8 };
    let (r1, g1, b1) = STOPS[idx];
    let (r2, g2, b2) = STOPS[next];
    Color::Rgb(lerp(r1, r2), lerp(g1, g2), lerp(b1, b2))
}

fn cosmic_divider_line(width: u16, tick: usize) -> Line<'static> {
    let w = width as usize;
    let offset = tick as f32 * 0.03;
    let mut spans = Vec::with_capacity(w);
    for col in 0..w {
        let phase = (col as f32 / w.max(1) as f32) + offset;
        let c = nebula_color(phase);
        spans.push(Span::styled("─", Style::default().fg(c)));
    }
    Line::from(spans)
}

pub(crate) fn star_color(col: usize, row_seed: usize, tick: usize) -> Color {
    const PALETTE: [(u8, u8, u8); 6] = [
        (125, 207, 255), // Cyan star
        (187, 154, 247), // Lavender star
        (247, 118, 142), // Pink nebula speck
        (224, 175, 104), // Soft gold star
        (122, 162, 247), // Blue giant
        (205, 214, 244), // Bright white-blue
    ];
    let idx = (col.wrapping_mul(3) + row_seed.wrapping_mul(5) + tick / 4) % PALETTE.len();
    let (r, g, b) = PALETTE[idx];
    let twinkle = ((col.wrapping_mul(7) + tick.wrapping_mul(2) + row_seed * 11) % 10) as f32;
    let scale = if twinkle < 2.0 {
        1.0
    } else if twinkle < 6.0 {
        0.72
    } else {
        0.48
    };
    Color::Rgb(
        (r as f32 * scale) as u8,
        (g as f32 * scale) as u8,
        (b as f32 * scale) as u8,
    )
}

fn render_starfield_banner(width: usize, tick: usize) -> Vec<Line<'static>> {
    let w = width.max(20);
    let build_star_spans = |row_seed: usize, start: usize, end: usize| -> Vec<Span<'static>> {
        let mut spans = Vec::with_capacity(end.saturating_sub(start));
        for col in start..end {
            let bg = nebula_bg(col, row_seed, w, 4, tick);
            let hx = (col + tick / 5) as u64;
            let hy = row_seed as u64;
            if space_hash(hx, hy.wrapping_add(311)) % 34 == 0 {
                let ch = match space_hash(hx, hy.wrapping_add(97)) % 4 {
                    0 => '✦',
                    1 => '*',
                    2 => '·',
                    _ => '.',
                };
                spans.push(Span::styled(
                    ch.to_string(),
                    Style::default().fg(star_color(col, row_seed, tick)).bg(bg),
                ));
            } else {
                spans.push(Span::styled(" ", Style::default().bg(bg)));
            }
        }
        spans
    };

    let build_row = |row_seed: usize, center_text: Option<(&str, bool)>| -> Line<'static> {
        let Some((label, is_title)) = center_text else {
            return Line::from(build_star_spans(row_seed, 0, w));
        };
        let chars: Vec<char> = label.chars().collect();
        let label_len = chars.len();
        if label_len + 4 >= w {
            return Line::from(Span::styled(
                label.to_string(),
                Style::default()
                    .fg(nebula_color(tick as f32 * 0.04))
                    .add_modifier(Modifier::BOLD),
            ));
        }
        let start = (w - label_len) / 2;
        let mut spans = build_star_spans(row_seed, 0, start);
        let wave_offset = tick as f32 * 0.05;
        for (i, ch) in chars.iter().enumerate() {
            let bg = nebula_bg(start + i, row_seed, w, 4, tick);
            let phase = (i as f32 / label_len.max(1) as f32) * 0.85 + wave_offset;
            let style = if is_title {
                Style::default()
                    .fg(nebula_color(phase))
                    .bg(bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(nebula_color(phase + 0.35)).bg(bg)
            };
            spans.push(Span::styled(ch.to_string(), style));
        }
        spans.extend(build_star_spans(row_seed, start + label_len, w));
        Line::from(spans)
    };

    vec![
        build_row(1, None),
        build_row(2, Some(("  G - S P A C E  ", true))),
        build_row(3, Some(("  optional modules orbit  ", false))),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn buffer_text(term: &Terminal<TestBackend>) -> String {
        let buf = term.backend().buffer();
        let mut screen = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                screen.push_str(buf[(x, y)].symbol());
            }
            screen.push('\n');
        }
        screen
    }

    #[test]
    fn renders_gspace_modules_modal_with_install_button() {
        let mut term = Terminal::new(TestBackend::new(92, 24)).unwrap();
        let mut modal = GSpaceModalState::default();
        modal.open_modal();
        let paths = AppPaths::detect();
        let config = AppConfig::default();
        let theme = Theme::default();
        term.draw(|f| render_gspace_modal(f, &mut modal, &paths, &config, 3, &theme))
            .unwrap();
        let screen = buffer_text(&term);
        assert!(screen.contains("g-code-browser"));
        assert!(screen.contains("◎"));
        assert!(screen.contains("Lets the agent open websites"));
        assert!(screen.contains("Install"));
        assert!(!screen.contains("Downloaded from Git"));
        assert!(!modal.install_btn_rects.is_empty());
    }

    #[test]
    fn renders_fullscreen_installing_animation() {
        let mut term = Terminal::new(TestBackend::new(92, 26)).unwrap();
        let mut modal = GSpaceModalState::default();
        modal.open_modal();
        modal.begin_install(0, 0);
        let paths = AppPaths::detect();
        let config = AppConfig::default();
        let theme = Theme::default();
        term.draw(|f| render_gspace_modal(f, &mut modal, &paths, &config, 5, &theme))
            .unwrap();
        let screen = buffer_text(&term);
        assert!(screen.contains("Installing g-code-browser"));
        assert!(screen.contains("Connecting to GitHub"));
        assert!(screen.contains("Enabling MCP server"));
    }

    #[test]
    fn renders_fullscreen_error_state_with_message() {
        let mut term = Terminal::new(TestBackend::new(92, 26)).unwrap();
        let mut modal = GSpaceModalState::default();
        modal.open_modal();
        modal.begin_install(0, 0);
        if let Some(inst) = modal.installing.as_mut() {
            inst.stage = GSpaceInstallStage::Failed("GitHub API rate limit reached.".into());
        }
        let paths = AppPaths::detect();
        let config = AppConfig::default();
        let theme = Theme::default();
        term.draw(|f| render_gspace_modal(f, &mut modal, &paths, &config, 5, &theme))
            .unwrap();
        let screen = buffer_text(&term);
        assert!(screen.contains("failed"));
        assert!(screen.contains("rate limit"));
    }
}
