//! Markdown as styled text, by the theme the config gives. Without a theme all
//! of it is plain.
//!
//! The text is made anew for each measure and drawing: it is fast enough and
//! nothing has to be kept in step.

mod table;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use unicode_width::UnicodeWidthChar;

use crate::desc::{HeadingStyle, MarkdownTheme, Style, WidgetDescription, WrapMode};
use crate::frame::{FrameBuffer, StyledChar};
use crate::instance::WidgetInstance;
use crate::layout::{Constraints, Rect, Size};
use crate::widgets::text::{measure_styled_rows, paint_styled_rows};
use crate::wrap::wrap_styled;
use table::TableState;

pub(crate) fn layout_markdown(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let chars = render_markdown_chars(inst, c.max_width);
    let wrap = match &inst.last_desc {
        WidgetDescription::Markdown { wrap, .. } => *wrap,
        _ => WrapMode::Word,
    };
    let rows = wrap_styled(&chars, c.max_width, wrap);
    measure_styled_rows(&rows, c)
}

pub(crate) fn paint_markdown(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let chars = render_markdown_chars(inst, rect.width);
    let wrap = match &inst.last_desc {
        WidgetDescription::Markdown { wrap, .. } => *wrap,
        _ => WrapMode::Word,
    };
    let rows = wrap_styled(&chars, rect.width, wrap);
    paint_styled_rows(&rows, rect, out);
}

pub(crate) fn render_markdown_chars(
    inst: &WidgetInstance,
    available_width: u16,
) -> Vec<StyledChar> {
    match &inst.last_desc {
        WidgetDescription::Markdown { source, theme, .. } => {
            // 0 = unconstrained (loose constraints with no parent budget);
            // pass `None` so the table renderer falls back to natural widths
            // rather than collapsing every column to the floor.
            let aw = if available_width == 0 {
                None
            } else {
                Some(available_width as usize)
            };
            render_to_styled_chars(source, theme.as_ref(), aw)
        }
        _ => Vec::new(),
    }
}

/// Render markdown `source` to a flat styled-char run, applying the
/// caller's `theme`. `theme = None` produces neutral output (no styles
/// applied anywhere). The result includes embedded `\n` characters
/// between blocks; the layout pass then wraps each line.
///
/// `available_width` is the column budget the caller has for table
/// rendering. When `Some(w)`, tables proportionally shrink columns so
/// the assembled grid fits within `w` visual columns. When `None`, the
/// table renderer falls back to its natural per-column widths (no cap).
pub fn render_to_styled_chars(
    source: &str,
    theme: Option<&MarkdownTheme>,
    available_width: Option<usize>,
) -> Vec<StyledChar> {
    let mut walker = Walker::new(theme, available_width);
    let parser = Parser::new_ext(source, Options::all());
    for ev in parser {
        walker.handle(ev);
    }
    walker.finish()
}

#[derive(Default)]
pub(crate) struct InlineStyleStack {
    bold: u32,
    italic: u32,
    links: Vec<Option<crate::link::LinkTarget>>,
    strikethrough: u32,
}

/// Tracks block context so newlines / list markers / blockquote marks
/// can be emitted at block boundaries.
pub(crate) struct Walker<'a> {
    theme: Option<&'a MarkdownTheme>,
    /// Column budget for tables. `None` = render at natural width;
    /// `Some(w)` = proportionally shrink to fit `w` columns.
    available_width: Option<usize>,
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
    table: Option<TableState>,
}

pub(crate) struct ListContext {
    ordered: bool,
    /// 1-based item counter for ordered lists.
    next_index: u64,
}

