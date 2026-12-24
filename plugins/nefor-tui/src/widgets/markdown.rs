//! Markdown as styled text, by the theme the config gives. Without a theme all
//! of it is plain.
//!
//! The text is made anew for each measure and drawing: it is fast enough and
//! nothing has to be kept in step.

mod table;

use std::sync::Arc;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::desc::{HeadingStyle, MarkdownTheme, Style, WidgetDescription};
use crate::frame::{styled, text_width, FrameBuffer, StyledChar};
use crate::instance::WidgetInstance;
use crate::layout::{Constraints, Rect, Size};
use crate::widgets::text::{measure_styled_rows, paint_styled_rows};
use crate::wrap::wrap_styled;
use table::Table;

pub(crate) fn layout_markdown(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let WidgetDescription::Markdown {
        source,
        theme,
        wrap,
        ..
    } = &inst.last_desc
    else {
        return Size::default();
    };
    let chars = render(source, theme.as_ref(), c.max_width.into());
    measure_styled_rows(&wrap_styled(&chars, c.max_width, *wrap), c)
}

pub(crate) fn paint_markdown(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let WidgetDescription::Markdown {
        source,
        theme,
        wrap,
        ..
    } = &inst.last_desc
    else {
        return;
    };
    let chars = render(source, theme.as_ref(), rect.width.into());
    paint_styled_rows(&wrap_styled(&chars, rect.width, *wrap), rect, out);
}

/// The text of `source` with a line break after every block. Tables, rules and
/// the background of code are made to fit `width`; the rest is left to wrap.
fn render(source: &str, theme: Option<&MarkdownTheme>, width: usize) -> Vec<StyledChar> {
    let mut walker = Walker::new(theme, width);
    for event in Parser::new_ext(source, Options::all()) {
        walker.handle(event);
    }
    walker.out
}

#[derive(Default)]
pub(crate) struct InlineStyleStack {
    bold: u32,
    italic: u32,
    links: Vec<Arc<str>>,
    strikethrough: u32,
}

/// Tracks block context so newlines / list markers / blockquote marks
/// can be emitted at block boundaries.
pub(crate) struct Walker<'a> {
    theme: Option<&'a MarkdownTheme>,
    width: usize,
    out: Vec<StyledChar>,
    inline: InlineStyleStack,
    /// Current heading level if inside a heading start..end pair.
    heading_level: Option<HeadingLevel>,
    /// `Some(bool)` (ordered = true / false) when inside a list. Stack
    /// to track nested lists.
    list_stack: Vec<ListContext>,
    /// `true` while the next text run is the body of a code-block.
    in_code_block: bool,
    /// `true` if any visible block has been emitted; used to decide
    /// whether a leading newline is needed before the next block.
    started: bool,
    /// `true` if the most recent character emitted is `\n`. Suppresses
    /// duplicate newline emissions when blocks butt up against each
    /// other (e.g., end-of-paragraph then start-of-list).
    at_line_start: bool,
    /// `true` after `Tag::Item` emits its marker but before the item's
    /// content paragraph starts. Suppresses the paragraph-start newline
    /// so `1. ` and the body sit on the same line.
    suppress_next_paragraph_break: bool,
    /// Set while processing a GFM table. Cell text is accumulated here
    /// rather than emitted into `out` so the whole grid can be measured
    /// and aligned at end-of-table.
    table: Option<Table>,
}

pub(crate) struct ListContext {
    ordered: bool,
    /// 1-based item counter for ordered lists.
    next_index: u64,
}

impl<'a> Walker<'a> {
    fn new(theme: Option<&'a MarkdownTheme>, width: usize) -> Self {
        Walker {
            theme,
            width,
            out: Vec::new(),
            inline: InlineStyleStack::default(),
            heading_level: None,
            list_stack: Vec::new(),
            in_code_block: false,
            started: false,
            at_line_start: true,
            suppress_next_paragraph_break: false,
            table: None,
        }
    }

