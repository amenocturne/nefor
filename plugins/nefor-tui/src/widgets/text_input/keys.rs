//! What a key or a paste does to the focused text input, and which keys the
//! config gets instead.
//!
//! Ctrl+C always goes to the config: it is how a person leaves a terminal
//! program. So do Esc, Tab, the function keys and the other chords.

use crate::desc::WidgetDescription;
use crate::find::find_mut;
use crate::instance::{InstanceState, WidgetInstance};
use crate::key::KeyMessage;
use crate::widgets::text_input::rows::{cursor_in_wrap_for, wrap_value};
use crate::widgets::text_input::{allows_newline_insert, line_end, TextInputState};

/// Whether keys go to a widget. When a view focuses several, the first gets
/// them.
pub(crate) fn is_focused(inst: &WidgetInstance) -> bool {
    match &inst.desc {
        WidgetDescription::TextInput { focused, key, .. } => *focused && key.is_some(),
        _ => false,
    }
}

/// Unhandled keys bubble to Lua; unhandled paste is discarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteDecision {
    Bubble,
    Handled,
    Changed {
        target_key: String,
        on_change: Option<String>,
        value: String,
    },
    Submitted {
        target_key: String,
        on_submit: Option<String>,
        value: String,
    },
}

/// Whether a key with the given name + mods is an editing key the engine
/// absorbs into a focused text_input. Modifier-prefixed bindings reserved
/// for Lua-defined shortcuts (Ctrl+B, Ctrl+S, Esc, Tab, F-keys, etc.) and
/// release/repeat events always bubble.
pub fn is_editing_key(key: &KeyMessage, max_lines: u16) -> bool {
    let has_shift = key.mods.contains(&"shift");
    let has_ctrl = key.mods.contains(&"ctrl");
    let has_alt = key.mods.contains(&"alt");
    let has_super = key.mods.contains(&"super");
    let solo_modifier = !has_ctrl && !has_alt && !has_super;

    match key.name.as_str() {
        // Plain Backspace and Alt+Backspace (delete-word-back) both edit;
        // Ctrl+Backspace stays free for Lua shortcuts.
        "backspace" => !has_ctrl && !has_super,
        // Plain Delete and Alt+Delete (delete-word-forward) both edit;
        // Ctrl+Delete stays free.
        "delete" => !has_ctrl && !has_super,
        // Plain arrows + Alt+arrows (word-left/right). Ctrl+arrow and
        // Super stay free.
        "left" | "right" => !has_ctrl && !has_super,
        "up" | "down" | "home" | "end" => !has_alt && !has_super,
        "enter" => {
            // Enter without modifiers → submit. Shift+Enter inserts a
            // newline only on multi-line inputs. Ctrl/Alt/Super+Enter
            // bubble (user shortcut).
            if has_ctrl || has_alt || has_super {
                false
            } else if has_shift {
                allows_newline_insert(max_lines)
            } else {
                true
            }
        }
        // Ctrl+C bubbles to Lua as the universal "exit/cancel" gesture
        // for terminal apps; absorbing it here would strand the user.
        // The remaining readline shortcuts (Ctrl+A/E/U/K/W) absorb
        // here so the editor handles them inline.
        "a" | "e" | "u" | "k" | "w" | "v" | "z" | "y" if has_ctrl && !has_alt && !has_super => true,
        "space" => solo_modifier,
        // Single-char printable: route as text input. Names from
        // `from_key_event` are e.g. "a", "A", "1", "?". Excludes named
        // multi-char keys above.
        name => {
            if has_ctrl || has_alt || has_super {
                return false;
            }
            // Printable single grapheme: any name with exactly one
            // user-visible character (chars().count() == 1) that is not
            // a control character.
            let mut chars = name.chars();
            let Some(c) = chars.next() else { return false };
            if chars.next().is_some() {
                return false;
            }
            !c.is_control()
        }
    }
}

