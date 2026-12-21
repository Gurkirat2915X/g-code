//! Opening `G-CODE` splash animation (skippable on any keypress).

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

/// Six-row aligned Unicode banner for `G-CODE`.
pub const LOGO_LINES: [&str; 6] = [
    " ██████╗         ██████╗  ██████╗ ██████╗ ███████╗",
    "██╔════╝        ██╔════╝ ██╔═══██╗██╔══██╗██╔════╝",
    "██║  ███╗ █████╗██║      ██║   ██║██║  ██║█████╗  ",
    "██║   ██║ ╚════╝██║      ██║   ██║██║  ██║██╔══╝  ",
    "╚██████╔╝       ╚██████╗ ╚██████╔╝██████╔╝███████╗",
    " ╚═════╝         ╚═════╝  ╚═════╝ ╚═════╝ ╚══════╝",
];

const SUBTITLE: &str = "lightweight agent harness";
const TOTAL_FRAMES: usize = 30;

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

    /// Renders the centered `G-CODE` sweep reveal and subtitle animation.
    pub fn render(&self, frame: &mut Frame) {
        let area = frame.area();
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
            lines.push(render_sweep_row(row, row_idx, sweep_progress));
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
                .fg(Color::Rgb(154, 165, 206))
                .add_modifier(Modifier::BOLD),
        )));

        if self.frame >= 20 {
            lines.push(Line::from(Span::styled(
                self.profile_label.clone(),
                Style::default().fg(Color::Rgb(86, 95, 137)),
            )));
        } else {
            lines.push(Line::default());
        }

        render_centered(frame, content_area, lines);
        render_skip_hint(frame, area);
    }
}

fn render_sweep_row(row: &str, row_idx: usize, sweep_col: usize) -> Line<'static> {
    let mut spans = Vec::new();
    let base_color = if row_idx < 2 {
        Color::Rgb(122, 162, 247) // #7aa2f7 cornflower blue
    } else if row_idx < 4 {
        Color::Rgb(125, 207, 255) // #7dcfff sky cyan
    } else {
        Color::Rgb(154, 165, 206) // #9aa5ce soft slate
    };

    for (col, ch) in row.chars().enumerate() {
        if col > sweep_col {
            spans.push(Span::raw(" "));
        } else if sweep_col.saturating_sub(col) <= 2 && sweep_col < row.chars().count() {
            spans.push(Span::styled(
                ch.to_string(),
                Style::default()
                    .fg(Color::Rgb(224, 232, 255))
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled(
                ch.to_string(),
                Style::default().fg(base_color).add_modifier(Modifier::BOLD),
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
        Style::default().fg(Color::Rgb(86, 95, 137)),
    )))
    .alignment(Alignment::Center);
    frame.render_widget(hint, hint_area);
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