    fn handle(&mut self, ev: Event<'_>) {
        match ev {
            Event::Start(tag) => self.start_tag(tag),
            Event::End(tag) => self.end_tag(tag),
            Event::Text(t) => {
                let s = self.current_inline_style();
                if self.in_code_block {
                    self.emit_code_block_text(&t, s);
                } else {
                    self.emit_str(&t, s);
                }
            }
            Event::Code(t) => {
                let s = self.theme.and_then(|th| th.code).unwrap_or_default();
                self.emit_str(&t, s);
            }
            Event::SoftBreak | Event::HardBreak => {
                // Terminal markdown convention (mdcat/glow/bat): a
                // newline in the source becomes a real line break, not
                // a space. CommonMark's HTML rendering folds soft
                // breaks because CSS reflows the paragraph; in a TTY
                // the wrap pass already handles word/char wrapping at
                // the column budget, so collapsing soft breaks to
                // spaces erases the source's row structure (e.g. a
                // bash tool output relayed verbatim into assistant
                // text — `total 16\nfile1\nfile2\n…` would render as
                // one wrapped paragraph). Emit `\n`; the layout pass
                // splits on it before applying the wrap mode.
                self.emit_str("\n", Style::default());
                self.at_line_start = true;
            }
            Event::Rule => {
                self.ensure_block_separator();
                self.emit_str(&"─".repeat(self.width), Style::default());
                self.emit_str("\n", Style::default());
            }
            // Inline HTML, footnote refs, task-list markers, etc. are
            // surfaced as raw text — keep behaviour simple.
            Event::Html(t) | Event::InlineHtml(t) => {
                let s = self.current_inline_style();
                self.emit_str(&t, s);
            }
            Event::TaskListMarker(checked) => {
                let marker = if checked { "[x] " } else { "[ ] " };
                let s = self.theme.and_then(|th| th.list_marker).unwrap_or_default();
                self.emit_str(marker, s);
            }
            Event::FootnoteReference(_) | Event::DisplayMath(_) | Event::InlineMath(_) => {
                // Out-of-scope for v1; keep as plain text would require
                // extracting the raw event payload. Skip silently.
            }
        }
    }

