//! Reusable TUI component library, shared UTF-8 text input, theme tokens, and modal primitives.

use crossterm::event::KeyCode;
use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Centralized color and typography tokens shared across all TUI views.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub accent: Color,
    pub accent_soft: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub text: Color,
    pub text_dim: Color,
    pub muted: Color,
    pub badge_fg: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            accent: Color::Cyan,
            accent_soft: Color::LightCyan,
            success: Color::Green,
            warning: Color::Yellow,
            error: Color::Red,
            text: Color::White,
            text_dim: Color::Gray,
            muted: Color::DarkGray,
            badge_fg: Color::Black,
        }
    }
}

impl Theme {
    /// Stealth magenta/charcoal palette used when Secret Mode (`--secret` / `/secret`) is active.
    pub fn secret() -> Self {
        Self {
            accent: Color::Magenta,
            accent_soft: Color::LightMagenta,
            success: Color::LightCyan,
            warning: Color::LightYellow,
            error: Color::Red,
            text: Color::White,
            text_dim: Color::Gray,
            muted: Color::DarkGray,
            badge_fg: Color::Black,
        }
    }

    /// Returns either the default theme or stealth [`Theme::secret`].
    pub fn for_mode(secret_mode: bool) -> Self {
        if secret_mode {
            Self::secret()
        } else {
            Self::default()
        }
    }

    pub fn pill_active(&self) -> Style {
        Style::default()
            .fg(self.badge_fg)
            .bg(self.accent)
            .add_modifier(Modifier::BOLD)
    }

    pub fn pill_success(&self) -> Style {
        Style::default()
            .fg(self.badge_fg)
            .bg(self.success)
            .add_modifier(Modifier::BOLD)
    }

    pub fn pill_warning(&self) -> Style {
        Style::default()
            .fg(self.badge_fg)
            .bg(self.warning)
            .add_modifier(Modifier::BOLD)
    }

    pub fn pill_inactive(&self) -> Style {
        Style::default().fg(self.text_dim)
    }

    pub fn title_bold(&self, color: Color) -> Style {
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    }
}

/// Reusable UTF-8-safe single-line text buffer and cursor used by composer and search boxes.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TextInput {
    pub text: String,
    pub cursor: usize,
}

impl TextInput {
    /// Replaces buffer contents and places the cursor at the end.
    pub fn set(&mut self, value: impl Into<String>) {
        self.text = value.into();
        self.cursor = self.text.chars().count();
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }

    pub fn insert_char(&mut self, ch: char) {
        let byte_idx = byte_index_for_char(&self.text, self.cursor);
        self.text.insert(byte_idx, ch);
        self.cursor += 1;
    }

    /// Inserts a multi-character UTF-8 string (e.g. emojis or pasted text) at the cursor.
    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let byte_idx = byte_index_for_char(&self.text, self.cursor);
        self.text.insert_str(byte_idx, s);
        self.cursor += s.chars().count();
    }

    pub fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        let byte_idx = byte_index_for_char(&self.text, self.cursor);
        self.text.remove(byte_idx);
        true
    }

    pub fn delete(&mut self) -> bool {
        let len = self.len_chars();
        if self.cursor >= len {
            return false;
        }
        let byte_idx = byte_index_for_char(&self.text, self.cursor);
        self.text.remove(byte_idx);
        true
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.len_chars() {
            self.cursor += 1;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.len_chars();
    }

    /// Sets cursor based on a horizontal click relative to visible text start and `h_scroll_cols`.
    pub fn set_cursor_from_click(&mut self, area_x: u16, click_x: u16, h_scroll_cols: usize) {
        let target_col = h_scroll_cols + click_x.saturating_sub(area_x) as usize;
        let mut col = 0usize;
        let mut idx = 0usize;
        for ch in self.text.chars() {
            let cw = char_display_width(ch);
            if col >= target_col {
                break;
            }
            col += cw;
            idx += 1;
        }
        self.cursor = idx.min(self.len_chars());
    }

    /// Computes `(h_scroll_cols, visible_text, visible_cols, cursor_col)` fitted to `max_cols`.
    pub fn visible_window(&self, max_cols: usize) -> (usize, String, usize, usize) {
        let max_cols = max_cols.max(1);
        let cursor_idx = self.cursor.min(self.len_chars());
        let cursor_col: usize = self
            .text
            .chars()
            .take(cursor_idx)
            .map(char_display_width)
            .sum();

        let target_scroll = cursor_col.saturating_sub(max_cols.saturating_sub(1));
        let mut skipped_cols = 0usize;
        let mut start_byte = self.text.len();
        for (bidx, ch) in self.text.char_indices() {
            if skipped_cols >= target_scroll {
                start_byte = bidx;
                break;
            }
            skipped_cols += char_display_width(ch);
        }
        if target_scroll == 0 {
            start_byte = 0;
            skipped_cols = 0;
        }

        let mut visible = String::new();
        let mut visible_cols = 0usize;
        for ch in self.text[start_byte..].chars() {
            let cw = char_display_width(ch);
            if visible_cols > 0 && visible_cols + cw > max_cols {
                break;
            }
            visible.push(ch);
            visible_cols += cw;
        }

        (skipped_cols, visible, visible_cols, cursor_col)
    }

    /// Handles common single-line editing keys; returns `true` if text was modified.
    pub fn handle_edit_key(&mut self, code: KeyCode, ctrl: bool) -> bool {
        match code {
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left => {
                self.move_left();
                false
            }
            KeyCode::Right => {
                self.move_right();
                false
            }
            KeyCode::Home => {
                self.move_home();
                false
            }
            KeyCode::End => {
                self.move_end();
                false
            }
            KeyCode::Char(ch) if !ctrl => {
                self.insert_char(ch);
                true
            }
            _ => false,
        }
    }
}

