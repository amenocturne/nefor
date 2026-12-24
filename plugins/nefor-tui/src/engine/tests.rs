use super::*;
use crate::view_protocol::{AppendError, DisplayFrame, WidgetKey};

fn update(engine: &mut Engine, line: &str) -> Result<(), TuiError> {
    let DisplayFrame::View(update) = serde_json::from_str(line).unwrap() else {
        panic!("expected view update")
    };
    engine.update_view(update)
}

#[test]
fn json_lines_append_to_the_displayed_markdown_in_order() {
    let mut engine = Engine::new(30, 5);
    let lines = [
        r#"{"kind":"view","root":{"kind":"column","children":[{"kind":"markdown","source":"**ca","wrap":"word","key":"stream"}],"gap":0,"selectable":false}}"#,
        r#"{"kind":"append","key":"stream","text":"fé**"}"#,
        r#"{"kind":"append","key":"stream","text":"\n\nnext"}"#,
    ];
    update(&mut engine, lines[0]).unwrap();
    engine.render_if_dirty().unwrap();
    let root = engine.reconciler.root.as_ref().unwrap();
    assert_eq!(root.children.len(), 1);
    for line in &lines[1..] {
        // A fresh instance has no previous paint, even in the same child slot.
        let painted = engine.reconciler.root.as_ref().unwrap().children[0]
            .layout
            .painted_rect
            .unwrap();
        update(&mut engine, line).unwrap();
        let child = &engine.reconciler.root.as_ref().unwrap().children[0];
        assert_eq!(child.layout.painted_rect, Some(painted));
        engine.render_if_dirty().unwrap();
    }
    let frame = engine.snapshot();
    let rendered: Vec<_> = frame
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(rendered, ["café", "next"]);
}

#[test]
fn rejected_append_leaves_the_view_unchanged() {
    let mut engine = Engine::new(30, 5);
    let append = r#"{"kind":"append","key":"stream","text":" more"}"#;
    let key = WidgetKey("stream".into());
    assert!(
        matches!(update(&mut engine,append),Err(TuiError::Append(AppendError::MissingTarget(k))) if k == key)
    );
    update(&mut engine,r#"{"kind":"view","root":{"kind":"stack","children":[{"kind":"text","key":"stream","content":"first","wrap":"word"},{"kind":"text","key":"stream","content":"first","wrap":"word"}]}}"#).unwrap();
    let leaves = |engine: &Engine| {
        engine
            .reconciler
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .map(|child| child.last_desc.clone())
            .collect::<Vec<_>>()
    };
    let original = leaves(&engine);
    assert!(
        matches!(update(&mut engine,append),Err(TuiError::Append(AppendError::AmbiguousTarget(k))) if k == key)
    );
    assert_eq!(leaves(&engine), original);
}