    fn start_tag(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                if self.suppress_next_paragraph_break {
                    self.suppress_next_paragraph_break = false;
                    self.started = true;
                } else {
                    self.ensure_block_separator();
                }
            }
            Tag::Heading { level, .. } => {
                self.ensure_block_separator();
                self.heading_level = Some(level);
                if let Some(hs) = self.heading_at(level) {
                    if let Some(p) = hs.prefix {
                        let mut s = String::with_capacity(p.len_utf8() + 1);
                        s.push(p);
                        s.push(' ');
                        self.emit_str(&s, hs.style);
                    }
                }
            }
            Tag::BlockQuote(_) => {
                self.ensure_block_separator();
                // Emit a `▎ ` left-rail prefix at the start; the heavier
                // glyph reads more clearly as a quote indicator than a
                // bare `>`. For multiline quotes we don't try to prefix
                // every wrapped line — that's a layout-pass concern and
                // we keep the walker simple.
                let s = self.theme.and_then(|th| th.blockquote).unwrap_or_default();
                self.emit_str("▎ ", s);
                // Same trick as Tag::Item: pulldown wraps the quote body
                // in a Tag::Paragraph that would otherwise insert its
                // own blank-line separator and push the body to the next
                // line, leaving `▎ ` orphaned on its own row.
                self.suppress_next_paragraph_break = true;
            }
            Tag::CodeBlock(_) => {
                self.ensure_block_separator();
                self.in_code_block = true;
            }
            Tag::List(start_n) => {
                self.ensure_block_separator();
                self.list_stack.push(ListContext {
                    ordered: start_n.is_some(),
                    next_index: start_n.unwrap_or(1),
                });
            }
            Tag::Item => {
                self.ensure_at_line_start();
                let s = self.theme.and_then(|th| th.list_marker).unwrap_or_default();
                let indent = self.list_stack.len().saturating_sub(1);
                if indent > 0 {
                    self.emit_str(&"  ".repeat(indent), Style::default());
                }
                if let Some(top) = self.list_stack.last_mut() {
                    if top.ordered {
                        let label = format!("{}. ", top.next_index);
                        top.next_index += 1;
                        self.emit_str(&label, s);
                    } else {
                        self.emit_str("- ", s);
                    }
                }
                self.suppress_next_paragraph_break = true;
            }
            Tag::Strong => self.inline.bold += 1,
            Tag::Emphasis => self.inline.italic += 1,
            Tag::Strikethrough => self.inline.strikethrough += 1,
            Tag::Link { dest_url, .. } => self.inline.links.push((&*dest_url).into()),
            Tag::Image { .. } => { /* skip image alt; inline-text events still fire */ }
            // How wide the columns are is known only after the last cell.
            Tag::Table(_) => {
                self.ensure_block_separator();
                self.table = Some(Table::default());
            }
            Tag::TableCell => {
                if let Some(table) = self.table.as_mut() {
                    table.start_cell();
                }
            }
            // Footnotes / metadata blocks fall through — text events still
            // fire and we surface them as plain spans.
            _ => {}
        }
    }

    fn end_tag(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                self.emit_str("\n", Style::default());
                self.at_line_start = true;
            }
            TagEnd::Heading(_) => {
                self.heading_level = None;
                self.emit_str("\n", Style::default());
                self.at_line_start = true;
            }
            // The paragraph in it has mostly ended the line already.
            TagEnd::BlockQuote(_) => self.ensure_at_line_start(),
            TagEnd::CodeBlock => {
                self.in_code_block = false;
                if !self.at_line_start {
                    self.emit_str("\n", Style::default());
                    self.at_line_start = true;
                }
            }
            TagEnd::List(_) => {
                self.list_stack.pop();
            }
            TagEnd::Item if !self.at_line_start => {
                self.emit_str("\n", Style::default());
                self.at_line_start = true;
            }
            TagEnd::Item => {}
            TagEnd::Strong => self.inline.bold = self.inline.bold.saturating_sub(1),
            TagEnd::Emphasis => self.inline.italic = self.inline.italic.saturating_sub(1),
            TagEnd::Strikethrough => {
                self.inline.strikethrough = self.inline.strikethrough.saturating_sub(1)
            }
            TagEnd::Link => {
                self.inline.links.pop();
            }
            TagEnd::TableCell => {
                if let Some(table) = self.table.as_mut() {
                    table.end_cell();
                }
            }
            TagEnd::TableHead | TagEnd::TableRow => {
                if let Some(table) = self.table.as_mut() {
                    table.end_row();
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.ensure_at_line_start();
                    self.out.extend(table.draw(self.width));
                }
            }
            _ => {}
        }
    }

    /// Style for the current inline context. Last-wins semantics keep the output
    /// minimal and predictable; no theme produces neutral styling.
    fn current_inline_style(&self) -> Style {
        if self.in_code_block {
            return self.theme.and_then(|t| t.code_block).unwrap_or_default();
        }
        let mut style = Style::default();
        if let Some(level) = self.heading_level {
            style = self.heading_style(level).unwrap_or_default();
        }
        if self.inline.bold > 0 {
            if let Some(s) = self.theme.and_then(|t| t.bold) {
                style = merge_style(style, s);
            }
        }
        if self.inline.italic > 0 {
            if let Some(s) = self.theme.and_then(|t| t.italic) {
                style = merge_style(style, s);
            }
        }
        if !self.inline.links.is_empty() {
            if let Some(s) = self.theme.and_then(|t| t.link) {
                style = merge_style(style, s);
            }
        }
        if self.inline.strikethrough > 0 {
            if let Some(s) = self.theme.and_then(|t| t.strikethrough) {
                style = merge_style(style, s);
            }
        }
        style
    }

    fn heading_at(&self, level: HeadingLevel) -> Option<HeadingStyle> {
        let theme = self.theme?;
        match level {
            HeadingLevel::H1 => theme.h1,
            HeadingLevel::H2 => theme.h2,
            HeadingLevel::H3 => theme.h3,
            HeadingLevel::H4 => theme.h4,
            HeadingLevel::H5 => theme.h5,
            HeadingLevel::H6 => theme.h6,
        }
    }

    fn heading_style(&self, level: HeadingLevel) -> Option<Style> {
        self.heading_at(level).map(|hs| hs.style)
    }

    /// The background of code fills whole rows, so each line is padded to the
    /// full width.
    fn emit_code_block_text(&mut self, text: &str, style: Style) {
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

    fn emit_str(&mut self, text: &str, style: Style) {
        let link = self.inline.links.last().cloned();
        let chars = text.chars().map(|ch| StyledChar {
            ch,
            style,
            link: link.clone(),
        });
        match self.table.as_mut().and_then(|table| table.cell.as_mut()) {
            Some(cell) => cell.extend(chars),
            None => {
                self.out.extend(chars);
                if let Some(last) = text.chars().last() {
                    self.at_line_start = last == '\n';
                }
            }
        }
    }

    fn ensure_block_separator(&mut self) {
        if !self.started {
            self.started = true;
            return;
        }
        // Block boundaries (paragraph, heading, list, code-block,
        // blockquote, hr) get a blank line between them so prose stays
        // readable. End the current line if we're not already at line
        // start, then emit one more `\n` for the blank.
        if !self.at_line_start {
            self.emit_str("\n", Style::default());
        }
        self.emit_str("\n", Style::default());
        self.at_line_start = true;
        self.started = true;
    }

    fn ensure_at_line_start(&mut self) {
        if !self.at_line_start {
            self.emit_str("\n", Style::default());
            self.at_line_start = true;
        }
    }
}

/// Apply `over` on top of `base`. Each field on `over` wins when set;
/// boolean attributes OR together. Used to layer heading-style with
/// inline styles like bold or italic.
pub(crate) fn merge_style(base: Style, over: Style) -> Style {
    Style {
        fg: over.fg.or(base.fg),
        bg: over.bg.or(base.bg),
        bold: base.bold || over.bold,
        italic: base.italic || over.italic,
        underline: base.underline || over.underline,
        reverse: base.reverse || over.reverse,
        strikethrough: base.strikethrough || over.strikethrough,
    }
}

#[cfg(test)]
mod tests;