fn byte_index_for_char(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(byte_idx, _)| byte_idx)
        .unwrap_or(s.len())
}

/// Terminal display width of a single Unicode scalar value.
pub fn char_display_width(ch: char) -> usize {
    ch.width().unwrap_or(0)
}

/// Terminal display width of a UTF-8 string (accounts for 2-column emojis).
pub fn str_display_width(s: &str) -> usize {
    s.width()
}

/// Creates a rounded `Block` with optional styled title and horizontal padding.
pub fn rounded_panel<'a>(
    title: Option<(&'a str, Color)>,
    border_color: Color,
    pad_x: u16,
) -> Block<'a> {
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .padding(Padding::horizontal(pad_x));

    if let Some((text, color)) = title {
        block = block.title(Span::styled(
            text,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
    }
    block
}

/// Clears, frames, and returns the inner `Rect` of a centered rounded modal overlay.
pub fn render_modal_shell(
    frame: &mut Frame,
    title: &str,
    pct_w: u16,
    pct_h: u16,
    min_w: u16,
    max_w: u16,
    min_h: u16,
    max_h: u16,
    theme: &Theme,
    modal_hitbox: &mut Option<Rect>,
) -> Rect {
    let area = centered_rect(frame.area(), pct_w, pct_h, min_w, max_w, min_h, max_h);
    *modal_hitbox = Some(area);
    frame.render_widget(Clear, area);

    let outer = rounded_panel(Some((title, theme.accent)), theme.accent, 1);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    inner
}

/// Renders a crisp full-width muted horizontal rule.
pub fn divider_line(width: u16, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        "─".repeat(width as usize),
        Style::default().fg(theme.muted),
    ))
}

/// Builds a horizontal strip of clickable controls and records their exact [`Rect`] hitboxes.
pub fn action_strip(
    items: &[(&str, &'static str)],
    start_x: u16,
    y: u16,
    sep: &str,
    theme: &Theme,
    hitboxes: &mut Vec<(Rect, &'static str)>,
) -> Line<'static> {
    let mut spans = Vec::new();
    let mut x = start_x;
    let sep_w = sep.chars().count() as u16;

    for (idx, &(label, action)) in items.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(
                sep.to_string(),
                Style::default().fg(theme.muted),
            ));
            x += sep_w;
        }
        let w = label.chars().count() as u16;
        hitboxes.push((Rect::new(x, y, w, 1), action));
        spans.push(Span::styled(
            label.to_string(),
            Style::default().fg(theme.text_dim),
        ));
        x += w;
    }

    Line::from(spans)
}

/// Builds a horizontal tab selector strip (`"Provider: " [tab1] [tab2]`) and records exact tab [`Rect`]s.
pub fn tab_strip(
    prefix: &str,
    tabs: &[String],
    active_idx: usize,
    start_x: u16,
    y: u16,
    theme: &Theme,
    hitboxes: &mut Vec<(Rect, String)>,
) -> (Vec<Span<'static>>, u16) {
    let mut spans = vec![Span::styled(
        prefix.to_string(),
        Style::default().fg(theme.muted),
    )];
    let mut x = start_x + prefix.chars().count() as u16;

    for (idx, name) in tabs.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw(" "));
            x += 1;
        }
        let label = format!(" {name} ");
        let w = label.chars().count() as u16;
        hitboxes.push((Rect::new(x, y, w, 1), name.clone()));
        x += w;

        let style = if idx == active_idx {
            theme.pill_active()
        } else {
            theme.pill_inactive()
        };
        spans.push(Span::styled(label, style));
    }

    (spans, x)
}

