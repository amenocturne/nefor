//! A Markdown table, drawn once all its cells are known.

use unicode_width::UnicodeWidthChar;

use super::Walker;
use crate::desc::Style;
use crate::frame::StyledChar;

/// Per-table accumulator. Cells are stored as styled-char runs so the
/// final render can pad and wrap them while preserving any inline
/// styling (bold inside a header cell, code spans inside a body cell).
#[derive(Default)]
pub(crate) struct TableState {
    /// Completed rows. Each row is a Vec of cells; each cell is a Vec
    /// of styled chars.
    pub(super) rows: Vec<Vec<Vec<StyledChar>>>,
    /// Cells of the row currently being assembled.
    pub(super) current_row: Vec<Vec<StyledChar>>,
    /// Chars of the cell currently being assembled. `None` between
    /// cells.
    pub(super) current_cell: Option<Vec<StyledChar>>,
    /// How many leading `rows` are header rows. GFM allows at most 1.
    pub(super) header_rows: usize,
}

impl Walker<'_> {
    /// Per-column hard cap. Set high — the real fit-to-width discipline
    /// is the proportional-shrink pass in `flush_table`, not this cap.
    /// We keep a ceiling only so a single absurdly long cell (e.g., a
    /// pasted URL) can't blow `col_widths` to thousands of columns and
    /// force the shrink to operate on garbage scale.
    const MAX_COL_WIDTH: usize = 200;

    /// Floor for any single column under the proportional-shrink pass.
    /// Below this, cells become unreadable (mid-word breaks every line);
    /// matches what Glamour / Lipgloss use as a lower bound.
    const MIN_COL_WIDTH: usize = 4;

    /// Render the accumulated table into `self.out` with padded columns,
    /// a header divider, and per-cell smart wrapping. Called once at
    /// `TagEnd::Table` with the populated state.
    pub(super) fn flush_table(&mut self, mut state: TableState) {
        // Drop a half-built row if a stray TagEnd::Table fired without
        // the matching TableRow end — defensive, not expected in practice.
        if !state.current_row.is_empty() {
            state.rows.push(std::mem::take(&mut state.current_row));
        }
        let num_rows = state.rows.len();
        if num_rows == 0 {
            return;
        }
        let num_cols = state.rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if num_cols == 0 {
            return;
        }
        // Pad short rows so every row has the same column count. Missing
        // cells become empty strings which render as blank padding.
        for row in state.rows.iter_mut() {
            while row.len() < num_cols {
                row.push(Vec::new());
            }
        }

        // Natural width per column = the widest cell text in that column,
        // capped by MAX_COL_WIDTH so one absurd cell can't blow scale.
        // Cells wider than their final column wrap.
        let mut col_widths = vec![0usize; num_cols];
        for row in &state.rows {
            for (i, cell) in row.iter().enumerate() {
                let w = cell_natural_width(cell);
                if w > col_widths[i] {
                    col_widths[i] = w;
                }
            }
        }
        for w in col_widths.iter_mut() {
            *w = (*w).clamp(1, Self::MAX_COL_WIDTH);
        }

        // Fit-to-width: when the caller advertised an `available_width`
        // and the natural table is wider, shrink columns proportionally
        // to their natural size (wider columns absorb more shrink). Each
        // column is floored at MIN_COL_WIDTH so a tiny budget can't
        // collapse columns to zero. Visual width =
        //   1 (left │) + Σ(1 + col + 2) = 1 + 3·num_cols + Σ col_widths
        let overhead = 1 + 3 * num_cols;
        if let Some(budget) = self.available_width {
            let natural_total: usize = col_widths.iter().sum::<usize>() + overhead;
            if natural_total > budget {
                shrink_columns_proportionally(&mut col_widths, budget, overhead);
            }
        }

        // Pre-wrap every cell to its column width. `wrap_cell_lines`
        // word-wraps with a char fallback for words that don't fit.
        let wrapped: Vec<Vec<Vec<Vec<StyledChar>>>> = state
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .enumerate()
                    .map(|(i, cell)| wrap_cell_lines(cell, col_widths[i]))
                    .collect()
            })
            .collect();

        // ensure_block_separator already ran at Tag::Table start; if the
        // walker is mid-line for any reason, finish that line first.
        if !self.at_line_start {
            self.emit_str("\n", Style::default());
            self.at_line_start = true;
        }

        let header_count = state.header_rows.min(num_rows);

        for (row_idx, wrapped_row) in wrapped.iter().enumerate() {
            let visual_lines = wrapped_row
                .iter()
                .map(|c| c.len().max(1))
                .max()
                .unwrap_or(1);
            for line_idx in 0..visual_lines {
                self.emit_str("│", Style::default());
                for (col_idx, cell_lines) in wrapped_row.iter().enumerate() {
                    self.emit_str(" ", Style::default());
                    let target = col_widths[col_idx];
                    let used = if let Some(line) = cell_lines.get(line_idx) {
                        for sc in line {
                            self.out.push(sc.clone());
                        }
                        slice_visual_width(line)
                    } else {
                        0
                    };
                    if used < target {
                        for _ in 0..(target - used) {
                            self.emit_str(" ", Style::default());
                        }
                    }
                    self.emit_str(" │", Style::default());
                }
                self.emit_str("\n", Style::default());
                self.at_line_start = true;
            }

            // Emit the header divider once we've finished the last header
            // row, only if there are body rows after it. With no body
            // rows the divider would dangle at the bottom — drop it.
            if header_count > 0 && row_idx + 1 == header_count && num_rows > header_count {
                self.emit_str("├", Style::default());
                for (col_idx, &w) in col_widths.iter().enumerate() {
                    let dashes = w + 2; // 2 = the leading + trailing spaces
                    for _ in 0..dashes {
                        self.emit_str("─", Style::default());
                    }
                    if col_idx + 1 < num_cols {
                        self.emit_str("┼", Style::default());
                    } else {
                        self.emit_str("┤", Style::default());
                    }
                }
                self.emit_str("\n", Style::default());
                self.at_line_start = true;
            }
        }
        self.started = true;
    }
}