/// Whether an Up/Down arrow should bubble to Lua instead of moving the
/// cursor inside a focused text_input. Mac keyboards lack PgUp/PgDn, so
/// the chat surface remaps Up/Down to scroll the active surface — but
/// only when the input has nowhere to move the cursor. Rules:
///
/// - Single-line input (`max_lines == 1`): Up and Down always bubble.
///   Cursor movement on a single visual row would be a no-op, and the
///   user's intent is "scroll the transcript".
/// - Multi-line input on Up: bubble when the cursor sits on the first
///   visual row (soft-wrapped or hard-newline rows count). Else absorb
///   so the cursor walks up.
/// - Multi-line input on Down: bubble when the cursor sits on the last
///   visual row. Else absorb.
///
/// Shift+Up / Shift+Down follow the same rule — cursor-extension
/// selection at a row edge has nowhere to go, so bubbling lets the
/// surface scroll instead. Documented at the call site.
pub fn arrow_should_bubble(state: &TextInputState, key_name: &str, max_lines: u16) -> bool {
    if max_lines <= 1 {
        return true;
    }
    let value = state.last_value.as_str();
    let cursor = state.cursor.min(value.len());
    let (visual_row, last_row) = if state.viewport_width > 0 {
        let rows = wrap_value(value, state.viewport_width);
        if rows.is_empty() {
            return true;
        }
        let (row, _) = cursor_in_wrap_for(value, &rows, cursor);
        (row, rows.len().saturating_sub(1))
    } else {
        // Hard-newline fallback before the first layout pass: count
        // logical rows by scanning `\n`s and locate the cursor's row.
        let mut row = 0usize;
        for &b in &value.as_bytes()[..cursor] {
            if b == b'\n' {
                row += 1;
            }
        }
        let total = value.split('\n').count().saturating_sub(1);
        (row, total)
    };
    match key_name {
        "up" => visual_row == 0,
        "down" => {
            if state.viewport_width > 0 {
                visual_row >= last_row
            } else {
                // Hard-newline fallback: cursor must be on the last
                // logical line AND that line must have no trailing
                // newline (else the cursor could land on the empty post-
                // newline row).
                let line_e = line_end(value, cursor);
                visual_row >= last_row && line_e == value.len()
            }
        }
        _ => false,
    }
}

/// Returns the new value for content changes.
pub(crate) fn apply_editing_key(state: &mut TextInputState, key: &KeyMessage) -> Option<String> {
    let has_shift = key.mods.contains(&"shift");
    let has_ctrl = key.mods.contains(&"ctrl");
    let has_alt = key.mods.contains(&"alt");
    match key.name.as_str() {
        "backspace" if has_alt => state.delete_word_backward(),
        "backspace" => state.backspace(),
        "delete" if has_alt => state.delete_word_forward(),
        "delete" => state.delete_forward(),
        "left" if has_alt => state.move_word_left(has_shift),
        "left" => state.move_left(has_shift),
        "right" if has_alt => state.move_word_right(has_shift),
        "right" => state.move_right(has_shift),
        "up" => state.move_up(has_shift),
        "down" => state.move_down(has_shift),
        "home" => state.move_to_line_start(has_shift),
        "end" => state.move_to_line_end(has_shift),
        "enter" => state.insert_char('\n'),
        "a" if has_ctrl => state.move_to_line_start(false),
        "e" if has_ctrl => state.move_to_line_end(false),
        "u" if has_ctrl => state.delete_to_line_start(),
        "k" if has_ctrl => state.delete_to_line_end(),
        "w" if has_ctrl => state.delete_word_backward(),
        "v" if has_ctrl => {
            // Text paste arrives as crossterm Event::Paste and image
            // paste is intercepted by the binary before routing here.
            // If neither happened, Ctrl+V remains a harmless no-op.
            None
        }
        "z" if has_ctrl => state.undo(),
        "y" if has_ctrl => state.redo(),
        "space" => state.insert_char(' '),
        name => {
            // Single printable.
            let mut iter = name.chars();
            if let (Some(c), None) = (iter.next(), iter.next()) {
                if !c.is_control() {
                    return state.insert_char(c);
                }
            }
            None
        }
    }
}

