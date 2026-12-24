//! Rows and columns, and the children that share what space is left in them.

use crate::desc::{FlexFit, WidgetDescription};
use crate::frame::FrameBuffer;
use crate::instance::WidgetInstance;
use crate::layout::{layout, paint, Constraints, Rect, Size};

pub(crate) fn layout_column(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let gap = match &inst.last_desc {
        WidgetDescription::Column { gap, .. } => *gap,
        _ => {
            tracing::warn!("layout_column: kind/desc mismatch, defaulting gap to 0");
            0
        }
    };
    flex_layout(inst, c, Axis::Vertical, gap)
}

pub(crate) fn paint_column(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let gap = match &inst.last_desc {
        WidgetDescription::Column { gap, .. } => *gap,
        _ => 0,
    };
    paint_flex(inst, rect, out, Axis::Vertical, gap);
}

pub(crate) fn layout_row(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let gap = match &inst.last_desc {
        WidgetDescription::Row { gap, .. } => *gap,
        _ => {
            tracing::warn!("layout_row: kind/desc mismatch, defaulting gap to 0");
            0
        }
    };
    flex_layout(inst, c, Axis::Horizontal, gap)
}

pub(crate) fn paint_row(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let gap = match &inst.last_desc {
        WidgetDescription::Row { gap, .. } => *gap,
        _ => 0,
    };
    paint_flex(inst, rect, out, Axis::Horizontal, gap);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Axis {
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
pub(crate) fn flex_layout(inst: &mut WidgetInstance, c: Constraints, axis: Axis, gap: u16) -> Size {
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

pub(crate) fn paint_flex(
    inst: &mut WidgetInstance,
    rect: Rect,
    out: &mut FrameBuffer,
    axis: Axis,
    gap: u16,
) {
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

pub(crate) fn child_flex_factor(child: &WidgetInstance) -> u16 {
    match &child.last_desc {
        WidgetDescription::Expanded { flex, .. } | WidgetDescription::Spacer { flex, .. } => *flex,
        _ => 0,
    }
}

pub(crate) fn child_flex_fit(child: &WidgetInstance) -> FlexFit {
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
pub(crate) fn child_cross_greedy_in_axis(child: &WidgetInstance, axis: Axis) -> bool {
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

pub(crate) fn main_of(axis: Axis, width: u16, height: u16) -> u16 {
    match axis {
        Axis::Horizontal => width,
        Axis::Vertical => height,
    }
}

pub(crate) fn cross_of(axis: Axis, width: u16, height: u16) -> u16 {
    match axis {
        Axis::Horizontal => height,
        Axis::Vertical => width,
    }
}

pub(crate) fn layout_expanded(inst: &mut WidgetInstance, c: Constraints) -> Size {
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

pub(crate) fn layout_spacer(_inst: &mut WidgetInstance, c: Constraints) -> Size {
    // Same logic as expanded but no child: fill the main axis (tight via
    // parent), collapse on the loose axis.
    c.constrain(Size {
        width: c.min_width,
        height: c.min_height,
    })
}
