//! Constraints-down / sizes-up two-pass layout engine.
//!
//! Phase 2 replaces phase-1's recursive single-pass top-down sizing with
//! Flutter's constraints-down / sizes-up algorithm:
//!
//! 1. **Measure pass** (`layout`): the parent passes [`Constraints`] to a
//!    child; the child returns its actual [`Size`]. Children may recurse
//!    into their own children with tightened constraints. Layout side-
//!    effects (e.g. each instance's measured size) are stored on the
//!    instance via [`LayoutResult`] for the paint pass to read.
//! 2. **Paint pass** (`paint`): the parent positions the child within its
//!    own rect and asks the child to paint. Width is clamped at every
//!    leaf (spec invariant #3): a leaf may never paint past its allotted
//!    columns.
//!
//! Width is measured in columns, one column per ASCII char. Wide-char
//! correctness via `unicode-width` lands later (still a documented gap in
//! phase 2; the helpers all route through `char_width`).

use unicode_width::UnicodeWidthChar;

use crate::animation::sample as animation_sample;
use crate::desc::{
    Alignment, Anchor, AnimationFrame, Dimension, FlexFit, ScrollableStyle, Span, Style,
    TextInputStyle, WidgetDescription, WrapMode,
};
use crate::instance::{InstanceKind, InstanceState, WidgetInstance};
use crate::render::{Cell, FrameBuffer};
use crate::scrollable::{ScrollbarMode, StickTo};

/// Box constraints flowing down from parent to child during the measure
/// pass. A child must return a [`Size`] within these bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Constraints {
    pub min_width: u16,
    pub max_width: u16,
    pub min_height: u16,
    pub max_height: u16,
}

impl Constraints {
    /// "Loose" constraints: any size from `0` up to the given maximums.
    pub fn loose(max_width: u16, max_height: u16) -> Self {
        Constraints {
            min_width: 0,
            max_width,
            min_height: 0,
            max_height,
        }
    }

    /// Clamp `size` so each axis sits within `[min, max]`.
    pub fn constrain(&self, size: Size) -> Size {
        Size {
            width: size.width.clamp(self.min_width, self.max_width),
            height: size.height.clamp(self.min_height, self.max_height),
        }
    }
}

/// Result of the measure pass: the actual size the child chose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Size {
    pub width: u16,
    pub height: u16,
}

/// A positioned rectangle in the frame buffer, used by the paint pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub row: u16,
    pub col: u16,
    pub width: u16,
    pub height: u16,
}

/// Measure pass — returns the size `inst` would take inside `c`.
///
/// Side-effect: stores the measured size and any per-primitive layout
/// metadata in `inst.layout`, so the paint pass can position children
/// without re-measuring.
pub fn layout(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let is_text = matches!(
        inst.kind(),
        InstanceKind::Text | InstanceKind::Spans | InstanceKind::Markdown
    );
    let mut known = inst.layout.leaf_sizes.into_iter().flatten();
    if let Some((_, size)) = known.find(|(known, _)| *known == c) {
        inst.layout.size = size;
        return size;
    }
    let size = match inst.kind() {
        InstanceKind::Kept => c.constrain(Size::default()),
        InstanceKind::Text => layout_text(inst, c),
        InstanceKind::Spans => layout_spans(inst, c),
        InstanceKind::Markdown => layout_markdown(inst, c),
        InstanceKind::Animation => layout_animation(inst, c),
        InstanceKind::Column => layout_column(inst, c),
        InstanceKind::Row => layout_row(inst, c),
        InstanceKind::Padding => layout_padding(inst, c),
        InstanceKind::Stack => layout_stack(inst, c),
        InstanceKind::Expanded => layout_expanded(inst, c),
        InstanceKind::Spacer => layout_spacer(inst, c),
        InstanceKind::Fill => layout_fill(inst, c),
        InstanceKind::Constrained => layout_constrained(inst, c),
        InstanceKind::Align => layout_align(inst, c),
        InstanceKind::Anchored => layout_anchored(inst, c),
        InstanceKind::TextInput => layout_text_input(inst, c),
        InstanceKind::Scrollable => layout_scrollable(inst, c),
    };
    if is_text {
        inst.layout.leaf_sizes = [Some((c, size)), inst.layout.leaf_sizes[0]];
    }
    inst.layout.size = size;
    size
}

/// Paint pass — `inst` paints itself into `out` at the given `rect`.
/// `inst.layout` must have been populated by a prior `layout` call. As a
/// side effect, the painted rect is recorded on the instance so the
/// mouse hit-test (and any other post-paint walk) can map a screen
/// coord to the deepest enclosing instance.
pub fn paint(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let window = out.row_offset..out.row_offset + out.lines.len();
    let (top, bottom) = (rect.row as usize, rect.row as usize + rect.height as usize);
    if rect.width == 0 || rect.height == 0 || bottom <= window.start || top >= window.end {
        // Clipped or scrolled away: clear any prior rect so the hit-test
        // doesn't see stale geometry from a previous frame.
        inst.layout.painted_rect = None;
        return;
    }
    inst.layout.painted_rect = Some(rect);
    match inst.kind() {
        InstanceKind::Text => paint_text(inst, rect, out),
        InstanceKind::Spans => paint_spans(inst, rect, out),
        InstanceKind::Markdown => paint_markdown(inst, rect, out),
        InstanceKind::Animation => paint_animation(inst, rect, out),
        InstanceKind::Column => paint_column(inst, rect, out),
        InstanceKind::Row => paint_row(inst, rect, out),
        InstanceKind::Padding => paint_padding(inst, rect, out),
        InstanceKind::Stack => paint_stack(inst, rect, out),
        InstanceKind::Expanded | InstanceKind::Constrained => paint_passthrough(inst, rect, out),
        InstanceKind::Spacer | InstanceKind::Kept => { /* empty */ }
        InstanceKind::Fill => paint_fill(inst, rect, out),
        InstanceKind::Align => paint_align(inst, rect, out),
        InstanceKind::Anchored => paint_anchored(inst, rect, out),
        InstanceKind::TextInput => paint_text_input(inst, rect, out),
        InstanceKind::Scrollable => paint_scrollable(inst, rect, out),
    }
}

// ── Text ─────────────────────────────────────────────────────────────────

fn layout_text(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let (content, wrap) = match &inst.last_desc {
        WidgetDescription::Text { content, wrap, .. } => (content.clone(), *wrap),
        _ => {
            tracing::warn!("layout_text: kind/desc mismatch");
            return Size::default();
        }
    };
    let rows = wrap_text(&content, c.max_width, wrap);
    let height = rows.len() as u16;
    let width = rows
        .iter()
        .map(|r| string_width(r) as u16)
        .max()
        .unwrap_or(0);
    let raw = Size { width, height };
    c.constrain(raw)
}

fn paint_text(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (content, style, wrap) = match &inst.last_desc {
        WidgetDescription::Text {
            content,
            style,
            wrap,
            ..
        } => (content.as_str(), style.unwrap_or_default(), *wrap),
        _ => return,
    };
    let rows = wrap_text(content, rect.width, wrap);
    let written_rows = rows.len().min(rect.height as usize);
    for (i, line) in rows.into_iter().enumerate() {
        if i as u16 >= rect.height {
            break;
        }
        // Spec invariant #3: width-clamped render contract. wrap_text is
        // expected to already produce ≤ rect.width-wide rows; the assert
        // catches algorithm bugs early in debug builds and silently
        // truncates in release so a buggy render never bleeds past the
        // allotted column count.
        let safe = enforce_width_contract(&line, rect.width);
        let row = rect.row.saturating_add(i as u16);
        let row_w = string_width(&safe) as u16;
        write_run(out, row, rect.col, &safe, &style);
        // Occlusion contract: a leaf text widget owns the entire rect
        // its parent allocated, not just the cells the glyphs fall on.
        // When the painted line is narrower than `rect.width`, blank
        // out the trailing cells with the same style — this is what
        // makes `tui.text { style = { bg = ... }}` a reliable solid
        // overlay in stack composition. Without it, anything painted
        // earlier (lower z-order) bleeds through the gap.
        if row_w < rect.width {
            let blank_col = rect.col.saturating_add(row_w);
            let blank_w = rect.width - row_w;
            blank_run(out, row, blank_col, blank_w, &style);
        }
    }
    // Same idea on the cross axis: rows the wrap didn't produce still
    // belong to this widget, so styled blanks fill the remainder.
    for i in written_rows..rect.height as usize {
        let row = rect.row.saturating_add(i as u16);
        blank_run(out, row, rect.col, rect.width, &style);
    }
}

/// Fill `[col, col + width)` on `row` with blank cells carrying `style`.
/// Used by leaf widgets (text, spans, markdown) to enforce the
/// "widget owns its rect" occlusion contract — trailing/leading cells
/// the glyphs don't touch still get the widget's style so a bg paints
/// as a solid rectangle.
fn blank_run(buf: &mut FrameBuffer, row: u16, col_start: u16, width: u16, style: &Style) {
    let Some(row_idx) = buf.resolve_row(row as usize) else {
        return;
    };
    let line = &mut buf.lines[row_idx];
    let start = col_start as usize;
    let end = start.saturating_add(width as usize).min(line.cells.len());
    for cell in &mut line.cells[start..end] {
        *cell = Cell {
            text: " ".to_string(),
            style: *style,
            link: None,
        };
    }
}

#[cfg(debug_assertions)]
fn enforce_width_contract(line: &str, max_width: u16) -> std::borrow::Cow<'_, str> {
    let w = string_width(line);
    debug_assert!(
        w <= max_width as usize,
        "leaf paint exceeded width: line {w} cols > rect {max_width} cols ({line:?})"
    );
    std::borrow::Cow::Borrowed(line)
}

