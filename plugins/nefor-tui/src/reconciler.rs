//! Brings the mounted widgets in line with a new view.
//!
//! A child is the same widget as before when it has the same kind and the same
//! `key`, or without a key, the same place among its siblings. It then keeps
//! its state: a draft, a scroll position. Any other child is mounted anew.
//!
//! [`WidgetDescription::Kept`] stands for the child that is already mounted in
//! its place, with everything in it.

use std::mem::discriminant;

use crate::desc::WidgetDescription;
use crate::instance::{InstanceState, WidgetInstance};
use crate::layout::Size;

pub(crate) fn reconcile(old: Option<WidgetInstance>, desc: WidgetDescription) -> WidgetInstance {
    match old {
        Some(inst) if desc == WidgetDescription::Kept => inst,
        Some(inst) if is_same(&inst, &desc) => update(inst, desc),
        _ => mount(desc),
    }
}

fn is_same(inst: &WidgetInstance, desc: &WidgetDescription) -> bool {
    discriminant(&inst.desc) == discriminant(desc) && inst.desc.user_key() == desc.user_key()
}

pub(crate) fn mount(mut desc: WidgetDescription) -> WidgetInstance {
    let children = take_children(&mut desc).into_iter().map(mount).collect();
    WidgetInstance {
        state: InstanceState::of(&desc),
        desc,
        children,
        size: Size::default(),
        painted: None,
        text_sizes: [None; 2],
    }
}

fn update(mut inst: WidgetInstance, mut desc: WidgetDescription) -> WidgetInstance {
    let children = take_children(&mut desc);
    inst.children = reconcile_children(inst.children, children);
    if inst.desc != desc {
        inst.text_sizes = [None; 2];
        inst.desc = desc;
    }
    inst
}

fn reconcile_children(
    old: Vec<WidgetInstance>,
    new: Vec<WidgetDescription>,
) -> Vec<WidgetInstance> {
    let mut old: Vec<Option<WidgetInstance>> = old.into_iter().map(Some).collect();
    let find = |old: &[Option<WidgetInstance>], at: usize, desc: &WidgetDescription| {
        let same =
            |inst: &Option<WidgetInstance>| inst.as_ref().is_some_and(|inst| is_same(inst, desc));
        // Children rarely move, so look in the same place first.
        if *desc == WidgetDescription::Kept || old.get(at).is_some_and(same) {
            return Some(at);
        }
        desc.user_key()?;
        old.iter().position(same)
    };
    let children = new.into_iter().enumerate().map(|(at, desc)| {
        let slot = find(&old, at, &desc).and_then(|at| old.get_mut(at));
        reconcile(slot.and_then(Option::take), desc)
    });
    children.collect()
}

/// Move the children out, so that the mounted ones are their only copy.
fn take_children(desc: &mut WidgetDescription) -> Vec<WidgetDescription> {
    use WidgetDescription as W;
    match desc {
        W::Kept
        | W::Text { .. }
        | W::Spans { .. }
        | W::Markdown { .. }
        | W::Animation { .. }
        | W::Spacer { .. }
        | W::Fill { .. }
        | W::TextInput { .. } => Vec::new(),
        W::Column { children, .. } | W::Row { children, .. } | W::Stack { children, .. } => {
            std::mem::take(children)
        }
        W::Padding { child, .. }
        | W::Expanded { child, .. }
        | W::Constrained { child, .. }
        | W::Align { child, .. }
        | W::Anchored { child, .. }
        | W::Scrollable { child, .. } => vec![std::mem::replace(&mut **child, W::Kept)],
    }
}
