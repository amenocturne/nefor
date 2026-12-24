//! The escape sequences a frame is written with.

use std::fmt::Write as _;

use crate::desc::{Color, Style};

/// A terminal that knows these shows what is between them at once.
pub(crate) const SYNC_BEGIN: &str = "\x1b[?2026h";
pub(crate) const SYNC_END: &str = "\x1b[?2026l";

/// Our cursor is drawn as a cell of the frame.
pub(crate) const HIDE_CURSOR: &str = "\x1b[?25l";
pub(crate) const CLEAR_SCREEN: &str = "\x1b[2J\x1b[H";
pub(crate) const CLEAR_LINE: &str = "\x1b[2K";
pub(crate) const RESET_STYLE: &str = "\x1b[0m";

/// Move to the start of a row.
pub(crate) fn write_move_to(out: &mut String, row: u16) {
    // The terminal counts from one.
    let _ = write!(out, "\x1b[{};1H", row.saturating_add(1));
}

/// Set `style` and nothing of the one before.
pub(crate) fn write_style(out: &mut String, style: &Style) {
    out.push_str("\x1b[0");
    for (is_set, code) in [
        (style.bold, ";1"),
        (style.italic, ";3"),
        (style.underline, ";4"),
        (style.reverse, ";7"),
        (style.strikethrough, ";9"),
    ] {
        if is_set {
            out.push_str(code);
        }
    }
    for (color, base) in [(style.fg, 30), (style.bg, 40)] {
        let _ = match color {
            None => Ok(()),
            Some(Color::Reset) => write!(out, ";{}", base + 9),
            Some(Color::Indexed(index)) => write!(out, ";{};5;{index}", base + 8),
            Some(Color::Rgb(r, g, b)) => write!(out, ";{};2;{r};{g};{b}", base + 8),
        };
    }
    out.push('m');
}
