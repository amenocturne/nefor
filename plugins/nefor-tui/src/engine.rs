//! The state of the screen: the mounted view, what the person does to it, and
//! the frame it draws. It touches no terminal: events go in, and bytes to
//! write and messages for the config come out.

mod pointer;
mod selection;

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::desc::{WidgetDescription, WrapMode};
use crate::error::TuiError;
use crate::find::{find, find_mut};
use crate::input_protocol::{Input, ScrollPosition, WidgetInput};
use crate::instance::{InstanceState, WidgetInstance};
use crate::key::KeyMessage;
use crate::layout::{layout, paint, Constraints, Rect, Size};
use crate::reconciler::{mount, reconcile};
use crate::render::Renderer;
use crate::view_protocol::{AppendError, ScrollCommand, ViewUpdate, WidgetKey};
use crate::widgets::animation;
use crate::widgets::text_input::keys::{is_focused, route_key, route_paste, RouteDecision};
use selection::Selection;

pub struct Engine {
    root: Option<WidgetInstance>,
    /// Shown over the view, so that it needs no working config.
    frontend_error: Option<WidgetInstance>,
    renderer: Renderer,
    needs_render: bool,
    /// What the config has not been told yet.
    inputs: Vec<Input>,
    selection: Option<Selection>,
    /// The link that the left button went down on.
    pressed_link: Option<Arc<str>>,
    started: Instant,
    /// Time that tests let pass without waiting for it.
    skipped: Duration,
}