pub(crate) fn cell_natural_width(cell: &[StyledChar]) -> usize {
    slice_visual_width(cell)
}

/// Visual width of a styled-char run, measured the way a terminal will
/// actually render it. Differs from a naive `Σ char_display_width` in
/// one way that matters in practice: the emoji-presentation selector
/// VS16 (U+FE0F) following a base char that `unicode-width` reports as
/// 1 forces it to render as 2 cells. Without this adjustment, cells
/// like `⚠️` (U+26A0 + U+FE0F) measure as 1 but render as 2, throwing
/// off table column padding by one per emoji.
///
/// Other emoji edge cases (ZWJ sequences, regional-indicator flag
/// pairs) aren't handled here yet — they're rarer in agent output and
/// would need grapheme-cluster segmentation to do correctly.
pub(crate) fn slice_visual_width(slice: &[StyledChar]) -> usize {
    let mut total = 0usize;
    let mut prev_w = 0usize;
    for sc in slice {
        if sc.ch == '\u{FE0F}' {
            if prev_w == 1 {
                total += 1;
                prev_w = 2;
            }
            continue;
        }
        let w = char_display_width(sc.ch);
        total += w;
        prev_w = w;
    }
    total
}

/// Shrink `col_widths` in place so `Σ widths + overhead ≤ budget`,
/// distributing the deficit proportionally to each column's current
/// width (so wider columns absorb more shrink than narrow ones). Each
/// column is floored at [`Walker::MIN_COL_WIDTH`].
///
/// Algorithm: when the unfrozen columns sum and budget allow it, scale
/// every unfrozen column by `available / unfrozen_total`. Any column
/// that would land below the floor is "frozen" at the floor and we
/// repeat the pass until either everything fits or every column is
/// frozen at the floor (in which case the table is wider than the
/// budget can support — we accept the overflow rather than emit a
/// degenerate zero-width grid).
pub(crate) fn shrink_columns_proportionally(
    col_widths: &mut [usize],
    budget: usize,
    overhead: usize,
) {
    let n = col_widths.len();
    if n == 0 {
        return;
    }
    let floor = Walker::MIN_COL_WIDTH;
    let min_total = overhead + n * floor;
    let target_content = budget.saturating_sub(overhead);
    if budget <= min_total {
        // Even all-floor doesn't fit — clamp to floor and accept overflow.
        for w in col_widths.iter_mut() {
            *w = floor;
        }
        return;
    }

    let mut frozen = vec![false; n];
    loop {
        let mut unfrozen_total = 0usize;
        let mut frozen_total = 0usize;
        for (i, &w) in col_widths.iter().enumerate() {
            if frozen[i] {
                frozen_total += w;
            } else {
                unfrozen_total += w;
            }
        }
        // Budget left for the unfrozen columns to share.
        let unfrozen_budget = target_content.saturating_sub(frozen_total);
        if unfrozen_total == 0 || unfrozen_total <= unfrozen_budget {
            // Nothing to shrink.
            return;
        }

        let mut any_newly_frozen = false;
        let mut new_widths = col_widths.to_vec();
        for (i, &w) in col_widths.iter().enumerate() {
            if frozen[i] {
                continue;
            }
            // Proportional share, rounded down. The leftover slack is
            // tolerated — a few columns of unused budget beats overflow.
            let scaled = w.saturating_mul(unfrozen_budget) / unfrozen_total.max(1);
            if scaled < floor {
                new_widths[i] = floor;
                frozen[i] = true;
                any_newly_frozen = true;
            } else {
                new_widths[i] = scaled.max(1);
            }
        }
        col_widths.copy_from_slice(&new_widths);
        if !any_newly_frozen {
            return;
        }
    }
}

