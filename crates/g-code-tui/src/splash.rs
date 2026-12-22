//! Opening deep-space `G-CODE` splash animation (skippable on any keypress).

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::gspace_ui::{
    comet_cell, hero_star_color, nebula_bg, nebula_color, planet_cell, space_hash, star_color,
};

/// Six-row aligned Unicode banner for `G-CODE`.
pub const LOGO_LINES: [&str; 6] = [
    " ██████╗         ██████╗  ██████╗ ██████╗ ███████╗",
    "██╔════╝        ██╔════╝ ██╔═══██╗██╔══██╗██╔════╝",
    "██║  ███╗ █████╗██║      ██║   ██║██║  ██║█████╗  ",
    "██║   ██║ ╚════╝██║      ██║   ██║██║  ██║██╔══╝  ",
    "╚██████╔╝       ╚██████╗ ╚██████╔╝██████╔╝███████╗",
    " ╚═════╝         ╚═════╝  ╚═════╝ ╚═════╝ ╚══════╝",
];

const SUBTITLE: &str = "lightweight rust-based coding harness";
/// 100 frames × 30 ms = 3.0 seconds (fast reveal, then holds & shimmers; skippable on any key).
const TOTAL_FRAMES: usize = 100;

/// Drives the opening reveal animation before the chat workspace appears.
#[derive(Debug, Clone)]
pub struct SplashState {
    frame: usize,
    done: bool,
    profile_label: String,
}

impl SplashState {
    /// Creates a new splash animation for the active `profile:model` label.
    pub fn new(profile: &str, model: &str) -> Self {
        Self {
            frame: 0,
            done: false,
            profile_label: format!("v{} · {profile}:{model}", env!("CARGO_PKG_VERSION")),
        }
    }

    /// Advances the animation by one tick (~30 ms).
    pub fn tick(&mut self) {
        if self.done {
            return;
        }
        self.frame += 1;
        if self.frame >= TOTAL_FRAMES {
            self.done = true;
        }
    }

    /// Immediately finishes the splash animation (e.g. when the user presses any key).
    pub fn skip(&mut self) {
        self.done = true;
    }

    /// Returns `true` once the animation completed or was skipped.
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Renders the deep-space nebula backdrop, planet, and `G-CODE` nebula sweep reveal.
    pub fn render(&self, frame: &mut Frame) {
        let area = frame.area();
        render_space_backdrop(frame, area, self.frame);

        let vertical = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(10),
            Constraint::Fill(1),
        ])
        .split(area);

        let content_area = vertical[1];
        let mut lines: Vec<Line<'static>> = Vec::with_capacity(9);

        let logo_chars = LOGO_LINES[0].chars().count();
        let sweep_progress = (self.frame.min(18) * logo_chars) / 18;

        for (row_idx, row) in LOGO_LINES.iter().enumerate() {
            lines.push(render_sweep_row(row, row_idx, sweep_progress, self.frame));
        }

        lines.push(Line::default());

        let subtitle_chars = SUBTITLE.chars().count();
        let typed_len = if self.frame < 10 {
            0
        } else {
            ((self.frame - 10).min(14) * subtitle_chars) / 14
        };
        let visible_subtitle: String = SUBTITLE.chars().take(typed_len).collect();
        lines.push(Line::from(Span::styled(
            visible_subtitle,
            Style::default()
                .fg(Color::Rgb(165, 195, 245))
                .add_modifier(Modifier::BOLD),
        )));

        if self.frame >= 20 {
            lines.push(Line::from(Span::styled(
                self.profile_label.clone(),
                Style::default().fg(Color::Rgb(118, 128, 180)),
            )));
        } else {
            lines.push(Line::default());
        }

        render_centered(frame, content_area, lines);
        render_skip_hint(frame, area);
    }
}

