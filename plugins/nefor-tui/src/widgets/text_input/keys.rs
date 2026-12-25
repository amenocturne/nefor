//! What a key or a paste does to the text input, and which keys the config gets instead.
//!
//! Ctrl+C always goes to the config: it is how a person leaves a terminal program. So do Esc,
//! Tab, the function keys and all chords not named here.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::draft::Draft;
use super::rows::{place_at, place_of, wrap};
use super::{Edited, InputState, TextInput};

impl TextInput {
    pub(crate) fn press(&mut self, key: KeyEvent) -> Edited {
        let held = |modifier| key.modifiers.contains(modifier);
        let shift = held(KeyModifiers::SHIFT);
        let ctrl = held(KeyModifiers::CONTROL);
        let alt = held(KeyModifiers::ALT);
        let command = held(KeyModifiers::SUPER);
        use KeyCode as K;
        let is_other_chord = match key.code {
            K::Backspace | K::Delete | K::Left | K::Right => ctrl || command,
            K::Up | K::Down | K::Home | K::End => alt || command,
            K::Char('a' | 'e' | 'u' | 'k' | 'w' | 'v' | 'z' | 'y') => alt || command,
            _ => ctrl || alt || command,
        };
        if is_other_chord {
            return Edited::Ignored;
        }
        let state = &mut self.state;
        let draft = &mut state.draft;
        let changed = match key.code {
            K::Up | K::Down => {
                let Some(to) = state.next_row(key.code == K::Down) else {
                    // The config scrolls its transcript.
                    return Edited::Ignored;
                };
                state.draft.move_to(to, shift);
                false
            }
            // There is nowhere to go in it: they are for the config's transcript.
            K::Home | K::End if draft.text.is_empty() => return Edited::Ignored,
            K::Enter if shift => state.insert("\n"),
            K::Enter => {
                let sent = std::mem::take(draft).text;
                *state = InputState::default();
                return Edited::Sent(sent);
            }
            K::Backspace if alt => state.delete_to(Draft::word_start),
            K::Backspace => state.erase(Draft::previous_letter),
            K::Delete if alt => state.delete_to(Draft::word_end),
            K::Delete => state.erase(Draft::next_letter),
            K::Char('u') if ctrl => state.delete_to(Draft::line_start),
            K::Char('k') if ctrl => state.delete_to(Draft::line_end),
            K::Char('w') if ctrl => state.delete_to(Draft::word_start),
            K::Char('z') if ctrl => state.history.undo(draft),
            K::Char('y') if ctrl => state.history.redo(draft),
            // The terminal sends pasted text by itself.
            K::Char('v') if ctrl => false,
            code => match (destination(draft, code, ctrl, alt), code) {
                (Some(to), _) => {
                    draft.move_to(to, shift);
                    false
                }
                (None, K::Char(ch)) => state.insert(ch.encode_utf8(&mut [0; 4])),
                (None, _) => return Edited::Ignored,
            },
        };
        self.edited(changed)
    }

    pub(crate) fn paste(&mut self, text: &str) -> Edited {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let changed = self.state.insert(&text);
        self.edited(changed)
    }

    fn edited(&mut self, changed: bool) -> Edited {
        self.state.looks_around = false;
        match changed {
            true => Edited::Text(self.text().to_owned()),
            false => Edited::Nothing,
        }
    }
}

/// Where a key moves the cursor to.
fn destination(draft: &Draft, code: KeyCode, ctrl: bool, alt: bool) -> Option<usize> {
    match code {
        KeyCode::Left if alt => Some(draft.word_start()),
        KeyCode::Left => Some(draft.previous_letter()),
        KeyCode::Right if alt => Some(draft.word_end()),
        KeyCode::Right => Some(draft.next_letter()),
        KeyCode::Home => Some(draft.line_start()),
        KeyCode::Char('a') if ctrl => Some(draft.line_start()),
        KeyCode::End => Some(draft.line_end()),
        KeyCode::Char('e') if ctrl => Some(draft.line_end()),
        _ => None,
    }
}

impl InputState {
    /// The place under the cursor in the row above or below, if there is one.
    fn next_row(&self, below: bool) -> Option<usize> {
        let text = &self.draft.text;
        let rows = wrap(text, self.width);
        let (row, col) = place_of(text, &rows, self.draft.cursor);
        let row = match below {
            true => row + 1,
            false => row.checked_sub(1)?,
        };
        Some(place_at(text, rows.get(row)?, col))
    }

    /// Type `text` in the place of what is selected.
    fn insert(&mut self, text: &str) -> bool {
        let cursor = self.draft.cursor;
        let range = self.draft.selection().unwrap_or(cursor..cursor);
        self.history.replace(&mut self.draft, range, text)
    }

    /// Delete what is selected, or else from the cursor to another place.
    fn erase(&mut self, to: impl Fn(&Draft) -> usize) -> bool {
        let selection = self.draft.selection();
        self.draft.move_to(self.draft.cursor, false);
        match selection {
            Some(range) => self.history.replace(&mut self.draft, range, ""),
            None => self.delete_to(to),
        }
    }

    fn delete_to(&mut self, to: impl Fn(&Draft) -> usize) -> bool {
        let (cursor, to) = (self.draft.cursor, to(&self.draft));
        let range = cursor.min(to)..cursor.max(to);
        self.history.replace(&mut self.draft, range, "")
    }
}
