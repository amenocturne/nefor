use super::*;
use crate::desc::{WidgetDescription, WrapMode};
use crate::reconciler::Reconciler;

fn text_root(content: &str) -> WidgetDescription {
    WidgetDescription::Text {
        content: content.into(),
        style: None,
        wrap: WrapMode::Word,
        key: None,
    }
}

fn column(children: Vec<WidgetDescription>) -> WidgetDescription {
    WidgetDescription::Column {
        children,
        gap: 0,
        key: None,
        selectable: false,
    }
}

fn render_once(w: u16, h: u16, desc: WidgetDescription) -> (Renderer, Reconciler, String) {
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let mut renderer = Renderer::new(w, h);
    let bytes = renderer.render(rec.root.as_mut().unwrap());
    let s = String::from_utf8(bytes).expect("ansi is utf-8");
    (renderer, rec, s)
}

#[test]
fn full_frame_emits_clear_then_rows() {
    let (_r, _rec, out) = render_once(10, 2, text_root("hi"));
    assert!(out.starts_with(SYNC_BEGIN));
    assert!(out.contains(CLEAR_SCREEN));
    assert!(out.contains("hi"));
    assert!(out.ends_with(SYNC_END));
}

#[test]
fn diff_emits_only_changed_rows() {
    let mut rec = Reconciler::new();
    rec.reconcile(column(vec![text_root("aaa"), text_root("bbb")]));
    let mut renderer = Renderer::new(10, 3);
    let _ = renderer.render(rec.root.as_mut().unwrap());

    // Change only the second child.
    rec.reconcile(column(vec![text_root("aaa"), text_root("BBB")]));
    let bytes = renderer.render(rec.root.as_mut().unwrap());
    let out = String::from_utf8(bytes).expect("utf-8");

    // No CLEAR_SCREEN on diff frame.
    assert!(!out.contains(CLEAR_SCREEN));
    // The changed row's text appears.
    assert!(out.contains("BBB"));
    // The unchanged row's text does NOT appear.
    assert!(
        !out.contains("aaa"),
        "unchanged row should not be re-emitted"
    );
}

#[test]
fn resize_forces_full_redraw() {
    let mut rec = Reconciler::new();
    rec.reconcile(text_root("hello"));
    let mut renderer = Renderer::new(10, 2);
    let _ = renderer.render(rec.root.as_mut().unwrap());
    renderer.resize(20, 4);
    let bytes = renderer.render(rec.root.as_mut().unwrap());
    let out = String::from_utf8(bytes).expect("utf-8");
    assert!(out.contains(CLEAR_SCREEN), "post-resize must full-redraw");
}

/// Wide chars (East-Asian Wide / Fullwidth / most emoji) advance the
/// terminal's cursor by their display width — so a row of model
/// width N that contains a wide char must NOT emit a trailing
/// "spillover" cell as a literal space, or the terminal runs the
/// cursor one column past the row's intended right edge per wide
/// char. Visible failure mode: the panel divider (next column over)
/// looked one cell to the right on every emoji-bearing row, jagging
/// the otherwise-flush vertical line. Fix is in `push_line`: walk
/// cells stepping by display width instead of by 1.
#[test]
fn wide_char_does_not_emit_extra_space_into_byte_stream() {
    let (_r, _rec, out) = render_once(10, 1, text_root("ab📄cd"));
    // The cell payload run is `ab📄cd    ` — emoji counts as one
    // visible char that the terminal expands to 2 cells. The earlier
    // shape emitted `ab📄 cd    ` (extra space after the emoji),
    // which terminals render as 11 visible cells in a 10-wide row.
    assert!(
        out.contains("ab📄cd    "),
        "expected emoji + 4 trailing pads, got: {out:?}"
    );
    assert!(
        !out.contains("ab📄 cd"),
        "spillover blank must not be emitted as a literal space"
    );
}
