//! Markdown laid out the way it is meant to be read.

use std::ops::Range;

use gpui::{
    AnyElement, App, ElementId, FontStyle, FontWeight, HighlightStyle, Hsla, InteractiveText,
    IntoElement, SharedString, StrikethroughStyle, StyledText, UnderlineStyle, div, prelude::*, px,
};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::highlight::highlight;
use crate::theme::{Theme, theme};

#[derive(Debug, PartialEq)]
pub enum Block {
    Heading(u8, Inline),
    Paragraph(Inline),
    Code(SharedString, Vec<(Range<usize>, Hsla)>),
    Quote(Vec<Block>),
    List(Option<u64>, Vec<Item>),
    Table(Vec<Vec<Inline>>),
    Rule,
}

#[derive(Debug, Default, PartialEq)]
pub struct Item {
    /// Whether the box of a task is ticked.
    done: Option<bool>,
    blocks: Vec<Block>,
}

/// Text with parts that look different.
#[derive(Debug, Default, PartialEq)]
pub struct Inline {
    text: String,
    styles: Vec<(Range<usize>, Style)>,
    links: Vec<(Range<usize>, String)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Style {
    bold: bool,
    italic: bool,
    struck: bool,
    code: bool,
    link: bool,
}

/// Something that is still open while the events go by.
enum Open {
    Quote(Vec<Block>),
    List(Option<u64>, Vec<Item>),
    Item(Item),
    Table(Vec<Vec<Inline>>),
}

#[derive(Default)]
struct Builder {
    done: Vec<Block>,
    open: Vec<Open>,
    inline: Inline,
    style: Style,
    link: Option<(usize, String)>,
}

impl Builder {
    fn add(&mut self, block: Block) {
        match self.open.last_mut() {
            Some(Open::Quote(blocks)) => blocks.push(block),
            Some(Open::Item(item)) => item.blocks.push(block),
            _ => self.done.push(block),
        }
    }

    fn write(&mut self, text: &str, style: Style) {
        let start = self.inline.text.len();
        self.inline.text.push_str(text);
        if style != Style::default() {
            let range = start..self.inline.text.len();
            self.inline.styles.push((range, style));
        }
    }

    fn take_inline(&mut self) -> Inline {
        std::mem::take(&mut self.inline)
    }

