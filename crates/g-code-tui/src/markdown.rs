//! Full CommonMark + GFM (tables, tasklists, strikethrough, nested lists, code blocks) renderer.

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

/// Converts markdown text (including partial streaming chunks) into styled `ratatui` lines.
pub fn render_markdown(text: &str, base_style: Style) -> Vec<Line<'static>> {
    render_markdown_with_width(text, base_style, None)
}

/// Converts markdown text into styled `ratatui` lines, wrapping tables to `max_width` if provided.
pub fn render_markdown_with_width(
    text: &str,
    base_style: Style,
    max_width: Option<usize>,
) -> Vec<Line<'static>> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;

    let parser = Parser::new_ext(text, options);
    let mut renderer = MdRenderer::new(base_style, max_width);

    for event in parser {
        renderer.handle_event(event);
    }

    renderer.finish()
}

#[derive(Debug, Clone, Copy)]
enum ListKind {
    Unordered,
    Ordered(u64),
}

#[derive(Debug, Default)]
struct TableBuffer {
    head: Vec<Vec<Span<'static>>>,
    rows: Vec<Vec<Vec<Span<'static>>>>,
    current_row: Vec<Vec<Span<'static>>>,
    current_cell: Vec<Span<'static>>,
    in_head: bool,
    in_cell: bool,
}

struct MdRenderer {
    lines: Vec<Line<'static>>,
    current_spans: Vec<Span<'static>>,
    style_stack: Vec<Style>,
    list_stack: Vec<ListKind>,
    blockquote_depth: usize,
    in_code_block: bool,
    in_list_item: bool,
    line_has_prefix: bool,
    pending_link_url: Option<String>,
    pending_link_label: String,
    table: Option<TableBuffer>,
    max_width: Option<usize>,
}

impl MdRenderer {
    fn new(base_style: Style, max_width: Option<usize>) -> Self {
        Self {
            lines: Vec::new(),
            current_spans: Vec::new(),
            style_stack: vec![base_style],
            list_stack: Vec::new(),
            blockquote_depth: 0,
            in_code_block: false,
            in_list_item: false,
            line_has_prefix: false,
            pending_link_url: None,
            pending_link_label: String::new(),
            table: None,
            max_width,
        }
    }

    fn current_style(&self) -> Style {
        *self.style_stack.last().unwrap_or(&Style::default())
    }

