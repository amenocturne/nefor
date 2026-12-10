//! Display updates for the private frontend channel.

use serde::{Deserialize, Serialize};

use crate::desc::WidgetDescription;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(transparent)]
pub struct WidgetKey(pub String);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(transparent)]
pub struct EditorRevision(pub u64);

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ViewUpdate {
    View {
        root: Box<WidgetDescription>,
        /// Latest editor event reflected in this tree (zero before any editor input).
        #[serde(default)]
        input_through: EditorRevision,
    },
    Append {
        key: WidgetKey,
        text: String,
    },
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AppendError {
    #[error("no text or markdown widget with key {0:?} in the current view")]
    MissingTarget(WidgetKey),
    #[error("multiple text or markdown widgets with key {0:?} in the current view")]
    AmbiguousTarget(WidgetKey),
}

impl ViewUpdate {
    pub fn apply(self, view: &mut Option<WidgetDescription>) -> Result<(), AppendError> {
        match self {
            Self::View { root, .. } => *view = Some(*root),
            Self::Append { key, text } => {
                let mut target = None;
                if let Some(root) = view {
                    find_target(root, &key, &mut target)?;
                }
                target
                    .ok_or(AppendError::MissingTarget(key))?
                    .push_str(&text);
            }
        }
        Ok(())
    }
}

fn find_target<'a>(
    node: &'a mut WidgetDescription,
    key: &WidgetKey,
    target: &mut Option<&'a mut String>,
) -> Result<(), AppendError> {
    use WidgetDescription as W;
    match node {
        W::Column { children, .. } | W::Row { children, .. } | W::Stack { children, .. } => {
            for child in children {
                find_target(child, key, target)?;
            }
        }
        W::Padding { child, .. }
        | W::Expanded { child, .. }
        | W::Constrained { child, .. }
        | W::Align { child, .. }
        | W::Anchored { child, .. }
        | W::Scrollable { child, .. } => find_target(child, key, target)?,
        leaf => {
            if let Some(content) = append_target(leaf, key) {
                if target.is_some() {
                    return Err(AppendError::AmbiguousTarget(key.clone()));
                }
                *target = Some(content);
            }
        }
    }
    Ok(())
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
    ReportSize,
    InputAck { input_through: EditorRevision },
    Copy { text: String },
    Close,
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
    layout.cached_constraints = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{desc::WrapMode, reconciler::Reconciler, render::Renderer};

    #[test]
    fn json_lines_append_to_the_displayed_markdown_in_order() {
        let mut view = None;
        let mut reconciler = Reconciler::new();
        let mut renderer = Renderer::new(30, 5);
        let lines = [
            r#"{"kind":"view","root":{"kind":"column","children":[{"kind":"markdown","source":"**ca","wrap":"word","key":"stream"}],"gap":0,"selectable":false}}"#,
            r#"{"kind":"append","key":"stream","text":"fé**"}"#,
            r#"{"kind":"append","key":"stream","text":"\n\nnext"}"#,
        ];
        for (i, line) in lines.into_iter().enumerate() {
            let update: ViewUpdate = serde_json::from_str(line).unwrap();
            update.apply(&mut view).unwrap();
            let summary = reconciler.reconcile(view.clone().unwrap());
            assert_eq!(summary.mounted, if i == 0 { 2 } else { 0 });
            renderer.render(reconciler.root.as_mut().unwrap());
        }
        let rendered: Vec<_> = renderer
            .last_frame()
            .lines
            .iter()
            .filter_map(|line| {
                let text: String = line.cells.iter().map(|cell| cell.text.as_str()).collect();
                let text = text.trim_end();
                (!text.is_empty()).then(|| text.to_owned())
            })
            .collect();
        assert_eq!(rendered, ["café", "next"]);
    }

    #[test]
    fn rejected_append_leaves_the_view_unchanged() {
        let key = WidgetKey("stream".into());
        let append = || ViewUpdate::Append {
            key: key.clone(),
            text: " more".into(),
        };
        let mut view = None;
        assert_eq!(
            append().apply(&mut view),
            Err(AppendError::MissingTarget(key.clone()))
        );
        let leaf = WidgetDescription::Text {
            key: Some(key.0.clone()),
            content: "first".into(),
            wrap: WrapMode::Word,
            style: None,
        };
        let mut view = Some(WidgetDescription::Stack {
            children: vec![leaf.clone(), leaf],
            key: None,
        });
        let original = view.clone();
        assert_eq!(
            append().apply(&mut view),
            Err(AppendError::AmbiguousTarget(key))
        );
        assert_eq!(view, original);
    }
}