    /// The text of a tight list item is not inside a paragraph.
    fn flush(&mut self) {
        if !self.inline.text.is_empty() {
            let inline = self.take_inline();
            self.add(Block::Paragraph(inline));
        }
    }
}

pub fn parse(text: &str, dark: bool) -> Vec<Block> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut builder = Builder::default();
    let mut code: Option<(String, String)> = None;
    for event in Parser::new_ext(text, options) {
        match event {
            Event::Start(tag) => match tag {
                Tag::BlockQuote(_) => {
                    builder.flush();
                    builder.open.push(Open::Quote(Vec::new()));
                }
                Tag::List(start) => {
                    builder.flush();
                    builder.open.push(Open::List(start, Vec::new()));
                }
                Tag::Item => builder.open.push(Open::Item(Item::default())),
                Tag::Table(_) => builder.open.push(Open::Table(Vec::new())),
                Tag::TableHead | Tag::TableRow => {
                    if let Some(Open::Table(rows)) = builder.open.last_mut() {
                        rows.push(Vec::new());
                    }
                }
                Tag::CodeBlock(kind) => {
                    builder.flush();
                    let language = match kind {
                        CodeBlockKind::Fenced(info) => info
                            .split([' ', ','])
                            .next()
                            .unwrap_or_default()
                            .to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code = Some((language, String::new()));
                }
                Tag::Strong => builder.style.bold = true,
                Tag::Emphasis => builder.style.italic = true,
                Tag::Strikethrough => builder.style.struck = true,
                Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                    builder.style.link = true;
                    builder.link = Some((builder.inline.text.len(), dest_url.to_string()));
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => builder.flush(),
                TagEnd::Heading(level) => {
                    let inline = builder.take_inline();
                    builder.add(Block::Heading(depth(level), inline));
                }
                TagEnd::CodeBlock => {
                    if let Some((language, text)) = code.take() {
                        let text = text.trim_end().to_string();
                        let colors = highlight(&text, &language, dark);
                        builder.add(Block::Code(text.into(), colors));
                    }
                }
                TagEnd::BlockQuote(_) => {
                    builder.flush();
                    if let Some(Open::Quote(blocks)) = builder.open.pop() {
                        builder.add(Block::Quote(blocks));
                    }
                }
                TagEnd::Item => {
                    builder.flush();
                    if let Some(Open::Item(item)) = builder.open.pop()
                        && let Some(Open::List(_, items)) = builder.open.last_mut()
                    {
                        items.push(item);
                    }
                }
                TagEnd::List(_) => {
                    if let Some(Open::List(start, items)) = builder.open.pop() {
                        builder.add(Block::List(start, items));
                    }
                }
                TagEnd::TableCell => {
                    let inline = builder.take_inline();
                    if let Some(Open::Table(rows)) = builder.open.last_mut()
                        && let Some(row) = rows.last_mut()
                    {
                        row.push(inline);
                    }
                }
                TagEnd::Table => {
                    if let Some(Open::Table(rows)) = builder.open.pop() {
                        builder.add(Block::Table(rows));
                    }
                }
                TagEnd::Strong => builder.style.bold = false,
                TagEnd::Emphasis => builder.style.italic = false,
                TagEnd::Strikethrough => builder.style.struck = false,
                TagEnd::Link | TagEnd::Image => {
                    builder.style.link = false;
                    if let Some((start, url)) = builder.link.take() {
                        let range = start..builder.inline.text.len();
                        builder.inline.links.push((range, url));
                    }
                }
                _ => {}
            },
            Event::Text(text) => match &mut code {
                Some((_, code)) => code.push_str(&text),
                None => builder.write(&text, builder.style),
            },
            Event::Code(text) => {
                let style = Style {
                    code: true,
                    ..builder.style
                };
                builder.write(&text, style);
            }
            Event::InlineHtml(tag) => match tag_name(&tag) {
                "br" => builder.write("\n", Style::default()),
                name if TAGS.contains(&name) => {}
                // It is part of the text, such as a type like `Vec<String>`.
                _ => builder.write(&tag, builder.style),
            },
            Event::SoftBreak => builder.write(" ", Style::default()),
            Event::HardBreak => builder.write("\n", Style::default()),
            Event::Rule => builder.add(Block::Rule),
            Event::TaskListMarker(done) => {
                if let Some(Open::Item(item)) = builder.open.last_mut() {
                    item.done = Some(done);
                }
            }
            _ => {}
        }
    }
    builder.flush();
    builder.done
}

/// The tags that are left out of a text.
const TAGS: [&str; 26] = [
    "a", "abbr", "b", "center", "code", "del", "details", "div", "em", "font", "i", "img", "input",
    "ins", "kbd", "mark", "p", "picture", "small", "source", "span", "strong", "sub", "summary",
    "sup", "u",
];

fn tag_name(tag: &str) -> &str {
    let name = tag.trim_start_matches(['<', '/']);
    let end = name.find(|character: char| !character.is_ascii_alphanumeric());
    &name[..end.unwrap_or(name.len())]
}

fn depth(level: HeadingLevel) -> u8 {
    level as u8
}

pub fn render(blocks: &[Block], cx: &App) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(11.))
        .text_size(px(13.))
        .line_height(px(21.))
        .children(render_blocks(blocks, "block".into(), &theme(cx)))
        .into_any_element()
}

/// `path` tells the texts apart, so that each has its own state.
fn render_blocks(blocks: &[Block], path: SharedString, theme: &Theme) -> Vec<AnyElement> {
    blocks
        .iter()
        .enumerate()
        .map(|(index, block)| render_block(block, format!("{path}-{index}").into(), theme))
        .collect()
}

fn render_block(block: &Block, path: SharedString, theme: &Theme) -> AnyElement {
    match block {
        Block::Heading(level, inline) => {
            let (size, line) = match level {
                1 => (20., 28.),
                2 => (17., 25.),
                3 => (15., 23.),
                _ => (13., 21.),
            };
            div()
                .pt(px(4.))
                .text_size(px(size))
                .line_height(px(line))
                .font_weight(FontWeight::SEMIBOLD)
                .child(render_inline(inline, path, theme))
                .into_any_element()
        }
        Block::Paragraph(inline) => div()
            .child(render_inline(inline, path, theme))
            .into_any_element(),
        Block::Code(text, colors) => {
            let highlights = colors.iter().map(|(range, color)| {
                let style = HighlightStyle {
                    color: Some(*color),
                    ..HighlightStyle::default()
                };
                (range.clone(), style)
            });
            div()
                .p(px(10.))
                .rounded(px(8.))
                .bg(theme.raised)
                .font_family(super::MONOSPACE)
                .text_size(px(12.))
                .line_height(px(19.))
                .child(StyledText::new(text.clone()).with_highlights(highlights))
                .into_any_element()
        }
        Block::Quote(blocks) => div()
            .pl(px(12.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .border_l_2()
            .border_color(theme.accent.opacity(0.6))
            .text_color(theme.secondary)
            .children(render_blocks(blocks, path, theme))
            .into_any_element(),
        Block::List(start, items) => div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(items.iter().enumerate().map(|(index, item)| {
                let mark: SharedString = match (item.done, start) {
                    (Some(true), _) => "☑".into(),
                    (Some(false), _) => "☐".into(),
                    (None, Some(start)) => format!("{}.", start + index as u64).into(),
                    (None, None) => "•".into(),
                };
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w(px(16.))
                            .flex_none()
                            .text_color(theme.tertiary)
                            .child(mark),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .children(render_blocks(
                                &item.blocks,
                                format!("{path}-{index}").into(),
                                theme,
                            )),
                    )
            }))
            .into_any_element(),
        Block::Table(rows) => div()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .children(rows.iter().enumerate().map(|(row, cells)| {
                div()
                    .flex()
                    .when(row == 0, |this| {
                        this.bg(theme.raised).font_weight(FontWeight::MEDIUM)
                    })
                    .when(row > 0, |this| this.border_t_1().border_color(theme.border))
                    .children(cells.iter().enumerate().map(|(column, cell)| {
                        let path = format!("{path}-{row}-{column}").into();
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(10.))
                            .py(px(5.))
                            .child(render_inline(cell, path, theme))
                    }))
            }))
            .into_any_element(),
        Block::Rule => div().h(px(1.)).bg(theme.border).into_any_element(),
    }
}