/// Renders the minimal bottom bar (`[☰ Options · Ctrl+H]`, plus `[Cancel Esc]` when streaming).
pub fn render_options_footer(
    frame: &mut Frame,
    area: Rect,
    is_streaming: bool,
    theme: &Theme,
    footer_hitboxes: &mut Vec<(Rect, &'static str)>,
) {
    let items: &[(&str, &str)] = if is_streaming {
        &[
            ("[Cancel Esc]", "cancel"),
            ("[☰ Options · Ctrl+H]", "/help"),
        ]
    } else {
        &[("[☰ Options · Ctrl+H]", "/help")]
    };
    let line = action_strip(items, area.x, area.y, "  ·  ", theme, footer_hitboxes);
    frame.render_widget(Paragraph::new(line), area);
}

/// Computes a centered rectangle using percentage dimensions clamped cleanly to terminal bounds.
pub fn centered_rect(
    area: Rect,
    pct_w: u16,
    pct_h: u16,
    min_w: u16,
    max_w: u16,
    min_h: u16,
    max_h: u16,
) -> Rect {
    let w = (area.width * pct_w / 100).clamp(min_w.min(area.width), max_w.min(area.width).max(1));
    let h =
        (area.height * pct_h / 100).clamp(min_h.min(area.height), max_h.min(area.height).max(1));
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

/// Renders centered lines inside `area` (shared by splash screen and empty-chat hero).
pub fn centered_paragraph(lines: Vec<Line<'static>>) -> Paragraph<'static> {
    Paragraph::new(lines).alignment(Alignment::Center)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_input_supports_utf8_editing_and_click_positioning() {
        let mut input = TextInput::default();
        for ch in ['h', 'i', ' ', '🦀'] {
            input.insert_char(ch);
        }
        assert_eq!(input.text, "hi 🦀");
        assert_eq!(input.cursor, 4);

        input.move_left();
        input.insert_char('!');
        assert_eq!(input.text, "hi !🦀");

        input.backspace();
        assert_eq!(input.text, "hi 🦀");

        input.move_home();
        input.delete();
        assert_eq!(input.text, "i 🦀");

        input.set_cursor_from_click(5, 7, 0);
        assert_eq!(input.cursor, 2);

        // Wide emoji occupies 2 terminal columns cleanly.
        input.clear();
        input.insert_str("hi 🚀!");
        assert_eq!(input.text, "hi 🚀!");
        let (_, vis, cols, cur_col) = input.visible_window(20);
        assert_eq!(vis, "hi 🚀!");
        assert_eq!(cols, 6);
        assert_eq!(cur_col, 6);
        input.set_cursor_from_click(0, 5, 0);
        assert_eq!(input.cursor, 4);
    }

    #[test]
    fn action_strip_computes_exact_non_overlapping_hitboxes() {
        let theme = Theme::default();
        let mut hitboxes = Vec::new();
        let _line = action_strip(
            &[("[Models]", "/model"), ("[Clear]", "/clear")],
            1,
            24,
            " · ",
            &theme,
            &mut hitboxes,
        );

        assert_eq!(hitboxes.len(), 2);
        assert_eq!(hitboxes[0], (Rect::new(1, 24, 8, 1), "/model"));
        assert_eq!(hitboxes[1], (Rect::new(12, 24, 7, 1), "/clear"));
    }

    #[test]
    fn tab_strip_computes_exact_tab_hitboxes() {
        let theme = Theme::default();
        let mut hitboxes = Vec::new();
        let tabs = vec!["nvidia".to_string(), "openrouter".to_string()];
        let (_, end_x) = tab_strip("Provider: ", &tabs, 0, 5, 3, &theme, &mut hitboxes);

        assert_eq!(hitboxes.len(), 2);
        assert_eq!(hitboxes[0], (Rect::new(15, 3, 8, 1), "nvidia".into()));
        assert_eq!(hitboxes[1], (Rect::new(24, 3, 12, 1), "openrouter".into()));
        assert_eq!(end_x, 36);
    }
}
