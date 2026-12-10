//! Display updates for the private frontend channel.

use serde::{Deserialize, Serialize};

use crate::desc::WidgetDescription;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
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

impl ViewUpdate {
    pub fn apply(self, view: &mut Option<WidgetDescription>) -> Result<(), AppendError> {
        match self {
            Self::View { root } => *view = Some(*root),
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
        W::Text {
            key: Some(k),
            content,
            ..
        }
        | W::Markdown {
            key: Some(k),
            source: content,
            ..
        } if k == &key.0 => {
            if target.is_some() {
                return Err(AppendError::AmbiguousTarget(key.clone()));
            }
            *target = Some(content);
        }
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
        _ => {}
    }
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
