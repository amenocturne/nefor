//! Terminal input sent to the frontend actor over the private channel.

use serde::{Serialize, Serializer};

use crate::{
    key::KeyMessage, mouse::MouseMessage, view_protocol::WidgetKey,
    widgets::scrollable::ScrollableState,
};

#[derive(Debug)]
pub enum Input {
    Key(KeyMessage),
    Event(WidgetInput),
}

impl From<WidgetInput> for Input {
    fn from(value: WidgetInput) -> Self {
        Self::Event(value)
    }
}

impl Serialize for Input {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Key<'a> {
            kind: String,
            mods: &'a [&'static str],
        }
        match self {
            Self::Key(key) => Key {
                kind: key.kind(),
                mods: &key.mods,
            }
            .serialize(serializer),
            Self::Event(event) => event.serialize(serializer),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind")]
pub enum WidgetInput {
    #[serde(rename = "resize")]
    Resize { width: u16, height: u16 },
    #[serde(rename = "input.change")]
    Change {
        target_key: WidgetKey,
        value: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        action: Option<String>,
    },
    #[serde(rename = "input.submit")]
    Submit {
        target_key: WidgetKey,
        value: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        action: Option<String>,
    },
    #[serde(rename = "mouse.click")]
    Click(MouseInput),
    #[serde(rename = "mouse.release")]
    Release {
        #[serde(flatten)]
        mouse: MouseInput,
        #[serde(skip_serializing_if = "Option::is_none")]
        link: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        selected_text: Option<String>,
    },
    #[serde(rename = "mouse.wheel")]
    Wheel {
        #[serde(flatten)]
        mouse: MouseInput,
        #[serde(flatten)]
        position: Option<ScrollPosition>,
        #[serde(skip_serializing_if = "Option::is_none")]
        action: Option<String>,
    },
    #[serde(rename = "scroll")]
    Scroll {
        target_key: WidgetKey,
        #[serde(flatten)]
        position: ScrollPosition,
        #[serde(skip_serializing_if = "Option::is_none")]
        action: Option<String>,
    },
}

#[derive(Debug, Serialize)]
pub struct MouseInput {
    x: u16,
    y: u16,
    button: Option<&'static str>,
    mods: Vec<&'static str>,
    target_key: Option<WidgetKey>,
}

impl MouseInput {
    pub(crate) fn new(evt: MouseMessage, target_key: Option<WidgetKey>) -> Self {
        Self {
            x: evt.x,
            y: evt.y,
            button: evt.button,
            mods: evt.mods,
            target_key,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ScrollPosition {
    pub scroll_y: u16,
    pub scroll_y_max: u16,
    pub viewport_height: u16,
}

impl From<&ScrollableState> for ScrollPosition {
    fn from(state: &ScrollableState) -> Self {
        Self {
            scroll_y: state.scroll_y,
            scroll_y_max: state.scroll_y_max(),
            viewport_height: state.viewport_height,
        }
    }
}

#[derive(Serialize)]
struct InputFrame<T> {
    input: T,
}

/// Encode one terminal input for the config socket.
pub fn encode_input(input: impl Serialize) -> serde_json::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&InputFrame { input })?;
    bytes.push(b'\n');
    Ok(bytes)
}
