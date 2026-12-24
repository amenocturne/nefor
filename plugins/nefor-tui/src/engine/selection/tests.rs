use super::*;
use crate::frame::Cell;

#[test]
fn selection_range_row_span_single_row() {
    let r = SelectionRange::normalised((2, 1), (5, 1));
    assert_eq!(r.row_span(0, 10), None);
    assert_eq!(r.row_span(1, 10), Some((2, 5)));
    assert_eq!(r.row_span(2, 10), None);
}

#[test]
fn selection_range_row_span_multi_row_line_flow() {
    // start (4, 1), end (3, 3) — 3 rows total.
    let r = SelectionRange::normalised((4, 1), (3, 3));
    // First row: from start_col to end-of-line.
    assert_eq!(r.row_span(1, 10), Some((4, 9)));
    // Middle row: full width.
    assert_eq!(r.row_span(2, 10), Some((0, 9)));
    // Last row: from start-of-line to end_col.
    assert_eq!(r.row_span(3, 10), Some((0, 3)));
    // Outside: None.
    assert_eq!(r.row_span(0, 10), None);
    assert_eq!(r.row_span(4, 10), None);
}

#[test]
fn selection_range_normalises_reverse_drag() {
    // Drag from (8, 4) up to (2, 1) — should normalise so start
    // comes first in reading order.
    let r = SelectionRange::normalised((8, 4), (2, 1));
    assert_eq!(r.start_row, 1);
    assert_eq!(r.end_row, 4);
    assert_eq!(r.start_col, 2);
    assert_eq!(r.end_col, 8);
}

fn make_buf(rows: &[&str], width: u16) -> FrameBuffer {
    let mut buf = FrameBuffer::new(width, rows.len() as u16);
    for (i, row) in rows.iter().enumerate() {
        for (j, ch) in row.chars().enumerate() {
            if j as u16 >= width {
                break;
            }
            buf.lines[i].cells[j].text = ch.to_string();
        }
    }
    buf
}

#[test]
fn extract_selection_text_single_row() {
    let buf = make_buf(&["hello world"], 11);
    // Cells 6..=10 → "world"
    let text = extract_selection_text(&buf, SelectionRange::normalised((6, 0), (10, 0)));
    assert_eq!(text, "world");
}

#[test]
fn extract_selection_text_multi_row_line_flow() {
    // Three rows of width 8.
    let buf = make_buf(&["abcdefgh", "ijklmnop", "qrstuvwx"], 8);
    // Drag from (5, 0) to (3, 2): row 0 from col 5 → end ("fgh"),
    // row 1 full ("ijklmnop"), row 2 from start to col 3 ("qrst").
    let text = extract_selection_text(&buf, SelectionRange::normalised((5, 0), (3, 2)));
    assert_eq!(text, "fgh\nijklmnop\nqrst");
}

#[test]
fn extract_selection_text_trims_trailing_spaces_per_row() {
    // Row 0 has trailing blanks past the visible chars.
    let buf = make_buf(&["hi      "], 8);
    let text = extract_selection_text(&buf, SelectionRange::normalised((0, 0), (7, 0)));
    assert_eq!(text, "hi");
}

fn highlight(buf: &mut FrameBuffer, anchor: (u16, u16), drag: (u16, u16), clip: (u16, u16)) {
    let clip = layout::Rect {
        row: 0,
        col: 0,
        width: clip.0,
        height: clip.1,
    };
    apply_selection_highlight_in_content_coords(
        buf,
        SelectionHighlight {
            anchor,
            drag,
            clip,
            scroll_y: 0,
        },
    );
}

/// The highlighted cells of every row, as `#`.
fn highlighted(buf: &FrameBuffer) -> Vec<String> {
    let mark = |cell: &Cell| if cell.style.reverse { '#' } else { '.' };
    let lines = buf.lines.iter();
    lines
        .map(|line| line.cells.iter().map(mark).collect())
        .collect()
}

#[test]
fn selection_highlight_stays_inside_the_selected_widget() {
    let mut buf = make_buf(&["abcdef"], 6);
    highlight(&mut buf, (1, 0), (3, 0), (6, 1));
    assert_eq!(highlighted(&buf), [".###.."]);

    let mut buf = make_buf(&["abcdef"], 6);
    highlight(&mut buf, (1, 0), (5, 0), (3, 1));
    assert_eq!(highlighted(&buf), [".##..."]);

    let mut buf = make_buf(&["abcdef", "ghijkl"], 6);
    highlight(&mut buf, (0, 0), (5, 1), (6, 1));
    assert_eq!(highlighted(&buf), ["######", "......"]);
}