pub(crate) fn char_display_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
}

/// Word-wrap `cell` into lines no wider than `limit`. A "word" is a
/// run of non-whitespace chars. When a single word doesn't fit on its
/// own line, fall back to char-wrapping it. Mirrors the smart-fallback
/// behavior of `wrap_styled_word` in layout.rs but kept self-contained
/// to avoid a circular module dep — markdown.rs is upstream of layout.rs
/// in the call graph (layout.rs renders markdown's output).
pub(crate) fn wrap_cell_lines(cell: &[StyledChar], limit: usize) -> Vec<Vec<StyledChar>> {
    if limit == 0 || cell.is_empty() {
        return vec![cell.to_vec()];
    }
    let mut out: Vec<Vec<StyledChar>> = Vec::new();
    let mut current: Vec<StyledChar> = Vec::new();
    let mut col = 0usize;

    for word in split_styled_into_words(cell) {
        let ww: usize = slice_visual_width(word);
        let is_ws = word.iter().all(|c| c.ch.is_whitespace());

        if col > 0 && col + ww > limit {
            out.push(std::mem::take(&mut current));
            col = 0;
            if is_ws {
                continue;
            }
        }

        if col == 0 && ww > limit {
            for sub in char_wrap_styled(word, limit) {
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
    if out.is_empty() {
        out.push(Vec::new());
    }
    out
}

pub(crate) fn split_styled_into_words(line: &[StyledChar]) -> Vec<&[StyledChar]> {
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

pub(crate) fn char_wrap_styled(line: &[StyledChar], limit: usize) -> Vec<Vec<StyledChar>> {
    let mut out: Vec<Vec<StyledChar>> = Vec::new();
    let mut current: Vec<StyledChar> = Vec::new();
    let mut col = 0usize;
    for sc in line {
        let w = char_display_width(sc.ch);
        if col + w > limit && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            col = 0;
        }
        current.push(sc.clone());
        col += w;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}
