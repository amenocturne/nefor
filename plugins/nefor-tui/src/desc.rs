//! Widget descriptions received over the private frontend channel.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WidgetDescription {
    Text {
        content: String,
        style: Option<Style>,
        wrap: WrapMode,
        key: Option<String>,
    },
    /// Inline styled runs — a single logical text block with multiple
    /// per-segment styles. Wrapping operates on the concatenated logical
    /// text; span boundaries do not force line breaks.
    Spans {
        spans: Vec<Span>,
        wrap: WrapMode,
        key: Option<String>,
    },
    /// Markdown source rendered through `pulldown-cmark`. The widget
    /// walks the parser's events, emits a flat list of styled spans
    /// (with internal newlines between blocks), and wraps the result.
    /// `theme = None` (or any missing entry) renders that element as
    /// neutral plain text. **No bundled defaults.**
    Markdown {
        source: String,
        theme: Option<MarkdownTheme>,
        wrap: WrapMode,
        key: Option<String>,
    },
    /// Time-as-source-of-truth animation. The engine samples the
    /// current frame on each render from the elapsed wall-clock time
    /// since the instance was first observed. No per-component clock,
    /// no tick-driven reschedule — just elapsed-time math.
    Animation {
        frames: Vec<AnimationFrame>,
        duration_ms: u64,
        /// `None` = infinite playback; `Some(n)` = play `n` cycles
        /// then hold the end frame for the active direction.
        iterations: Option<u32>,
        direction: AnimationDirection,
        key: Option<String>,
    },
    Column {
        children: Vec<WidgetDescription>,
        gap: u16,
        key: Option<String>,
        /// Opt-in for drag-to-select. When `true`, this column defines a
        /// selection region — clicks inside it open a selection, drags
        /// clamp to its painted rect, and the highlight paints only
        /// inside the rect. Default `false`. Useful for non-scrolling
        /// read-output surfaces (sidebar, status panel) that the user
        /// wants to copy from. Requires a `key` so the engine can
        /// re-resolve the captured widget after `view` rebuilds.
        selectable: bool,
    },
    Row {
        children: Vec<WidgetDescription>,
        gap: u16,
        key: Option<String>,
    },
    Padding {
        top: u16,
        right: u16,
        bottom: u16,
        left: u16,
        child: Box<WidgetDescription>,
        key: Option<String>,
    },
    Stack {
        children: Vec<WidgetDescription>,
        key: Option<String>,
    },
    Expanded {
        flex: u16,
        fit: FlexFit,
        child: Box<WidgetDescription>,
        key: Option<String>,
    },
    Spacer {
        flex: u16,
        key: Option<String>,
    },
    /// Repeating-character fill primitive. Claims the parent's full
    /// `(max_width, max_height)` constraints (same shape as `Spacer`)
    /// and paints `char` repeated across every assigned cell. Composed
    /// with `tui.text` + `tui.row` to form full-width rules and bordered
    /// boxes — borders themselves are not a primitive (per the
    /// no-opinions-in-core rule); the user picks the box-drawing glyphs.
    Fill {
        /// Single-cell glyph to repeat. The desc parser rejects empty
        /// strings; multi-grapheme inputs paint the literal sequence
        /// every column (engine paints whatever Lua hands it).
        char: String,
        style: Option<Style>,
        key: Option<String>,
    },
    Constrained {
        min_width: Option<u16>,
        max_width: Option<u16>,
        min_height: Option<u16>,
        max_height: Option<u16>,
        child: Box<WidgetDescription>,
        key: Option<String>,
    },
    Align {
        alignment: Alignment,
        child: Box<WidgetDescription>,
        key: Option<String>,
    },
    Anchored {
        anchor: Anchor,
        offset_x: i16,
        offset_y: i16,
        width: Dimension,
        height: Dimension,
        child: Box<WidgetDescription>,
        key: Option<String>,
    },
    /// `tui.scrollable` — viewport over a child of unbounded vertical
    /// extent. Holds its own scroll offset (per-instance state, preserved
    /// across `view` rebuilds via the reconciler key). Wheel events
    /// auto-scroll the deepest scrollable under the cursor; keyboard
    /// scrolling stays in Lua's domain (per spec — shortcuts are entirely
    /// Lua-driven, unlike a browser default).
    Scrollable {
        /// User-supplied key. Required so Lua can drive scroll position
        /// through `tui.scroll_to / scroll_by / scroll_into_view`. Kept
        /// `Option<String>` for parity with the generic key-handling
        /// helpers; semantically `scrollable` always has one (the desc
        /// parser rejects scrollables without a key).
        key: Option<String>,
        /// The single child whose content is scrolled.
        child: Box<WidgetDescription>,
        /// Auto-pin behavior. `None` = no stickiness; `Some(End)` =
        /// chat-transcript style auto-pin to bottom; `Some(Start)` = anchor
        /// to top through content growth.
        stick_to: Option<crate::scrollable::StickTo>,
        /// Stable msg-kind dispatched to Lua's `update` whenever the
        /// scroll position changes (wheel, programmatic, stick-to pin).
        /// `None` to silence the callback entirely.
        on_scroll: Option<String>,
        /// Scrollbar visibility policy. `Auto` = show only when content
        /// overflows; `Always` = always render the gutter; `Never` =
        /// suppress (the gutter column is still reserved if `content >
        /// viewport`, so painted geometry is consistent — see paint
        /// implementation).
        scrollbar: crate::scrollable::ScrollbarMode,
        /// Per-element style overrides. `None` = neutral terminal output.
        style: Option<ScrollableStyle>,
        /// Opt-in for drag-to-select. When `true`, this scrollable defines
        /// a selection region — clicks inside it open a selection,
        /// drags clamp to its painted rect, and the highlight paints only
        /// inside the rect. Default `false`: clicks bubble as
        /// `mouse.click` without starting a selection. Selection is
        /// always scoped to the captured widget; cross-panel highlight
        /// bleed and cross-widget copy are both eliminated by clamping.
        selectable: bool,
        /// When set, `layout_scrollable` uses this value instead of the
        /// measured child height for `content_height`. This breaks the
        /// feedback loop in virtual-scroll scenarios where estimated
        /// heights ≠ actual rendered heights cause oscillation.
        virtual_content_height: Option<u16>,
    },
    TextInput {
        /// User key — required for text_input so Lua can reference it
        /// across re-renders. Stored as `Option<String>` to keep the
        /// generic key-handling helpers untouched; semantically
        /// `text_input` always has one.
        key: Option<String>,
        /// Controlled-component value. Lua holds the source of truth and
        /// passes it back each render; the engine compares against the
        /// instance's stored `last_value` to decide whether to reset
        /// internal cursor state.
        value: String,
        /// Lua-controlled focus prop. When `true` the input router
        /// absorbs editing keys. Multiple focused text_inputs in a tree
        /// are user error: first-by-tree-order wins; the rest emit a
        /// `tracing::warn!` once per render.
        focused: bool,
        /// Stable msg-kind identifier (constraint #1: callbacks are
        /// strings, never function refs). Fired with `value = <new>`.
        on_change: Option<String>,
        /// Stable msg-kind identifier. Fired by Enter (no Shift) with
        /// `value = <current>`. Does not modify the value itself.
        on_submit: Option<String>,
        /// Lower bound on visible rows. Width comes from parent
        /// constraints.
        min_lines: u16,
        /// Upper bound on visible rows. When `min_lines == max_lines`
        /// the input is fixed-size; else it grows up to `max_lines` and
        /// then scrolls vertically.
        max_lines: u16,
        /// Optional placeholder text painted when `value` is empty.
        /// `None` = no placeholder (and no opinion about fade colour).
        placeholder: Option<String>,
        /// Engine-level cursor blink hint. Phase 4 does not implement a
        /// blinker (no internal clock); the field is parsed and stored
        /// for forward compatibility with the animation primitive.
        cursor_blink: bool,
        /// Style record. `None` = neutral terminal fg/bg, no attrs.
        style: Option<TextInputStyle>,
        /// Opt-in for drag-to-select. When `true`, dragging across the
        /// input opens a selection that copies the visible text on
        /// release. Default `false`. Distinct from the input's internal
        /// editing-cursor state — this is the transcript-style mouse
        /// selection mechanism for copying displayed text.
        selectable: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Alignment {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

/// Anchor positions for `tui.anchored`. Mirrors [`Alignment`] but stays a
/// distinct type so future divergence (e.g. anchor-only "follow-cursor"
/// variants) doesn't leak into the alignment switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

/// Width / height value for `tui.anchored`. `Intrinsic` lays the child out
/// against the parent's loose bounds and uses its measured size; `Cells`
/// pins to an absolute cell count; `Percent` resolves against the parent's
/// max on that axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    Intrinsic,
    Cells(u16),
    Percent(u8),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlexFit {
    #[default]
    Tight,
    Loose,
}

impl WidgetDescription {
    /// Static type tag used as half of the reconciler's match key.
    pub fn type_tag(&self) -> &'static str {
        match self {
            WidgetDescription::Text { .. } => "text",
            WidgetDescription::Spans { .. } => "spans",
            WidgetDescription::Markdown { .. } => "markdown",
            WidgetDescription::Animation { .. } => "animation",
            WidgetDescription::Column { .. } => "column",
            WidgetDescription::Row { .. } => "row",
            WidgetDescription::Padding { .. } => "padding",
            WidgetDescription::Stack { .. } => "stack",
            WidgetDescription::Expanded { .. } => "expanded",
            WidgetDescription::Spacer { .. } => "spacer",
            WidgetDescription::Fill { .. } => "fill",
            WidgetDescription::Constrained { .. } => "constrained",
            WidgetDescription::Align { .. } => "align",
            WidgetDescription::Anchored { .. } => "anchored",
            WidgetDescription::TextInput { .. } => "text_input",
            WidgetDescription::Scrollable { .. } => "scrollable",
        }
    }

    /// User-supplied `key` field, if any.
    pub fn user_key(&self) -> Option<&str> {
        match self {
            WidgetDescription::Text { key, .. }
            | WidgetDescription::Spans { key, .. }
            | WidgetDescription::Markdown { key, .. }
            | WidgetDescription::Animation { key, .. }
            | WidgetDescription::Column { key, .. }
            | WidgetDescription::Row { key, .. }
            | WidgetDescription::Padding { key, .. }
            | WidgetDescription::Stack { key, .. }
            | WidgetDescription::Expanded { key, .. }
            | WidgetDescription::Spacer { key, .. }
            | WidgetDescription::Fill { key, .. }
            | WidgetDescription::Constrained { key, .. }
            | WidgetDescription::Align { key, .. }
            | WidgetDescription::Anchored { key, .. }
            | WidgetDescription::TextInput { key, .. }
            | WidgetDescription::Scrollable { key, .. } => key.as_deref(),
        }
    }
}

/// Style record for `tui.scrollable`. Mirrors the spec's
/// `{ scrollbar_fg, scrollbar_bg, thumb }` shape. `None` entries fall
/// through to neutral cells (per the no-default-styling rule).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct ScrollableStyle {
    pub scrollbar_fg: Option<Color>,
    pub scrollbar_bg: Option<Color>,
    pub thumb: Option<Color>,
}

