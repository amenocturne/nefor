//! A widget that shows one of its frames, chosen by the time.

use crate::animation::sample as animation_sample;
use crate::desc::{AnimationFrame, Style, WidgetDescription, WrapMode};
use crate::frame::FrameBuffer;
use crate::frame::{styled_chars_from_spans, styled_chars_from_str, StyledChar};
use crate::instance::{InstanceState, WidgetInstance};
use crate::layout::{Constraints, Rect, Size};
use crate::widgets::text::{measure_styled_rows, paint_styled_rows};
use crate::wrap::wrap_styled;

pub(crate) fn layout_animation(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let chars = sampled_animation_chars(inst);
    let rows = wrap_styled(&chars, c.max_width, WrapMode::None);
    measure_styled_rows(&rows, c)
}

pub(crate) fn paint_animation(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let chars = sampled_animation_chars(inst);
    let rows = wrap_styled(&chars, rect.width, WrapMode::None);
    paint_styled_rows(&rows, rect, out);
}

/// Sample the current animation frame and convert it to styled chars.
/// Mounts (records `mount_time_ms`) on first observation. The clock
/// value comes from [`crate::engine::current_render_time_ms`], which
/// the engine sets before each measure/paint pass and resets after.
pub(crate) fn sampled_animation_chars(inst: &mut WidgetInstance) -> Vec<StyledChar> {
    let (frames, duration_ms, iterations, direction) = match &inst.last_desc {
        WidgetDescription::Animation {
            frames,
            duration_ms,
            iterations,
            direction,
            ..
        } => (frames.clone(), *duration_ms, *iterations, *direction),
        _ => return Vec::new(),
    };
    if frames.is_empty() || duration_ms == 0 {
        return Vec::new();
    }
    let now = crate::engine::current_render_time_ms();
    let state = match &mut inst.state {
        InstanceState::Animation(s) => s,
        _ => return Vec::new(),
    };
    let mount = match state.mount_time_ms {
        Some(t) => t,
        None => {
            state.mount_time_ms = Some(now);
            now
        }
    };
    let s = animation_sample(frames.len(), duration_ms, iterations, direction, mount, now);
    state.drawn_frame = Some(s.frame_index);
    match &frames[s.frame_index] {
        AnimationFrame::Text(t) => styled_chars_from_str(t, Style::default()),
        AnimationFrame::Spans(spans) => styled_chars_from_spans(spans),
    }
}
