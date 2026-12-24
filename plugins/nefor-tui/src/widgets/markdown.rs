//! Markdown as styled text, by the theme the config gives. Without a theme all
//! of it is plain.
//!
//! The text is made anew for each measure and drawing: it is fast enough and
//! nothing has to be kept in step.

mod table;

use std::sync::Arc;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::desc::{HeadingStyle, MarkdownTheme, Style};
use crate::frame::{styled, text_width, StyledChar};
use table::Table;

/// The text of `source` with a line break after every block. Tables, rules and
/// the background of code are made to fit `width`; the rest is left to wrap.
pub(crate) fn render(source: &str, theme: Option<&MarkdownTheme>, width: usize) -> Vec<StyledChar> {
    let mut walker = Walker::new(theme.copied().unwrap_or_default(), width);
    for event in Parser::new_ext(source, Options::all()) {
        walker.handle(event);
    }
    walker.out
}

struct Walker {
    theme: MarkdownTheme,
    width: usize,
    out: Vec<StyledChar>,
    /// A block has begun, so the next one needs a blank row before it.
    has_blocks: bool,
    at_line_start: bool,
    heading: Option<HeadingStyle>,
    /// How many of each are open around the text.
    bold: u32,
    italic: u32,
    strikethrough: u32,
    links: Vec<Arc<str>>,
    /// The number of the next item in each open list, if it has numbers.
    lists: Vec<Option<u64>>,
    in_code_block: bool,
    /// The mark of an item or a quote is on this line, and its first paragraph
    /// goes beside it.
    after_mark: bool,
    table: Option<Table>,
}

impl Walker {
    fn new(theme: MarkdownTheme, width: usize) -> Self {
        Self {
            theme,
            width,
            out: Vec::new(),
            has_blocks: false,
            at_line_start: true,
            heading: None,
            bold: 0,
            italic: 0,
            strikethrough: 0,
            links: Vec::new(),
            lists: Vec::new(),
            in_code_block: false,
            after_mark: false,
            table: None,
        }
    }

