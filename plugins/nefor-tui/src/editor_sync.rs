//! Reconcile edits rendered locally with views built asynchronously by the actor.

use std::collections::HashMap;

use nefor_tui::{
    desc::WidgetDescription,
    input_protocol::{Input, WidgetInput},
    view_protocol::{DisplayCommand, DisplayFrame, EditorRevision, ViewUpdate, WidgetKey},
};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct InputFrame {
    input: Input,
    #[serde(skip_serializing_if = "Option::is_none")]
    editor_revision: Option<EditorRevision>,
}

impl From<Input> for InputFrame {
    fn from(input: Input) -> Self {
        Self {
            input,
            editor_revision: None,
        }
    }
}

#[derive(Default)]
pub(super) struct EditorSync {
    revision: EditorRevision,
    edits: HashMap<WidgetKey, (EditorRevision, String)>,
    awaiting: Option<EditorRevision>,
}

impl EditorSync {
    pub(super) fn capture(&mut self, input: Input) -> InputFrame {
        let mut frame = InputFrame::from(input);
        match &frame.input {
            Input::Event(WidgetInput::Change {
                target_key, value, ..
            }) => {
                let revision = self.next_revision();
                self.edits
                    .insert(target_key.clone(), (revision, value.clone()));
                frame.editor_revision = Some(revision);
            }
            Input::Event(WidgetInput::Submit { .. }) | Input::Key(_) => {
                let revision = self.next_revision();
                self.awaiting = Some(revision);
                frame.editor_revision = Some(revision);
            }
            _ => {}
        }
        frame
    }

    fn next_revision(&mut self) -> EditorRevision {
        self.revision.0 += 1;
        self.revision
    }

    pub(super) fn awaiting_input(&self) -> bool {
        self.awaiting.is_some()
    }

    pub(super) fn prepare(&mut self, frame: &mut DisplayFrame) {
        let through = match frame {
            DisplayFrame::View(ViewUpdate::View { input_through, .. })
            | DisplayFrame::Command(DisplayCommand::InputAck { input_through }) => *input_through,
            _ => return,
        };
        if self.awaiting.is_some_and(|revision| revision <= through) {
            self.awaiting = None;
        }
        if let DisplayFrame::View(ViewUpdate::View { root, .. }) = frame {
            // Install delayed layout without rolling back edits the actor had not seen.
            self.edits.retain(|_, (revision, _)| *revision > through);
            if !self.edits.is_empty() {
                self.overlay_edits(root);
            }
        }
    }

    fn overlay_edits(&self, node: &mut WidgetDescription) {
        use WidgetDescription as W;
        match node {
            W::Column { children, .. } | W::Row { children, .. } | W::Stack { children, .. } => {
                for child in children {
                    self.overlay_edits(child);
                }
            }
            W::Padding { child, .. }
            | W::Expanded { child, .. }
            | W::Constrained { child, .. }
            | W::Align { child, .. }
            | W::Anchored { child, .. }
            | W::Scrollable { child, .. } => self.overlay_edits(child),
            W::TextInput {
                key: Some(key),
                value,
                ..
            } => {
                if let Some((_, edited)) = self.edits.get(key.as_str()) {
                    value.clone_from(edited);
                }
            }
            _ => {}
        }
    }
}
