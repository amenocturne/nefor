//! What a key or a paste does to the focused text input, and which keys the
//! config gets instead.
//!
//! Ctrl+C always goes to the config: it is how a person leaves a terminal
//! program. So do Esc, Tab, the function keys and all chords not named here.

use super::{Draft, TextInputState};
use crate::desc::WidgetDescription;
use crate::find::find_mut;
use crate::input_protocol::WidgetInput;
use crate::instance::{InstanceState, WidgetInstance};
use crate::key::KeyMessage;
use crate::view_protocol::WidgetKey;

pub(crate) enum Outcome {
    /// The key is not for a text input.
    Ignored,
    /// Only the cursor may have moved.
    Handled,
    Report(WidgetInput),
}

/// Whether keys go to a widget. When a view focuses several, the first gets
/// them.
pub(crate) fn is_focused(inst: &WidgetInstance) -> bool {
    match &inst.desc {
        WidgetDescription::TextInput { focused, key, .. } => *focused && key.is_some(),
        _ => false,
    }
}

struct Focused<'a> {
    state: &'a mut TextInputState,
    key: WidgetKey,
    on_change: &'a Option<String>,
    on_submit: &'a Option<String>,
    clear_on_submit: bool,
    has_rows: bool,
}

impl Focused<'_> {
    fn in_view(root: &mut WidgetInstance) -> Option<Focused<'_>> {
        let inst = find_mut(root, &is_focused)?;
        match (&inst.desc, &mut inst.state) {
            (
                WidgetDescription::TextInput {
                    key: Some(key),
                    on_change,
                    on_submit,
                    clear_on_submit,
                    max_lines,
                    ..
                },
                InstanceState::TextInput(state),
            ) => Some(Focused {
                state,
                key: key.clone().into(),
                on_change,
                on_submit,
                clear_on_submit: *clear_on_submit,
                has_rows: *max_lines > 1,
            }),
            _ => None,
        }
    }

    fn handled(self, changed: bool) -> Outcome {
        self.state.looks_around = false;
        if !changed {
            return Outcome::Handled;
        }
        Outcome::Report(WidgetInput::Change {
            target_key: self.key,
            action: self.on_change.clone(),
            value: self.state.text().to_owned(),
        })
    }

    fn submit(self) -> Outcome {
        self.state.looks_around = false;
        let value = match self.clear_on_submit {
            true => self.state.take_text(),
            false => self.state.text().to_owned(),
        };
        Outcome::Report(WidgetInput::Submit {
            target_key: self.key,
            action: self.on_submit.clone(),
            value,
        })
    }
}

pub(crate) fn press(root: &mut WidgetInstance, key: &KeyMessage) -> Outcome {
    let Some(input) = Focused::in_view(root) else {
        return Outcome::Ignored;
    };
    let name = key.name.as_str();
    let [shift, ctrl, alt, command] =
        ["shift", "ctrl", "alt", "super"].map(|modifier| key.mods.contains(&modifier));
    let is_other_chord = match name {
        "backspace" | "delete" | "left" | "right" => ctrl || command,
        "up" | "down" | "home" | "end" => alt || command,
        "a" | "e" | "u" | "k" | "w" | "v" | "z" | "y" => alt || command,
        _ => ctrl || alt || command,
    };
    if is_other_chord {
        return Outcome::Ignored;
    }
    let state = &mut *input.state;
    if let Some(to) = destination(&state.draft, name, ctrl, alt) {
        state.move_to(to, shift);
        return input.handled(false);
    }
    let draft = &state.draft;
    let changed = match name {
        "up" | "down" => {
            // With no row to go to, the config scrolls its transcript.
            if !input.has_rows || !state.move_to_row(name == "down", shift) {
                return Outcome::Ignored;
            }
            false
        }
        "enter" if !shift => return input.submit(),
        "enter" if input.has_rows => state.insert("\n"),
        "backspace" if alt => state.delete_to(draft.word_start()),
        "backspace" => state.erase(draft.previous_letter()),
        "delete" if alt => state.delete_to(draft.word_end()),
        "delete" => state.erase(draft.next_letter()),
        "u" if ctrl => state.delete_to(draft.line_start()),
        "k" if ctrl => state.delete_to(draft.line_end()),
        "w" if ctrl => state.delete_to(draft.word_start()),
        "z" if ctrl => state.undo(),
        "y" if ctrl => state.redo(),
        // The terminal sends pasted text by itself.
        "v" if ctrl => false,
        "space" => state.insert(" "),
        _ if is_character(name) => state.insert(name),
        _ => return Outcome::Ignored,
    };
    input.handled(changed)
}

/// Where a key moves the cursor to.
fn destination(draft: &Draft, name: &str, ctrl: bool, alt: bool) -> Option<usize> {
    match name {
        "left" if alt => Some(draft.word_start()),
        "left" => Some(draft.previous_letter()),
        "right" if alt => Some(draft.word_end()),
        "right" => Some(draft.next_letter()),
        "home" => Some(draft.line_start()),
        "end" => Some(draft.line_end()),
        "a" if ctrl => Some(draft.line_start()),
        "e" if ctrl => Some(draft.line_end()),
        _ => None,
    }
}

fn is_character(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|ch| !ch.is_control()) && chars.next().is_none()
}

pub(crate) fn paste(root: &mut WidgetInstance, text: &str) -> Outcome {
    let Some(input) = Focused::in_view(root) else {
        return Outcome::Ignored;
    };
    let text = if input.has_rows {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.replace(['\n', '\r'], " ")
    };
    let changed = input.state.insert(&text);
    input.handled(changed)
}
