//! Markdown as styled text, by the theme the config gives. Without a theme all of it is plain.

mod table;

use std::sync::Arc;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use serde::Deserialize;

use self::table::Table;
use super::text::{draw, size_of, KnownSizes};
use crate::frame::{cells, Cell, Frame};
use crate::layout::{Limits, Rect, Size};
use crate::letters::text_width;
use crate::style::Style;
use crate::wrap::Wrap;

#[derive(Debug, Deserialize)]
pub(crate) struct Markdown {
    pub(crate) key: Option<String>,
    source: String,
    #[serde(default)]
    theme: Box<Theme>,
    #[serde(skip)]
    sizes: KnownSizes,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Theme {
    bold: Style,
    italic: Style,
    strikethrough: Style,
    link: Style,
    code: Style,
    code_block: Style,
    blockquote: Style,
    list_marker: Style,
    /// By their level.
    headings: [Heading; 6],
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
struct Heading {
    /// A character to put before the heading, such as `●`.
    prefix: Option<char>,
    #[serde(flatten)]
    style: Style,
}

impl Markdown {
    pub(crate) fn append(&mut self, text: &str) {
        self.source.push_str(text);
        self.sizes = KnownSizes::default();
    }

    /// Take over from the same widget of the view before.
    pub(crate) fn go_on_as(&mut self, old: Self) {
        if self.source == old.source && self.theme == old.theme {
            self.sizes = old.sizes;
        }
    }

    pub(crate) fn lay_out(&mut self, limits: Limits) -> Size {
        self.sizes.get(limits).unwrap_or_else(|| {
            let size = size_of(&self.cells(limits.max.width), Wrap::Word, limits);
            self.sizes.add(limits, size)
        })
    }

    pub(crate) fn draw(&self, rect: Rect, out: &mut Frame) {
        let text = self.cells(rect.size.width);
        draw(&text, Wrap::Word, Style::default(), rect, out);
    }

    /// The text with a line break after every block. Tables, rules and the background of code
    /// are made to fit `width`; the rest is left to wrap.
    fn cells(&self, width: usize) -> Vec<Cell> {
        let mut writer = Writer {
            theme: *self.theme,
            width,
            out: Vec::new(),
            has_blocks: false,
            at_line_start: true,
            styles: Vec::new(),
            link: None,
            lists: Vec::new(),
            in_code_block: false,
            after_mark: false,
            table: None,
        };
        for event in Parser::new_ext(&self.source, Options::all()) {
            writer.handle(event);
        }
        writer.out
    }
}

struct Writer {
    theme: Theme,
    width: usize,
    out: Vec<Cell>,
    /// A block has begun, so the next one needs a blank row before it.
    has_blocks: bool,
    at_line_start: bool,
    /// Of what is open around the text, each with those before it.
    styles: Vec<Style>,
    link: Option<Arc<String>>,
    /// The number of the next item in each open list, if it has numbers.
    lists: Vec<Option<u64>>,
    in_code_block: bool,
    /// The mark of an item or a quote is on this line, and its first paragraph goes beside it.
    after_mark: bool,
    table: Option<Table>,
}

impl Writer {
    fn handle(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) if self.in_code_block => self.push_code(&text),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                self.push(&text, self.style());
            }
            Event::Code(text) => self.push(&text, self.theme.code),
            // A line break of the source stays one, unlike in a browser: a model may repeat
            // the lines of a command as they were.
            Event::SoftBreak | Event::HardBreak => self.end_line(),
            Event::Rule => {
                self.start_block();
                self.push(&"─".repeat(self.width), Style::default());
                self.end_line();
            }
            Event::TaskListMarker(checked) => {
                let mark = if checked { "[x] " } else { "[ ] " };
                self.push(mark, self.theme.list_marker);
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
                let Heading { style, prefix } = self.theme.headings[level as usize - 1];
                if let Some(prefix) = prefix {
                    self.push(&format!("{prefix} "), style);
                }
                self.styles.push(style);
            }
            Tag::BlockQuote(_) => {
                self.start_block();
                self.push("▎ ", self.theme.blockquote);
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
            Tag::Item => self.start_item(),
            Tag::Strong => self.style_with(self.theme.bold),
            Tag::Emphasis => self.style_with(self.theme.italic),
            Tag::Strikethrough => self.style_with(self.theme.strikethrough),
            Tag::Link { dest_url, .. } => {
                self.style_with(self.theme.link);
                self.link = Some(Arc::new(dest_url.into_string()));
            }
            // How wide the columns are is known only after the last cell.
            Tag::Table(_) => {
                self.start_block();
                self.table = Some(Table::default());
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.end_line(),
            TagEnd::Heading(_) => {
                self.styles.pop();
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
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link => {
                self.styles.pop();
                self.link = None;
            }
            TagEnd::TableCell => self.table.iter_mut().for_each(Table::end_cell),
            TagEnd::TableHead | TagEnd::TableRow => {
                self.table.iter_mut().for_each(Table::end_row);
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.out.extend(table.draw(self.width));
                }
            }
            _ => {}
        }
    }

    fn start_item(&mut self) {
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
        self.push(&mark, self.theme.list_marker);
        self.after_mark = true;
    }

    /// The style of text here.
    fn style(&self) -> Style {
        self.styles.last().copied().unwrap_or_default()
    }

    fn style_with(&mut self, more: Style) {
        self.styles.push(self.style().with(more));
    }

    /// The background of code fills whole rows, so each line is padded to the full width.
    fn push_code(&mut self, text: &str) {
        let style = self.theme.code_block;
        for (at, line) in text.split('\n').enumerate() {
            if at > 0 {
                self.out.push(Cell::new('\n', Style::default()));
            }
            let pad = self.width.saturating_sub(text_width(line));
            self.out.extend(cells(line, style));
            self.out
                .extend(std::iter::repeat_n(Cell::blank(style), pad));
            self.at_line_start = line.is_empty();
        }
    }

    fn push(&mut self, text: &str, style: Style) {
        let link = &self.link;
        let cells = cells(text, style).map(|mut cell| {
            cell.link.clone_from(link);
            cell
        });
        match &mut self.table {
            Some(table) => table.cell.extend(cells),
            None => {
                self.out.extend(cells);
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