/// Top-level paste entry: insert `text` at the cursor of the focused
/// text_input in a single buffer mutation, regardless of how many
/// characters or newlines it contains. For single-line inputs
/// (`max_lines == 1`), embedded newlines are flattened to spaces — a
/// single-line input can't visually represent the extra rows, and
/// silently dropping characters would corrupt the user's clipboard.
///
/// Decoupled from `route_key` so the engine can call it directly when
/// crossterm delivers `Event::Paste(String)` with bracketed-paste
/// enabled. Without this path, a 200-character paste would arrive as
/// 200 separate `Event::Key(Char)` events, each driving its own
/// dispatch + reconcile + render — the user sees the text materialise
/// character-by-character with visible lag (issue #36).
pub fn route_paste(root: &mut WidgetInstance, text: &str) -> RouteDecision {
    let Some(inst) = find_mut(root, &is_focused) else {
        return RouteDecision::Bubble;
    };
    let (target_key, on_change, max_lines) = match &inst.desc {
        WidgetDescription::TextInput {
            key: Some(k),
            on_change,
            max_lines,
            ..
        } => (k.clone(), on_change.clone(), *max_lines),
        _ => return RouteDecision::Bubble,
    };
    // Single-line inputs flatten embedded newlines to spaces; multi-
    // line inputs accept newlines verbatim (same shape Shift+Enter
    // would produce one keypress at a time).
    let normalised: String = if max_lines <= 1 && text.contains(['\n', '\r']) {
        text.chars()
            .map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c })
            .collect()
    } else if text.contains('\r') {
        // Strip bare CR — terminals on Windows send CRLF; the LF alone
        // is what `text_input` understands as a row break.
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_string()
    };
    let outcome = match &mut inst.state {
        InstanceState::TextInput(s) => {
            // Paste is a content mutation — clear the manual-scroll
            // latch so the cursor-pin re-engages after the insert.
            s.manual_scroll = false;
            s.insert_str(&normalised)
        }
        _ => return RouteDecision::Bubble,
    };
    match outcome {
        Some(value) => RouteDecision::Changed {
            target_key,
            on_change,
            value,
        },
        None => RouteDecision::Handled,
    }
}

/// Top-level entry: given the current root and a key event, decide
/// whether to bubble or absorb. Mutates the focused instance's state in
/// place when absorbing.
pub fn route_key(root: &mut WidgetInstance, key: &KeyMessage) -> RouteDecision {
    let Some(inst) = find_mut(root, &is_focused) else {
        return RouteDecision::Bubble;
    };
    let WidgetDescription::TextInput {
        key: Some(target_key),
        on_change,
        on_submit,
        max_lines,
        clear_on_submit,
        ..
    } = &inst.desc
    else {
        return RouteDecision::Bubble;
    };
    let InstanceState::TextInput(state) = &mut inst.state else {
        return RouteDecision::Bubble;
    };
    if !is_editing_key(key, *max_lines)
        || (matches!(key.name.as_str(), "up" | "down")
            && arrow_should_bubble(state, &key.name, *max_lines))
    {
        return RouteDecision::Bubble;
    }
    state.manual_scroll = false;
    if key.name == "enter" && !key.mods.contains(&"shift") {
        let value = state.last_value.clone();
        if *clear_on_submit {
            state.clear_after_submit();
        }
        return RouteDecision::Submitted {
            target_key: target_key.clone(),
            on_submit: on_submit.clone(),
            value,
        };
    }
    match apply_editing_key(state, key) {
        Some(value) => RouteDecision::Changed {
            target_key: target_key.clone(),
            on_change: on_change.clone(),
            value,
        },
        None => RouteDecision::Handled,
    }
}
