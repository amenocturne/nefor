//! A widget that shows one of its frames, chosen by the time since it was
//! mounted.

use crate::desc::{AnimationDirection, AnimationFrame, Style, WidgetDescription};
use crate::frame::{styled, styled_spans, StyledChar};
use crate::instance::{InstanceState, WidgetInstance};

#[derive(Debug, Default)]
pub(crate) struct AnimationState {
    started_ms: Option<u64>,
    frame: Option<usize>,
}

impl AnimationState {
    pub(crate) fn shown(&self, frames: &[AnimationFrame]) -> Vec<StyledChar> {
        match self.frame.and_then(|frame| frames.get(frame)) {
            Some(AnimationFrame::Text(text)) => styled(text, Style::default()).collect(),
            Some(AnimationFrame::Spans(spans)) => styled_spans(spans),
            None => Vec::new(),
        }
    }
}

/// Give every animation in the tree the frame for `now_ms`. Returns whether
/// one of them has another frame than before.
pub(crate) fn advance(inst: &mut WidgetInstance, now_ms: u64) -> bool {
    let mut changed = false;
    if let InstanceState::Animation(state) = &mut inst.state {
        let started = *state.started_ms.get_or_insert(now_ms);
        let (frame, _) = frame_at(&inst.desc, now_ms.saturating_sub(started));
        changed = state.frame != frame;
        state.frame = frame;
    }
    for child in &mut inst.children {
        changed |= advance(child, now_ms);
    }
    changed
}

/// Whether time alone will still change an animation in the tree.
pub(crate) fn is_running(inst: &WidgetInstance, now_ms: u64) -> bool {
    let runs = match &inst.state {
        InstanceState::Animation(state) => {
            let started = state.started_ms.unwrap_or(now_ms);
            let (frame, over) = frame_at(&inst.desc, now_ms.saturating_sub(started));
            !over || frame != state.frame
        }
        _ => false,
    };
    runs || inst.children.iter().any(|child| is_running(child, now_ms))
}

/// The frame after `elapsed_ms`, and whether it is the last one.
fn frame_at(animation: &WidgetDescription, elapsed_ms: u64) -> (Option<usize>, bool) {
    let WidgetDescription::Animation {
        frames,
        duration_ms,
        iterations,
        direction,
        ..
    } = animation
    else {
        return (None, true);
    };
    let count = frames.len() as u64;
    if count == 0 || *duration_ms == 0 {
        return (None, true);
    }
    let round = elapsed_ms / duration_ms;
    let over = iterations.is_some_and(|times| round >= times.into());
    let (round, step) = match iterations {
        Some(times) if over => (u64::from(*times).saturating_sub(1), count - 1),
        _ => (round, elapsed_ms % duration_ms * count / duration_ms),
    };
    let backwards = match direction {
        AnimationDirection::Forward => false,
        AnimationDirection::Reverse => true,
        AnimationDirection::Alternate => round % 2 == 1,
    };
    let frame = if backwards { count - 1 - step } else { step };
    (Some(frame as usize), over)
}