#[cfg(not(debug_assertions))]
fn enforce_width_contract(line: &str, max_width: u16) -> std::borrow::Cow<'_, str> {
    if string_width(line) > max_width as usize {
        std::borrow::Cow::Owned(take_columns(line, max_width))
    } else {
        std::borrow::Cow::Borrowed(line)
    }
}

// ── Spans ────────────────────────────────────────────────────────────────

fn layout_spans(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let (spans, wrap) = match &inst.last_desc {
        WidgetDescription::Spans { spans, wrap, .. } => (spans.clone(), *wrap),
        _ => {
            tracing::warn!("layout_spans: kind/desc mismatch");
            return Size::default();
        }
    };
    let rows = wrap_styled(&styled_chars_from_spans(&spans), c.max_width, wrap);
    measure_styled_rows(&rows, c)
}

fn paint_spans(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (spans, wrap) = match &inst.last_desc {
        WidgetDescription::Spans { spans, wrap, .. } => (spans.clone(), *wrap),
        _ => return,
    };
    let rows = wrap_styled(&styled_chars_from_spans(&spans), rect.width, wrap);
    paint_styled_rows(&rows, rect, out);
}

// ── Markdown ─────────────────────────────────────────────────────────────

fn layout_markdown(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let chars = render_markdown_chars(inst, c.max_width);
    let wrap = match &inst.last_desc {
        WidgetDescription::Markdown { wrap, .. } => *wrap,
        _ => WrapMode::Word,
    };
    let rows = wrap_styled(&chars, c.max_width, wrap);
    measure_styled_rows(&rows, c)
}

fn paint_markdown(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let chars = render_markdown_chars(inst, rect.width);
    let wrap = match &inst.last_desc {
        WidgetDescription::Markdown { wrap, .. } => *wrap,
        _ => WrapMode::Word,
    };
    let rows = wrap_styled(&chars, rect.width, wrap);
    paint_styled_rows(&rows, rect, out);
}

fn render_markdown_chars(inst: &WidgetInstance, available_width: u16) -> Vec<StyledChar> {
    match &inst.last_desc {
        WidgetDescription::Markdown { source, theme, .. } => {
            // 0 = unconstrained (loose constraints with no parent budget);
            // pass `None` so the table renderer falls back to natural widths
            // rather than collapsing every column to the floor.
            let aw = if available_width == 0 {
                None
            } else {
                Some(available_width as usize)
            };
            crate::markdown::render_to_styled_chars(source, theme.as_ref(), aw)
        }
        _ => Vec::new(),
    }
}

// ── Animation ────────────────────────────────────────────────────────────

fn layout_animation(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let chars = sampled_animation_chars(inst);
    let rows = wrap_styled(&chars, c.max_width, WrapMode::None);
    measure_styled_rows(&rows, c)
}

fn paint_animation(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let chars = sampled_animation_chars(inst);
    let rows = wrap_styled(&chars, rect.width, WrapMode::None);
    paint_styled_rows(&rows, rect, out);
}

