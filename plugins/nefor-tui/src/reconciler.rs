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

impl Reconciler {
    pub fn new() -> Self {
        Self { root: None }
    }

    /// Reconcile the previous root against `new_desc`.
    pub fn reconcile(&mut self, new_desc: WidgetDescription) {
        self.root = Some(match self.root.take() {
            Some(inst) if is_kept(&new_desc) => inst,
            Some(inst) if inst.key == instance_key(&new_desc, 0) => update_instance(inst, new_desc),
            _ => mount_subtree(new_desc, 0),
        });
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
pub(crate) fn mount_subtree(mut desc: WidgetDescription, position: usize) -> WidgetInstance {
    let kind = kind_of(&desc);
    let key = instance_key(&desc, position);
    let children = take_children(&mut desc)
        .into_iter()
        .enumerate()
        .map(|(i, child)| mount_subtree(child, i))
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
fn update_instance(mut inst: WidgetInstance, mut new_desc: WidgetDescription) -> WidgetInstance {
    let new_children = take_children(&mut new_desc);
    inst.children = reconcile_children(inst.children, new_children);
    if inst.last_desc != new_desc {
        inst.layout.leaf_sizes = [None; 2];
        inst.last_desc = new_desc;
    }
    inst
}

fn reconcile_children(
    old_children: Vec<WidgetInstance>,
    new_children: Vec<WidgetDescription>,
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
            Some(inst) => update_instance(inst, desc),
            None => mount_subtree(desc, i),
        });
    }
    out
}

#[cfg(test)]
mod tests;