impl<'a> Walker<'a> {
    fn new(theme: Option<&'a MarkdownTheme>, available_width: Option<usize>) -> Self {
        Walker {
            theme,
            available_width,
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

    fn finish(self) -> Vec<StyledChar> {
        self.out
    }

    fn handle(&mut self, ev: Event<'_>) {
        match ev {
            Event::Start(tag) => self.start_tag(tag),
            Event::End(tag) => self.end_tag(tag),
            Event::Text(t) => {
                let s = self.current_inline_style();
                // Code-block lines get the full-rectangle treatment: pad
                // every line out to `available_width` with code_block-
                // styled spaces so the dark-grey background fills the
                // whole row of cells, not just the cells the source
                // text happened to occupy. Without this the painted
                // bg only shows behind the chars themselves and the
                // trailing whitespace of every line carries default
                // (terminal-bg) styling — visually a brownish patch
                // (terminal default bg blended with the dim glyph fg)
                // that ends mid-row, instead of a clean rectangle
                // (Bug A3 code block background).
                if self.in_code_block && self.available_width.is_some() {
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
                // Render `---` as a real horizontal rule across the pane
                // using `─` (U+2500). Falls back to a 60-cell rule when
                // available_width is unset (None or 0) so the rule still
                // looks like a divider rather than three literal dashes.
                self.ensure_block_separator();
                let width = self.available_width.filter(|w| *w > 0).unwrap_or(60);
                let line: String = "─".repeat(width);
                self.emit_str(&line, Style::default());
                self.emit_str("\n", Style::default());
                self.at_line_start = true;
                self.started = true;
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
            Tag::Link { dest_url, .. } => self
                .inline
                .links
                .push(Some(crate::link::LinkTarget::new(&dest_url))),
            Tag::Image { .. } => { /* skip image alt; inline-text events still fire */ }
            // GFM tables: accumulate cell content into a per-table grid,
            // then render the whole table at TagEnd::Table with padded
            // columns, a header divider, and per-cell smart wrapping.
            // We can't emit cells inline because column widths aren't
            // known until every cell is in.
            Tag::Table(_) => {
                self.ensure_block_separator();
                self.table = Some(TableState::default());
            }
            Tag::TableHead => {
                if let Some(t) = self.table.as_mut() {
                    t.current_row.clear();
                }
            }
            Tag::TableRow => {
                if let Some(t) = self.table.as_mut() {
                    t.current_row.clear();
                }
            }
            Tag::TableCell => {
                if let Some(t) = self.table.as_mut() {
                    t.current_cell = Some(Vec::new());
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
            TagEnd::BlockQuote(_) => {
                // The inner paragraph already emitted its terminating
                // `\n`; emitting another here would push a blank line
                // between this block and the next, fighting the
                // "lead with separator, never follow" rule that
                // `ensure_block_separator` enforces. Only finish the
                // line if for some reason we're mid-line.
                if !self.at_line_start {
                    self.emit_str("\n", Style::default());
                    self.at_line_start = true;
                }
            }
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
                if let Some(t) = self.table.as_mut() {
                    if let Some(cell) = t.current_cell.take() {
                        t.current_row.push(cell);
                    }
                }
            }
            TagEnd::TableHead => {
                if let Some(t) = self.table.as_mut() {
                    let row = std::mem::take(&mut t.current_row);
                    if !row.is_empty() {
                        t.rows.push(row);
                        t.header_rows = t.rows.len();
                    }
                }
            }
            TagEnd::TableRow => {
                if let Some(t) = self.table.as_mut() {
                    let row = std::mem::take(&mut t.current_row);
                    if !row.is_empty() {
                        t.rows.push(row);
                    }
                }
            }
            TagEnd::Table => {
                if let Some(state) = self.table.take() {
                    self.flush_table(state);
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

    /// Emit text inside a fenced/indented code block, padding each line
    /// to the caller's column budget with code_block-styled spaces so
    /// the bg fills the full rectangle (Bug A3). Splits `s` on `\n`,
    /// emits each line's chars verbatim with `style`, then emits enough
    /// trailing spaces with the same style to reach `available_width`,
    /// then the `\n` (also with the code_block style so any cell-level
    /// behaviour that depends on the newline's style stays consistent
    /// with the surrounding row).
    fn emit_code_block_text(&mut self, s: &str, style: Style) {
        let budget = self.available_width.unwrap_or(0);
        if budget == 0 {
            // Fallback: no column budget known, behave like the
            // non-code-block path.
            self.emit_str(s, style);
            return;
        }
        let lines: Vec<&str> = s.split('\n').collect();
        let last_idx = lines.len().saturating_sub(1);
        for (i, line) in lines.iter().enumerate() {
            // Count visual width of the line so the padding hits the
            // right column count for wide chars (CJK / emoji); using
            // `chars().count()` would under-pad when the line carries
            // any width-2 glyph.
            let mut w = 0usize;
            for ch in line.chars() {
                self.out.push(StyledChar {
                    ch,
                    style,
                    link: None,
                });
                w += UnicodeWidthChar::width(ch).unwrap_or(0);
            }
            if w < budget {
                for _ in 0..(budget - w) {
                    self.out.push(StyledChar {
                        ch: ' ',
                        style,
                        link: None,
                    });
                }
            }
            // Emit a `\n` between lines; pulldown_cmark closes the
            // block with a trailing newline already, so the last
            // segment is typically empty — don't add an extra `\n`.
            if i < last_idx {
                self.out.push(StyledChar {
                    ch: '\n',
                    style: Style::default(),
                    link: None,
                });
                self.at_line_start = true;
            } else {
                // Track whether we landed at a line boundary so the
                // surrounding block-separator logic keeps working.
                self.at_line_start = line.is_empty();
            }
        }
    }

    fn emit_str(&mut self, s: &str, style: Style) {
        // Inside a table cell: redirect chars into the cell buffer and
        // skip block-state tracking — at_line_start / started apply to
        // the main output stream, not to cell-internal text. Cell content
        // is only inline (text, code, soft-breaks-as-spaces) so the
        // newline-tracking flags don't need to follow.
        if let Some(cell) = self.table.as_mut().and_then(|t| t.current_cell.as_mut()) {
            for ch in s.chars() {
                cell.push(StyledChar {
                    ch,
                    style,
                    link: self.inline.links.last().cloned().flatten(),
                });
            }
            return;
        }
        let link = self.inline.links.last().cloned().flatten();
        for ch in s.chars() {
            self.out.push(StyledChar {
                ch,
                style,
                link: link.clone(),
            });
            self.at_line_start = ch == '\n';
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
