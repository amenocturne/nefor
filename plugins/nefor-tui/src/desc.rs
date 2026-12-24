//! The widgets a view is made of, as the config describes them.
//!
//! What a description leaves out is drawn without color or attributes: the
//! terminal has no looks of its own.

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WidgetDescription {
    /// The child already mounted in this slot, unchanged. A view that
    /// changes one row sends that row and keeps the rest.
    Kept,
    Text {
        content: String,
        style: Option<Style>,
        wrap: WrapMode,
        key: Option<String>,
    },
    /// One text in several styles. It may wrap anywhere in it, not only where
    /// the style changes.
    Spans {
        spans: Vec<Span>,
        wrap: WrapMode,
        key: Option<String>,
    },
    Markdown {
        source: String,
        theme: Option<MarkdownTheme>,
        wrap: WrapMode,
        key: Option<String>,
    },
    /// Shows its frames one after the other, all of them in `duration_ms`.
    Animation {
        frames: Vec<AnimationFrame>,
        duration_ms: u64,
        /// How often to play them before the last one stays. Without it, the
        /// animation goes on for ever.
        iterations: Option<u32>,
        direction: AnimationDirection,
        key: Option<String>,
    },
    Column {
        children: Vec<WidgetDescription>,
        gap: u16,
        key: Option<String>,
        /// A drag with the mouse selects its text and copies it on release.
        /// It never reaches into another widget. Needs a `key`.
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
    /// Children in the same place, each over the ones before it.
    Stack {
        children: Vec<WidgetDescription>,
        key: Option<String>,
    },
    /// In a row or column, takes a share of the space the others leave, in
    /// proportion to `flex`.
    Expanded {
        flex: u16,
        fit: FlexFit,
        child: Box<WidgetDescription>,
        key: Option<String>,
    },
    /// Like `Expanded`, with nothing in it.
    Spacer { flex: u16, key: Option<String> },
    /// `char` in every cell. In a row or column it is as long as the others
    /// are wide, which makes rules and borders.
    Fill {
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
    /// Takes all the space there is and places its child in it.
    Align {
        alignment: Alignment,
        child: Box<WidgetDescription>,
        key: Option<String>,
    },
    /// Like `Align`, for popups: with a size and moved from its place.
    Anchored {
        anchor: Alignment,
        offset_x: i16,
        offset_y: i16,
        width: Dimension,
        height: Dimension,
        child: Box<WidgetDescription>,
        key: Option<String>,
    },
    /// A window over a child of any height. The wheel scrolls it; keys go to
    /// the config, which can send scroll commands.
    Scrollable {
        /// Always there: the scroll commands name the list by it.
        key: Option<String>,
        child: Box<WidgetDescription>,
        /// The end to stay at when the content grows.
        stick_to: Option<StickTo>,
        /// Sent with every change of the position as its `action`.
        on_scroll: Option<String>,
        scrollbar: ScrollbarMode,
        style: Option<ScrollableStyle>,
        /// As in `Column`. A drag past the edge scrolls.
        selectable: bool,
    },
    TextInput {
        /// Always there: the commands and events name the input by it.
        key: Option<String>,
        /// The draft it is mounted with. After that the draft belongs to the
        /// terminal, and `set_value` replaces it.
        #[serde(default)]
        value: String,
        #[serde(default)]
        clear_on_submit: bool,
        /// Whether keys go to it.
        focused: bool,
        /// Sent with every change and with Enter as their `action`.
        on_change: Option<String>,
        on_submit: Option<String>,
        /// It grows with its draft between these. With a single line it does
        /// not wrap but scrolls sideways.
        min_lines: u16,
        max_lines: u16,
        /// Shown while the draft is empty.
        placeholder: Option<String>,
        style: Option<TextInputStyle>,
        /// As in `Column`. This is not the selection made with shift.
        selectable: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    /// What the child needs.
    Intrinsic,
    Cells(u16),
    /// Of the space there is.
    Percent(u8),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlexFit {
    /// Take the whole share.
    #[default]
    Tight,
    /// Take only what the child needs of it.
    Loose,
}

impl WidgetDescription {
    pub fn user_key(&self) -> Option<&str> {
        use WidgetDescription as W;
        match self {
            W::Kept => None,
            W::Text { key, .. }
            | W::Spans { key, .. }
            | W::Markdown { key, .. }
            | W::Animation { key, .. }
            | W::Column { key, .. }
            | W::Row { key, .. }
            | W::Padding { key, .. }
            | W::Stack { key, .. }
            | W::Expanded { key, .. }
            | W::Spacer { key, .. }
            | W::Fill { key, .. }
            | W::Constrained { key, .. }
            | W::Align { key, .. }
            | W::Anchored { key, .. }
            | W::TextInput { key, .. }
            | W::Scrollable { key, .. } => key.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct ScrollableStyle {
    pub scrollbar_fg: Option<Color>,
    pub scrollbar_bg: Option<Color>,
    pub thumb: Option<Color>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct TextInputStyle {
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    /// The background of the cursor.
    pub cursor: Option<Color>,
    /// The background of what is selected with shift. Without it, the
    /// selection is drawn with its colors reversed.
    pub selection_bg: Option<Color>,
    pub placeholder: Option<Color>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Style {
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
    pub strikethrough: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Reset,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// What happens to a line that is wider than its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WrapMode {
    /// It wraps between words.
    Word,
    /// It wraps between any two characters.
    Char,
    /// It is cut at its end.
    None,
    /// It is cut at its end, and `…` says so.
    Ellipsis,
    /// It is cut at its start.
    Tail,
    /// It is cut at its start, and `…` says so.
    TailEllipsis,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct HeadingStyle {
    pub style: Style,
    /// A character to put before the heading, such as `●`.
    pub prefix: Option<char>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationFrame {
    Text(String),
    Spans(Vec<Span>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationDirection {
    Forward,
    Reverse,
    /// Forward first, then back, and so on.
    Alternate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollbarMode {
    /// Only while the content is taller than the window.
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StickTo {
    /// The start stays in sight by itself, because content grows below it.
    Start,
    End,
}