/// Style record for `tui.text_input`. Mirrors the spec's
/// `{ fg, bg, cursor, selection_bg, placeholder }` shape; each entry is
/// optional so Lua can override piecemeal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct TextInputStyle {
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub cursor: Option<Color>,
    pub selection_bg: Option<Color>,
    pub placeholder: Option<Color>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Style {
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
    pub strikethrough: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Reset,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WrapMode {
    Word,
    Char,
    None,
    Ellipsis,
    Tail,
    TailEllipsis,
}

/// One styled run inside a `tui.spans`. The markdown walker (phase 5b)
/// produces these too; future primitives that emit pre-styled inline
/// content can reuse the type.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

/// Per-element style overrides for `tui.markdown`. Each entry is `None`
/// when Lua omits it; the renderer falls back to neutral styling for
/// any missing entry. **No bundled defaults** — `theme = nil` renders
/// every element as plain text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct MarkdownTheme {
    pub bold: Option<Style>,
    pub italic: Option<Style>,
    pub code: Option<Style>,
    pub code_block: Option<Style>,
    pub h1: Option<HeadingStyle>,
    pub h2: Option<HeadingStyle>,
    pub h3: Option<HeadingStyle>,
    pub h4: Option<HeadingStyle>,
    pub h5: Option<HeadingStyle>,
    pub h6: Option<HeadingStyle>,
    pub link: Option<Style>,
    pub blockquote: Option<Style>,
    pub list_marker: Option<Style>,
    pub strikethrough: Option<Style>,
}

/// Heading styling: text style plus an optional single-char prefix
/// glyph. The walker emits `<prefix> ` before heading text using the
/// same style, so Lua can compose Emacs-org-bullets-style level
/// markers (●, ◉, ◎, ○, ◌, ·) without changing Style for everyone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct HeadingStyle {
    pub style: Style,
    pub prefix: Option<char>,
}

/// One frame entry in `tui.animation`. Either a plain string (rendered
/// as neutral text) or a sequence of styled spans.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationFrame {
    Text(String),
    Spans(Vec<Span>),
}

/// Direction of playback for `tui.animation`. Spec semantics:
/// - `forward`: 0..N-1 then wrap.
/// - `reverse`: N-1..0 then wrap.
/// - `alternate`: 0..N-1 then N-1..0, period 2*duration_ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationDirection {
    Forward,
    Reverse,
    Alternate,
}
