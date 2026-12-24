//! A mounted widget: its latest description and what the terminal keeps for
//! it from one view to the next.

use crate::desc::WidgetDescription;
use crate::layout::{Constraints, Rect, Size};
use crate::widgets::animation::AnimationState;
use crate::widgets::scrollable::ScrollableState;
use crate::widgets::text_input::TextInputState;

#[derive(Debug)]
pub struct WidgetInstance {
    /// The description without its children: they are in `children`.
    pub desc: WidgetDescription,
    pub state: InstanceState,
    pub children: Vec<WidgetInstance>,
    /// The size it was last measured to.
    pub size: Size,
    /// Where it was last drawn, if any of it was in sight. In a list the rows
    /// are those of its content.
    pub painted: Option<Rect>,
    /// Sizes an unchanged text had under its last two constraints. Two,
    /// because a list measures its content with and without the scrollbar for
    /// every frame.
    pub text_sizes: [Option<(Constraints, Size)>; 2],
}

impl WidgetInstance {
    /// The text that more can be appended to.
    pub fn text_mut(&mut self) -> Option<&mut String> {
        match &mut self.desc {
            WidgetDescription::Text { content, .. } => Some(content),
            WidgetDescription::Markdown { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// What a person or time has changed since the widget was mounted.
#[derive(Debug)]
pub enum InstanceState {
    None,
    Animation(AnimationState),
    TextInput(TextInputState),
    Scrollable(ScrollableState),
}

impl InstanceState {
    pub fn of(desc: &WidgetDescription) -> Self {
        match desc {
            WidgetDescription::Animation { .. } => Self::Animation(AnimationState::default()),
            WidgetDescription::Scrollable { .. } => Self::Scrollable(ScrollableState::default()),
            WidgetDescription::TextInput { value, .. } => {
                let mut state = TextInputState::default();
                state.replace_value(value);
                Self::TextInput(state)
            }
            _ => Self::None,
        }
    }
}
