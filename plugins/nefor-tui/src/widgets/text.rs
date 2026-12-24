//! Plain text and styled text, wrapped to the width there is.

use crate::desc::{Style, WrapMode};
use crate::frame::{char_width, text_width, FrameBuffer, StyledChar};
use crate::layout::{Constraints, Rect, Size};
use crate::wrap::{wrap_styled, wrap_text};

pub(crate) fn measure(content: &str, wrap: WrapMode, c: Constraints) -> Size {
    let rows = wrap_text(content, c.max.width, wrap);
    size_of(rows.iter().map(|row| text_width(row)), c)
}

/// A plain text draws over its whole rectangle: with a background it hides
/// everything under it, also where it has no characters.
pub(crate) fn paint(
    content: &str,
    style: Style,
    wrap: WrapMode,
    rect: Rect,
    out: &mut FrameBuffer,
) {
    let rows = wrap_text(content, rect.width, wrap);
    let mut rows = rows.iter();
    for row in rect.rows() {
        let text = rows.next().map_or("", |text| text);
        out.write_filled(row, rect.cols(), text, style);
    }
}

pub(crate) fn measure_styled(chars: &[StyledChar], wrap: WrapMode, c: Constraints) -> Size {
    let rows = wrap_styled(chars, c.max.width, wrap);
    size_of(
        rows.iter()
            .map(|row| row.iter().map(|styled| char_width(styled.ch)).sum()),
        c,
    )
}

pub(crate) fn paint_styled(
    chars: &[StyledChar],
    wrap: WrapMode,
    rect: Rect,
    out: &mut FrameBuffer,
) {
    let rows = wrap_styled(chars, rect.width, wrap);
    for (row, text) in rect.rows().zip(rows) {
        if out.rows().contains(&row.into()) {
            out.write(row, rect.cols(), text.iter().cloned());
        }
    }
}

fn size_of(rows: impl ExactSizeIterator<Item = usize>, c: Constraints) -> Size {
    let height = rows.len() as u16;
    let width = rows.max().unwrap_or(0) as u16;
    c.constrain(Size { width, height })
}
