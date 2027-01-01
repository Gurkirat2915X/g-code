//! Reusable TUI component library, shared UTF-8 text input, theme tokens, and modal primitives.

use crossterm::event::{KeyCode, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Centralized 24-bit color and typography tokens shared across all TUI views.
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
    pub surface: Color,
    pub diff_add_bg: Color,
    pub diff_del_bg: Color,
    pub badge_fg: Color,
}

impl Default for Theme {
    /// Deep-space midnight indigo palette with starlight text & nebula accents.
    fn default() -> Self {
        Self {
            accent: Color::Rgb(187, 154, 247),      // #bb9af7 cosmic violet
            accent_soft: Color::Rgb(125, 207, 255), // #7dcfff electric star cyan
            success: Color::Rgb(115, 218, 202),     // #73daca aurora teal
            warning: Color::Rgb(224, 175, 104),     // #e0af68 warm solar gold
            error: Color::Rgb(247, 118, 142),       // #f7768e nebula rose
            text: Color::Rgb(210, 218, 248),        // #d2daf8 starlight white-blue
            text_dim: Color::Rgb(162, 172, 212),    // #a2acd4 soft dusk slate
            muted: Color::Rgb(78, 88, 134),         // #4e5886 deep indigo dust
            surface: Color::Rgb(14, 17, 32),        // #0e1120 deep-space midnight
            diff_add_bg: Color::Rgb(20, 42, 38),    // #142a26 aurora green tint
            diff_del_bg: Color::Rgb(46, 24, 38),    // #2e1826 nebula rose tint
            badge_fg: Color::Rgb(11, 13, 24),       // #0b0d18 void obsidian
        }
    }
}

impl Theme {
    /// Stealth Plum / Catppuccin Mocha palette used when Secret Mode (`--secret` / `/secret`) is active.
    pub fn secret() -> Self {
        Self {
            accent: Color::Rgb(203, 166, 247),      // #cba6f7 mauve
            accent_soft: Color::Rgb(245, 194, 231), // #f5c2e7 soft pink
            success: Color::Rgb(148, 226, 213),     // #94e2d5 teal
            warning: Color::Rgb(249, 226, 175),     // #f9e2af peach gold
            error: Color::Rgb(243, 139, 168),       // #f38ba8 rose red
            text: Color::Rgb(205, 214, 244),        // #cdd6f4 soft text
            text_dim: Color::Rgb(166, 173, 200),    // #a6adc8 subtext
            muted: Color::Rgb(108, 112, 134),       // #6c7086 overlay
            surface: Color::Rgb(36, 27, 47),        // #241b2f plum surface
            diff_add_bg: Color::Rgb(26, 45, 43),    // #1a2d2b teal tint
            diff_del_bg: Color::Rgb(52, 29, 41),    // #341d29 rose tint
            badge_fg: Color::Rgb(24, 24, 37),       // #181825 crust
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

    pub fn pill_error(&self) -> Style {
        Style::default()
            .fg(self.badge_fg)
            .bg(self.error)
            .add_modifier(Modifier::BOLD)
    }

    pub fn pill_inactive(&self) -> Style {
        Style::default().fg(self.text_dim)
    }

    pub fn title_bold(&self, color: Color) -> Style {
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    }
}

/// Reusable UTF-8-safe single-line text buffer, cursor, and selection used by composer and search boxes.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TextInput {
    pub text: String,
    pub cursor: usize,
    pub selection_anchor: Option<usize>,
}

impl TextInput {
    /// Replaces buffer contents and places the cursor at the end.
    pub fn set(&mut self, value: impl Into<String>) {
        self.text = value.into();
        self.cursor = self.text.chars().count();
        self.selection_anchor = None;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.selection_anchor = None;
    }

    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }

    /// Returns ordered `(start_char, end_char)` if text is actively selected.
    pub fn selected_range(&self) -> Option<(usize, usize)> {
        let anchor = self.selection_anchor?;
        let len = self.len_chars();
        let a = anchor.min(len);
        let b = self.cursor.min(len);
        if a == b {
            None
        } else if a < b {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }

    /// Returns the currently selected slice if any text is highlighted.
    pub fn selected_text(&self) -> Option<&str> {
        let (start, end) = self.selected_range()?;
        let start_b = byte_index_for_char(&self.text, start);
        let end_b = byte_index_for_char(&self.text, end);
        Some(&self.text[start_b..end_b])
    }

    pub fn clear_selection(&mut self) {
        self.selection_anchor = None;
    }

    pub fn select_all(&mut self) {
        let len = self.len_chars();
        if len > 0 {
            self.selection_anchor = Some(0);
            self.cursor = len;
        }
    }

    /// Deletes the active selection and positions the cursor at its start.
    pub fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selected_range() else {
            self.selection_anchor = None;
            return false;
        };
        let start_b = byte_index_for_char(&self.text, start);
        let end_b = byte_index_for_char(&self.text, end);
        self.text.drain(start_b..end_b);
        self.cursor = start;
        self.selection_anchor = None;
        true
    }

    pub fn insert_char(&mut self, ch: char) {
        self.delete_selection();
        let byte_idx = byte_index_for_char(&self.text, self.cursor);
        self.text.insert(byte_idx, ch);
        self.cursor += 1;
    }