/// Sample the current animation frame and convert it to styled chars.
/// Mounts (records `mount_time_ms`) on first observation. The clock
/// value comes from [`crate::engine::current_render_time_ms`], which
/// the engine sets before each measure/paint pass and resets after.
fn sampled_animation_chars(inst: &mut WidgetInstance) -> Vec<StyledChar> {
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

/// Convert a plain string + style into styled chars.
pub(crate) fn styled_chars_from_str(s: &str, style: Style) -> Vec<StyledChar> {
    s.chars()
        .map(|ch| StyledChar {
            ch,
            style,
            link: None,
        })
        .collect()
}

// ── Column ───────────────────────────────────────────────────────────────

fn layout_column(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let gap = match &inst.last_desc {
        WidgetDescription::Column { gap, .. } => *gap,
        _ => {
            tracing::warn!("layout_column: kind/desc mismatch, defaulting gap to 0");
            0
        }
    };
    flex_layout(inst, c, Axis::Vertical, gap)
}

fn paint_column(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let gap = match &inst.last_desc {
        WidgetDescription::Column { gap, .. } => *gap,
        _ => 0,
    };
    paint_flex(inst, rect, out, Axis::Vertical, gap);
}

// ── Row ──────────────────────────────────────────────────────────────────

fn layout_row(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let gap = match &inst.last_desc {
        WidgetDescription::Row { gap, .. } => *gap,
        _ => {
            tracing::warn!("layout_row: kind/desc mismatch, defaulting gap to 0");
            0
        }
    };
    flex_layout(inst, c, Axis::Horizontal, gap)
}

fn paint_row(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let gap = match &inst.last_desc {
        WidgetDescription::Row { gap, .. } => *gap,
        _ => 0,
    };
    paint_flex(inst, rect, out, Axis::Horizontal, gap);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
}

/// Three-phase flex distribution (shared between column + row).
///
/// Main-axis allocation (CSS `flex-grow` analogue):
///   • Pass 1 — measure non-flex children with their natural main-axis
///     size, capping at the remaining budget.
///   • Pass 2 — distribute leftover main-axis space across flex children
///     (`expanded` / `spacer`) proportional to `flex`. Residual goes to
///     the last flex child so totals match exactly.
///
/// Cross-axis stretch (CSS `align-items: stretch` default):
///   • Pass 3 — children that opt into cross-greedy (`tui.fill` and
///     wrappers around it) are re-measured with the row's resolved
///     cross size as a TIGHT constraint. The row's cross is
///     `max(non-greedy children's cross sizes)`, clamped into the
///     parent's `[min_cross, max_cross]` bounds. If every child is
///     cross-greedy (no anchor), the row claims the parent's full
///     cross — matching CSS flexbox.
///
/// The classification of a child as cross-greedy is intrinsic to the
/// primitive (see [`child_cross_greedy_in_axis`]), not configurable per
/// row/column. Users wanting natural-cross alignment for an otherwise
/// greedy child can wrap it in `tui.align`, which absorbs the parent's
/// cross and positions the child at its natural size.
///
/// Edge cases worth keeping in mind:
///   • If `remaining` is 0 (or negative once gaps are subtracted), every
///     flex child gets `0` on the main axis and lays out tight on that
///     axis. Cross-greedy reach is unaffected — they still stretch to
///     match the resolved row cross.
///   • Integer division uses (`remaining * weight) / total_flex`. The
///     residual (so total flex sizes don't sum exactly to `remaining`) is
///     handed to the *last* flex child to keep totals consistent.
fn flex_layout(inst: &mut WidgetInstance, c: Constraints, axis: Axis, gap: u16) -> Size {
    let n = inst.children.len();
    if n == 0 {
        return c.constrain(Size::default());
    }

    let main_max = main_of(axis, c.max_width, c.max_height);
    let cross_min = cross_of(axis, c.min_width, c.min_height);
    let cross_max = cross_of(axis, c.max_width, c.max_height);
    let total_gap = (n as u16).saturating_sub(1).saturating_mul(gap);

    // Inspect children for main-axis flex factors and cross-axis greed.
    // Both classifications are static functions of the child's
    // descriptor — the layout engine never asks the child to opt in
    // dynamically. Computed once up front so passes 1-3 share the
    // results without re-walking the child tree.
    let flex_factors: Vec<u16> = inst.children.iter().map(child_flex_factor).collect();
    let cross_greedy: Vec<bool> = inst
        .children
        .iter()
        .map(|c| child_cross_greedy_in_axis(c, axis))
        .collect();
    let total_flex: u32 = flex_factors.iter().map(|&f| f as u32).sum();

    let mut sizes: Vec<Size> = vec![Size::default(); n];
    // Per-child main allotment captured during passes 1+2 so phase 3
    // can re-measure cross-greedy children with the same main constraint
    // they got the first time. Without this capture, the re-measure
    // would lose the flex distribution result.
    let mut main_allotments: Vec<u16> = vec![0; n];
    let mut non_flex_main: u32 = 0;

    // Pass 1: lay out non-flex children with their natural main-axis size.
    for i in 0..n {
        if flex_factors[i] > 0 {
            continue;
        }
        let child_main_max = main_max
            .saturating_sub(non_flex_main as u16)
            .saturating_sub(total_gap);
        main_allotments[i] = child_main_max;
        let child_constraints = match axis {
            Axis::Vertical => Constraints {
                min_width: 0,
                max_width: c.max_width,
                min_height: 0,
                max_height: child_main_max,
            },
            Axis::Horizontal => Constraints {
                min_width: 0,
                max_width: child_main_max,
                min_height: 0,
                max_height: c.max_height,
            },
        };
        let s = layout(&mut inst.children[i], child_constraints);
        sizes[i] = s;
        non_flex_main = non_flex_main.saturating_add(main_of(axis, s.width, s.height) as u32);
    }

    // Pass 2: distribute remaining main-axis space across flex children.
    let remaining_main = (main_max as u32)
        .saturating_sub(non_flex_main)
        .saturating_sub(total_gap as u32);
    let last_flex_idx = flex_factors
        .iter()
        .enumerate()
        .rev()
        .find(|(_, &f)| f > 0)
        .map(|(i, _)| i);
    let mut handed_out_main: u32 = 0;
    for (i, &f) in flex_factors.iter().enumerate() {
        if f == 0 {
            continue;
        }
        let allotment = if total_flex == 0 || remaining_main == 0 {
            0
        } else if Some(i) == last_flex_idx {
            // Hand leftover to the last flex child so totals match exactly.
            remaining_main.saturating_sub(handed_out_main) as u16
        } else {
            ((remaining_main * f as u32) / total_flex) as u16
        };
        handed_out_main = handed_out_main.saturating_add(allotment as u32);
        main_allotments[i] = allotment;

        let min_main = if child_flex_fit(&inst.children[i]) == FlexFit::Tight {
            allotment
        } else {
            0
        };
        let child_constraints = match axis {
            Axis::Vertical => Constraints {
                min_width: 0,
                max_width: c.max_width,
                min_height: min_main,
                max_height: allotment,
            },
            Axis::Horizontal => Constraints {
                min_width: min_main,
                max_width: allotment,
                min_height: 0,
                max_height: c.max_height,
            },
        };
        let s = layout(&mut inst.children[i], child_constraints);
        sizes[i] = s;
    }

    // Compute row's resolved cross size (CSS `align-items: stretch`):
    // ignore cross-greedy children's first-pass sizes (they had no
    // natural cross to contribute); take the max of the rest. If every
    // child is cross-greedy, fall back to `cross_max` so the row spans
    // its full available cross — matches flexbox default.
    let any_non_greedy = cross_greedy.iter().any(|&g| !g);
    let natural_cross: u16 = if any_non_greedy {
        sizes
            .iter()
            .zip(cross_greedy.iter())
            .filter_map(|(s, &greedy)| (!greedy).then_some(cross_of(axis, s.width, s.height)))
            .max()
            .unwrap_or(0)
    } else {
        cross_max
    };
    let row_cross = natural_cross.clamp(cross_min, cross_max);

    // Pass 3: re-measure cross-greedy children with the row's cross
    // size as a tight constraint. Their main-axis allotment is the same
    // as in passes 1/2 — re-applying it via `main_allotments[i]` keeps
    // flex distribution stable.
    for i in 0..n {
        if !cross_greedy[i] {
            continue;
        }
        let allotment = main_allotments[i];
        let is_flex = flex_factors[i] > 0;
        let child_constraints = match axis {
            Axis::Vertical => Constraints {
                min_width: row_cross,
                max_width: row_cross,
                min_height: if is_flex { allotment } else { 0 },
                max_height: allotment,
            },
            Axis::Horizontal => Constraints {
                min_width: if is_flex { allotment } else { 0 },
                max_width: allotment,
                min_height: row_cross,
                max_height: row_cross,
            },
        };
        let s = layout(&mut inst.children[i], child_constraints);
        sizes[i] = s;
    }

    // Persist per-child main-axis size for the paint pass.
    inst.layout.flex_main_sizes = sizes
        .iter()
        .map(|s| main_of(axis, s.width, s.height))
        .collect();

    let main_used: u32 = sizes
        .iter()
        .map(|s| main_of(axis, s.width, s.height) as u32)
        .sum::<u32>()
        + total_gap as u32;

    let raw = match axis {
        Axis::Vertical => Size {
            width: row_cross,
            height: main_used.min(u16::MAX as u32) as u16,
        },
        Axis::Horizontal => Size {
            width: main_used.min(u16::MAX as u32) as u16,
            height: row_cross,
        },
    };
    c.constrain(raw)
}

fn paint_flex(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer, axis: Axis, gap: u16) {
    let n = inst.children.len();
    if n == 0 {
        return;
    }
    let main_sizes = inst.layout.flex_main_sizes.clone();
    let mut cursor: u16 = 0;
    let main_total = main_of(axis, rect.width, rect.height);
    for (i, child) in inst.children.iter_mut().enumerate() {
        if cursor >= main_total {
            break;
        }
        let main_size = main_sizes.get(i).copied().unwrap_or(0);
        if main_size == 0 {
            continue;
        }
        let child_main = main_size.min(main_total.saturating_sub(cursor));
        let child_rect = match axis {
            Axis::Vertical => Rect {
                row: rect.row.saturating_add(cursor),
                col: rect.col,
                width: rect.width,
                height: child_main,
            },
            Axis::Horizontal => Rect {
                row: rect.row,
                col: rect.col.saturating_add(cursor),
                width: child_main,
                height: rect.height,
            },
        };
        paint(child, child_rect, out);
        cursor = cursor.saturating_add(child_main);
        if i + 1 < n {
            cursor = cursor.saturating_add(gap);
        }
    }
}

// ── Padding ──────────────────────────────────────────────────────────────

fn layout_padding(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let (top, right, bottom, left) = match &inst.last_desc {
        WidgetDescription::Padding {
            top,
            right,
            bottom,
            left,
            ..
        } => (*top, *right, *bottom, *left),
        _ => {
            tracing::warn!("layout_padding: kind/desc mismatch, defaulting padding to 0");
            (0, 0, 0, 0)
        }
    };
    let h_pad = left.saturating_add(right);
    let v_pad = top.saturating_add(bottom);
    let inner = Constraints {
        min_width: c.min_width.saturating_sub(h_pad),
        max_width: c.max_width.saturating_sub(h_pad),
        min_height: c.min_height.saturating_sub(v_pad),
        max_height: c.max_height.saturating_sub(v_pad),
    };
    let child_size = match inst.children.first_mut() {
        Some(child) => layout(child, inner),
        None => Size::default(),
    };
    let raw = Size {
        width: child_size.width.saturating_add(h_pad),
        height: child_size.height.saturating_add(v_pad),
    };
    c.constrain(raw)
}

fn paint_padding(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (top, _right, _bottom, left) = match &inst.last_desc {
        WidgetDescription::Padding {
            top,
            right,
            bottom,
            left,
            ..
        } => (*top, *right, *bottom, *left),
        _ => return,
    };
    let h_pad = left.saturating_add(_right);
    let v_pad = top.saturating_add(_bottom);
    let inner_w = rect.width.saturating_sub(h_pad);
    let inner_h = rect.height.saturating_sub(v_pad);
    if inner_w == 0 || inner_h == 0 {
        return;
    }
    if let Some(child) = inst.children.first_mut() {
        let inner = Rect {
            row: rect.row.saturating_add(top),
            col: rect.col.saturating_add(left),
            width: inner_w,
            height: inner_h,
        };
        paint(child, inner, out);
    }
}

// ── Stack ────────────────────────────────────────────────────────────────

fn layout_stack(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let inner = Constraints {
        min_width: 0,
        max_width: c.max_width,
        min_height: 0,
        max_height: c.max_height,
    };
    let mut max_w: u16 = 0;
    let mut max_h: u16 = 0;
    for child in inst.children.iter_mut() {
        let s = layout(child, inner);
        max_w = max_w.max(s.width);
        max_h = max_h.max(s.height);
    }
    c.constrain(Size {
        width: max_w,
        height: max_h,
    })
}

fn paint_stack(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    for child in inst.children.iter_mut() {
        // All children share the stack's full rect; later children paint
        // on top of earlier ones (no compositing — last writer wins).
        let s = child.layout.size;
        let child_rect = Rect {
            row: rect.row,
            col: rect.col,
            width: s.width.min(rect.width),
            height: s.height.min(rect.height),
        };
        paint(child, child_rect, out);
    }
}

// ── Expanded / Spacer ────────────────────────────────────────────────────

fn layout_expanded(inst: &mut WidgetInstance, c: Constraints) -> Size {
    // Pass parent's constraints straight through. The flex parent
    // (row/column) tightens the main axis via `min == max` before calling
    // here; the cross axis stays loose so the child picks its natural
    // size. Outside a flex parent, behaves like the bare child.
    let child_size = match inst.children.first_mut() {
        Some(child) => layout(child, c),
        None => Size::default(),
    };
    c.constrain(child_size)
}

fn layout_spacer(_inst: &mut WidgetInstance, c: Constraints) -> Size {
    // Same logic as expanded but no child: fill the main axis (tight via
    // parent), collapse on the loose axis.
    c.constrain(Size {
        width: c.min_width,
        height: c.min_height,
    })
}

fn layout_fill(_inst: &mut WidgetInstance, c: Constraints) -> Size {
    // Greedy: claim the parent's full max on both axes. The same shape
    // as a Flutter `Container` with no child but a decoration, or HTML
    // `width: 100%; height: 100%` inside a bounded parent.
    //
    // Inside a `row` / `column`, the parent's flex layout classifies
    // `Fill` as cross-greedy and re-measures with a tight cross
    // constraint after determining the row's cross from non-greedy
    // siblings (CSS `align-items: stretch`). So the bare-`max_height`
    // here is the unconstrained-parent path; inside a flex parent the
    // tight constraint funnels through `c.constrain` and produces
    // `row_cross × main_allotment`.
    c.constrain(Size {
        width: c.max_width,
        height: c.max_height,
    })
}

fn paint_fill(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (ch, style) = match &inst.last_desc {
        WidgetDescription::Fill { char, style, .. } => (char.as_str(), style.unwrap_or_default()),
        _ => return,
    };
    if ch.is_empty() || rect.width == 0 || rect.height == 0 {
        return;
    }
    // Pre-build one row's worth of repeats so `write_run` is called
    // once per row instead of once per cell. The desc parser rejects
    // empty strings; multi-grapheme inputs paint the literal sequence
    // every column. Zero-width inputs (e.g. lone ZWJ) get clamped to a
    // 1-cell stride so the loop terminates.
    let unit_width = string_width(ch).max(1);
    let total_width = rect.width as usize;
    let repeats = total_width / unit_width;
    let mut row_text = String::with_capacity(repeats * ch.len() + ch.len());
    for _ in 0..repeats {
        row_text.push_str(ch);
    }
    // Tail: emit one more unit if there are leftover columns; the
    // per-cell width-clamp inside `write_run` drops any overhang so a
    // 2-col char in a 1-col tail isn't half-painted.
    if !total_width.is_multiple_of(unit_width) {
        row_text.push_str(ch);
    }
    for row_off in 0..rect.height {
        let row = rect.row.saturating_add(row_off);
        write_run(out, row, rect.col, &row_text, &style);
    }
}

fn paint_passthrough(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    if let Some(child) = inst.children.first_mut() {
        let s = child.layout.size;
        let child_rect = Rect {
            row: rect.row,
            col: rect.col,
            width: s.width.min(rect.width),
            height: s.height.min(rect.height),
        };
        paint(child, child_rect, out);
    }
}

// ── Constrained ──────────────────────────────────────────────────────────

fn layout_constrained(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let (min_w, max_w, min_h, max_h) = match &inst.last_desc {
        WidgetDescription::Constrained {
            min_width,
            max_width,
            min_height,
            max_height,
            ..
        } => (*min_width, *max_width, *min_height, *max_height),
        _ => {
            tracing::warn!("layout_constrained: kind/desc mismatch, using unconstrained defaults");
            (None, None, None, None)
        }
    };
    // Intersect requested bounds with parent's. `nil` requested fields
    // fall through to the parent's bound.
    let inner = Constraints {
        min_width: min_w.unwrap_or(c.min_width).max(c.min_width),
        max_width: max_w.unwrap_or(c.max_width).min(c.max_width),
        min_height: min_h.unwrap_or(c.min_height).max(c.min_height),
        max_height: max_h.unwrap_or(c.max_height).min(c.max_height),
    };
    // Guard against inverted bounds (user requested min > parent max).
    let inner = Constraints {
        min_width: inner.min_width.min(inner.max_width),
        max_width: inner.max_width.max(inner.min_width),
        min_height: inner.min_height.min(inner.max_height),
        max_height: inner.max_height.max(inner.min_height),
    };
    let child_size = match inst.children.first_mut() {
        Some(child) => layout(child, inner),
        None => Size {
            width: inner.min_width,
            height: inner.min_height,
        },
    };
    c.constrain(child_size)
}

// ── Align ────────────────────────────────────────────────────────────────

fn layout_align(inst: &mut WidgetInstance, c: Constraints) -> Size {
    // Child gets loose constraints (0..max). Align fills its own slot at
    // the parent's max.
    let inner = Constraints {
        min_width: 0,
        max_width: c.max_width,
        min_height: 0,
        max_height: c.max_height,
    };
    if let Some(child) = inst.children.first_mut() {
        let _ = layout(child, inner);
    }
    c.constrain(Size {
        width: c.max_width,
        height: c.max_height,
    })
}

fn paint_align(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let alignment = match &inst.last_desc {
        WidgetDescription::Align { alignment, .. } => *alignment,
        _ => return,
    };
    let Some(child) = inst.children.first_mut() else {
        return;
    };
    let cs = child.layout.size;
    let cw = cs.width.min(rect.width);
    let ch = cs.height.min(rect.height);
    let (row_off, col_off) = align_offset(alignment, rect.width, rect.height, cw, ch);
    let child_rect = Rect {
        row: rect.row.saturating_add(row_off),
        col: rect.col.saturating_add(col_off),
        width: cw,
        height: ch,
    };
    paint(child, child_rect, out);
}

// ── Anchored ─────────────────────────────────────────────────────────────

fn layout_anchored(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let (width, height) = match &inst.last_desc {
        WidgetDescription::Anchored { width, height, .. } => (*width, *height),
        _ => {
            tracing::warn!(
                "layout_anchored: kind/desc mismatch, defaulting to intrinsic dimensions"
            );
            (Dimension::Intrinsic, Dimension::Intrinsic)
        }
    };

    // Resolve fixed/percent dimensions up-front against the parent's max.
    // `Intrinsic` is left unresolved here; we ask the child to lay itself
    // out under loose bounds and read its measured size.
    let resolved_w = resolve_dimension(width, c.max_width);
    let resolved_h = resolve_dimension(height, c.max_height);

    let child_constraints = Constraints {
        min_width: resolved_w.unwrap_or(0),
        max_width: resolved_w.unwrap_or(c.max_width),
        min_height: resolved_h.unwrap_or(0),
        max_height: resolved_h.unwrap_or(c.max_height),
    };

    let child_size = match inst.children.first_mut() {
        Some(child) => layout(child, child_constraints),
        None => Size::default(),
    };

    // Final child size: explicit dim wins over measured size; clamp to parent.
    let final_w = resolved_w.unwrap_or(child_size.width).min(c.max_width);
    let final_h = resolved_h.unwrap_or(child_size.height).min(c.max_height);
    inst.layout.anchored_child_size = Some(Size {
        width: final_w,
        height: final_h,
    });

    // Anchored claims all available space — paint the child within.
    c.constrain(Size {
        width: c.max_width,
        height: c.max_height,
    })
}

fn paint_anchored(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (anchor, offset_x, offset_y) = match &inst.last_desc {
        WidgetDescription::Anchored {
            anchor,
            offset_x,
            offset_y,
            ..
        } => (*anchor, *offset_x, *offset_y),
        _ => return,
    };
    let anchored_child_size = inst.layout.anchored_child_size;
    let Some(child) = inst.children.first_mut() else {
        return;
    };
    let child_size = anchored_child_size.unwrap_or(child.layout.size);
    let cw = child_size.width.min(rect.width);
    let ch = child_size.height.min(rect.height);
    if cw == 0 || ch == 0 {
        return;
    }
    let (row, col) = anchor_position(anchor, rect.width, rect.height, cw, ch, offset_x, offset_y);
    let max_col = rect.width.saturating_sub(cw);
    let max_row = rect.height.saturating_sub(ch);
    let row = row.min(max_row);
    let col = col.min(max_col);
    let child_rect = Rect {
        row: rect.row.saturating_add(row),
        col: rect.col.saturating_add(col),
        width: cw,
        height: ch,
    };
    paint(child, child_rect, out);
}

/// Resolve a [`Dimension`] against `axis_max`. Returns `None` for
/// `Intrinsic`, which signals the caller to fall back to the child's
/// measured size.
fn resolve_dimension(d: Dimension, axis_max: u16) -> Option<u16> {
    match d {
        Dimension::Intrinsic => None,
        Dimension::Cells(n) => Some(n.min(axis_max)),
        Dimension::Percent(p) => Some(((axis_max as u32 * p as u32) / 100) as u16),
    }
}

/// Compute the child's `(row, col)` inside the parent rect for the given
/// anchor, then apply the cell offset. Negative offsets shift toward the
/// origin and saturate at zero.
fn anchor_position(
    a: Anchor,
    parent_w: u16,
    parent_h: u16,
    cw: u16,
    ch: u16,
    offset_x: i16,
    offset_y: i16,
) -> (u16, u16) {
    let h_extra = parent_w.saturating_sub(cw);
    let v_extra = parent_h.saturating_sub(ch);
    let (base_row, base_col) = match a {
        Anchor::TopLeft => (0u16, 0u16),
        Anchor::Top => (0, h_extra / 2),
        Anchor::TopRight => (0, h_extra),
        Anchor::Left => (v_extra / 2, 0),
        Anchor::Center => (v_extra / 2, h_extra / 2),
        Anchor::Right => (v_extra / 2, h_extra),
        Anchor::BottomLeft => (v_extra, 0),
        Anchor::Bottom => (v_extra, h_extra / 2),
        Anchor::BottomRight => (v_extra, h_extra),
    };
    let row = apply_offset(base_row, offset_y);
    let col = apply_offset(base_col, offset_x);
    (row, col)
}

fn apply_offset(base: u16, delta: i16) -> u16 {
    if delta >= 0 {
        base.saturating_add(delta as u16)
    } else {
        base.saturating_sub(delta.unsigned_abs())
    }
}

/// Compute (row_offset, col_offset) of a `(child_w × child_h)` box inside
/// a `(parent_w × parent_h)` rect, per [`Alignment`]. Saturates to zero
/// when the child is bigger than the parent (paint then clips).
fn align_offset(a: Alignment, parent_w: u16, parent_h: u16, cw: u16, ch: u16) -> (u16, u16) {
    let h_extra = parent_w.saturating_sub(cw);
    let v_extra = parent_h.saturating_sub(ch);
    let (row_frac, col_frac) = match a {
        Alignment::TopLeft => (0, 0),
        Alignment::Top => (0, h_extra / 2),
        Alignment::TopRight => (0, h_extra),
        Alignment::Left => (v_extra / 2, 0),
        Alignment::Center => (v_extra / 2, h_extra / 2),
        Alignment::Right => (v_extra / 2, h_extra),
        Alignment::BottomLeft => (v_extra, 0),
        Alignment::Bottom => (v_extra, h_extra / 2),
        Alignment::BottomRight => (v_extra, h_extra),
    };
    (row_frac, col_frac)
}

// ── TextInput ────────────────────────────────────────────────────────────

fn layout_text_input(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let WidgetDescription::TextInput {
        min_lines,
        max_lines,
        ..
    } = &inst.last_desc
    else {
        return Size::default();
    };
    let InstanceState::TextInput(st) = &mut inst.state else {
        return Size::default();
    };
    let viewport_w = c.max_width;
    st.viewport_width = viewport_w;
    let visible_lines = visible_line_count(&st.last_value, *min_lines, *max_lines, viewport_w);
    if *max_lines == 1 {
        sync_single_line_scroll_x(st, viewport_w);
    } else {
        st.scroll_x = 0;
        if viewport_w > 0 {
            sync_multi_line_scroll_y(st, viewport_w, visible_lines);
        }
    }
    let raw = Size {
        width: c.max_width,
        height: visible_lines.min(c.max_height),
    };
    c.constrain(raw)
}

/// Number of rows the input wants to occupy. Bounded by `[min_lines,
/// max_lines]`. Multi-line inputs (`max_lines > 1`) soft-wrap to the
/// viewport so a long buffer grows vertically up to the cap;
/// single-line inputs (`max_lines == 1`) always claim one row and rely
/// on horizontal scrolling for overflow.
#[doc(hidden)]
pub fn visible_line_count(value: &str, min_lines: u16, max_lines: u16, viewport_w: u16) -> u16 {
    if max_lines <= 1 {
        return min_lines.max(1);
    }
    if viewport_w == 0 {
        return min_lines;
    }
    let actual = crate::text_input::soft_wrapped_line_count(value, viewport_w) as u32;
    actual
        .clamp(min_lines as u32, max_lines as u32)
        .min(u16::MAX as u32) as u16
}

/// Single-line cursor-tracking scroll: bump `scroll_x` so the cursor
/// stays inside `[scroll_x, scroll_x + viewport_w)`. Called once per
/// layout — viewport width is known here, so this is the natural seam
/// for the "input disappears off-screen" fix.
fn sync_single_line_scroll_x(st: &mut crate::text_input::TextInputState, viewport_w: u16) {
    if viewport_w == 0 {
        return;
    }
    // Width of the value up to the cursor — that's the cursor's logical
    // column on a single-line input.
    let prefix = &st.last_value[..st.cursor.min(st.last_value.len())];
    let cursor_col: usize = prefix.chars().map(unicode_col_width).sum();
    let scroll_x = st.scroll_x as usize;
    let viewport = viewport_w as usize;
    let new_scroll = if cursor_col < scroll_x {
        cursor_col as u16
    } else if cursor_col >= scroll_x + viewport {
        // Keep the cursor on the rightmost cell.
        (cursor_col + 1).saturating_sub(viewport) as u16
    } else {
        st.scroll_x
    };
    st.scroll_x = new_scroll;
}

fn unicode_col_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
}