fn render_inline(inline: &Inline, path: SharedString, theme: &Theme) -> AnyElement {
    let highlights = inline.styles.iter().map(|(range, style)| {
        let highlight = HighlightStyle {
            color: style.link.then_some(theme.accent),
            font_weight: style.bold.then_some(FontWeight::SEMIBOLD),
            font_style: style.italic.then_some(FontStyle::Italic),
            background_color: style.code.then_some(theme.key),
            underline: style.link.then(|| UnderlineStyle {
                thickness: px(1.),
                color: Some(theme.accent.opacity(0.4)),
                wavy: false,
            }),
            strikethrough: style.struck.then(|| StrikethroughStyle {
                thickness: px(1.),
                color: None,
            }),
            ..HighlightStyle::default()
        };
        (range.clone(), highlight)
    });
    let text = StyledText::new(inline.text.clone()).with_highlights(highlights);
    if inline.links.is_empty() {
        return text.into_any_element();
    }
    let ranges = inline
        .links
        .iter()
        .map(|(range, _)| range.clone())
        .collect();
    let urls: Vec<String> = inline.links.iter().map(|(_, url)| url.clone()).collect();
    InteractiveText::new(ElementId::Name(path), text)
        .on_click(ranges, move |index, _, cx| {
            // Relative links lead nowhere from here.
            if urls[index].contains("://") || urls[index].starts_with("mailto:") {
                cx.open_url(&urls[index]);
            }
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Inline {
        Inline {
            text: text.into(),
            ..Inline::default()
        }
    }

    #[test]
    fn blocks_nest_as_they_are_written() {
        let text = "# Title\n\nOne\ntwo\n\n> quoted\n\n1. first\n2. second\n   - inner\n\n---\n";
        let item = |blocks| Item { done: None, blocks };
        assert_eq!(
            parse(text, true),
            [
                Block::Heading(1, plain("Title")),
                Block::Paragraph(plain("One two")),
                Block::Quote(vec![Block::Paragraph(plain("quoted"))]),
                Block::List(
                    Some(1),
                    vec![
                        item(vec![Block::Paragraph(plain("first"))]),
                        item(vec![
                            Block::Paragraph(plain("second")),
                            Block::List(None, vec![item(vec![Block::Paragraph(plain("inner"))])]),
                        ]),
                    ],
                ),
                Block::Rule,
            ]
        );
    }

    #[test]
    fn styles_and_links_cover_their_text() {
        let blocks = parse("a **b `c`** [d](https://e.f)", true);
        let [Block::Paragraph(inline)] = blocks.as_slice() else {
            panic!("one paragraph")
        };
        assert_eq!(inline.text, "a b c d");
        assert_eq!(inline.links, [(6..7, "https://e.f".to_string())]);
        let code = inline.styles.iter().find(|(_, style)| style.code).unwrap();
        assert!(code.0 == (4..5) && code.1.bold);
    }

    #[test]
    fn tables_and_tasks_are_read() {
        let blocks = parse(
            "| a | b |\n|---|---|\n| 1 | 2 |\n\n- [x] done\n- [ ] open\n",
            true,
        );
        let [Block::Table(rows), Block::List(None, items)] = blocks.as_slice() else {
            panic!("a table and a list")
        };
        assert_eq!(rows, &[[plain("a"), plain("b")], [plain("1"), plain("2")]]);
        assert_eq!([items[0].done, items[1].done], [Some(true), Some(false)]);
    }

    #[test]
    fn only_real_tags_are_left_out() {
        let text = |source: &str| match parse(source, true).as_slice() {
            [Block::Paragraph(inline)] => inline.text.to_string(),
            _ => panic!("one paragraph"),
        };
        assert_eq!(
            text("returns Vec<String> and Option<T>"),
            "returns Vec<String> and Option<T>"
        );
        assert_eq!(text("press <kbd>K</kbd><br/>now"), "press K\nnow");
    }
}
