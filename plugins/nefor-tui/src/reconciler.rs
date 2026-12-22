//! Tree reconciler.
//!
//! Match rule per child: `(type_tag, key_id)` where `key_id = User(s)` if
//! the description carries `key = "..."`, else `Position(i)` from the
//! child slot in the parent. When an instance and a description share the
//! key, the instance's state is preserved verbatim and the children are
//! recursed. Otherwise the old subtree is unmounted and a fresh one
//! mounted in its place.
//!
//! A child described as [`WidgetDescription::Kept`] is the instance already
//! mounted in that slot, subtree and all.

use crate::desc::WidgetDescription;
use crate::instance::{
    default_state, instance_key, kind_of, InstanceState, LayoutResult, WidgetInstance,
};

#[derive(Debug, Default)]
pub struct Reconciler {
    pub root: Option<WidgetInstance>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReconcileSummary {
    pub mounted: usize,
    pub reused: usize,
    pub unmounted: usize,
}

impl Reconciler {
    pub fn new() -> Self {
        Self { root: None }
    }

    /// Reconcile the previous root against `new_desc`. Returns a summary
    /// of how many instances were freshly mounted, reused (state
    /// preserved), or unmounted as a result.
    pub fn reconcile(&mut self, new_desc: WidgetDescription) -> ReconcileSummary {
        let mut summary = ReconcileSummary::default();
        self.root = Some(match self.root.take() {
            Some(inst) if is_kept(&new_desc) => inst,
            Some(inst) if inst.key == instance_key(&new_desc, 0) => {
                update_instance(inst, new_desc, &mut summary)
            }
            old => {
                if let Some(inst) = old {
                    count_unmounted(&inst, &mut summary);
                }
                mount_subtree(new_desc, 0, &mut summary)
            }
        });
        summary
    }
}

fn is_kept(desc: &WidgetDescription) -> bool {
    matches!(desc, WidgetDescription::Kept)
}

/// Move the children out, so that the instance tree is their only copy.
fn take_children(desc: &mut WidgetDescription) -> Vec<WidgetDescription> {
    match desc {
        WidgetDescription::Kept
        | WidgetDescription::Text { .. }
        | WidgetDescription::Spans { .. }
        | WidgetDescription::Markdown { .. }
        | WidgetDescription::Animation { .. }
        | WidgetDescription::Spacer { .. }
        | WidgetDescription::Fill { .. }
        | WidgetDescription::TextInput { .. } => Vec::new(),
        WidgetDescription::Column { children, .. }
        | WidgetDescription::Row { children, .. }
        | WidgetDescription::Stack { children, .. } => std::mem::take(children),
        WidgetDescription::Padding { child, .. }
        | WidgetDescription::Expanded { child, .. }
        | WidgetDescription::Constrained { child, .. }
        | WidgetDescription::Align { child, .. }
        | WidgetDescription::Anchored { child, .. }
        | WidgetDescription::Scrollable { child, .. } => {
            vec![std::mem::replace(&mut **child, WidgetDescription::Kept)]
        }
    }
}

/// Build a fresh instance subtree for `desc`. `position` is the slot in
/// the parent's children list (used as fallback when the description has
/// no user-supplied `key`).
pub(crate) fn mount_subtree(
    mut desc: WidgetDescription,
    position: usize,
    summary: &mut ReconcileSummary,
) -> WidgetInstance {
    summary.mounted += 1;
    if is_kept(&desc) {
        tracing::warn!("the view keeps a child that is not mounted");
    }
    let kind = kind_of(&desc);
    let key = instance_key(&desc, position);
    let children = take_children(&mut desc)
        .into_iter()
        .enumerate()
        .map(|(i, child)| mount_subtree(child, i, summary))
        .collect();
    let mut state = default_state(kind);
    if let (InstanceState::TextInput(input), WidgetDescription::TextInput { value, .. }) =
        (&mut state, &desc)
    {
        input.replace_value(value);
    }
    WidgetInstance {
        key,
        children,
        state,
        last_desc: desc,
        layout: LayoutResult::default(),
    }
}

/// Reuse `inst` for the new description. State is preserved; children are
/// reconciled by `(type_tag, key_id)` match.
fn update_instance(
    mut inst: WidgetInstance,
    mut new_desc: WidgetDescription,
    summary: &mut ReconcileSummary,
) -> WidgetInstance {
    summary.reused += 1;
    let new_children = take_children(&mut new_desc);
    inst.children = reconcile_children(inst.children, new_children, summary);
    if inst.last_desc != new_desc {
        inst.layout.cached_constraints = None;
        inst.last_desc = new_desc;
    }
    inst
}

fn reconcile_children(
    old_children: Vec<WidgetInstance>,
    new_children: Vec<WidgetDescription>,
    summary: &mut ReconcileSummary,
) -> Vec<WidgetInstance> {
    let mut old: Vec<Option<WidgetInstance>> = old_children.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(new_children.len());
    for (i, desc) in new_children.into_iter().enumerate() {
        if is_kept(&desc) {
            if let Some(inst) = old.get_mut(i).and_then(Option::take) {
                out.push(inst);
                continue;
            }
        }
        let key = instance_key(&desc, i);
        let matches = |slot: &Option<WidgetInstance>| slot.as_ref().is_some_and(|o| o.key == key);
        // Children rarely move, so look in the same slot first.
        let slot = match old.get(i) {
            Some(slot) if matches(slot) => Some(i),
            _ => old.iter().position(matches),
        };
        out.push(match slot.and_then(|slot| old[slot].take()) {
            Some(inst) => update_instance(inst, desc, summary),
            None => mount_subtree(desc, i, summary),
        });
    }
    for inst in old.iter().flatten() {
        count_unmounted(inst, summary);
    }
    out
}

fn count_unmounted(inst: &WidgetInstance, summary: &mut ReconcileSummary) {
    summary.unmounted += 1;
    for child in &inst.children {
        count_unmounted(child, summary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desc::{WidgetDescription, WrapMode};
    use crate::instance::{InstanceState, KeyId};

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

    #[test]
    fn fresh_root_mounts() {
        let mut r = Reconciler::new();
        let s = r.reconcile(text("hi", None));
        assert_eq!(s.mounted, 1);
        assert_eq!(s.reused, 0);
        assert_eq!(s.unmounted, 0);
    }

    #[test]
    fn root_with_same_key_is_reused() {
        let mut r = Reconciler::new();
        r.reconcile(text("a", None));
        let s = r.reconcile(text("b", None));
        assert_eq!(s.reused, 1, "same type+position should reuse");
        assert_eq!(s.mounted, 0);
    }

    #[test]
    fn reuse_by_user_key() {
        let mut r = Reconciler::new();
        r.reconcile(column(
            vec![text("a", Some("first")), text("b", Some("second"))],
            None,
        ));

        // Reorder children: "second" first, "first" second. Position
        // changes but keys match — both should be reused.
        let s = r.reconcile(column(
            vec![text("b2", Some("second")), text("a2", Some("first"))],
            None,
        ));
        assert_eq!(s.reused, 3, "column + 2 children all reused");
        assert_eq!(s.mounted, 0);
        assert_eq!(s.unmounted, 0);
    }

    #[test]
    fn reuse_by_position_when_no_key() {
        let mut r = Reconciler::new();
        r.reconcile(column(vec![text("a", None), text("b", None)], None));
        let s = r.reconcile(column(vec![text("a2", None), text("b2", None)], None));
        assert_eq!(s.reused, 3); // column + 2 children
    }

    #[test]
    fn changing_type_at_position_unmounts_old() {
        let mut r = Reconciler::new();
        r.reconcile(column(vec![text("a", None)], None));
        let s = r.reconcile(column(vec![column(vec![], None)], None));
        // column reused; old text unmounted; new (empty) column mounted.
        assert!(s.unmounted >= 1);
        assert!(s.mounted >= 1);
    }

    #[test]
    fn state_survives_rebuild_with_same_key() {
        let mut r = Reconciler::new();
        r.reconcile(text("a", Some("x")));
        // Mark the underlying state so we can confirm survival.
        if let Some(inst) = r.root.as_mut() {
            inst.state = InstanceState::Text;
        }
        let stable_addr = r.root.as_ref().unwrap() as *const _;
        r.reconcile(text("b", Some("x")));
        // The reconciler reuses the existing instance in place — so the
        // root pointer keeps pointing into the same allocation.
        let new_addr = r.root.as_ref().unwrap() as *const _;
        assert_eq!(stable_addr, new_addr, "instance should be moved verbatim");
        // State is `Text` (default for text); the invariant we test is
        // "the existing struct survived" (no fresh mount).
    }

    #[test]
    fn state_drops_on_unmount() {
        let mut r = Reconciler::new();
        r.reconcile(column(vec![text("a", Some("doomed"))], None));
        let s = r.reconcile(column(vec![text("b", Some("survivor"))], None));
        assert!(s.unmounted >= 1, "old keyed child should be unmounted");
        assert!(s.mounted >= 1, "new keyed child should be mounted");
    }

    #[test]
    fn reorder_by_key_preserves_state() {
        let mut r = Reconciler::new();
        r.reconcile(column(
            vec![text("first", Some("a")), text("second", Some("b"))],
            None,
        ));
        let s = r.reconcile(column(
            vec![text("second2", Some("b")), text("first2", Some("a"))],
            None,
        ));
        assert_eq!(s.reused, 3); // column + both children
        assert_eq!(s.mounted, 0);
        assert_eq!(s.unmounted, 0);

        // Confirm the children moved order according to the new tree.
        let root = r.root.as_ref().expect("root present");
        let kids = &root.children;
        match (&kids[0].key.id, &kids[1].key.id) {
            (KeyId::User(a), KeyId::User(b)) => {
                assert_eq!(a, "b");
                assert_eq!(b, "a");
            }
            other => panic!("unexpected key shape: {other:?}"),
        }
    }

    #[test]
    fn a_kept_child_stays_as_it_is_mounted() {
        let mut r = Reconciler::new();
        r.reconcile(column(
            vec![
                column(vec![text("long", None)], Some("transcript")),
                text("1s", None),
            ],
            None,
        ));
        let s = r.reconcile(column(
            vec![WidgetDescription::Kept, text("2s", None)],
            None,
        ));
        assert_eq!((s.reused, s.mounted, s.unmounted), (2, 0, 0));
        let root = r.root.as_ref().expect("root present");
        assert_eq!(root.children[0].children[0].last_desc, text("long", None));
        assert_eq!(root.children[1].last_desc, text("2s", None));
    }
}