/// Multi-line cursor-tracking vertical scroll. Bumps `scroll_y` so the
/// cursor's wrapped row stays inside `[scroll_y, scroll_y + visible)`.
/// Mirrors [`sync_single_line_scroll_x`] on the y-axis.
///
/// Default-anchor-to-cursor: any time the cursor moves past either edge
/// of the visible window (typing / pasting at end → past the bottom;
/// arrow-up at the top of the window → past the top), we slide the
/// window to put the cursor back in view. Above-cap content is hidden
/// off the TOP, not the bottom — Claude-style.
///
/// Suspended while `state.manual_scroll == true` — the user is wheeling
/// through the buffer and the cursor-pin would otherwise yank the
/// viewport back as soon as the next layout pass ran. We still clamp
/// against `max_scroll` so a value-shrink (submit clears buffer) drops
/// scroll_y to 0; that path also resets the latch through
/// `replace_value`.
fn sync_multi_line_scroll_y(
    st: &mut crate::text_input::TextInputState,
    viewport_w: u16,
    visible_lines: u16,
) {
    if visible_lines == 0 {
        return;
    }
    let rows = crate::text_input::wrap_value(&st.last_value, viewport_w);
    let total = rows.len() as u32;
    let visible = visible_lines as u32;
    let scroll_y = st.scroll_y as u32;
    // Clamp first to handle a value rewrite that shrank the buffer
    // below the prior offset (e.g. submit clears value → buffer = 1
    // row, scroll_y was 5 → must reset to 0).
    let max_scroll = total.saturating_sub(visible);
    let new_scroll = scroll_y.min(max_scroll);
    if st.manual_scroll {
        // Manual-scroll latch active: leave the user's offset alone
        // (still post-clamp). Pin re-engages when an editing key or a
        // value rewrite clears the latch.
        st.scroll_y = new_scroll.min(u16::MAX as u32) as u16;
        return;
    }
    let (cursor_row, _) = crate::text_input::cursor_in_wrap_for(&st.last_value, &rows, st.cursor);
    let cursor_row_u = cursor_row as u32;
    let mut new_scroll = new_scroll;
    if cursor_row_u < new_scroll {
        new_scroll = cursor_row_u;
    } else if cursor_row_u >= new_scroll + visible {
        new_scroll = cursor_row_u + 1 - visible;
    }
    st.scroll_y = new_scroll.min(u16::MAX as u32) as u16;
}

