//! Input router — keys to focused text_input vs bubble to Lua.
//!
//! Browser-style policy from spec §"Input routing model":
//!
//! - Engine inspects the description tree once per reconcile and caches
//!   the path to the first `focused = true` text_input (by tree order).
//!   Subsequent focused inputs are user error: a `tracing::warn!` fires.
//! - On each key event, the router asks: is this an editing key (printable
//!   char, backspace, delete, arrows, home/end, enter w/o shift, ctrl+a,
//!   ctrl+v, ctrl+z, ctrl+y, shift+enter when multi-line)?
//!   If yes AND a focused text_input exists → route to it; otherwise
//!   bubble to Lua's `update` as a `key.<name>` message.
//!
//! Ctrl+C bubbles unconditionally — universally "exit/cancel" in raw-mode
//! terminals. The desktop "Ctrl+C = copy" convention does not apply here
//! (a text_input that swallows Ctrl+C strands the user with no way out of
//! the app).
//!
//! Modifier-prefixed keys (Ctrl+B, Esc, Tab, F-keys, PgUp/PgDn) and
//! release/repeat events ALWAYS bubble — even when a text_input is
//! focused. This is the same shape as a focused `<input>` in a browser.

use crate::desc::WidgetDescription;
use crate::input::KeyMessage;
use crate::instance::{InstanceKind, InstanceState, WidgetInstance};
use crate::text_input::{
    allows_newline_insert, cursor_in_wrap_for, line_end, wrap_value, TextInputState,
};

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

/// Walk the instance tree depth-first and return the path (sequence of
/// child indices from the root) to the first text_input whose
/// description carries `focused = true`. Logs a `tracing::warn!` for
/// every additional focused text_input encountered.
pub fn find_focused_path(root: &WidgetInstance) -> Option<Vec<usize>> {
    let mut path = Vec::new();
    let mut found: Option<Vec<usize>> = None;
    let mut extras = 0usize;
    walk_focused(root, &mut path, &mut found, &mut extras);
    if extras > 0 {
        tracing::warn!(
            extras,
            "multiple text_inputs declared focused = true; first by tree order wins"
        );
    }
    found
}

fn walk_focused(
    inst: &WidgetInstance,
    path: &mut Vec<usize>,
    found: &mut Option<Vec<usize>>,
    extras: &mut usize,
) {
    if matches!(inst.kind(), InstanceKind::TextInput) {
        if let WidgetDescription::TextInput { focused, key, .. } = &inst.last_desc {
            if *focused && key.is_some() {
                if found.is_none() {
                    *found = Some(path.clone());
                } else {
                    *extras += 1;
                }
            }
        }
    }
    for (i, child) in inst.children.iter().enumerate() {
        path.push(i);
        walk_focused(child, path, found, extras);
        path.pop();
    }
}

/// Reach into the tree following `path` and return a mutable reference
/// to the targeted instance.
pub fn instance_at_path<'a>(
    root: &'a mut WidgetInstance,
    path: &[usize],
) -> Option<&'a mut WidgetInstance> {
    let mut cur: &mut WidgetInstance = root;
    for &i in path {
        let child = cur.children.get_mut(i)?;
        cur = child;
    }
    Some(cur)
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
fn apply_editing_key(state: &mut TextInputState, key: &KeyMessage) -> Option<String> {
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
    let Some(path) = find_focused_path(root) else {
        return RouteDecision::Bubble;
    };
    let Some(inst) = instance_at_path(root, &path) else {
        return RouteDecision::Bubble;
    };
    let (target_key, on_change, max_lines) = match &inst.last_desc {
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
    let Some(path) = find_focused_path(root) else {
        return RouteDecision::Bubble;
    };
    let Some(inst) = instance_at_path(root, &path) else {
        return RouteDecision::Bubble;
    };
    let WidgetDescription::TextInput {
        key: Some(target_key),
        on_change,
        on_submit,
        max_lines,
        clear_on_submit,
        ..
    } = &inst.last_desc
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

#[cfg(test)]
mod tests;
