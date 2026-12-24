use super::*;
use crate::desc::{WidgetDescription, WrapMode};
use crate::layout::Size;

fn text(content: &str, key: Option<&str>) -> WidgetDescription {
    WidgetDescription::Text {
        content: content.into(),
        style: None,
        wrap: WrapMode::Word,
        key: key.map(|s| s.to_string()),
    }
}

fn column(children: Vec<WidgetDescription>, key: Option<&str>) -> WidgetDescription {
    WidgetDescription::Column {
        children,
        gap: 0,
        key: key.map(|s| s.to_string()),
        selectable: false,
    }
}

/// Reconcile `old`, number its instances depth-first from 1, reconcile
/// `new`, and return the numbers found then. A fresh instance has 0.
fn survivors(old: WidgetDescription, new: WidgetDescription) -> Vec<u16> {
    fn walk(inst: &mut WidgetInstance, visit: &mut impl FnMut(&mut WidgetInstance)) {
        visit(inst);
        for child in &mut inst.children {
            walk(child, visit);
        }
    }
    let mut r = Reconciler::new();
    r.reconcile(old);
    let mut next = 0;
    walk(r.root.as_mut().unwrap(), &mut |inst| {
        next += 1;
        inst.layout.size = Size {
            width: next,
            height: 0,
        };
    });
    r.reconcile(new);
    let mut found = Vec::new();
    walk(r.root.as_mut().unwrap(), &mut |inst| {
        found.push(inst.layout.size.width)
    });
    found
}

#[test]
fn fresh_root_mounts() {
    let mut r = Reconciler::new();
    r.reconcile(text("hi", None));
    assert_eq!(r.root.unwrap().last_desc, text("hi", None));
}

#[test]
fn root_with_same_key_is_reused() {
    assert_eq!(survivors(text("a", None), text("b", None)), [1]);
    assert_eq!(survivors(text("a", Some("x")), text("b", Some("x"))), [1]);
    assert_eq!(survivors(text("a", Some("x")), text("b", Some("y"))), [0]);
}

#[test]
fn reordered_children_are_reused_by_user_key() {
    let old = column(
        vec![text("a", Some("first")), text("b", Some("second"))],
        None,
    );
    let new = column(
        vec![text("b2", Some("second")), text("a2", Some("first"))],
        None,
    );
    assert_eq!(survivors(old, new), [1, 3, 2]);
}

#[test]
fn reuse_by_position_when_no_key() {
    let old = column(vec![text("a", None), text("b", None)], None);
    let new = column(vec![text("a2", None), text("b2", None)], None);
    assert_eq!(survivors(old, new), [1, 2, 3]);
}

#[test]
fn another_type_or_key_replaces_the_old_child() {
    let old = column(vec![text("a", None)], None);
    let new = column(vec![column(vec![], None)], None);
    assert_eq!(survivors(old, new), [1, 0]);
    let old = column(vec![text("a", Some("doomed"))], None);
    let new = column(vec![text("b", Some("survivor"))], None);
    assert_eq!(survivors(old, new), [1, 0]);
}

#[test]
fn a_kept_child_stays_as_it_is_mounted() {
    let list = || column(vec![text("long", None)], Some("transcript"));
    let old = column(vec![list(), text("1s", None)], None);
    let new = column(vec![WidgetDescription::Kept, text("2s", None)], None);
    assert_eq!(survivors(old.clone(), new.clone()), [1, 2, 3, 4]);

    let mut r = Reconciler::new();
    r.reconcile(old);
    r.reconcile(new);
    let root = r.root.unwrap();
    assert_eq!(root.children[0].children[0].last_desc, text("long", None));
    assert_eq!(root.children[1].last_desc, text("2s", None));
}
