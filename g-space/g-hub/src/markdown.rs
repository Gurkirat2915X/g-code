//! Lightweight zero-dependency Markdown renderer for `G-HUB` (`iced` 0.13).
//! Renders headings, **bold**, `inline code`, bullet lists, and fenced code blocks.

use iced::widget::{Column, Space, container, rich_text, row, scrollable, span, text};
use iced::{Background, Color, Element, Length};

use crate::theme::{GTheme, MONO, MONO_BOLD, PROSE, cosmic_scroll_style, panel_style};

enum InlineChunk<'a> {
    Plain(&'a str),
    Bold(&'a str),
    Code(&'a str),
}

fn parse_inline(line: &str) -> Vec<InlineChunk<'_>> {
    let mut out = Vec::new();
    let mut rest = line;
    while !rest.is_empty() {
        let next_bold = rest.find("**");
        let next_code = rest.find('`');
        let next = match (next_bold, next_code) {
            (Some(b), Some(c)) if b < c => Some((b, true)),
            (Some(_), Some(c)) => Some((c, false)),
            (Some(b), None) => Some((b, true)),
            (None, Some(c)) => Some((c, false)),
            (None, None) => None,
        };
        let Some((pos, is_bold)) = next else {
            out.push(InlineChunk::Plain(rest));
            break;
        };
        if pos > 0 {
            out.push(InlineChunk::Plain(&rest[..pos]));
        }
        if is_bold {
            let after = &rest[pos + 2..];
            if let Some(end) = after.find("**") {
                if end > 0 {
                    out.push(InlineChunk::Bold(&after[..end]));
                }
                rest = &after[end + 2..];
            } else {
                out.push(InlineChunk::Plain(&rest[pos..pos + 2]));
                rest = after;
            }
        } else {
            let after = &rest[pos + 1..];
            if let Some(end) = after.find('`') {
                if end > 0 {
                    out.push(InlineChunk::Code(&after[..end]));
                }
                rest = &after[end + 1..];
            } else {
                out.push(InlineChunk::Plain(&rest[pos..pos + 1]));
                rest = after;
            }
        }
    }
    out
}

fn inline_rich<'a, M: Clone + 'static>(line: &'a str, th: GTheme, size: f32, base_color: Color, all_bold: bool) -> Element<'a, M> {
    let chunks = parse_inline(line);
    let mut spans = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        match chunk {
            InlineChunk::Plain(s) => {
                spans.push(
                    span(s)
                        .font(if all_bold { MONO_BOLD } else { PROSE })
                        .size(size)
                        .color(base_color),
                );
            }
            InlineChunk::Bold(s) => {
                spans.push(span(s).font(MONO_BOLD).size(size).color(th.text));
            }
            InlineChunk::Code(s) => {
                spans.push(
                    span(s)
                        .font(MONO)
                        .size((size - 1.0).max(10.0))
                        .color(th.accent_soft)
                        .background(Background::Color(Color { a: 0.65, ..th.bg_void })),
                );
            }
        }
    }
    rich_text(spans).size(size).line_height(1.48).into()
}

/// Renders a Markdown string into crisp themed `iced` widgets.
pub fn render_markdown<'a, M: Clone + 'static>(body: &'a str, th: GTheme) -> Element<'a, M> {
    let mut col = Column::new().spacing(4).width(Length::Fill);
    let mut in_fence = false;
    let mut fence_buf: Vec<&'a str> = Vec::new();
    let mut fence_lang = String::new();

    for line in body.lines() {
        let trimmed = line.trim_start();
        if let Some(after) = trimmed.strip_prefix("```") {
            if in_fence {
                let code = fence_buf.join("\n");
                let mut block = Column::new().spacing(4).width(Length::Shrink);
                if !fence_lang.is_empty() {
                    block = block.push(text(fence_lang.clone()).font(MONO_BOLD).size(9.5).color(th.muted));
                }
                block = block.push(text(code).font(MONO).size(11.5).color(th.text));
                col = col.push(
                    container(
                        scrollable(block)
                            .style(cosmic_scroll_style(th))
                            .direction(scrollable::Direction::Horizontal(
                                scrollable::Scrollbar::new().width(4).scroller_width(4),
                            ))
                            .width(Length::Fill),
                    )
                    .padding([8, 12])
                    .width(Length::Fill)
                    .style(panel_style(Color { a: 0.90, ..th.bg_void }, Color { a: 0.42, ..th.muted })),
                );
                fence_buf.clear();
                fence_lang.clear();
                in_fence = false;
            } else {
                fence_lang = after.trim().to_string();
                in_fence = true;
            }
            continue;
        }
        if in_fence {
            fence_buf.push(line);
            continue;
        }
        if line.trim().is_empty() {
            col = col.push(Space::with_height(4));
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("### ") {
            col = col.push(inline_rich(h, th, 13.5, th.accent_soft, true));
        } else if let Some(h) = trimmed.strip_prefix("## ") {
            col = col.push(inline_rich(h, th, 14.5, th.accent_soft, true));
        } else if let Some(h) = trimmed.strip_prefix("# ") {
            col = col.push(inline_rich(h, th, 16.0, th.text, true));
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            col = col.push(
                row![
                    text("•").font(MONO_BOLD).size(13.0).color(th.accent_soft),
                    inline_rich(item, th, 13.2, th.text, false),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Start),
            );
        } else {
            col = col.push(inline_rich(line, th, 13.3, th.text, false));
        }
    }

    if in_fence && !fence_buf.is_empty() {
        let code = fence_buf.join("\n");
        col = col.push(
            container(text(code).font(MONO).size(11.5).color(th.text))
                .padding([8, 12])
                .width(Length::Fill)
                .style(panel_style(Color { a: 0.90, ..th.bg_void }, Color { a: 0.42, ..th.muted })),
        );
    }

    col.into()
}
