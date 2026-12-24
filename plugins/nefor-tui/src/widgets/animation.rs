//! A widget that shows one of its frames, chosen by the time.

use std::cell::Cell;

use crate::desc::{AnimationDirection, AnimationFrame, Style, WidgetDescription, WrapMode};
use crate::frame::FrameBuffer;
use crate::frame::{styled_chars_from_spans, styled_chars_from_str, StyledChar};
use crate::instance::{InstanceState, WidgetInstance};
use crate::layout::{Constraints, Rect, Size};
use crate::widgets::text::{measure_styled_rows, paint_styled_rows};
use crate::wrap::wrap_styled;

thread_local! {
    /// Wall-clock value installed by the engine for the duration of a
    /// layout/paint pass. Used by the animation sampler to read "now"
    /// without threading the value through every layout call.
    static RENDER_TIME_MS: Cell<u64> = const { Cell::new(0) };
}

/// Read the current render-time-ms set by the engine. Returns `0`
/// outside of a layout/paint pass — animation primitives seen at that
/// point behave as if just mounted, which is harmless for unit tests
/// that bypass the engine.
pub fn current_render_time_ms() -> u64 {
    RENDER_TIME_MS.with(|c| c.get())
}

#[doc(hidden)]
pub fn install_render_time_ms(now_ms: u64) {
    RENDER_TIME_MS.with(|c| c.set(now_ms));
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnimationState {
    /// Engine-clock millisecond value at first observation. `None` until
    /// the first sample call seeds it.
    pub mount_time_ms: Option<u64>,
    /// Frame drawn last. Time passing is worth a redraw only when it asks
    /// for another one.
    pub drawn_frame: Option<usize>,
}

/// Result of sampling one animation instance at the current `now_ms`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnimationSample {
    /// Frame index into the description's `frames` array.
    pub frame_index: usize,
    /// `true` when iterations are bounded and have run out — the final
    /// frame is held. The engine uses this to decide whether the
    /// instance should still keep the render loop alive at frame rate.
    pub completed: bool,
}

/// Compute `frame_index` and the completion flag for an animation
/// described by `(frames_len, duration_ms, iterations, direction)`,
/// observed at `mount_time_ms` and sampled at `now_ms`.
///
/// Implements the spec formula directly:
///   `frame_index_forward = floor((elapsed/duration % 1) * frames)` clamped
/// then per direction:
///   forward   → frame_index_forward
///   reverse   → frames-1 - frame_index_forward
///   alternate → forward on the even legs, reversed on the odd legs
///
/// `iterations = Some(n)`: when `elapsed >= n * duration`, hold the last
/// frame for `forward`, the first frame for `reverse`, and the leg-
/// appropriate end frame for `alternate`.
pub fn sample(
    frames_len: usize,
    duration_ms: u64,
    iterations: Option<u32>,
    direction: AnimationDirection,
    mount_time_ms: u64,
    now_ms: u64,
) -> AnimationSample {
    debug_assert!(frames_len > 0, "animation must have ≥ 1 frame");
    debug_assert!(duration_ms > 0, "animation must have duration > 0");

    let elapsed = now_ms.saturating_sub(mount_time_ms);

    // Completion check: elapsed_ms >= iterations * duration_ms.
    if let Some(n) = iterations {
        let cap = (n as u128) * (duration_ms as u128);
        if (elapsed as u128) >= cap {
            let frame_index = match direction {
                AnimationDirection::Forward => frames_len - 1,
                AnimationDirection::Reverse => 0,
                // For alternate, the n-th leg ends pointing wherever
                // playback was about to flip. Even-iteration end → leg
                // (n-1) was reverse, ended at frame 0; odd-iteration
                // end → leg (n-1) was forward, ended at last frame.
                AnimationDirection::Alternate => {
                    if n % 2 == 1 {
                        frames_len - 1
                    } else {
                        0
                    }
                }
            };
            return AnimationSample {
                frame_index,
                completed: true,
            };
        }
    }

    // f64 is plenty here — we use ms resolution and animations are
    // typically a few seconds long; f64 exact-int range comfortably
    // covers > 285 million years in ms.
    let total_cycles = elapsed as f64 / duration_ms as f64;
    let frames_f = frames_len as f64;

    // Forward sampling: `floor((t mod 1) * #frames)` clamped.
    let forward_index = {
        let t = total_cycles.rem_euclid(1.0);
        ((t * frames_f).floor() as isize).clamp(0, frames_len as isize - 1) as usize
    };

    let frame_index = match direction {
        AnimationDirection::Forward => forward_index,
        AnimationDirection::Reverse => frames_len - 1 - forward_index,
        AnimationDirection::Alternate => {
            // Period-2 cycle: [0,1) forward, [1,2) reverse.
            let cycle_pos = total_cycles.rem_euclid(2.0);
            if cycle_pos < 1.0 {
                forward_index
            } else {
                frames_len - 1 - forward_index
            }
        }
    };

    AnimationSample {
        frame_index,
        completed: false,
    }
}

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
/// value comes from [`current_render_time_ms`], which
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
    let now = current_render_time_ms();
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
    let s = sample(frames.len(), duration_ms, iterations, direction, mount, now);
    state.drawn_frame = Some(s.frame_index);
    match &frames[s.frame_index] {
        AnimationFrame::Text(t) => styled_chars_from_str(t, Style::default()),
        AnimationFrame::Spans(spans) => styled_chars_from_spans(spans),
    }
}

pub(crate) type AnimationTest =
    dyn Fn(Option<usize>, crate::widgets::animation::AnimationSample) -> bool;

/// Whether `test` holds for a mounted animation, given the frame it drew last
/// and the one `now_ms` asks for.
pub(crate) fn any_animation(inst: &WidgetInstance, now_ms: u64, test: &AnimationTest) -> bool {
    if let (
        WidgetDescription::Animation {
            frames,
            duration_ms,
            iterations,
            direction,
            ..
        },
        InstanceState::Animation(state),
    ) = (&inst.last_desc, &inst.state)
    {
        if !frames.is_empty() && *duration_ms > 0 {
            let mount = state.mount_time_ms.unwrap_or(now_ms);
            let sample = sample(
                frames.len(),
                *duration_ms,
                *iterations,
                *direction,
                mount,
                now_ms,
            );
            return test(state.drawn_frame, sample);
        }
    }
    inst.children.iter().any(|c| any_animation(c, now_ms, test))
}

#[cfg(test)]
mod tests;