fn render_space_backdrop(frame: &mut Frame, area: Rect, tick: usize) {
    let w = area.width as usize;
    let h = area.height as usize;
    let show_planet = w >= 64 && h >= 16;
    let planet_cx = (w as i32).saturating_sub(14);
    let planet_cy = 6i32;

    // Periodic shooting star visible right away during the 3s boot splash
    let comet_cycle = tick % 55;
    let comet_active = comet_cycle < 34;
    let comet_x = (w as i32) - (comet_cycle as i32 * 3) + 6;
    let comet_y = 2 + (comet_cycle as i32 / 2);

    let mut lines = Vec::with_capacity(h);
    for row in 0..h {
        let mut spans = Vec::with_capacity(w / 3 + 4);
        let mut run_bg: Option<Color> = None;
        let mut run_len = 0usize;
        for col in 0..w {
            let bg = nebula_bg(col, row, w, h, tick);
            let flush = |spans: &mut Vec<Span<'static>>,
                         run_bg: &mut Option<Color>,
                         run_len: &mut usize| {
                if let Some(c) = run_bg.take()
                    && *run_len > 0
                {
                    spans.push(Span::styled(" ".repeat(*run_len), Style::default().bg(c)));
                    *run_len = 0;
                }
            };
            if show_planet
                && let Some((ch, fg)) = planet_cell(col as i32 - planet_cx, row as i32 - planet_cy)
            {
                flush(&mut spans, &mut run_bg, &mut run_len);
                spans.push(Span::styled(ch.to_string(), Style::default().fg(fg).bg(bg)));
                continue;
            }
            if comet_active
                && let Some((ch, fg)) = comet_cell(col as i32, row as i32, comet_x, comet_y)
            {
                flush(&mut spans, &mut run_bg, &mut run_len);
                spans.push(Span::styled(ch.to_string(), Style::default().fg(fg).bg(bg)));
                continue;
            }
            let far_x = (col + tick / 6) as u64;
            let mid_x = (col + tick / 3) as u64;
            let y = row as u64;
            if space_hash(mid_x, y.wrapping_add(709)) % 340 == 0 {
                flush(&mut spans, &mut run_bg, &mut run_len);
                let c = hero_star_color(col, row, tick);
                let ch = if (tick / 5 + col + row) % 2 == 0 {
                    '✦'
                } else {
                    '✧'
                };
                spans.push(Span::styled(
                    ch.to_string(),
                    Style::default().fg(c).bg(bg).add_modifier(Modifier::BOLD),
                ));
            } else if space_hash(mid_x, y.wrapping_add(313)) % 130 == 0 {
                flush(&mut spans, &mut run_bg, &mut run_len);
                let c = star_color(col, row, tick);
                let ch = if space_hash(mid_x, y.wrapping_add(19)) % 2 == 0 {
                    '*'
                } else {
                    '+'
                };
                spans.push(Span::styled(ch.to_string(), Style::default().fg(c).bg(bg)));
            } else if space_hash(far_x, y.wrapping_add(41)) % 60 == 0 {
                flush(&mut spans, &mut run_bg, &mut run_len);
                let lum = 92 + (space_hash(far_x, y) % 70) as u8;
                spans.push(Span::styled(
                    "·",
                    Style::default()
                        .fg(Color::Rgb(lum, lum.saturating_add(8), lum.saturating_add(28)))
                        .bg(bg),
                ));
            } else if run_bg == Some(bg) {
                run_len += 1;
            } else {
                flush(&mut spans, &mut run_bg, &mut run_len);
                run_bg = Some(bg);
                run_len = 1;
            }
        }
        if let Some(c) = run_bg
            && run_len > 0
        {
            spans.push(Span::styled(" ".repeat(run_len), Style::default().bg(c)));
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_sweep_row(row: &str, row_idx: usize, sweep_col: usize, tick: usize) -> Line<'static> {
    let mut spans = Vec::new();
    let total = row.chars().count().max(1);
    for (col, ch) in row.chars().enumerate() {
        if col > sweep_col || ch == ' ' {
            spans.push(Span::raw(" "));
        } else if sweep_col.saturating_sub(col) <= 2 && sweep_col < total {
            spans.push(Span::styled(
                ch.to_string(),
                Style::default()
                    .fg(Color::Rgb(240, 246, 255))
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            let phase = (col as f32 / total as f32) * 0.8 + row_idx as f32 * 0.08 + tick as f32 * 0.03;
            spans.push(Span::styled(
                ch.to_string(),
                Style::default()
                    .fg(nebula_color(phase))
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }

    Line::from(spans)
}

fn render_centered(frame: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    let widget = Paragraph::new(lines).alignment(Alignment::Center);
    frame.render_widget(widget, area);
}

fn render_skip_hint(frame: &mut Frame, area: Rect) {
    if area.height < 14 {
        return;
    }
    let hint_area = Rect::new(area.x, area.y + area.height - 2, area.width, 1);
    let hint = Paragraph::new(Line::from(Span::styled(
        "press any key to skip",
        Style::default().fg(Color::Rgb(110, 120, 170)),
    )))
    .alignment(Alignment::Center);
    frame.render_widget(hint, hint_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn splash_completes_within_expected_ticks_and_supports_skip() {
        let mut splash = SplashState::new("nvidia", "nemotron");
        assert!(!splash.is_done());

        for _ in 0..TOTAL_FRAMES {
            splash.tick();
        }
        assert!(splash.is_done());

        let mut skipped = SplashState::new("openrouter", "free");
        skipped.tick();
        assert!(!skipped.is_done());
        skipped.skip();
        assert!(skipped.is_done());
    }

    #[test]
    fn splash_renders_space_backdrop_cleanly() {
        let mut term = Terminal::new(TestBackend::new(92, 24)).unwrap();
        let mut splash = SplashState::new("nvidia", "nemotron");
        for _ in 0..22 {
            splash.tick();
        }
        term.draw(|f| splash.render(f)).unwrap();
    }
}