    fn handle_event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start_tag(tag),
            Event::End(tag) => self.end_tag(tag),
            Event::Text(text) => self.push_text(&text),
            Event::Code(code) => self.push_inline_code(&code),
            Event::SoftBreak => self.push_soft_break(),
            Event::HardBreak => self.flush_line(),
            Event::Rule => self.push_rule(),
            Event::TaskListMarker(checked) => self.push_task_marker(checked),
            Event::Html(html) | Event::InlineHtml(html) => {
                let normalized = html.trim();
                if normalized.eq_ignore_ascii_case("<br>")
                    || normalized.eq_ignore_ascii_case("<br/>")
                    || normalized.eq_ignore_ascii_case("<br />")
                {
                    self.push_html_break();
                } else {
                    self.push_text(html.trim_end());
                }
            }
            _ => {}
        }
    }

    fn start_tag(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                if !self.in_list_item && !self.lines.is_empty() && self.current_spans.is_empty() {
                    // Add visual separation only if previous line wasn't already blank.
                    if self.lines.last().is_some_and(|l| !l.spans.is_empty()) {
                        self.push_blank_line();
                    }
                }
            }
            Tag::Heading { level, .. } => {
                self.flush_line_if_nonempty();
                if self.lines.last().is_some_and(|l| !l.spans.is_empty()) {
                    self.push_blank_line();
                }
                let style = heading_style(level);
                self.style_stack.push(style);
            }
            Tag::BlockQuote(_) => {
                self.flush_line_if_nonempty();
                self.blockquote_depth += 1;
            }
            Tag::CodeBlock(kind) => {
                self.flush_line_if_nonempty();
                self.in_code_block = true;
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => l.trim().to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                let header = if lang.is_empty() {
                    "┌─ code".to_string()
                } else {
                    format!("┌─ {lang}")
                };
                self.lines.push(Line::from(Span::styled(
                    header,
                    Style::default().fg(Color::DarkGray),
                )));
            }
            Tag::List(start) => {
                self.flush_line_if_nonempty();
                let kind = match start {
                    Some(n) => ListKind::Ordered(n),
                    None => ListKind::Unordered,
                };
                self.list_stack.push(kind);
            }
            Tag::Item => {
                self.flush_line_if_nonempty();
                self.in_list_item = true;
                self.ensure_line_prefix();
                let depth = self.list_stack.len().saturating_sub(1);
                if depth > 0 {
                    self.current_spans.push(Span::raw("  ".repeat(depth)));
                }
                let marker: std::borrow::Cow<'static, str> = match self.list_stack.last_mut() {
                    Some(ListKind::Ordered(n)) => {
                        let m = format!("{n}. ");
                        *n += 1;
                        std::borrow::Cow::Owned(m)
                    }
                    _ => std::borrow::Cow::Borrowed("• "),
                };
                self.current_spans.push(Span::styled(
                    marker,
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            Tag::Emphasis => {
                let s = self.current_style().add_modifier(Modifier::ITALIC);
                self.style_stack.push(s);
            }
            Tag::Strong => {
                let mut s = self.current_style().add_modifier(Modifier::BOLD);
                if s.fg.is_none() {
                    s = s.fg(Color::White);
                }
                self.style_stack.push(s);
            }
            Tag::Strikethrough => {
                let s = self.current_style().add_modifier(Modifier::CROSSED_OUT);
                self.style_stack.push(s);
            }
            Tag::Link { dest_url, .. } => {
                self.pending_link_url = Some(dest_url.to_string());
                self.pending_link_label.clear();
                let s = self
                    .current_style()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::UNDERLINED);
                self.style_stack.push(s);
            }
            Tag::Table(_) => {
                self.flush_line_if_nonempty();
                if self.lines.last().is_some_and(|l| !l.spans.is_empty()) {
                    self.push_blank_line();
                }
                self.table = Some(TableBuffer::default());
            }
            Tag::TableHead => {
                if let Some(tbl) = &mut self.table {
                    tbl.in_head = true;
                    tbl.current_row.clear();
                }
            }
            Tag::TableRow => {
                if let Some(tbl) = &mut self.table {
                    tbl.current_row.clear();
                }
            }
            Tag::TableCell => {
                if let Some(tbl) = &mut self.table {
                    tbl.in_cell = true;
                    tbl.current_cell.clear();
                }
            }
            _ => {}
        }
    }

    fn end_tag(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush_line_if_nonempty(),
            TagEnd::Heading(_) => {
                self.style_stack.pop();
                self.flush_line_if_nonempty();
            }
            TagEnd::BlockQuote(_) => {
                self.flush_line_if_nonempty();
                self.blockquote_depth = self.blockquote_depth.saturating_sub(1);
            }
            TagEnd::CodeBlock => {
                self.flush_line_if_nonempty();
                self.in_code_block = false;
                self.lines.push(Line::from(Span::styled(
                    "└─",
                    Style::default().fg(Color::DarkGray),
                )));
            }
            TagEnd::List(_) => {
                self.flush_line_if_nonempty();
                self.list_stack.pop();
            }
            TagEnd::Item => {
                self.flush_line_if_nonempty();
                self.in_list_item = false;
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                if self.style_stack.len() > 1 {
                    self.style_stack.pop();
                }
            }
            TagEnd::Link => {
                if self.style_stack.len() > 1 {
                    self.style_stack.pop();
                }
                if let Some(url) = self.pending_link_url.take() {
                    if !url.is_empty() && url != self.pending_link_label {
                        self.push_span(Span::styled(
                            format!(" ({url})"),
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                }
                self.pending_link_label.clear();
            }
            TagEnd::TableCell => {
                if let Some(tbl) = &mut self.table {
                    tbl.in_cell = false;
                    let cell = std::mem::take(&mut tbl.current_cell);
                    tbl.current_row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(tbl) = &mut self.table {
                    tbl.in_head = false;
                    tbl.head = std::mem::take(&mut tbl.current_row);
                }
            }
            TagEnd::TableRow => {
                if let Some(tbl) = &mut self.table {
                    let row = std::mem::take(&mut tbl.current_row);
                    tbl.rows.push(row);
                }
            }
            TagEnd::Table => {
                if let Some(tbl) = self.table.take() {
                    self.render_table(tbl);
                }
            }
            _ => {}
        }
    }

    fn push_text(&mut self, text: &str) {
        if self.in_code_block {
            let mut parts = text.split('\n').enumerate().peekable();
            while let Some((idx, raw_line)) = parts.next() {
                if idx > 0 {
                    self.flush_line();
                }
                let code_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
                if code_line.is_empty() && parts.peek().is_none() && text.ends_with('\n') {
                    // Skip trailing newline span created at fence end.
                    continue;
                }
                if self.current_spans.is_empty() {
                    self.current_spans
                        .push(Span::styled("│ ", Style::default().fg(Color::DarkGray)));
                }
                self.current_spans.push(Span::styled(
                    code_line.to_string(),
                    Style::default().fg(Color::LightCyan),
                ));
            }
            return;
        }

        if self.pending_link_url.is_some() {
            self.pending_link_label.push_str(text);
        }

        let style = self.current_style();
        for (idx, raw_chunk) in text.split('\n').enumerate() {
            if idx > 0 {
                self.flush_line();
            }
            let chunk = raw_chunk.strip_suffix('\r').unwrap_or(raw_chunk);
            if !chunk.is_empty() {
                self.push_span(Span::styled(chunk.to_string(), style));
            }
        }
    }

    fn push_inline_code(&mut self, code: &str) {
        if self.pending_link_url.is_some() {
            self.pending_link_label.push_str(code);
        }
        self.push_span(Span::styled(
            code.to_string(),
            Style::default()
                .fg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
        ));
    }

    fn push_soft_break(&mut self) {
        if self.in_code_block {
            self.flush_line();
        } else {
            let style = self.current_style();
            self.push_span(Span::styled(" ", style));
        }
    }

    fn push_rule(&mut self) {
        self.flush_line_if_nonempty();
        let width = self.max_width.unwrap_or(32).min(48).max(16);
        self.lines.push(Line::from(Span::styled(
            "─".repeat(width),
            Style::default().fg(Color::DarkGray),
        )));
    }

    fn push_html_break(&mut self) {
        if let Some(tbl) = &mut self.table {
            if tbl.in_cell {
                tbl.current_cell.push(Span::raw("\n"));
                return;
            }
        }
        self.flush_line();
    }

    fn push_task_marker(&mut self, checked: bool) {
        let (glyph, color) = if checked {
            ("☑ ", Color::Green)
        } else {
            ("☐ ", Color::Cyan)
        };
        self.push_span(Span::styled(glyph, Style::default().fg(color)));
    }

    fn push_span(&mut self, span: Span<'static>) {
        if let Some(tbl) = &mut self.table {
            if tbl.in_cell {
                tbl.current_cell.push(span);
                return;
            }
        }
        self.ensure_line_prefix();
        self.current_spans.push(span);
    }

    fn ensure_line_prefix(&mut self) {
        if self.line_has_prefix {
            return;
        }
        self.line_has_prefix = true;
        for _ in 0..self.blockquote_depth {
            self.current_spans
                .push(Span::styled("┃ ", Style::default().fg(Color::DarkGray)));
        }
    }

    fn flush_line(&mut self) {
        let spans = std::mem::take(&mut self.current_spans);
        self.lines.push(Line::from(spans));
        self.line_has_prefix = false;
    }

    fn flush_line_if_nonempty(&mut self) {
        if !self.current_spans.is_empty() {
            self.flush_line();
        }
    }

    fn push_blank_line(&mut self) {
        self.lines.push(Line::default());
        self.line_has_prefix = false;
    }

    fn render_table(&mut self, tbl: TableBuffer) {
        let cols = tbl
            .head
            .len()
            .max(tbl.rows.iter().map(Vec::len).max().unwrap_or(0));
        if cols == 0 {
            return;
        }

        let mut natural = vec![0usize; cols];
        update_col_widths(&tbl.head, &mut natural);
        for row in &tbl.rows {
            update_col_widths(row, &mut natural);
        }
        let widths = fit_column_widths(&natural, self.max_width);

        if !tbl.head.is_empty() {
            for line in format_table_row(&tbl.head, &widths, true) {
                self.lines.push(line);
            }
            let sep: Vec<String> = widths.iter().map(|&w| "─".repeat(w.max(1))).collect();
            self.lines.push(Line::from(Span::styled(
                sep.join("─┼─"),
                Style::default().fg(Color::DarkGray),
            )));
        }

        for row in &tbl.rows {
            for line in format_table_row(row, &widths, false) {
                self.lines.push(line);
            }
        }
    }

    fn finish(mut self) -> Vec<Line<'static>> {
        self.flush_line_if_nonempty();
        if self.in_code_block {
            self.lines.push(Line::from(Span::styled(
                "└─",
                Style::default().fg(Color::DarkGray),
            )));
        }
        if let Some(tbl) = self.table.take() {
            self.render_table(tbl);
        }
        self.lines
    }
}

fn heading_style(level: HeadingLevel) -> Style {
    match level {
        HeadingLevel::H1 => Style::default()
            .fg(Color::LightCyan)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        HeadingLevel::H2 => Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
        _ => Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    }
}

fn cell_text_len(cell: &[Span<'_>]) -> usize {
    cell.iter().map(|s| s.content.chars().count()).sum()
}

fn cell_max_line_len(cell: &[Span<'_>]) -> usize {
    split_cell_paragraphs(cell)
        .iter()
        .map(|line| cell_text_len(line))
        .max()
        .unwrap_or(0)
}

fn update_col_widths(row: &[Vec<Span<'static>>], widths: &mut [usize]) {
    for (idx, cell) in row.iter().enumerate() {
        if let Some(w) = widths.get_mut(idx) {
            *w = (*w).max(cell_max_line_len(cell));
        }
    }
}

fn fit_column_widths(natural: &[usize], max_width: Option<usize>) -> Vec<usize> {
    let cols = natural.len();
    if cols == 0 {
        return Vec::new();
    }
    let mut widths: Vec<usize> = natural.iter().map(|&w| w.max(1)).collect();
    let Some(avail) = max_width else {
        return widths;
    };
    let sep_w = cols.saturating_sub(1) * 3;
    let budget = avail.saturating_sub(sep_w);
    if budget == 0 {
        return vec![1; cols];
    }
    if widths.iter().sum::<usize>() <= budget {
        return widths;
    }

    // Keep naturally narrow label columns intact when possible and shrink wider columns.
    let mut fixed = vec![false; cols];
    let mut remaining_budget = budget;
    loop {
        let unfixed_count = fixed.iter().filter(|&&f| !f).count();
        if unfixed_count == 0 {
            break;
        }
        let share = (remaining_budget / unfixed_count).max(1);
        let mut newly_fixed = false;
        for i in 0..cols {
            if !fixed[i] && widths[i] <= share {
                fixed[i] = true;
                remaining_budget = remaining_budget.saturating_sub(widths[i]);
                newly_fixed = true;
            }
        }
        if !newly_fixed {
            let wide_sum: usize = (0..cols).filter(|&i| !fixed[i]).map(|i| widths[i]).sum();
            let wide_indices: Vec<usize> = (0..cols).filter(|&i| !fixed[i]).collect();
            let mut distributed = 0usize;
            for (pos, &i) in wide_indices.iter().enumerate() {
                let alloc = if pos + 1 == wide_indices.len() {
                    remaining_budget.saturating_sub(distributed)
                } else {
                    ((widths[i] * remaining_budget) / wide_sum.max(1)).max(1)
                };
                widths[i] = alloc.max(1);
                distributed += widths[i];
            }
            break;
        }
    }
    widths
}

fn push_styled_piece(out: &mut Vec<Span<'static>>, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.style == style {
            last.content.to_mut().push_str(text);
            return;
        }
    }
    out.push(Span::styled(text.to_string(), style));
}

fn split_cell_paragraphs(cell: &[Span<'_>]) -> Vec<Vec<Span<'static>>> {
    let mut paragraphs: Vec<Vec<Span<'static>>> = vec![Vec::new()];
    for span in cell {
        for (idx, part) in span.content.split('\n').enumerate() {
            if idx > 0 {
                paragraphs.push(Vec::new());
            }
            if !part.is_empty() {
                if let Some(cur) = paragraphs.last_mut() {
                    push_styled_piece(cur, part, span.style);
                }
            }
        }
    }
    paragraphs
}

fn wrap_cell_spans(cell: &[Span<'_>], width: usize) -> Vec<Vec<Span<'static>>> {
    let max_w = width.max(1);
    let mut out = Vec::new();

    for para in split_cell_paragraphs(cell) {
        if para.is_empty() {
            out.push(Vec::new());
            continue;
        }
        let mut cur_line: Vec<Span<'static>> = Vec::new();
        let mut cur_len = 0usize;

        for span in &para {
            for token in tokenize_words_and_spaces(&span.content) {
                if token.chars().all(char::is_whitespace) {
                    if cur_len == 0 {
                        continue;
                    }
                    let tlen = token.chars().count();
                    if cur_len + tlen <= max_w {
                        push_styled_piece(&mut cur_line, token, span.style);
                        cur_len += tlen;
                    } else {
                        out.push(std::mem::take(&mut cur_line));
                        cur_len = 0;
                    }
                    continue;
                }

                let tlen = token.chars().count();
                if cur_len > 0 && cur_len + tlen > max_w {
                    trim_trailing_spaces(&mut cur_line);
                    out.push(std::mem::take(&mut cur_line));
                    cur_len = 0;
                }

                if tlen <= max_w {
                    push_styled_piece(&mut cur_line, token, span.style);
                    cur_len += tlen;
                } else {
                    let chars: Vec<char> = token.chars().collect();
                    for chunk in chars.chunks(max_w) {
                        if cur_len > 0 {
                            out.push(std::mem::take(&mut cur_line));
                        }
                        let s: String = chunk.iter().collect();
                        let clen = chunk.len();
                        push_styled_piece(&mut cur_line, &s, span.style);
                        cur_len = clen;
                    }
                }
            }
        }

        trim_trailing_spaces(&mut cur_line);
        out.push(cur_line);
    }

    if out.is_empty() {
        out.push(Vec::new());
    }
    out
}

fn tokenize_words_and_spaces(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start = 0usize;
    let mut prev_ws: Option<bool> = None;

    for (idx, ch) in text.char_indices() {
        let is_ws = ch.is_whitespace();
        match prev_ws {
            None => prev_ws = Some(is_ws),
            Some(p) if p != is_ws => {
                tokens.push(&text[start..idx]);
                start = idx;
                prev_ws = Some(is_ws);
            }
            _ => {}
        }
    }
    if start < text.len() {
        tokens.push(&text[start..]);
    }
    tokens
}

fn trim_trailing_spaces(spans: &mut Vec<Span<'static>>) {
    while let Some(last) = spans.last_mut() {
        let trimmed = last.content.trim_end_matches(char::is_whitespace);
        if trimmed.is_empty() {
            spans.pop();
        } else {
            if trimmed.len() != last.content.len() {
                *last.content.to_mut() = trimmed.to_string();
            }
            break;
        }
    }
}

fn format_table_row(
    row: &[Vec<Span<'static>>],
    widths: &[usize],
    is_header: bool,
) -> Vec<Line<'static>> {
    let wrapped: Vec<Vec<Vec<Span<'static>>>> = widths
        .iter()
        .enumerate()
        .map(|(col_idx, &col_w)| {
            let cell = row.get(col_idx).map(Vec::as_slice).unwrap_or(&[]);
            wrap_cell_spans(cell, col_w)
        })
        .collect();

    let row_height = wrapped.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let mut rendered = Vec::with_capacity(row_height);

    for sub_row in 0..row_height {
        let mut spans = Vec::new();
        for (col_idx, &col_w) in widths.iter().enumerate() {
            if col_idx > 0 {
                spans.push(Span::styled(" │ ", Style::default().fg(Color::DarkGray)));
            }
            let cell_line = wrapped[col_idx]
                .get(sub_row)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let len = cell_text_len(cell_line);
            for s in cell_line {
                let styled = if is_header {
                    let mut st = s.style.add_modifier(Modifier::BOLD);
                    if st.fg.is_none() {
                        st = st.fg(Color::Cyan);
                    }
                    Span::styled(s.content.clone(), st)
                } else {
                    s.clone()
                };
                spans.push(styled);
            }
            if len < col_w {
                spans.push(Span::raw(" ".repeat(col_w - len)));
            }
        }
        rendered.push(Line::from(spans));
    }

    rendered
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn renders_headings_lists_tasks_bold_italic_strike_links_and_code() {
        let md = concat!(
            "## Summary\n",
            "- [x] Use `tokio` for **async**, *fast*, ~~slow~~ [docs](https://rs.dev)\n",
            "1. First item\n",
            "2. Second item\n\n",
            "> Quoted **note**\n\n",
            "```rust\n",
            "fn main() {}\n",
            "```"
        );
        let lines = render_markdown(md, Style::default());
        let text_lines: Vec<String> = lines.iter().map(line_text).collect();

        assert_eq!(text_lines[0], "Summary");
        assert!(
            text_lines
                .iter()
                .any(|l| l.contains("☑ ") && l.contains("tokio"))
        );
        assert!(text_lines.iter().any(|l| l == "1. First item"));
        assert!(text_lines.iter().any(|l| l == "2. Second item"));
        assert!(text_lines.iter().any(|l| l == "┃ Quoted note"));
        assert!(text_lines.iter().any(|l| l == "┌─ rust"));
        assert!(text_lines.iter().any(|l| l == "│ fn main() {}"));
        assert!(text_lines.iter().any(|l| l == "└─"));

        let bold_line = lines
            .iter()
            .find(|l| line_text(l).contains("async"))
            .unwrap();
        let bold_span = bold_line
            .spans
            .iter()
            .find(|s| s.content == "async")
            .unwrap();
        assert!(bold_span.style.add_modifier.contains(Modifier::BOLD));

        let strike_span = bold_line
            .spans
            .iter()
            .find(|s| s.content == "slow")
            .unwrap();
        assert!(
            strike_span
                .style
                .add_modifier
                .contains(Modifier::CROSSED_OUT)
        );

        let link_span = bold_line
            .spans
            .iter()
            .find(|s| s.content == "docs")
            .unwrap();
        assert!(link_span.style.add_modifier.contains(Modifier::UNDERLINED));
    }

    #[test]
    fn renders_aligned_gfm_tables() {
        let md = concat!(
            "| Crate | Purpose |\n",
            "| :--- | :--- |\n",
            "| reqwest | HTTP client |\n",
            "| ratatui | TUI |"
        );
        let lines = render_markdown(md, Style::default());
        let text_lines: Vec<String> = lines.iter().map(line_text).collect();

        assert_eq!(text_lines[0], "Crate   │ Purpose    ");
        assert_eq!(text_lines[1], "────────┼────────────");
        assert_eq!(text_lines[2], "reqwest │ HTTP client");
        assert_eq!(text_lines[3], "ratatui │ TUI        ");
    }

    #[test]
    fn handles_unclosed_streaming_fence_and_markers_safely() {
        let md = "Using `partial and **bold\n```rust\nlet x = 1;";
        let lines = render_markdown(md, Style::default());
        let joined: Vec<String> = lines.iter().map(line_text).collect();
        assert!(joined[0].contains("`partial and **bold"));
        assert!(joined.iter().any(|l| l == "┌─ rust"));
        assert!(joined.iter().any(|l| l == "│ let x = 1;"));
    }

    #[test]
    fn wraps_wide_tables_with_html_br_inside_viewport_width() {
        let md = concat!(
            "| Aspect | Details |\n",
            "| :--- | :--- |\n",
            "| What it is | An online platform for coding challenges and recruiting tools. |\n",
            "| Core Features | **Problem Library** > 2,000 algorithmic problems.<br>**Domain Tracks** – Programming, SQL, Rust, Go, and more.<br>**Contests** – Weekly challenges and hackathons. |"
        );
        let max_w = 72usize;
        let lines = render_markdown_with_width(md, Style::default(), Some(max_w));
        let text_lines: Vec<String> = lines.iter().map(line_text).collect();

        assert!(
            text_lines.iter().all(|l| l.chars().count() <= max_w),
            "Every rendered table line must fit within max_w={max_w}: {text_lines:?}"
        );
        assert!(!text_lines.iter().any(|l| l.contains("<br>")));
        assert!(text_lines.iter().any(|l| l.starts_with("Aspect")));
        assert!(text_lines.iter().any(|l| l.contains("┼")));
        assert!(text_lines.iter().any(|l| l.contains("Core Features")));
        assert!(text_lines.iter().any(|l| l.contains("Domain Tracks")));
        assert!(text_lines.iter().any(|l| l.contains("Contests")));
    }
}
