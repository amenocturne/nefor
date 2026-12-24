//! ANSI escape sequence helpers used by the line-diff renderer.
//!
//! Phase 1 emits a deliberately small set: cursor positioning, line
//! erasure, full SGR, hide cursor, clear screen, and the synchronized-
//! output begin/end pair (CSI 2026). Minimal-diff SGR is deferred to a
//! later phase.

use std::fmt::Write as _;

use crate::desc::{Color, Style};

/// Begin a synchronized update batch. Terminals that support DEC mode
/// 2026 will hold rendering until the matching end sequence.
pub(crate) const SYNC_BEGIN: &str = "\x1b[?2026h";

/// End the synchronized update batch. Pairs with [`SYNC_BEGIN`].
pub(crate) const SYNC_END: &str = "\x1b[?2026l";

/// Hide the terminal cursor. Phase 1 has no input cursor primitive, so we
/// hide unconditionally to keep the output flicker-free.
pub(crate) const HIDE_CURSOR: &str = "\x1b[?25l";

/// Clear the entire screen and move the cursor to (1,1).
pub(crate) const CLEAR_SCREEN: &str = "\x1b[2J\x1b[H";

/// SGR reset — turns off every attribute and reverts colors.
pub(crate) const SGR_RESET: &str = "\x1b[0m";

/// Erase the line at the cursor position from the cursor through the
/// end of line.
pub(crate) const CLEAR_LINE: &str = "\x1b[2K";

/// Append a "move cursor to (row, col)" sequence using 1-based
/// coordinates (the terminal's own convention).
pub(crate) fn write_move_to(out: &mut String, row: u16, col: u16) {
    let _ = write!(
        out,
        "\x1b[{};{}H",
        row.saturating_add(1),
        col.saturating_add(1)
    );
}

/// Emit the SGR sequence for a [`Style`]. Reset is implicit at the end
/// of each row (callers pair this with [`SGR_RESET`]).
pub(crate) fn write_style(out: &mut String, s: &Style) {
    out.push_str("\x1b[0");
    if s.bold {
        out.push_str(";1");
    }
    if s.italic {
        out.push_str(";3");
    }
    if s.underline {
        out.push_str(";4");
    }
    if s.reverse {
        out.push_str(";7");
    }
    if s.strikethrough {
        out.push_str(";9");
    }
    if let Some(fg) = s.fg {
        write_fg(out, fg);
    }
    if let Some(bg) = s.bg {
        write_bg(out, bg);
    }
    out.push('m');
}

fn write_fg(out: &mut String, c: Color) {
    match c {
        Color::Reset => out.push_str(";39"),
        Color::Indexed(n) => {
            let _ = write!(out, ";38;5;{n}");
        }
        Color::Rgb(r, g, b) => {
            let _ = write!(out, ";38;2;{r};{g};{b}");
        }
    }
}

fn write_bg(out: &mut String, c: Color) {
    match c {
        Color::Reset => out.push_str(";49"),
        Color::Indexed(n) => {
            let _ = write!(out, ";48;5;{n}");
        }
        Color::Rgb(r, g, b) => {
            let _ = write!(out, ";48;2;{r};{g};{b}");
        }
    }
}
