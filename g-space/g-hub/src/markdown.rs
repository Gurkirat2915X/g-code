//! Lightweight zero-dependency Markdown renderer for `G-HUB` (`iced` 0.13).
//! Renders headings, **bold**, `inline code`, bullet lists, and fenced code blocks.
//! Bodies are parsed once into [`MdBlock`]s and cached per chat turn, so the
//! transcript is not re-parsed on every UI frame.

use iced::widget::{Column, Space, container, rich_text, row, scrollable, span, text};
use iced::{Background, Color, Element, Length};

use crate::theme::{GTheme, MONO, MONO_BOLD, PROSE, cosmic_scroll_style, panel_style};

/// A pre-parsed inline text chunk: plain, **bold**, or `code`.
#[derive(Debug, Clone)]
pub enum InlineChunk {
    Plain(String),
    Bold(String),
    Code(String),
}

fn parse_inline(line: &str) -> Vec<InlineChunk> {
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
            out.push(InlineChunk::Plain(rest.to_string()));
            break;
        };
        if pos > 0 {
            out.push(InlineChunk::Plain(rest[..pos].to_string()));
        }
        if is_bold {
            let after = &rest[pos + 2..];
            if let Some(end) = after.find("**") {
                if end > 0 {
                    out.push(InlineChunk::Bold(after[..end].to_string()));
                }
                rest = &after[end + 2..];
            } else {
                out.push(InlineChunk::Plain(rest[pos..pos + 2].to_string()));
                rest = after;
            }
        } else {
            let after = &rest[pos + 1..];
            if let Some(end) = after.find('`') {
                if end > 0 {
                    out.push(InlineChunk::Code(after[..end].to_string()));
                }
                rest = &after[end + 1..];
            } else {
                out.push(InlineChunk::Plain(rest[pos..pos + 1].to_string()));
                rest = after;
            }
        }
    }
    out
}

/// A pre-parsed Markdown block, cached per chat turn so the raw body text is
/// only parsed when the message actually changes.
#[derive(Debug, Clone)]
pub enum MdBlock {
    Spacer,
    Heading(u8, Vec<InlineChunk>),
    Bullet(Vec<InlineChunk>),
    Line(Vec<InlineChunk>),
    Code { lang: String, code: Vec<String> },
}

/// Parses a Markdown body into cached blocks. Run once per message change.
pub fn parse_markdown(body: &str) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut in_fence = false;
    let mut fence_lang = String::new();
    let mut fence_buf: Vec<String> = Vec::new();

    for line in body.lines() {
        let trimmed = line.trim_start();
        if let Some(after) = trimmed.strip_prefix("```") {
            if in_fence {
                blocks.push(MdBlock::Code {
                    lang: std::mem::take(&mut fence_lang),
                    code: std::mem::take(&mut fence_buf),
                });
                in_fence = false;
            } else {
                fence_lang = after.trim().to_string();
                in_fence = true;
            }
            continue;
        }
        if in_fence {
            fence_buf.push(line.to_string());
            continue;
        }
        if line.trim().is_empty() {
            blocks.push(MdBlock::Spacer);
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("### ") {
            blocks.push(MdBlock::Heading(3, parse_inline(h)));
        } else if let Some(h) = trimmed.strip_prefix("## ") {
            blocks.push(MdBlock::Heading(2, parse_inline(h)));
        } else if let Some(h) = trimmed.strip_prefix("# ") {
            blocks.push(MdBlock::Heading(1, parse_inline(h)));
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            blocks.push(MdBlock::Bullet(parse_inline(item)));
        } else {
            blocks.push(MdBlock::Line(parse_inline(line)));
        }
    }

    if in_fence && !fence_buf.is_empty() {
        blocks.push(MdBlock::Code {
            lang: std::mem::take(&mut fence_lang),
            code: fence_buf,
        });
    }
    blocks
}

fn inline_rich<'a, M: Clone + 'static>(
    chunks: &'a [InlineChunk],
    th: GTheme,
    size: f32,
    base_color: Color,
    all_bold: bool,
) -> Element<'a, M> {
    let mut spans = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        match chunk {
            InlineChunk::Plain(s) => {
                spans.push(
                    span(s.as_str())
                        .font(if all_bold { MONO_BOLD } else { PROSE })
                        .size(size)
                        .color(base_color),
                );
            }
            InlineChunk::Bold(s) => {
                spans.push(span(s.as_str()).font(MONO_BOLD).size(size).color(th.text));
            }
            InlineChunk::Code(s) => {
                spans.push(
                    span(s.as_str())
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

/// Renders cached blocks into crisp themed `iced` widgets.
pub fn render_blocks<'a, M: Clone + 'static>(blocks: &'a [MdBlock], th: GTheme) -> Element<'a, M> {
    let mut col = Column::new().spacing(4).width(Length::Fill);
    for block in blocks {
        match block {
            MdBlock::Spacer => col = col.push(Space::with_height(4)),
            MdBlock::Heading(3, chunks) => {
                col = col.push(inline_rich(chunks, th, 13.5, th.accent_soft, true));
            }
            MdBlock::Heading(2, chunks) => {
                col = col.push(inline_rich(chunks, th, 14.5, th.accent_soft, true));
            }
            MdBlock::Heading(1, chunks) => {
                col = col.push(inline_rich(chunks, th, 16.0, th.text, true));
            }
            // `parse_markdown` only emits levels 1-3 today; render any future
            // deeper headings like an H3 so this match stays exhaustive.
            MdBlock::Heading(_, chunks) => {
                col = col.push(inline_rich(chunks, th, 13.5, th.accent_soft, true));
            }
            MdBlock::Bullet(chunks) => {
                col = col.push(
                    row![
                        text("•").font(MONO_BOLD).size(13.0).color(th.accent_soft),
                        inline_rich(chunks, th, 13.2, th.text, false),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Start),
                );
            }
            MdBlock::Line(chunks) => {
                col = col.push(inline_rich(chunks, th, 13.3, th.text, false));
            }
            MdBlock::Code { lang, code } => {
                let mut block_col = Column::new().spacing(4).width(Length::Shrink);
                if !lang.is_empty() {
                    block_col =
                        block_col.push(text(lang.clone()).font(MONO_BOLD).size(9.5).color(th.muted));
                }
                block_col = block_col.push(text(code.join("\n")).font(MONO).size(11.5).color(th.text));
                col = col.push(
                    container(
                        scrollable(block_col)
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
            }
        }
    }
    col.into()
}