fn paint_text_input(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (focused, placeholder, style, max_lines) = match &inst.last_desc {
        WidgetDescription::TextInput {
            focused,
            placeholder,
            style,
            max_lines,
            ..
        } => (*focused, placeholder.clone(), *style, *max_lines),
        _ => return,
    };
    let st = match &inst.state {
        InstanceState::TextInput(s) => s,
        _ => return,
    };
    let value = st.last_value.as_str();
    let style = style.unwrap_or_default();

    let body_style = body_style_for(&style);
    let placeholder_style = placeholder_style_for(&style);
    let is_placeholder_run = value.is_empty() && placeholder.is_some();

    if max_lines > 1 {
        // Soft-wrap: paint each wrapped row.
        let display_value: &str = if is_placeholder_run {
            placeholder.as_deref().unwrap_or_default()
        } else {
            value
        };
        let rows = crate::text_input::wrap_value(display_value, rect.width);
        let scroll_y = st.scroll_y as usize;
        for r in 0..rect.height as usize {
            let row_y = rect.row.saturating_add(r as u16);
            let row_idx = scroll_y + r;
            let row = rows.get(row_idx);
            let slice = match row {
                Some(rw) => {
                    let lo = rw.start_byte.min(display_value.len());
                    let hi = rw.end_byte.min(display_value.len());
                    &display_value[lo..hi]
                }
                None => "",
            };
            let safe = enforce_width_contract(slice, rect.width);
            let run_style = if is_placeholder_run {
                placeholder_style
            } else {
                body_style
            };
            write_run(out, row_y, rect.col, &safe, &run_style);
        }
        if focused && !is_placeholder_run {
            paint_cursor_wrapped(rect, out, st, value, &rows, &style);
        }
        return;
    }

    // Single-line: horizontal scroll model unchanged.
    let lines: Vec<&str> = if is_placeholder_run {
        vec![placeholder.as_deref().unwrap_or_default()]
    } else if value.is_empty() {
        vec![""]
    } else {
        value.split('\n').collect()
    };

    let scroll_y = st.scroll_y as usize;
    let scroll_x = st.scroll_x as usize;

    for r in 0..rect.height as usize {
        let row = rect.row.saturating_add(r as u16);
        let line_idx = scroll_y + r;
        let line = lines.get(line_idx).copied().unwrap_or("");
        let visible: String = take_columns_from(line, scroll_x, rect.width as usize);
        let safe = enforce_width_contract(&visible, rect.width);
        let run_style = if is_placeholder_run {
            placeholder_style
        } else {
            body_style
        };
        write_run(out, row, rect.col, &safe, &run_style);
    }

    // Cursor: only paint a visible cursor when focused. The painter draws
    // a reverse-video cell at the cursor position. This is the engine's
    // default; users can theme via `style.cursor`.
    if focused {
        paint_cursor(rect, out, st, value, &style);
    }
}

/// Cursor painter for soft-wrapped multi-line text_input. Maps the
/// byte cursor through the wrapped layout to a `(visual_row, col)`
/// pair, then draws a reverse-video cell at that position (clipped to
/// the viewport).
fn paint_cursor_wrapped(
    rect: Rect,
    out: &mut FrameBuffer,
    st: &crate::text_input::TextInputState,
    value: &str,
    rows: &[crate::text_input::WrappedRow],
    style: &TextInputStyle,
) {
    let (visual_row, col) = crate::text_input::cursor_in_wrap_for(value, rows, st.cursor);
    let scroll_y = st.scroll_y as usize;
    if visual_row < scroll_y {
        return;
    }
    let row_within = visual_row - scroll_y;
    if row_within >= rect.height as usize {
        return;
    }
    if col >= rect.width as usize {
        return;
    }
    let row_idx = (rect.row as usize).saturating_add(row_within);
    let col_idx = (rect.col as usize).saturating_add(col);
    if row_idx >= out.lines.len() {
        return;
    }
    let line = &mut out.lines[row_idx];
    if col_idx >= line.cells.len() {
        return;
    }
    let mut cell = line.cells[col_idx].clone();
    cell.style.reverse = true;
    if let Some(c) = style.cursor {
        cell.style.bg = Some(c);
    }
    line.cells[col_idx] = cell;
}

fn paint_cursor(
    rect: Rect,
    out: &mut FrameBuffer,
    st: &crate::text_input::TextInputState,
    value: &str,
    style: &TextInputStyle,
) {
    // Find the (line_idx, col_within_line) of the cursor.
    let (line_idx, col) = cursor_visual_position(value, st.cursor);
    let scroll_y = st.scroll_y as usize;
    let scroll_x = st.scroll_x as usize;
    if line_idx < scroll_y {
        return;
    }
    let row_within = line_idx - scroll_y;
    if row_within >= rect.height as usize {
        return;
    }
    if col < scroll_x {
        return;
    }
    let col_within = col - scroll_x;
    if col_within >= rect.width as usize {
        return;
    }
    let row = rect.row.saturating_add(row_within as u16);
    let col_abs = rect.col.saturating_add(col_within as u16);

    // The cursor is rendered as reverse video over whichever cell lies
    // there. If the user supplied `style.cursor`, treat that as the cell
    // bg.
    let row_idx = row as usize;
    if row_idx >= out.lines.len() {
        return;
    }
    let line = &mut out.lines[row_idx];
    let col_idx = col_abs as usize;
    if col_idx >= line.cells.len() {
        return;
    }
    let mut cell = line.cells[col_idx].clone();
    cell.style.reverse = true;
    if let Some(c) = style.cursor {
        cell.style.bg = Some(c);
    }
    line.cells[col_idx] = cell;
}

