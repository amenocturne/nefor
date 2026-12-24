//! Display updates for the private frontend channel.

use serde::{Deserialize, Serialize};

use crate::desc::WidgetDescription;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(transparent)]
pub struct WidgetKey(pub String);

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ViewUpdate {
    View { root: Box<WidgetDescription> },
    Append { key: WidgetKey, text: String },
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AppendError {
    #[error("no text or markdown widget with key {0:?} in the current view")]
    MissingTarget(WidgetKey),
    #[error("multiple text or markdown widgets with key {0:?} in the current view")]
    AmbiguousTarget(WidgetKey),
}

fn append_target<'a>(node: &'a mut WidgetDescription, key: &WidgetKey) -> Option<&'a mut String> {
    use WidgetDescription as W;
    match node {
        W::Text {
            key: Some(k),
            content,
            ..
        }
        | W::Markdown {
            key: Some(k),
            source: content,
            ..
        } if k == &key.0 => Some(content),
        _ => None,
    }
}

impl std::borrow::Borrow<str> for WidgetKey {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl From<String> for WidgetKey {
    fn from(value: String) -> Self {
        Self(value)
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum DisplayFrame {
    View(ViewUpdate),
    Scroll(ScrollCommand),
    Command(DisplayCommand),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DisplayCommand {
    FrontendError {
        message: Option<String>,
    },
    SetValue {
        key: WidgetKey,
        value: String,
        expected: Option<String>,
    },
    Copy {
        text: String,
    },
    /// `message` is printed to stderr once the terminal is restored.
    Close {
        message: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScrollCommand {
    #[serde(rename = "scroll_to")]
    To { key: WidgetKey, y: u16 },
    #[serde(rename = "scroll_by")]
    By { key: WidgetKey, delta: i32 },
    #[serde(rename = "scroll_into_view")]
    IntoView { key: WidgetKey },
    #[serde(rename = "scroll_reveal")]
    Reveal {
        key: WidgetKey,
        start: u16,
        finish: u16,
    },
}

impl ScrollCommand {
    pub(crate) fn key(&self) -> &WidgetKey {
        match self {
            Self::To { key, .. }
            | Self::By { key, .. }
            | Self::IntoView { key }
            | Self::Reveal { key, .. } => key,
        }
    }
}

pub(crate) fn append_to_instances(
    root: Option<&mut crate::instance::WidgetInstance>,
    key: WidgetKey,
    text: &str,
) -> Result<(), AppendError> {
    use crate::instance::{LayoutResult, WidgetInstance};
    fn find<'a>(
        inst: &'a mut WidgetInstance,
        key: &WidgetKey,
        target: &mut Option<(&'a mut String, &'a mut LayoutResult)>,
    ) -> Result<(), AppendError> {
        if let Some(content) = append_target(&mut inst.last_desc, key) {
            if target.is_some() {
                return Err(AppendError::AmbiguousTarget(key.clone()));
            }
            *target = Some((content, &mut inst.layout));
        }
        for child in &mut inst.children {
            find(child, key, target)?;
        }
        Ok(())
    }
    let mut target = None;
    if let Some(root) = root {
        find(root, &key, &mut target)?;
    }
    let (content, layout) = target.ok_or(AppendError::MissingTarget(key))?;
    content.push_str(text);
    layout.leaf_sizes = [None; 2];
    Ok(())
}
