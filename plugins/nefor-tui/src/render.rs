//! Turns frames into the bytes that bring the terminal up to date. A row that
//! looks as in the last frame is not sent again.

use std::sync::Arc;

use crate::ansi::{
    write_move_to, write_style, CLEAR_LINE, CLEAR_SCREEN, HIDE_CURSOR, RESET_STYLE, SYNC_BEGIN,
    SYNC_END,
};
use crate::frame::{char_width, FrameBuffer, StyledChar};
use crate::layout::Size;

pub(crate) struct Renderer {
    size: Size,
    shown: FrameBuffer,
    next: FrameBuffer,
    /// What the terminal shows is not known: it has just started or resized.
    redraw_all: bool,
}

impl Renderer {
    pub(crate) fn new(size: Size) -> Self {
        Self {
            size,
            shown: FrameBuffer::new(size),
            next: FrameBuffer::new(size),
            redraw_all: true,
        }
    }

    pub(crate) fn resize(&mut self, size: Size) {
        if size != self.size {
            *self = Self::new(size);
        }
    }

    pub(crate) fn size(&self) -> Size {
        self.size
    }

    /// The frame the terminal shows.
    pub(crate) fn shown(&self) -> &FrameBuffer {
        &self.shown
    }

    pub(crate) fn link_at(&self, x: u16, y: u16) -> Option<Arc<str>> {
        let line = self.shown.lines.get(usize::from(y))?;
        line.get(usize::from(x))?.link.clone()
    }

    /// A blank frame to draw into, for [`Self::finish`].
    pub(crate) fn start(&mut self) -> &mut FrameBuffer {
        self.next.clear();
        &mut self.next
    }

    pub(crate) fn finish(&mut self) -> Vec<u8> {
        let mut out = String::from(SYNC_BEGIN);
        if self.redraw_all {
            out.push_str(CLEAR_SCREEN);
        }
        for (row, (next, shown)) in (0..).zip(self.next.lines.iter().zip(&self.shown.lines)) {
            if self.redraw_all || next != shown {
                write_move_to(&mut out, row);
                out.push_str(CLEAR_LINE);
                push_line(&mut out, next);
            }
        }
        out.push_str(HIDE_CURSOR);
        out.push_str(SYNC_END);
        std::mem::swap(&mut self.shown, &mut self.next);
        self.redraw_all = false;
        out.into_bytes()
    }
}

fn push_line(out: &mut String, line: &[StyledChar]) {
    let mut style = None;
    let mut col = 0;
    while let Some(styled) = line.get(col) {
        if style != Some(styled.style) {
            write_style(out, &styled.style);
            style = Some(styled.style);
        }
        out.push(styled.ch);
        // The terminal itself moves on by the width of a character. The blank
        // that follows a wide one in the frame must not be sent.
        col += char_width(styled.ch).max(1);
    }
    out.push_str(RESET_STYLE);
}