    /// Inserts a multi-character UTF-8 string (e.g. emojis or pasted text) at the cursor.
    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.delete_selection();
        let byte_idx = byte_index_for_char(&self.text, self.cursor);
        self.text.insert_str(byte_idx, s);
        self.cursor += s.chars().count();
    }

    pub fn backspace(&mut self) -> bool {
        if self.delete_selection() {
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        let byte_idx = byte_index_for_char(&self.text, self.cursor);
        self.text.remove(byte_idx);
        true
    }

    pub fn delete(&mut self) -> bool {
        if self.delete_selection() {
            return true;
        }
        let len = self.len_chars();
        if self.cursor >= len {
            return false;
        }
        let byte_idx = byte_index_for_char(&self.text, self.cursor);
        self.text.remove(byte_idx);
        true
    }

    pub fn move_left(&mut self) {
        if let Some((start, _)) = self.selected_range() {
            self.cursor = start;
            self.selection_anchor = None;
        } else {
            self.cursor = self.cursor.saturating_sub(1);
        }
    }

    pub fn move_right(&mut self) {
        if let Some((_, end)) = self.selected_range() {
            self.cursor = end;
            self.selection_anchor = None;
        } else if self.cursor < self.len_chars() {
            self.cursor += 1;
        }
    }

    pub fn move_home(&mut self) {
        self.selection_anchor = None;
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.selection_anchor = None;
        self.cursor = self.len_chars();
    }

    pub fn move_to(&mut self, target: usize, extend_selection: bool) {
        let clamped = target.min(self.len_chars());
        if extend_selection {
            self.selection_anchor.get_or_insert(self.cursor);
        } else {
            self.selection_anchor = None;
        }
        self.cursor = clamped;
    }

    fn prev_word_boundary(&self) -> usize {
        if self.cursor == 0 {
            return 0;
        }
        let chars: Vec<char> = self.text.chars().take(self.cursor).collect();
        let mut idx = chars.len();
        while idx > 0 && chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        while idx > 0 && is_word_char(chars[idx - 1]) {
            idx -= 1;
        }
        if idx == chars.len() && idx > 0 {
            idx -= 1;
        }
        idx
    }

    fn next_word_boundary(&self) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut idx = self.cursor.min(chars.len());
        while idx < chars.len() && chars[idx].is_whitespace() {
            idx += 1;
        }
        while idx < chars.len() && is_word_char(chars[idx]) {
            idx += 1;
        }
        if idx == self.cursor && idx < chars.len() {
            idx += 1;
        }
        idx
    }

    pub fn delete_word_left(&mut self) -> bool {
        if self.delete_selection() {
            return true;
        }
        let target = self.prev_word_boundary();
        if target >= self.cursor {
            return false;
        }
        let start_b = byte_index_for_char(&self.text, target);
        let end_b = byte_index_for_char(&self.text, self.cursor);
        self.text.drain(start_b..end_b);
        self.cursor = target;
        true
    }

    pub fn delete_word_right(&mut self) -> bool {
        if self.delete_selection() {
            return true;
        }
        let target = self.next_word_boundary();
        if target <= self.cursor {
            return false;
        }
        let start_b = byte_index_for_char(&self.text, self.cursor);
        let end_b = byte_index_for_char(&self.text, target);
        self.text.drain(start_b..end_b);
        true
    }

    fn char_index_for_click(&self, area_x: u16, click_x: u16, h_scroll_cols: usize) -> usize {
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
        idx.min(self.len_chars())
    }

    /// Sets cursor based on a horizontal click relative to visible text start and `h_scroll_cols`.
    pub fn set_cursor_from_click(&mut self, area_x: u16, click_x: u16, h_scroll_cols: usize) {
        self.selection_anchor = None;
        self.cursor = self.char_index_for_click(area_x, click_x, h_scroll_cols);
    }

    /// Extends mouse drag selection relative to visible text start and `h_scroll_cols`.
    pub fn drag_select_to_click(&mut self, area_x: u16, click_x: u16, h_scroll_cols: usize) {
        self.selection_anchor.get_or_insert(self.cursor);
        self.cursor = self.char_index_for_click(area_x, click_x, h_scroll_cols);
    }

    /// Computes `(h_scroll_cols, before_sel, selected, after_sel, visible_cols, cursor_col)` fitted to `max_cols`.
    pub fn visible_selection_segments(
        &self,
        max_cols: usize,
    ) -> (usize, String, String, String, usize, usize) {
        let (h_scroll, visible, visible_cols, cursor_col) = self.visible_window(max_cols);
        let Some((sel_start, sel_end)) = self.selected_range() else {
            return (h_scroll, visible, String::new(), String::new(), visible_cols, cursor_col);
        };

        let mut skipped_cols = 0usize;
        let mut vis_start_char = 0usize;
        for ch in self.text.chars() {
            if skipped_cols >= h_scroll {
                break;
            }
            skipped_cols += char_display_width(ch);
            vis_start_char += 1;
        }

        let vis_chars = visible.chars().count();
        let rel_start = sel_start.saturating_sub(vis_start_char).min(vis_chars);
        let rel_end = sel_end.saturating_sub(vis_start_char).min(vis_chars);
        let b_start = byte_index_for_char(&visible, rel_start);
        let b_end = byte_index_for_char(&visible, rel_end);
        (
            h_scroll,
            visible[..b_start].to_string(),
            visible[b_start..b_end].to_string(),
            visible[b_end..].to_string(),
            visible_cols,
            cursor_col,
        )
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

    /// Handles single-line editing, selection (`Ctrl+A`, `Shift+Arrows`), and word navigation/deletion.
    pub fn handle_key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> bool {
        let ctrl = modifiers.contains(KeyModifiers::CONTROL);
        let alt = modifiers.contains(KeyModifiers::ALT);
        let shift = modifiers.contains(KeyModifiers::SHIFT);

        match code {
            KeyCode::Char('a' | 'A') if ctrl && !alt => {
                self.select_all();
                false
            }
            KeyCode::Char('w' | 'W') if ctrl && !alt => self.delete_word_left(),
            KeyCode::Char('x' | 'X') if ctrl && !alt => self.delete_selection(),
            KeyCode::Backspace if ctrl => self.delete_word_left(),
            KeyCode::Delete if ctrl => self.delete_word_right(),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left if ctrl => {
                self.move_to(self.prev_word_boundary(), shift);
                false
            }
            KeyCode::Right if ctrl => {
                self.move_to(self.next_word_boundary(), shift);
                false
            }
            KeyCode::Left => {
                if shift {
                    self.move_to(self.cursor.saturating_sub(1), true);
                } else {
                    self.move_left();
                }
                false
            }
            KeyCode::Right => {
                if shift {
                    self.move_to(self.cursor + 1, true);
                } else {
                    self.move_right();
                }
                false
            }
            KeyCode::Home => {
                self.move_to(0, shift);
                false
            }
            KeyCode::End => {
                self.move_to(self.len_chars(), shift);
                false
            }
            // Defensive: some terminals deliver `\b` (`0x08`) or `\n`/`\r` as Char events.
            KeyCode::Char('\x08') => self.backspace(),
            KeyCode::Char('\n' | '\r' | '\t') => {
                self.insert_char(' ');
                true
            }
            KeyCode::Char(ch) if !ctrl && !alt && !ch.is_control() => {
                self.insert_char(ch);
                true
            }
            _ => false,
        }
    }

    /// Legacy convenience wrapper when only `ctrl` modifier is tracked.
    pub fn handle_edit_key(&mut self, code: KeyCode, ctrl: bool) -> bool {
        let mods = if ctrl {
            KeyModifiers::CONTROL
        } else {
            KeyModifiers::NONE
        };
        self.handle_key(code, mods)
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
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
    // Percentage math runs in u32 so very wide/tall areas (e.g. >780 columns at
    // 84%) cannot overflow u16 before the clamp.
    let w = ((area.width as u32 * pct_w as u32 / 100).min(u16::MAX as u32) as u16)
        .clamp(min_w.min(area.width), max_w.min(area.width).max(1));
    let h = ((area.height as u32 * pct_h as u32 / 100).min(u16::MAX as u32) as u16)
        .clamp(min_h.min(area.height), max_h.min(area.height).max(1));
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

/// Renders centered lines inside `area` (shared by splash screen and empty-chat hero).
pub fn centered_paragraph(lines: Vec<Line<'static>>) -> Paragraph<'static> {
    Paragraph::new(lines).alignment(Alignment::Center)
}

/// Strips ANSI CSI/OSC escapes, resolves carriage-return overwrites, expands `\t`, and removes control bytes.
pub fn sanitize_terminal_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut line_start = 0usize;

    while let Some(ch) = chars.next() {
        match ch {
            '\x1b' => match chars.peek().copied() {
                // CSI sequence: ESC [ ... final byte (0x40..=0x7E)
                Some('[') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC sequence: ESC ] ... BEL or ST (ESC \)
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            },
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.truncate(line_start);
                }
            }
            '\n' => {
                out.push('\n');
                line_start = out.len();
            }
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Clips `s` cleanly to at most `max_cols` terminal display columns with `…` on overflow.
pub fn truncate_preview_line(s: &str, max_cols: usize) -> String {
    if str_display_width(s) <= max_cols {
        return s.to_string();
    }
    if max_cols <= 1 {
        return String::new();
    }
    let target = max_cols - 1;
    let mut out = String::new();
    let mut cols = 0usize;
    for ch in s.chars() {
        let w = char_display_width(ch);
        if cols + w > target {
            break;
        }
        out.push(ch);
        cols += w;
    }
    out.push('…');
    out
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

    #[test]
    fn sanitize_terminal_text_strips_ansi_resolves_cr_and_expands_tabs() {
        let raw = "\x1b[32mok\x1b[0m\tval\n40%\r100% done";
        assert_eq!(sanitize_terminal_text(raw), "ok    val\n100% done");
        assert_eq!(truncate_preview_line("abcdef", 4), "abc…");
        assert_eq!(truncate_preview_line("ab", 4), "ab");
    }

    #[test]
    fn text_input_supports_ctrl_a_delete_shift_selection_and_word_edits() {
        let mut input = TextInput::default();
        input.set("hello world foo");

        // Ctrl+A selects all; Delete clears entire prompt in one press.
        input.handle_key(KeyCode::Char('a'), KeyModifiers::CONTROL);
        assert_eq!(input.selected_text(), Some("hello world foo"));
        assert!(input.handle_key(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(input.text, "");
        assert_eq!(input.selected_range(), None);

        // Shift+Left selects tail word and typing replaces selection.
        input.set("hello world");
        for _ in 0..5 {
            input.handle_key(KeyCode::Left, KeyModifiers::SHIFT);
        }
        assert_eq!(input.selected_text(), Some("world"));
        assert!(input.handle_key(KeyCode::Char('!'), KeyModifiers::NONE));
        assert_eq!(input.text, "hello !");

        // Ctrl+Backspace deletes whole previous word/token cleanly.
        input.set("alpha beta");
        assert!(input.handle_key(KeyCode::Backspace, KeyModifiers::CONTROL));
        assert_eq!(input.text, "alpha ");
    }
}