fn body_style_for(style: &TextInputStyle) -> Style {
    Style {
        fg: style.fg,
        bg: style.bg,
        bold: false,
        italic: false,
        underline: false,
        reverse: false,
        strikethrough: false,
    }
}

fn placeholder_style_for(style: &TextInputStyle) -> Style {
    Style {
        fg: style.placeholder,
        bg: style.bg,
        bold: false,
        italic: false,
        underline: false,
        reverse: false,
        strikethrough: false,
    }
}

/// Cursor visual position: `(line_index, column_within_line)` where
/// `line_index` counts from 0 and column is the cell-width prefix sum
/// from the line start to the cursor offset.
fn cursor_visual_position(value: &str, cursor: usize) -> (usize, usize) {
    let cursor = cursor.min(value.len());
    let before = &value[..cursor];
    let line_idx = before.bytes().filter(|b| *b == b'\n').count();
    let last_nl = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_prefix = &before[last_nl..];
    let col = string_width(line_prefix);
    (line_idx, col)
}

/// Take up to `width` columns from `s` starting at column `start`.
fn take_columns_from(s: &str, start: usize, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut col = 0usize;
    let mut out = String::new();
    for ch in s.chars() {
        let w = char_width(ch);
        if col + w <= start {
            col += w;
            continue;
        }
        if col >= start + width {
            break;
        }
        // If the char straddles the start, emit a space to keep
        // alignment.
        if col < start {
            for _ in 0..(start - col) {
                out.push(' ');
            }
            col = start;
        }
        if col + w > start + width {
            break;
        }
        out.push(ch);
        col += w;
    }
    out
}

// ── Scrollable ───────────────────────────────────────────────────────────

/// Whether this scrollable should reserve a column for the scrollbar
/// gutter, given its visibility policy + cached geometry. The reserved
/// column is consistent between layout and paint so the child sees the
/// same constraints in both passes.
fn scrollbar_visible(mode: ScrollbarMode, content_height: u16, viewport_height: u16) -> bool {
    let overflows = content_height > viewport_height;
    match mode {
        ScrollbarMode::Always => true,
        ScrollbarMode::Auto => overflows,
        ScrollbarMode::Never => false,
    }
}

fn layout_scrollable(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let mode = match &inst.last_desc {
        WidgetDescription::Scrollable { scrollbar, .. } => *scrollbar,
        _ => {
            tracing::warn!("layout_scrollable: kind/desc mismatch");
            return c.constrain(Size::default());
        }
    };

    // The scrollable claims its parent's max bounds. Then we lay the
    // child out under unbounded vertical extent so its returned size is
    // the natural content height.
    let viewport_w = c.max_width;
    let viewport_h = c.max_height;
    if viewport_w == 0 || viewport_h == 0 {
        return c.constrain(Size::default());
    }

    // Pass 1 — measure child without reserving the gutter so we know if
    // overflow is real (in `Auto` mode the gutter reservation depends on
    // whether content actually overflows).
    let prelim_w = viewport_w;
    let prelim_constraints = Constraints {
        min_width: 0,
        max_width: prelim_w,
        min_height: 0,
        max_height: u16::MAX,
    };
    let prelim_size = match inst.children.first_mut() {
        Some(child) => layout(child, prelim_constraints),
        None => Size::default(),
    };
    let show_bar = scrollbar_visible(mode, prelim_size.height, viewport_h);

    // Pass 2 — when the gutter is visible, re-measure the child with the
    // reduced inner width so wrapping reflects the post-gutter geometry.
    // (Skipping pass 2 when the gutter is hidden keeps measurement cheap.)
    let inner_w = if show_bar {
        viewport_w.saturating_sub(1)
    } else {
        viewport_w
    };
    let final_size = if show_bar && inner_w != prelim_w {
        let final_constraints = Constraints {
            min_width: 0,
            max_width: inner_w,
            min_height: 0,
            max_height: u16::MAX,
        };
        match inst.children.first_mut() {
            Some(child) => layout(child, final_constraints),
            None => Size::default(),
        }
    } else {
        prelim_size
    };

    if let InstanceState::Scrollable(s) = &mut inst.state {
        s.content_height = final_size.height;
        s.viewport_height = viewport_h;
    }

    c.constrain(Size {
        width: viewport_w,
        height: viewport_h,
    })
}

fn paint_scrollable(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (mode, stick_to, style) = match &inst.last_desc {
        WidgetDescription::Scrollable {
            scrollbar,
            stick_to,
            style,
            ..
        } => (*scrollbar, *stick_to, *style),
        _ => return,
    };
    if rect.width == 0 || rect.height == 0 {
        return;
    }

    // Read the geometry the layout pass cached, then settle the final
    // scroll_y (apply stick_to, clamp to max). We mutate state through a
    // small scope so the borrow doesn't fight the child paint below.
    let (scroll_y, content_height, show_bar, inner_w) = {
        let st = match &mut inst.state {
            InstanceState::Scrollable(s) => s,
            _ => return,
        };
        let viewport_h = rect.height;
        st.viewport_height = viewport_h;
        let content_height = st.content_height;
        let show_bar = scrollbar_visible(mode, content_height, viewport_h);
        let inner_w = if show_bar {
            rect.width.saturating_sub(1)
        } else {
            rect.width
        };
        let max = content_height.saturating_sub(viewport_h);

        // Stick-to handling: pin to the relevant edge before we render
        // when the stickiness flag is still set. First-paint counts as
        // sticky in both directions so transcripts mounted at-bottom
        // stay there before any wheel/key events have moved them.
        let scroll_y = match stick_to {
            Some(StickTo::End) if !st.seeded || st.was_at_end => max,
            Some(StickTo::Start) if !st.seeded || st.was_at_start => 0,
            _ => st.scroll_y.min(max),
        };
        st.scroll_y = scroll_y;
        if let Some((start, end)) = st.reveal_range {
            crate::scrollable::reveal_range(st, start, end);
        }
        let scroll_y = st.scroll_y;
        // Update edge bookkeeping so the next paint pass observes a
        // fresh `was_at_*` snapshot. Once content settles, content_height
        // stays small enough to fit, max == 0 so both edges are true.
        st.was_at_end = max.saturating_sub(scroll_y) <= 1;
        st.was_at_start = scroll_y <= 1;
        st.seeded = true;
        (scroll_y, content_height, show_bar, inner_w)
    };

    let content_w = inner_w;
    let viewport_h = rect.height;
    let scratch_w = content_w.max(1);
    let scratch_h = viewport_h.min(content_height).max(1);
    let mut scratch = FrameBuffer::with_offset(scratch_w, scratch_h, scroll_y as usize);
    if let Some(child) = inst.children.first_mut() {
        let child_rect = Rect {
            row: 0,
            col: 0,
            width: content_w,
            height: content_height,
        };
        paint(child, child_rect, &mut scratch);
    }

    // Copy the scratch buffer (which contains only the visible window)
    // directly into the output framebuffer.
    for r in 0..viewport_h as usize {
        let Some(dst_row) = out.resolve_row(rect.row as usize + r) else {
            continue;
        };
        let dst_line = &mut out.lines[dst_row];
        let src_line = scratch.lines.get(r);
        for col in 0..content_w as usize {
            let dst_col = rect.col as usize + col;
            if dst_col >= dst_line.cells.len() {
                break;
            }
            dst_line.cells[dst_col] = src_line
                .and_then(|l| l.cells.get(col))
                .cloned()
                .unwrap_or_else(Cell::blank);
        }
    }

    if show_bar {
        paint_scrollbar(rect, out, content_height, viewport_h, scroll_y, &style);
    }
}

/// Paint the scrollbar gutter in the rect's last column — track + thumb.
/// Thumb position is proportional to `scroll_y / scroll_y_max`; size is
/// proportional to `viewport / content`, with a one-row floor so it stays
/// visible on tiny viewports.
fn paint_scrollbar(
    rect: Rect,
    out: &mut FrameBuffer,
    content_height: u16,
    viewport_height: u16,
    scroll_y: u16,
    style: &Option<ScrollableStyle>,
) {
    let col = rect.col + rect.width.saturating_sub(1);
    let (track_style, thumb_style) = scrollbar_styles(style);

    // Track first — fill every row in the gutter so the thumb overdraws.
    for r in 0..rect.height as usize {
        let row = rect.row.saturating_add(r as u16);
        write_run(out, row, col, "│", &track_style);
    }

    if content_height == 0 || viewport_height == 0 {
        return;
    }
    let viewport_h = viewport_height as u32;
    let content_h = content_height as u32;
    let scroll_y_u = scroll_y as u32;

    let thumb_h = ((viewport_h * viewport_h) / content_h).max(1) as u16;
    let thumb_h = thumb_h.min(viewport_height);
    let track_room = viewport_height.saturating_sub(thumb_h) as u32;
    let scroll_room = content_h.saturating_sub(viewport_h);
    let thumb_top = (scroll_y_u * track_room)
        .checked_div(scroll_room)
        .unwrap_or(0) as u16;

    for r in 0..thumb_h as usize {
        let row = rect.row.saturating_add(thumb_top + r as u16);
        write_run(out, row, col, "█", &thumb_style);
    }
}