    fn handle(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) if self.in_code_block => self.push_code(&text),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                self.push(&text, self.text_style());
            }
            Event::Code(text) => self.push(&text, self.theme.code.unwrap_or_default()),
            // A line break of the source stays one, unlike in a browser: a
            // model may repeat the lines of a command as they were.
            Event::SoftBreak | Event::HardBreak => self.end_line(),
            Event::Rule => {
                self.start_block();
                self.push(&"─".repeat(self.width), Style::default());
                self.end_line();
            }
            Event::TaskListMarker(checked) => {
                let mark = if checked { "[x] " } else { "[ ] " };
                self.push(mark, self.theme.list_marker.unwrap_or_default());
            }
            Event::FootnoteReference(_) | Event::DisplayMath(_) | Event::InlineMath(_) => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph if self.after_mark => self.after_mark = false,
            Tag::Paragraph => self.start_block(),
            Tag::Heading { level, .. } => {
                self.start_block();
                let heading = self.heading_style(level);
                if let Some(prefix) = heading.prefix {
                    self.push(&format!("{prefix} "), heading.style);
                }
                self.heading = Some(heading);
            }
            Tag::BlockQuote(_) => {
                self.start_block();
                self.push("▎ ", self.theme.blockquote.unwrap_or_default());
                self.after_mark = true;
            }
            Tag::CodeBlock(_) => {
                self.start_block();
                self.in_code_block = true;
            }
            Tag::List(first) => {
                self.start_block();
                self.lists.push(first);
            }
            Tag::Item => {
                self.finish_line();
                let indent = "  ".repeat(self.lists.len().saturating_sub(1));
                self.push(&indent, Style::default());
                let mark = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        *number += 1;
                        format!("{}. ", *number - 1)
                    }
                    _ => "- ".to_owned(),
                };
                self.push(&mark, self.theme.list_marker.unwrap_or_default());
                self.after_mark = true;
            }
            Tag::Strong => self.bold += 1,
            Tag::Emphasis => self.italic += 1,
            Tag::Strikethrough => self.strikethrough += 1,
            Tag::Link { dest_url, .. } => self.links.push((&*dest_url).into()),
            // How wide the columns are is known only after the last cell.
            Tag::Table(_) => {
                self.start_block();
                self.table = Some(Table::default());
            }
            Tag::TableCell => {
                if let Some(table) = &mut self.table {
                    table.start_cell();
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.end_line(),
            TagEnd::Heading(_) => {
                self.heading = None;
                self.end_line();
            }
            TagEnd::CodeBlock => {
                self.in_code_block = false;
                self.finish_line();
            }
            TagEnd::BlockQuote(_) | TagEnd::Item => self.finish_line(),
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::Strong => self.bold -= 1,
            TagEnd::Emphasis => self.italic -= 1,
            TagEnd::Strikethrough => self.strikethrough -= 1,
            TagEnd::Link => {
                self.links.pop();
            }
            TagEnd::TableCell => {
                if let Some(table) = &mut self.table {
                    table.end_cell();
                }
            }
            TagEnd::TableHead | TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    table.end_row();
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.out.extend(table.draw(self.width));
                }
            }
            _ => {}
        }
    }

    /// The style of text here: of the heading, with everything around the text
    /// laid over it.
    fn text_style(&self) -> Style {
        let theme = &self.theme;
        let around = [
            (self.bold > 0, theme.bold),
            (self.italic > 0, theme.italic),
            (!self.links.is_empty(), theme.link),
            (self.strikethrough > 0, theme.strikethrough),
        ];
        let heading = self.heading.unwrap_or_default().style;
        let styles = around
            .into_iter()
            .filter_map(|(is_open, style)| style.filter(|_| is_open));
        styles.fold(heading, over)
    }

    fn heading_style(&self, level: HeadingLevel) -> HeadingStyle {
        let theme = &self.theme;
        let style = match level {
            HeadingLevel::H1 => theme.h1,
            HeadingLevel::H2 => theme.h2,
            HeadingLevel::H3 => theme.h3,
            HeadingLevel::H4 => theme.h4,
            HeadingLevel::H5 => theme.h5,
            HeadingLevel::H6 => theme.h6,
        };
        style.unwrap_or_default()
    }

    /// The background of code fills whole rows, so each line is padded to the
    /// full width.
    fn push_code(&mut self, text: &str) {
        let style = self.theme.code_block.unwrap_or_default();
        for (at, line) in text.split('\n').enumerate() {
            if at > 0 {
                self.out.push(StyledChar::new('\n', Style::default()));
            }
            let pad = self.width.saturating_sub(text_width(line));
            self.out.extend(styled(line, style));
            let blank = StyledChar::new(' ', style);
            self.out.extend(std::iter::repeat_n(blank, pad));
            self.at_line_start = line.is_empty();
        }
    }

    fn push(&mut self, text: &str, style: Style) {
        let link = self.links.last();
        let chars = text.chars().map(|ch| StyledChar {
            ch,
            style,
            link: link.cloned(),
        });
        match self.table.as_mut().and_then(|table| table.cell.as_mut()) {
            Some(cell) => cell.extend(chars),
            None => {
                self.out.extend(chars);
                self.at_line_start = text.ends_with('\n') || text.is_empty() && self.at_line_start;
            }
        }
    }

    fn end_line(&mut self) {
        self.push("\n", Style::default());
    }

    fn finish_line(&mut self) {
        if !self.at_line_start {
            self.end_line();
        }
    }

    /// Leave a blank row after the block before.
    fn start_block(&mut self) {
        if self.has_blocks {
            self.finish_line();
            self.end_line();
        }
        self.has_blocks = true;
    }
}

/// `style` with `more` laid over it.
fn over(style: Style, more: Style) -> Style {
    Style {
        fg: more.fg.or(style.fg),
        bg: more.bg.or(style.bg),
        bold: style.bold || more.bold,
        italic: style.italic || more.italic,
        underline: style.underline || more.underline,
        reverse: style.reverse || more.reverse,
        strikethrough: style.strikethrough || more.strikethrough,
    }
}
