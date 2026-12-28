//! What goes between the terminal and the config, one JSON object per line.

use serde::{Deserialize, Serialize};

use crate::widget::Node;

/// What the config sends. `key` names a widget of the view.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum FromConfig {
    /// Show this. Widgets of the same kind with the same `key` stay what they are, with their
    /// scroll position and text.
    View {
        root: Box<Node>,
    },
    /// Add to a text or Markdown.
    Append {
        key: String,
        text: String,
    },
    /// Replace `expected` in a text input. What the person has typed after it stays behind the new
    /// text. When something else is there, nothing happens.
    SetValue {
        key: String,
        value: String,
        expected: String,
    },
    ScrollTo {
        key: String,
        y: usize,
    },
    ScrollBy {
        key: String,
        delta: isize,
    },
    /// To the end.
    ScrollIntoView {
        key: String,
    },
    /// As far as needed to show the rows from `start` up to but not including `finish`.
    ScrollReveal {
        key: String,
        start: usize,
        finish: usize,
    },
    Copy {
        text: String,
    },
    /// Show an error over the view, or take it away.
    FrontendError {
        message: Option<String>,
    },
    /// End, and then print the message on stderr.
    Close {
        message: Option<String>,
    },
}

/// What the config is told.
#[derive(Debug, Serialize)]
#[serde(tag = "kind")]
pub(crate) enum ToConfig {
    #[serde(rename = "input.change")]
    Change { value: String },
    #[serde(rename = "input.submit")]
    Submit { value: String },
    #[serde(rename = "mouse.click")]
    Click {},
    /// The button was let go: after a drag over `selected_text`, or on `link`.
    #[serde(rename = "mouse.release")]
    Release {
        #[serde(skip_serializing_if = "Option::is_none")]
        selected_text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        link: Option<String>,
    },
    /// With the place of the list that the wheel scrolled, if there was one.
    #[serde(rename = "mouse.wheel")]
    Wheel {
        #[serde(flatten)]
        position: Option<Position>,
    },
    /// The config itself has scrolled a list.
    #[serde(rename = "scroll")]
    Scroll(Position),
    /// A key that no text input takes, by its name (see `keys`).
    #[serde(untagged)]
    Key { kind: String },
}

/// Where a list is.
#[derive(Debug, Serialize)]
pub(crate) struct Position {
    pub(crate) target_key: String,
    /// The first row that is shown, and the last one that could be the first.
    pub(crate) scroll_y: usize,
    pub(crate) scroll_y_max: usize,
    pub(crate) viewport_height: usize,
}

impl ToConfig {
    pub(crate) fn to_line(&self) -> String {
        serde_json::json!({ "input": self }).to_string() + "\n"
    }
}