/// Resolve user style overrides into `(track_style, thumb_style)`. Both
/// fall back to neutral `Style::default()` when nothing is set, per the
/// no-default-styling rule.
fn scrollbar_styles(style: &Option<ScrollableStyle>) -> (Style, Style) {
    let s = style.unwrap_or_default();
    let track = Style {
        fg: s.scrollbar_fg,
        bg: s.scrollbar_bg,
        ..Style::default()
    };
    let thumb = Style {
        fg: s.thumb.or(s.scrollbar_fg),
        bg: s.scrollbar_bg,
        ..Style::default()
    };
    (track, thumb)
}

// ── Helpers ──────────────────────────────────────────────────────────────

fn child_flex_factor(child: &WidgetInstance) -> u16 {
    match &child.last_desc {
        WidgetDescription::Expanded { flex, .. } | WidgetDescription::Spacer { flex, .. } => *flex,
        _ => 0,
    }
}

fn child_flex_fit(child: &WidgetInstance) -> FlexFit {
    match &child.last_desc {
        WidgetDescription::Expanded { fit, .. } => *fit,
        _ => FlexFit::Tight,
    }
}

/// Whether `child` opts into cross-axis stretch inside a flex parent
/// (`row` or `column`) on `axis`. The flex layout treats cross-greedy
/// children differently:
///
/// 1. their measured cross size does NOT participate in the row's
///    natural-cross calculation (they have no natural cross), and
/// 2. after the row's cross is determined from non-greedy siblings, they
///    are re-measured with a tight cross constraint matching that row.
///
/// CSS-flexbox parallel: `align-items: stretch` is the default; greedy
/// children are the ones that consume the resolved cross size. We make
/// the call per-primitive instead of per-axis-flag because primitives
/// like `tui.fill` are greedy on both axes by definition (paint requires
/// a non-empty rect on both axes), and that property is intrinsic to the
/// primitive's contract — not a layout option exposed at the row level.
///
/// Wrappers (`expanded`, `padding`, `constrained`) delegate to their
/// child so the common composition `expanded { fill }` is correctly
/// classified as cross-greedy without forcing every wrapper to know
/// about the property.
///
/// `axis` is unused at the leaf today (every cross-greedy primitive is
/// greedy on both axes), but it threads through wrappers so a future
/// per-axis primitive (e.g. a hypothetical `tui.hfill` that's greedy
/// only on horizontal) slots in without changing the call sites.
#[allow(clippy::only_used_in_recursion)]
fn child_cross_greedy_in_axis(child: &WidgetInstance, axis: Axis) -> bool {
    match &child.last_desc {
        // Greedy on both axes — claims whatever rect the parent assigns.
        WidgetDescription::Fill { .. } => true,
        // Spacer is empty filler on the main axis only; nothing to draw
        // on the cross axis, so don't pull the row taller than its
        // content.
        WidgetDescription::Spacer { .. } => false,
        // Single-child wrappers delegate. A constrained that bounds the
        // cross axis will still be honored: phase 3 re-measures the
        // child with `min == max == row_cross`, and `Constrained` clamps
        // that into the user's bounds (`Constraints::constrain`). So the
        // delegation is safe for the bounded case.
        WidgetDescription::Expanded { .. }
        | WidgetDescription::Padding { .. }
        | WidgetDescription::Constrained { .. } => child
            .children
            .first()
            .map(|c| child_cross_greedy_in_axis(c, axis))
            .unwrap_or(false),
        _ => false,
    }
}

fn main_of(axis: Axis, width: u16, height: u16) -> u16 {
    match axis {
        Axis::Horizontal => width,
        Axis::Vertical => height,
    }
}

fn cross_of(axis: Axis, width: u16, height: u16) -> u16 {
    match axis {
        Axis::Horizontal => height,
        Axis::Vertical => width,
    }
}

/// Word-wrap `content` to fit in `width` columns. Newlines in source are
/// hard breaks; returned vec elements never include a trailing newline.
/// One char paired with its style. The styled-text path (spans, and in
/// later 5b commits the markdown walker + animation frames) operates on
/// `Vec<StyledChar>` so wrapping decisions are independent of span
/// boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledChar {
    pub ch: char,
    pub style: Style,
    pub link: Option<crate::link::LinkTarget>,
}

/// Concatenate every span's chars into a single styled-char run.
/// Embedded `\n` becomes an explicit line break in `wrap_styled`.
pub fn styled_chars_from_spans(spans: &[Span]) -> Vec<StyledChar> {
    let mut out: Vec<StyledChar> = Vec::new();
    for span in spans {
        for ch in span.text.chars() {
            out.push(StyledChar {
                ch,
                style: span.style,
                link: None,
            });
        }
    }
    out
}

/// Wrap a styled-char run into rows of `width` cells. Honors `\n` as a
/// hard line break; otherwise uses the same word/char/none algorithm as
/// the unstyled path.
pub fn wrap_styled(chars: &[StyledChar], width: u16, wrap: WrapMode) -> Vec<Vec<StyledChar>> {
    if width == 0 {
        return Vec::new();
    }
    let limit = width as usize;
    if chars.is_empty() {
        return Vec::new();
    }
    let mut wrapped: Vec<Vec<StyledChar>> = Vec::new();
    // Split on `\n` first so wrapping operates on logical lines.
    for raw in chars.split(|c| c.ch == '\n') {
        // Empty logical lines (consecutive `\n`s) carry the markdown
        // walker's block separators. Preserve them as empty visual rows
        // so blank lines actually render between blocks — without this
        // passthrough, `wrap_styled_word`/`_char` produce zero rows for
        // empty input and the spacing collapses.
        if raw.is_empty() {
            wrapped.push(Vec::new());
            continue;
        }
        match wrap {
            WrapMode::None => wrapped.push(take_styled_columns(raw, limit)),
            WrapMode::Ellipsis => wrapped.push(take_styled_columns_with_ellipsis(raw, limit)),
            WrapMode::Tail => wrapped.push(take_styled_tail_columns(raw, limit)),
            WrapMode::TailEllipsis => {
                wrapped.push(take_styled_tail_columns_with_ellipsis(raw, limit))
            }
            WrapMode::Char => wrapped.extend(wrap_styled_char(raw, limit)),
            WrapMode::Word => wrapped.extend(wrap_styled_word(raw, limit)),
        }
    }
    wrapped
}

fn take_styled_columns(line: &[StyledChar], limit: usize) -> Vec<StyledChar> {
    let mut taken = 0usize;
    let mut out = Vec::new();
    for c in line {
        let w = char_width(c.ch);
        if taken + w > limit {
            break;
        }
        out.push(c.clone());
        taken += w;
    }
    out
}

fn take_styled_columns_with_ellipsis(line: &[StyledChar], limit: usize) -> Vec<StyledChar> {
    let content_width: usize = line.iter().map(|c| char_width(c.ch)).sum();
    if content_width <= limit {
        return line.to_vec();
    }
    let ellipsis_width = char_width('…');
    if ellipsis_width > limit {
        return Vec::new();
    }
    let mut out = take_styled_columns(line, limit - ellipsis_width);
    out.push(StyledChar {
        ch: '…',
        style: line.last().map(|c| c.style).unwrap_or_default(),
        link: line.last().and_then(|c| c.link.clone()),
    });
    out
}

fn take_styled_tail_columns(line: &[StyledChar], limit: usize) -> Vec<StyledChar> {
    let mut taken = 0usize;
    let mut start = line.len();
    for (index, c) in line.iter().enumerate().rev() {
        let width = char_width(c.ch);
        if taken + width > limit {
            break;
        }
        start = index;
        taken += width;
    }
    line[start..].to_vec()
}

fn take_styled_tail_columns_with_ellipsis(line: &[StyledChar], limit: usize) -> Vec<StyledChar> {
    let content_width: usize = line.iter().map(|c| char_width(c.ch)).sum();
    if content_width <= limit {
        return line.to_vec();
    }
    let ellipsis_width = char_width('…');
    if ellipsis_width > limit {
        return Vec::new();
    }
    let mut out = vec![StyledChar {
        ch: '…',
        style: line.first().map(|c| c.style).unwrap_or_default(),
        link: line.first().and_then(|c| c.link.clone()),
    }];
    out.extend(take_styled_tail_columns(line, limit - ellipsis_width));
    out
}

