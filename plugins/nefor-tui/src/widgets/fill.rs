//! One character repeated over the whole rectangle: rules and borders.

use crate::desc::Style;
use crate::frame::{styled, FrameBuffer};
use crate::layout::Rect;
use crate::letters::text_width;

pub(crate) fn paint(char: &str, style: Style, rect: Rect, out: &mut FrameBuffer) {
    if text_width(char) == 0 {
        return;
    }
    let unit: Vec<_> = styled(char, style).collect();
    for row in rect.rows() {
        out.write(row, rect.cols(), unit.iter().cycle().cloned());
    }
}