impl Engine {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            root: None,
            frontend_error: None,
            renderer: Renderer::new(Size { width, height }),
            needs_render: false,
            inputs: vec![WidgetInput::Resize { width, height }.into()],
            selection: None,
            pressed_link: None,
            started: Instant::now(),
            skipped: Duration::ZERO,
        }
    }

    fn now_ms(&self) -> u64 {
        (self.started.elapsed() + self.skipped).as_millis() as u64
    }

    /// Let time pass in a test.
    pub fn advance_time(&mut self, time: Duration) {
        self.skipped += time;
        self.needs_render = true;
    }

    /// Whether the main loop has to call [`Self::tick`] soon.
    pub fn wants_tick(&self) -> bool {
        let now = self.now_ms();
        let root = self.root.as_ref();
        self.needs_render
            || self.selection_scrolls()
            || root.is_some_and(|root| animation::is_running(root, now))
    }

    /// Do what only time asks for: the next frame of an animation, or the next
    /// row of a list that is dragged past its edge.
    pub fn tick(&mut self) {
        let now = self.now_ms();
        if let Some(root) = &mut self.root {
            self.needs_render |= animation::advance(root, now);
        }
        self.scroll_selection();
    }

    pub fn update_view(&mut self, update: ViewUpdate) -> Result<(), TuiError> {
        match update {
            ViewUpdate::View { root } => {
                let root = reconcile(self.root.take(), *root);
                let root = self.root.insert(root);
                // A kept child is mounted only if there was nothing to keep.
                if find(root, &|inst| inst.desc == WidgetDescription::Kept).is_some() {
                    return Err(TuiError::InvalidDesc(
                        "the view keeps a child that is not on screen".into(),
                    ));
                }
            }
            ViewUpdate::Append { key, text } => append(self.root.as_mut(), key, &text)?,
        }
        self.needs_render = true;
        Ok(())
    }

    /// Show a message over the first rows of the view, or take it away.
    pub fn set_frontend_error(&mut self, message: Option<String>) {
        self.frontend_error = message.map(|message| {
            mount(WidgetDescription::Text {
                key: None,
                content: message.replace(char::is_control, " "),
                wrap: WrapMode::Word,
                style: None,
            })
        });
        self.needs_render = true;
    }

    /// Replace the draft of a text input, if it is still `expected`.
    pub fn set_value(
        &mut self,
        key: &str,
        value: &str,
        expected: Option<&str>,
    ) -> Result<(), TuiError> {
        let root = self.root.as_mut();
        let input = root.and_then(|root| find_mut(root, &|inst| inst.desc.user_key() == Some(key)));
        let Some(InstanceState::TextInput(state)) = input.map(|input| &mut input.state) else {
            return Err(TuiError::InvalidDesc(format!(
                "no text input with key {key:?}"
            )));
        };
        if expected.is_none_or(|expected| state.last_value == expected) {
            state.replace_value(value);
            self.needs_render = true;
        }
        Ok(())
    }

    pub fn apply_scroll_command(&mut self, command: ScrollCommand) -> Result<(), TuiError> {
        let key = command.key().clone();
        let is_target = |inst: &WidgetInstance| {
            let is_list = matches!(inst.state, InstanceState::Scrollable(_));
            is_list && inst.desc.user_key() == Some(&key.0)
        };
        let list = self
            .root
            .as_mut()
            .and_then(|root| find_mut(root, &is_target));
        let action = list.as_ref().and_then(|list| scroll_action(list));
        let Some(InstanceState::Scrollable(state)) = list.map(|list| &mut list.state) else {
            return Err(TuiError::InvalidDesc(format!(
                "no scrollable with key {:?}",
                key.0
            )));
        };
        let before = state.scroll_y;
        match command {
            ScrollCommand::To { y, .. } => state.scroll_to(y),
            ScrollCommand::By { delta, .. } => state.scroll_by(delta),
            ScrollCommand::IntoView { .. } => state.scroll_to(u16::MAX),
            ScrollCommand::Reveal { start, finish, .. } => state.reveal(start, finish),
        }
        if state.scroll_y != before {
            let position = ScrollPosition::from(&*state);
            self.inputs.push(
                WidgetInput::Scroll {
                    target_key: key,
                    action,
                    position,
                }
                .into(),
            );
        }
        self.needs_render = true;
        Ok(())
    }

    pub fn handle_resize(&mut self, width: u16, height: u16) {
        self.renderer.resize(Size { width, height });
        self.inputs
            .push(WidgetInput::Resize { width, height }.into());
        self.needs_render |= self.root.is_some() || self.frontend_error.is_some();
    }

    pub fn handle_key(&mut self, key: KeyMessage) {
        self.pressed_link = None;
        let root = self.root.as_mut();
        match root.map_or(RouteDecision::Bubble, |root| route_key(root, &key)) {
            RouteDecision::Bubble => self.inputs.push(Input::Key(key)),
            decision => self.handle_edit(decision),
        }
    }

    pub fn handle_paste(&mut self, text: &str) {
        if let Some(root) = self.root.as_mut().filter(|_| !text.is_empty()) {
            let decision = route_paste(root, text);
            self.handle_edit(decision);
        }
    }

    fn handle_edit(&mut self, decision: RouteDecision) {
        match decision {
            RouteDecision::Bubble => return,
            RouteDecision::Handled => {}
            RouteDecision::Changed {
                target_key,
                on_change,
                value,
            } => self.inputs.push(
                WidgetInput::Change {
                    target_key: target_key.into(),
                    action: on_change,
                    value,
                }
                .into(),
            ),
            RouteDecision::Submitted {
                target_key,
                on_submit,
                value,
            } => self.inputs.push(
                WidgetInput::Submit {
                    target_key: target_key.into(),
                    action: on_submit,
                    value,
                }
                .into(),
            ),
        }
        self.needs_render = true;
    }

    pub fn has_focused_text_input(&self) -> bool {
        let root = self.root.as_ref();
        root.is_some_and(|root| find(root, &is_focused).is_some())
    }

    pub fn take_inputs(&mut self) -> Vec<Input> {
        std::mem::take(&mut self.inputs)
    }

    /// The bytes that bring the terminal up to date, if anything has changed.
    pub fn render_if_dirty(&mut self) -> Option<Vec<u8>> {
        if !std::mem::take(&mut self.needs_render) {
            return None;
        }
        let now = self.now_ms();
        let size = self.renderer.size();
        let frame = self.renderer.start();
        if let Some(root) = &mut self.root {
            animation::advance(root, now);
            forget_places(root);
            layout(root, Constraints::up_to(size));
            paint(root, Rect::whole(size), frame);
            if let Some(selection) = &self.selection {
                selection.draw(root, frame);
            }
        }
        if let Some(error) = &mut self.frontend_error {
            // Only the rows it needs: the view stays readable below.
            let height = layout(error, Constraints::up_to(size)).height;
            paint(error, Rect::whole(Size { height, ..size }), frame);
        }
        Some(self.renderer.finish())
    }

    /// The last frame as text, each row as wide as the terminal.
    pub fn snapshot(&self) -> String {
        let lines = self.renderer.shown().lines.iter();
        let rows: Vec<String> = lines
            .map(|line| line.iter().map(|styled| styled.ch).collect())
            .collect();
        rows.join("\n")
    }
}

/// A widget that is no longer drawn must not be found by the pointer.
fn forget_places(inst: &mut WidgetInstance) {
    inst.painted = None;
    inst.children.iter_mut().for_each(forget_places);
}

fn append(
    root: Option<&mut WidgetInstance>,
    key: WidgetKey,
    text: &str,
) -> Result<(), AppendError> {
    fn find<'a>(
        inst: &'a mut WidgetInstance,
        key: &WidgetKey,
        found: &mut Vec<&'a mut WidgetInstance>,
    ) {
        if inst.text_mut().is_some() && inst.desc.user_key() == Some(&key.0) {
            found.push(inst);
            return;
        }
        for child in &mut inst.children {
            find(child, key, found);
        }
    }
    let mut found = Vec::new();
    if let Some(root) = root {
        find(root, &key, &mut found);
    }
    match &mut found[..] {
        [] => Err(AppendError::MissingTarget(key)),
        [target] => {
            target.text_sizes = [None; 2];
            if let Some(content) = target.text_mut() {
                content.push_str(text);
            }
            Ok(())
        }
        _ => Err(AppendError::AmbiguousTarget(key)),
    }
}

/// The name the config gave to scrolling this list.
fn scroll_action(widget: &WidgetInstance) -> Option<String> {
    match &widget.desc {
        WidgetDescription::Scrollable { on_scroll, .. } => on_scroll.clone(),
        _ => None,
    }
}