fn wrap_styled_char(line: &[StyledChar], limit: usize) -> Vec<Vec<StyledChar>> {
    let mut out: Vec<Vec<StyledChar>> = Vec::new();
    let mut current: Vec<StyledChar> = Vec::new();
    let mut col = 0usize;
    for c in line {
        let w = char_width(c.ch);
        if col + w > limit && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            col = 0;
        }
        if w > limit {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            current.push(c.clone());
            out.push(std::mem::take(&mut current));
            col = 0;
            continue;
        }
        current.push(c.clone());
        col += w;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn wrap_styled_word(line: &[StyledChar], limit: usize) -> Vec<Vec<StyledChar>> {
    let mut out: Vec<Vec<StyledChar>> = Vec::new();
    let mut current: Vec<StyledChar> = Vec::new();
    let mut col = 0usize;
    for word in split_styled_words(line) {
        let ww: usize = word.iter().map(|c| char_width(c.ch)).sum();
        let is_ws = word.iter().all(|c| c.ch.is_whitespace());

        // Word doesn't fit on the current line — flush before we decide
        // what to do with it.
        if col > 0 && col + ww > limit {
            out.push(std::mem::take(&mut current));
            col = 0;
            if is_ws {
                // Skip pure-whitespace words at line starts so we don't
                // leave a trailing-space artefact at the start of the
                // next line.
                continue;
            }
        }

        // Word is wider than the line itself — fall back to char wrap so
        // it doesn't overflow. Order matters: this check runs AFTER the
        // flush above so a long word arriving mid-line first gets pushed
        // to its own line, then char-wrapped from there. The previous
        // version only caught oversized words that started at col == 0
        // by coincidence, leaving mid-line oversized words to overflow.
        if col == 0 && ww > limit {
            for sub in wrap_styled_char(word, limit) {
                out.push(sub);
            }
            current.clear();
            col = 0;
            continue;
        }

        current.extend_from_slice(word);
        col += ww;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn split_styled_words(line: &[StyledChar]) -> Vec<&[StyledChar]> {
    let mut out: Vec<&[StyledChar]> = Vec::new();
    if line.is_empty() {
        return out;
    }
    let mut start = 0usize;
    let mut in_space = line[0].ch.is_whitespace();
    for (i, c) in line.iter().enumerate() {
        let cw = c.ch.is_whitespace();
        if cw != in_space {
            out.push(&line[start..i]);
            start = i;
            in_space = cw;
        }
    }
    if start < line.len() {
        out.push(&line[start..]);
    }
    out
}

pub(crate) fn measure_styled_rows(rows: &[Vec<StyledChar>], c: Constraints) -> Size {
    let height = rows.len() as u16;
    let width = rows
        .iter()
        .map(|r| r.iter().map(|sc| char_width(sc.ch) as u16).sum::<u16>())
        .max()
        .unwrap_or(0);
    c.constrain(Size { width, height })
}

pub(crate) fn paint_styled_rows(rows: &[Vec<StyledChar>], rect: Rect, out: &mut FrameBuffer) {
    for (i, row) in rows.iter().enumerate() {
        if i as u16 >= rect.height {
            break;
        }
        let r = rect.row.saturating_add(i as u16);
        write_styled_row(out, r, rect.col, rect.width, row);
    }
}

fn write_styled_row(
    buf: &mut FrameBuffer,
    row: u16,
    col_start: u16,
    max_width: u16,
    line: &[StyledChar],
) {
    let Some(row_idx) = buf.resolve_row(row as usize) else {
        return;
    };
    let line_buf = &mut buf.lines[row_idx];
    let limit = max_width as usize;
    let mut col = col_start as usize;
    let bound = (col_start as usize).saturating_add(limit);
    for sc in line {
        let w = char_width(sc.ch);
        if w == 0 {
            continue;
        }
        if col >= line_buf.cells.len() || col >= bound {
            break;
        }
        if col + w > bound {
            break;
        }
        let mut s = String::new();
        s.push(sc.ch);
        line_buf.cells[col] = Cell {
            text: s,
            style: sc.style,
            link: sc.link.clone(),
        };
        col += 1;
        // Wide-char spillover (East-Asian Wide / Fullwidth / most
        // emoji): blank the (w - 1) trailing cells so prior-frame ink
        // can't bleed through, AND so total advance equals the glyph's
        // display width. Earlier shape did `col += w` then advanced
        // again per blank, double-counting wide chars and visually
        // gapping CJK runs (Bug 4 wide chars). Mirrors the same fix in
        // `write_run` for plain-text painting.
        for _ in 1..w {
            if col >= line_buf.cells.len() || col >= bound {
                break;
            }
            line_buf.cells[col] = Cell::blank();
            col += 1;
        }
    }
}

pub fn wrap_text(content: &str, width: u16, wrap: WrapMode) -> Vec<String> {
    if width == 0 {
        return vec![];
    }
    let mut out: Vec<String> = Vec::new();
    for raw_line in content.split('\n') {
        match wrap {
            WrapMode::None => {
                let truncated: String = take_columns(raw_line, width);
                out.push(truncated);
            }
            WrapMode::Ellipsis => out.push(take_columns_with_ellipsis(raw_line, width)),
            WrapMode::Tail => out.push(take_tail_columns(raw_line, width)),
            WrapMode::TailEllipsis => out.push(take_tail_columns_with_ellipsis(raw_line, width)),
            WrapMode::Char => out.extend(wrap_char(raw_line, width)),
            WrapMode::Word => out.extend(wrap_word(raw_line, width)),
        }
    }
    out
}

fn take_columns(s: &str, width: u16) -> String {
    let limit = width as usize;
    let mut taken = 0usize;
    let mut out = String::new();
    for ch in s.chars() {
        let w = char_width(ch);
        if taken + w > limit {
            break;
        }
        out.push(ch);
        taken += w;
    }
    out
}

fn take_columns_with_ellipsis(s: &str, width: u16) -> String {
    let limit = width as usize;
    if string_width(s) <= limit {
        return s.to_owned();
    }
    let ellipsis_width = char_width('…');
    if ellipsis_width > limit {
        return String::new();
    }
    let mut out = take_columns(s, (limit - ellipsis_width) as u16);
    out.push('…');
    out
}

fn take_tail_columns(s: &str, width: u16) -> String {
    let limit = width as usize;
    let mut taken = 0usize;
    let mut start = s.len();
    for (index, ch) in s.char_indices().rev() {
        let char_width = char_width(ch);
        if taken + char_width > limit {
            break;
        }
        start = index;
        taken += char_width;
    }
    s[start..].to_owned()
}

fn take_tail_columns_with_ellipsis(s: &str, width: u16) -> String {
    let limit = width as usize;
    if string_width(s) <= limit {
        return s.to_owned();
    }
    let ellipsis_width = char_width('…');
    if ellipsis_width > limit {
        return String::new();
    }
    let mut out = String::from('…');
    out.push_str(&take_tail_columns(s, (limit - ellipsis_width) as u16));
    out
}

fn wrap_char(line: &str, width: u16) -> Vec<String> {
    let limit = width as usize;
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut col = 0usize;
    for ch in line.chars() {
        let w = char_width(ch);
        if col + w > limit && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            col = 0;
        }
        if w > limit {
            // Single grapheme wider than the line; emit on its own row.
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            current.push(ch);
            out.push(std::mem::take(&mut current));
            col = 0;
            continue;
        }
        current.push(ch);
        col += w;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn wrap_word(line: &str, width: u16) -> Vec<String> {
    let limit = width as usize;
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut col = 0usize;
    for word in split_keeping_spaces(line) {
        let ww = string_width(word);
        let is_ws = word.chars().all(char::is_whitespace);

        // Word doesn't fit on the current line — flush before deciding
        // what to do with it.
        if col > 0 && col + ww > limit {
            out.push(std::mem::take(&mut current));
            col = 0;
            if is_ws {
                // Skip pure-whitespace words at line starts so we don't
                // leave a trailing-space artefact.
                continue;
            }
        }

        // Word is wider than the line itself — char-wrap it. Runs AFTER
        // the flush so mid-line oversized words first get pushed to their
        // own line, then char-wrapped. The previous version only caught
        // oversized words that arrived with col == 0 by coincidence,
        // leaving mid-line oversized words to overflow.
        if col == 0 && ww > limit {
            for sub in wrap_char(word, width) {
                out.push(sub);
            }
            current.clear();
            col = 0;
            continue;
        }

        current.push_str(word);
        col += ww;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Split `s` into runs that alternate whitespace and non-whitespace.
fn split_keeping_spaces(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut in_space = s.starts_with(char::is_whitespace);
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let c = s[i..].chars().next().unwrap_or(' ');
        let cw = c.is_whitespace();
        if cw != in_space {
            out.push(&s[start..i]);
            start = i;
            in_space = cw;
        }
        i += c.len_utf8();
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn string_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

fn char_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
}

fn write_run(buf: &mut FrameBuffer, row: u16, col_start: u16, text: &str, style: &Style) {
    let Some(row_idx) = buf.resolve_row(row as usize) else {
        return;
    };
    let line = &mut buf.lines[row_idx];
    let mut col = col_start as usize;
    for ch in text.chars() {
        let w = char_width(ch);
        if w == 0 {
            continue;
        }
        if col >= line.cells.len() {
            break;
        }
        let mut s = String::new();
        s.push(ch);
        line.cells[col] = Cell {
            text: s,
            style: *style,
            link: None,
        };
        col += 1;
        // Wide chars (East-Asian Wide / Fullwidth / most emoji): the
        // glyph itself painted into one cell above; blank out the
        // remaining (w - 1) trailing cells so a previous frame's ink
        // doesn't bleed through, and so total advance equals the
        // glyph's display width. The earlier shape advanced `col += w`
        // before this loop AND advanced again per iteration, double-
        // counting wide chars: e.g. `你 好` rendered as `你  好` with
        // an extra blank between glyphs and every subsequent char
        // shifted right one cell per wide-char encountered (Bug 4 wide
        // chars).
        for _ in 1..w {
            if col >= line.cells.len() {
                break;
            }
            line.cells[col] = Cell::blank();
            col += 1;
        }
    }
}

/// Convenience: drive the full two-pass over `root` and paint into `out`.
/// The renderer calls this; tests use it too.
pub fn layout_and_paint(root: &mut WidgetInstance, width: u16, height: u16, out: &mut FrameBuffer) {
    let _ = layout(root, Constraints::loose(width, height));
    paint(
        root,
        Rect {
            row: 0,
            col: 0,
            width,
            height,
        },
        out,
    );
}

#[cfg(test)]
mod tests;
